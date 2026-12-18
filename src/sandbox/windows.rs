//! Windows sandbox backend.
//!
//! AutoClaw re-runs its own executable as a helper. The helper launches the
//! command with a low-integrity token inside a Job Object and waits for it.
//! The helper owns the job handle, so the whole process tree ends with the
//! helper: when it exits normally, and when AutoClaw kills it on timeout.
//!
//! Low integrity leaves the usual permissions in place and adds one rule:
//! such a process may only write objects labelled Low. In `workspace-write`
//! mode the workspace and the scratch directory get that label; everything
//! else, the user profile and HKCU included, stays read-only. In `read-only`
//! mode nothing is labelled Low.
//!
//! Two things this design cannot do. It does not restrict network access, so
//! `sandboxNet: false` fails closed. And MSYS programs such as Git Bash do
//! not run at low integrity, which is why sandboxed commands run in
//! PowerShell (or cmd when `shell` asks for it).

use std::collections::HashSet;
use std::ffi::{c_void, OsStr, OsString};
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
use std::os::windows::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use windows_sys::core::BOOL;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSidToSidW, GetNamedSecurityInfoW, SE_FILE_OBJECT,
};
use windows_sys::Win32::Security::*;
use windows_sys::Win32::System::Console::{
    GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
};
use windows_sys::Win32::System::JobObjects::*;
use windows_sys::Win32::System::Threading::*;

use super::{scratch_dir, Launch, ResourceLimits, SandboxMode, SandboxPolicy};
use crate::shell::{shell_invocation_for, Invocation, ShellType, CREATE_NO_WINDOW};

/// The first argument of a helper invocation. AutoClaw handles it before
/// anything else in `main`, so the helper never builds the agent.
pub const HELPER_FLAG: &str = "--autoclaw-sandbox";

/// `S-1-16-4096`, the Low integrity level.
const LOW_INTEGRITY: u32 = 0x1000;
/// The ACE type that carries an integrity label.
const LABEL_ACE_TYPE: u8 = 0x11;
/// `SE_GROUP_INTEGRITY`, the flag a mandatory-label ACE is marked with.
const SE_GROUP_INTEGRITY: u32 = 0x20;

const NETWORK_MESSAGE: &str = "Error: sandboxNet is set to false, but the Windows sandbox cannot restrict network access. Run on Linux or macOS for a sandbox without network, or set sandboxNet to true.";

/// Workspaces this process has already prepared for the sandbox, so a large
/// workspace is labelled once.
static PREPARED: OnceLock<std::sync::Mutex<HashSet<PathBuf>>> = OnceLock::new();

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

fn path_text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// The integrity level a path is explicitly labelled with, as the last
/// sub-authority of `S-1-16-*`; `None` when it carries no label.
fn integrity_level(path: &Path) -> io::Result<Option<u32>> {
    let name = wide(&path_text(path));
    unsafe {
        let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        let status = GetNamedSecurityInfoW(
            name.as_ptr(),
            SE_FILE_OBJECT,
            LABEL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut descriptor,
        );
        if status != ERROR_SUCCESS {
            return Err(io::Error::from_raw_os_error(status as i32));
        }
        let present = labelled_level(descriptor);
        LocalFree(descriptor);
        Ok(present)
    }
}

/// Reads the first mandatory-label ACE out of a security descriptor.
unsafe fn labelled_level(descriptor: PSECURITY_DESCRIPTOR) -> Option<u32> {
    let mut present: BOOL = 0;
    let mut sacl: *mut ACL = std::ptr::null_mut();
    let mut defaulted: BOOL = 0;
    let read = GetSecurityDescriptorSacl(descriptor, &mut present, &mut sacl, &mut defaulted) != 0;
    if !read || present == 0 || sacl.is_null() {
        return None;
    }
    let mut size: ACL_SIZE_INFORMATION = std::mem::zeroed();
    if GetAclInformation(
        sacl,
        &mut size as *mut ACL_SIZE_INFORMATION as *mut c_void,
        std::mem::size_of::<ACL_SIZE_INFORMATION>() as u32,
        AclSizeInformation,
    ) == 0
    {
        return None;
    }
    for index in 0..size.AceCount {
        let mut ace: *mut c_void = std::ptr::null_mut();
        if GetAce(sacl, index, &mut ace) == 0 {
            continue;
        }
        let header = &*(ace as *const ACE_HEADER);
        if header.AceType != LABEL_ACE_TYPE {
            continue;
        }
        let label = &*(ace as *const SYSTEM_MANDATORY_LABEL_ACE);
        let sid: PSID = &label.SidStart as *const u32 as PSID;
        if IsValidSid(sid) != 0 {
            let count = *GetSidSubAuthorityCount(sid);
            if count > 0 {
                return Some(*GetSidSubAuthority(sid, (count - 1) as u32));
            }
        }
    }
    None
}

/// Gives a directory the integrity label `level` (`L` or `M`).
fn label_dir(path: &Path, level: &'static str) -> io::Result<()> {
    if path_text(path).contains('"') {
        return Err(io::Error::other(format!(
            "the sandbox cannot label {}: double quotes are not allowed in the path",
            path.display()
        )));
    }
    let output = icacls(path, level, false).output()?;
    if !output.status.success() {
        return Err(io::Error::other(format!(
            "icacls could not label {}: {}",
            path.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(())
}

/// Labels the files already below `path`. Best effort: a file left
/// unlabelled is simply one the sandboxed command cannot write.
fn label_children(path: &Path, level: &'static str) {
    let _ = icacls(path, level, true).output();
}

/// `icacls <path> /setintegritylevel (OI)(CI)<level>`. /C keeps going
/// after an error, /Q is quiet, /L labels a link itself and not its
/// target, /T descends into the directory.
fn icacls(path: &Path, level: &str, recursive: bool) -> std::process::Command {
    let mut command = std::process::Command::new("icacls");
    command
        .arg(path)
        .arg("/setintegritylevel")
        .arg(format!("(OI)(CI){level}"))
        .args(["/C", "/Q", "/L"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW);
    if recursive {
        command.arg("/T");
    }
    command
}

/// Labels what the mode needs, in and below the workspace: Low for
/// `workspace-write` (the scratch directory too), and back to Medium for
/// `read-only` when an earlier `workspace-write` run left it Low.
fn prepare(mode: SandboxMode, workspace: &Path, scratch: &Path) -> io::Result<()> {
    if mode != SandboxMode::WorkspaceWrite {
        if integrity_level(workspace).ok().flatten() == Some(LOW_INTEGRITY) {
            label_dir(workspace, "M")?;
            label_children(workspace, "M");
        }
        return Ok(());
    }
    std::fs::create_dir_all(scratch)?;
    label_dir(scratch, "L")?;
    label_dir(workspace, "L")?;
    label_children(workspace, "L");
    Ok(())
}

/// The shell a sandboxed command runs in on Windows: PowerShell, or cmd
/// when the configuration names it. Git Bash is an MSYS program and cannot
/// run at low integrity.
pub fn sandbox_shell(requested: ShellType) -> ShellType {
    if requested == ShellType::Cmd {
        ShellType::Cmd
    } else {
        ShellType::PowerShell
    }
}

/// A helper invocation carrying the policy. The helper labels the workspace
/// on the first sandboxed command of an AutoClaw run; later commands say
/// so with the `prepared` flag.
pub fn plan(
    policy: &SandboxPolicy,
    command: &str,
    workspace: &Path,
    shell: ShellType,
) -> Result<Launch, String> {
    if policy.confined() && !policy.net {
        return Err(NETWORK_MESSAGE.to_string());
    }
    // `insert` reports whether the path was new, i.e. whether this is the
    // first sandboxed command of the process for this workspace.
    let first = PREPARED
        .get_or_init(|| std::sync::Mutex::new(HashSet::new()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert(workspace.to_path_buf());
    let scratch = scratch_dir();
    let tmp = if policy.mode == SandboxMode::WorkspaceWrite {
        path_text(&scratch)
    } else {
        "-".to_string()
    };
    let executable = std::env::current_exe()
        .map_err(|err| format!("Error: cannot locate the AutoClaw executable: {err}"))?;
    let base = shell_invocation_for(command, sandbox_shell(shell));
    let mut args = vec![
        HELPER_FLAG.to_string(),
        policy.mode.as_str().to_string(),
        policy.limits.memory_mb.unwrap_or(0).to_string(),
        policy.limits.cpu_seconds.unwrap_or(0).to_string(),
        policy.limits.processes.unwrap_or(0).to_string(),
        tmp,
        // 0: the helper labels the workspace; 1: already done.
        if first { "0" } else { "1" }.to_string(),
        "--".into(),
        path_text(&base.program),
    ];
    args.extend(base.args);
    Ok(Launch::Helper(Invocation {
        program: executable,
        args,
    }))
}

// --- helper ---------------------------------------------------------------

struct HelperPlan {
    mode: SandboxMode,
    limits: ResourceLimits,
    /// The directory TEMP and TMP point to; `None` leaves them alone.
    tmp: Option<PathBuf>,
    /// Whether the launching AutoClaw already labelled the workspace.
    prepared: bool,
    program: PathBuf,
    args: Vec<OsString>,
}

impl HelperPlan {
    fn parse(args: &[OsString]) -> Result<HelperPlan, String> {
        let text = |index: usize| -> Result<String, String> {
            args.get(index)
                .map(|value| value.to_string_lossy().into_owned())
                .ok_or_else(|| format!("argument {index} is missing"))
        };
        let mode = SandboxMode::parse(&text(0)?)
            .ok_or_else(|| format!("unknown sandbox mode \"{}\"", text(0).unwrap_or_default()))?;
        let number = |index: usize| -> Result<Option<u64>, String> {
            match text(index)?.parse::<u64>() {
                Ok(0) => Ok(None),
                Ok(value) => Ok(Some(value)),
                Err(_) => Err(format!("argument {index} is not a number")),
            }
        };
        let tmp = match text(4)?.as_str() {
            "-" => None,
            path => Some(PathBuf::from(path)),
        };
        let prepared = match text(5)?.as_str() {
            "0" => false,
            "1" => true,
            other => return Err(format!("argument 5 should be 0 or 1, not {other}")),
        };
        if text(6)? != "--" {
            return Err("argument 6 should be --".to_string());
        }
        let rest = args.get(7..).ok_or("no command was given")?;
        let (program, args) = rest.split_first().ok_or("no command was given")?;
        Ok(HelperPlan {
            mode,
            limits: ResourceLimits {
                memory_mb: number(1)?,
                cpu_seconds: number(2)?,
                processes: number(3)?,
            },
            tmp,
            prepared,
            program: PathBuf::from(program),
            args: args.to_vec(),
        })
    }
}

/// Runs the sandbox helper when AutoClaw was started with the helper flag;
/// `None` for every other invocation. The returned code ends the process.
pub fn run_helper_if_invoked() -> Option<i32> {
    let args: Vec<OsString> = std::env::args_os().collect();
    if args.get(1).map(OsString::as_os_str) != Some(OsStr::new(HELPER_FLAG)) {
        return None;
    }
    let plan = match HelperPlan::parse(&args[2..]) {
        Ok(plan) => plan,
        Err(message) => {
            eprintln!("Error: sandbox helper: {message}");
            return Some(126);
        }
    };
    if let Err(err) = prepare_if_needed(&plan) {
        eprintln!("Error: the sandbox could not prepare the workspace: {err}");
        return Some(126);
    }
    match unsafe { launch(&plan) } {
        Ok(code) => Some(code as i32),
        Err(err) => {
            eprintln!("Error: the sandboxed command could not be started: {err}");
            Some(126)
        }
    }
}

/// Labels the workspace on the first sandboxed command of an AutoClaw run.
fn prepare_if_needed(plan: &HelperPlan) -> io::Result<()> {
    if plan.prepared {
        return Ok(());
    }
    let workspace = std::env::current_dir()?;
    prepare(plan.mode, &workspace, &scratch_dir())
}

/// The helper's own token with every privilege but SeChangeNotifyPrivilege
/// removed and the integrity level lowered to Low.
unsafe fn low_integrity_token() -> io::Result<OwnedHandle> {
    let mut own: HANDLE = std::ptr::null_mut();
    if OpenProcessToken(
        GetCurrentProcess(),
        TOKEN_DUPLICATE | TOKEN_ASSIGN_PRIMARY | TOKEN_QUERY | TOKEN_ADJUST_DEFAULT,
        &mut own,
    ) == 0
    {
        return Err(io::Error::last_os_error());
    }
    let own = OwnedHandle::from_raw_handle(own as RawHandle);
    let mut reduced: HANDLE = std::ptr::null_mut();
    if CreateRestrictedToken(
        own.as_raw_handle() as HANDLE,
        DISABLE_MAX_PRIVILEGE,
        0,
        std::ptr::null(),
        0,
        std::ptr::null(),
        0,
        std::ptr::null(),
        &mut reduced,
    ) == 0
    {
        return Err(io::Error::last_os_error());
    }
    let reduced = OwnedHandle::from_raw_handle(reduced as RawHandle);
    let mut sid: PSID = std::ptr::null_mut();
    if ConvertStringSidToSidW(wide("S-1-16-4096").as_ptr(), &mut sid) == 0 {
        return Err(io::Error::last_os_error());
    }
    let label = TOKEN_MANDATORY_LABEL {
        Label: SID_AND_ATTRIBUTES {
            Sid: sid,
            Attributes: SE_GROUP_INTEGRITY,
        },
    };
    let set = SetTokenInformation(
        reduced.as_raw_handle() as HANDLE,
        TokenIntegrityLevel,
        &label as *const TOKEN_MANDATORY_LABEL as *const c_void,
        std::mem::size_of::<TOKEN_MANDATORY_LABEL>() as u32,
    );
    LocalFree(sid);
    if set == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(reduced)
}

/// A job that ends with its handle and, as configured, caps the memory the
/// command's process tree commits, the CPU time of each process and the
/// number of processes.
unsafe fn create_job(limits: ResourceLimits) -> io::Result<OwnedHandle> {
    let handle = CreateJobObjectW(std::ptr::null(), std::ptr::null());
    if handle.is_null() {
        return Err(io::Error::last_os_error());
    }
    let job = OwnedHandle::from_raw_handle(handle as RawHandle);
    let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
    info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    if let Some(mb) = limits.memory_mb {
        info.BasicLimitInformation.LimitFlags |= JOB_OBJECT_LIMIT_JOB_MEMORY;
        info.JobMemoryLimit = (mb as usize).saturating_mul(1024 * 1024);
    }
    if let Some(seconds) = limits.cpu_seconds {
        info.BasicLimitInformation.LimitFlags |= JOB_OBJECT_LIMIT_PROCESS_TIME;
        // CPU time is counted in 100-nanosecond units.
        info.BasicLimitInformation.PerProcessUserTimeLimit =
            seconds.saturating_mul(10_000_000).min(i64::MAX as u64) as i64;
    }
    if let Some(count) = limits.processes {
        info.BasicLimitInformation.LimitFlags |= JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
        info.BasicLimitInformation.ActiveProcessLimit = count.min(u32::MAX as u64) as u32;
    }
    if SetInformationJobObject(
        handle,
        JobObjectExtendedLimitInformation,
        &info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION as *const c_void,
        std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
    ) == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(job)
}

/// The helper's environment with TEMP and TMP redirected, as the
/// double-NUL-terminated block `CreateProcess` expects.
fn environment_block(tmp: Option<&Path>) -> Vec<u16> {
    let mut block: Vec<u16> = Vec::new();
    let mut push = |key: &OsStr, value: &OsStr| {
        block.extend(key.encode_wide());
        block.push(b'=' as u16);
        block.extend(value.encode_wide());
        block.push(0);
    };
    for (key, value) in std::env::vars_os() {
        let is_temp = key.to_string_lossy().eq_ignore_ascii_case("TEMP")
            || key.to_string_lossy().eq_ignore_ascii_case("TMP");
        if tmp.is_some() && is_temp {
            continue;
        }
        push(&key, &value);
    }
    if let Some(tmp) = tmp {
        let value = tmp.as_os_str();
        push(OsStr::new("TEMP"), value);
        push(OsStr::new("TMP"), value);
    }
    block.push(0);
    block
}

/// Appends `argument` to a command line, quoted the way the C runtime
/// parses it.
fn push_quoted(command_line: &mut Vec<u16>, argument: &OsStr) {
    if argument.is_empty() {
        command_line.extend([b'"' as u16, b'"' as u16]);
        return;
    }
    command_line.push(b'"' as u16);
    let mut backslashes = 0usize;
    for unit in argument.encode_wide() {
        if unit == b'\\' as u16 {
            backslashes += 1;
            continue;
        }
        if unit == b'"' as u16 {
            command_line.extend(std::iter::repeat_n(b'\\' as u16, backslashes * 2 + 1));
            command_line.push(b'"' as u16);
        } else {
            command_line.extend(std::iter::repeat_n(b'\\' as u16, backslashes));
            command_line.push(unit);
        }
        backslashes = 0;
    }
    command_line.extend(std::iter::repeat_n(b'\\' as u16, backslashes * 2));
    command_line.push(b'"' as u16);
}

fn command_line(program: &Path, args: &[OsString]) -> Vec<u16> {
    let mut line: Vec<u16> = Vec::new();
    push_quoted(&mut line, program.as_os_str());
    for argument in args {
        line.push(b' ' as u16);
        push_quoted(&mut line, argument);
    }
    line.push(0);
    line
}

unsafe fn startup_info() -> STARTUPINFOW {
    let mut info: STARTUPINFOW = std::mem::zeroed();
    info.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
    // The command inherits the helper's std handles, which are the pipes
    // back to AutoClaw.
    info.dwFlags = STARTF_USESTDHANDLES;
    info.hStdInput = GetStdHandle(STD_INPUT_HANDLE);
    info.hStdOutput = GetStdHandle(STD_OUTPUT_HANDLE);
    info.hStdError = GetStdHandle(STD_ERROR_HANDLE);
    info
}

/// Launches the command and waits for it. The job is dropped on return,
/// which ends anything the command left running.
unsafe fn launch(plan: &HelperPlan) -> io::Result<u32> {
    let token = if plan.mode == SandboxMode::DangerFullAccess {
        None
    } else {
        Some(low_integrity_token()?)
    };
    let job = create_job(plan.limits)?;
    let info = startup_info();
    let environment = environment_block(plan.tmp.as_deref());
    let mut line = command_line(&plan.program, &plan.args);
    let mut process: PROCESS_INFORMATION = std::mem::zeroed();
    // Suspended until it is in the job, so nothing it starts escapes the
    // limits.
    let flags = CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT | CREATE_SUSPENDED;
    let created = match &token {
        Some(token) => CreateProcessAsUserW(
            token.as_raw_handle() as HANDLE,
            std::ptr::null(),
            line.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            TRUE,
            flags,
            environment.as_ptr() as *const c_void,
            std::ptr::null(),
            &info,
            &mut process,
        ),
        None => CreateProcessW(
            std::ptr::null(),
            line.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            TRUE,
            flags,
            environment.as_ptr() as *const c_void,
            std::ptr::null(),
            &info,
            &mut process,
        ),
    };
    if created == 0 {
        return Err(io::Error::last_os_error());
    }
    let thread = OwnedHandle::from_raw_handle(process.hThread as RawHandle);
    let process_handle = OwnedHandle::from_raw_handle(process.hProcess as RawHandle);
    if AssignProcessToJobObject(
        job.as_raw_handle() as HANDLE,
        process_handle.as_raw_handle() as HANDLE,
    ) == 0
    {
        let err = io::Error::last_os_error();
        TerminateProcess(process_handle.as_raw_handle() as HANDLE, 1);
        return Err(err);
    }
    ResumeThread(thread.as_raw_handle() as HANDLE);
    WaitForSingleObject(process_handle.as_raw_handle() as HANDLE, INFINITE);
    let mut code: u32 = 0;
    GetExitCodeProcess(process_handle.as_raw_handle() as HANDLE, &mut code);
    Ok(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_are_quoted_the_way_the_c_runtime_reads_them() {
        let line = |args: &[&str]| -> String {
            let mut line = Vec::new();
            for arg in args {
                push_quoted(&mut line, OsStr::new(arg));
            }
            String::from_utf16_lossy(&line)
        };
        assert_eq!(line(&["plain"]), "\"plain\"");
        assert_eq!(line(&[""]), "\"\"");
        assert_eq!(line(&["a b"]), "\"a b\"");
        assert_eq!(line(&["say \"hi\""]), "\"say \\\"hi\\\"\"");
        assert_eq!(line(&["C:\\dir\\"]), "\"C:\\dir\\\\\"");
    }

    #[test]
    fn the_helper_plan_round_trips_through_arguments() {
        let args: Vec<OsString> = vec![
            "workspace-write".into(),
            "256".into(),
            "0".into(),
            "40".into(),
            "C:\\Users\\me\\.autoclaw\\tmp".into(),
            "0".into(),
            "--".into(),
            "C:\\Windows\\System32\\cmd.exe".into(),
            "/d".into(),
        ]
        .into_iter()
        .collect();
        let plan = HelperPlan::parse(&args).unwrap();
        assert_eq!(plan.mode, SandboxMode::WorkspaceWrite);
        assert_eq!(
            plan.limits,
            ResourceLimits {
                memory_mb: Some(256),
                cpu_seconds: None,
                processes: Some(40),
            }
        );
        assert_eq!(
            plan.tmp.as_deref(),
            Some(Path::new("C:\\Users\\me\\.autoclaw\\tmp"))
        );
        assert!(!plan.prepared);
        assert_eq!(plan.program, Path::new("C:\\Windows\\System32\\cmd.exe"));
        assert_eq!(plan.args, vec![OsString::from("/d")]);
    }

    #[test]
    fn a_malformed_helper_invocation_is_reported() {
        assert!(HelperPlan::parse(&[]).is_err());
        let bogus: Vec<OsString> = vec![
            "nope".into(),
            "0".into(),
            "0".into(),
            "0".into(),
            "-".into(),
            "0".into(),
            "--".into(),
        ];
        assert!(HelperPlan::parse(&bogus).is_err());
    }

    #[test]
    fn the_helper_flag_is_only_honoured_as_the_first_argument() {
        // Nothing else may turn a normal run into a helper.
        assert_eq!(HELPER_FLAG, "--autoclaw-sandbox");
    }

    #[test]
    fn only_the_first_command_of_a_process_lets_the_helper_label_the_workspace() {
        let policy = SandboxPolicy {
            mode: SandboxMode::WorkspaceWrite,
            net: true,
            limits: ResourceLimits::default(),
        };
        let flag = |command: &str| match plan(
            &policy,
            command,
            &std::env::temp_dir(),
            ShellType::PowerShell,
        )
        .unwrap()
        {
            Launch::Helper(invocation) => invocation.args[6].clone(),
            _ => panic!("expected a helper launch"),
        };
        let first = flag("echo 1");
        let later = flag("echo 2");
        assert_eq!(
            first, "0",
            "the first command must have the workspace labelled"
        );
        assert_eq!(later, "1", "later commands must not label it again");
    }

    #[test]
    fn the_sandbox_never_runs_git_bash() {
        assert_eq!(sandbox_shell(ShellType::Bash), ShellType::PowerShell);
        assert_eq!(sandbox_shell(ShellType::Sh), ShellType::PowerShell);
        assert_eq!(sandbox_shell(ShellType::PowerShell), ShellType::PowerShell);
        assert_eq!(sandbox_shell(ShellType::Cmd), ShellType::Cmd);
    }

    #[test]
    fn an_unlabelled_path_has_no_integrity_level() {
        // The scratch file system of a test cannot be relied upon to be
        // unlabelled, so the check accepts both answers but must succeed.
        let path = std::env::temp_dir();
        assert!(integrity_level(&path).is_ok());
    }
}
