//! Shell resolution and execution.
//!
//! `child_process::exec` style spawning through cmd.exe burns agent turns
//! (different dialect, GBK output). A concrete shell is resolved once and
//! driven with explicit arguments instead, decoding output intelligently.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
#[cfg(windows)]
use std::process::Command;
use std::process::Stdio;
use std::sync::OnceLock;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt};

use crate::config::AppConfig;
use crate::sandbox::Launch;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellType {
    Bash,
    PowerShell,
    Cmd,
    Sh,
}

impl ShellType {
    pub fn as_str(self) -> &'static str {
        match self {
            ShellType::Bash => "bash",
            ShellType::PowerShell => "powershell",
            ShellType::Cmd => "cmd",
            ShellType::Sh => "sh",
        }
    }
}

#[cfg(windows)]
const GIT_BASH_CANDIDATES: &[&str] = &[
    "C:\\Program Files\\Git\\bin\\bash.exe",
    "C:\\Program Files\\Git\\usr\\bin\\bash.exe",
    "C:\\Program Files (x86)\\Git\\bin\\bash.exe",
];

fn find_bash_path() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        for candidate in GIT_BASH_CANDIDATES {
            if Path::new(candidate).exists() {
                return Some(PathBuf::from(candidate));
            }
        }
        // `where` may report WSL's System32\bash.exe, which has a different
        // filesystem view — exclude it.
        let output = Command::new("where").arg("bash.exe").output().ok()?;
        if !output.status.success() {
            return None;
        }
        let hit = output
            .stdout
            .split(|&b| b == b'\n')
            .map(|line| String::from_utf8_lossy(line).trim().to_string())
            .find(|line| !line.is_empty() && !line.to_ascii_lowercase().contains("system32"))?;
        if hit.is_empty() {
            return None;
        }
        Some(PathBuf::from(hit))
    }
    #[cfg(not(windows))]
    {
        if Path::new("/bin/bash").exists() {
            Some(PathBuf::from("/bin/bash"))
        } else {
            None
        }
    }
}

pub fn get_bash_path() -> Option<&'static Path> {
    static CACHED: OnceLock<Option<PathBuf>> = OnceLock::new();
    CACHED.get_or_init(find_bash_path).as_deref()
}

/// A login shell would source the profile to put Git's `/usr/bin` on PATH,
/// which costs about 450 ms per command. Prepending the directories to the
/// child PATH achieves the same tool resolution at spawn speed.
fn path_prefix() -> Option<OsString> {
    #[cfg(windows)]
    {
        static CACHED: OnceLock<Option<OsString>> = OnceLock::new();
        CACHED
            .get_or_init(|| {
                let bash = get_bash_path()?;
                let usr_bin = bash.parent()?;
                let git_root = usr_bin.parent()?.parent()?;
                let extra: Vec<PathBuf> = [
                    usr_bin.to_path_buf(),
                    git_root.join("mingw64").join("bin"),
                    git_root.join("cmd"),
                ]
                .into_iter()
                .filter(|p| p.exists())
                .collect();
                let mut prefix = OsString::new();
                for dir in &extra {
                    prefix.push(dir);
                    prefix.push(";");
                }
                Some(prefix)
            })
            .clone()
    }
    #[cfg(not(windows))]
    {
        None
    }
}

pub fn apply_spawn_env(command: &mut tokio::process::Command) {
    if let Some(prefix) = path_prefix() {
        let mut path = prefix;
        if let Some(existing) = std::env::var_os("PATH") {
            path.push(existing);
        }
        command.env("PATH", path);
    }
}

pub fn resolve_shell_type(config: &AppConfig) -> ShellType {
    let requested = config
        .string("shell")
        .or_else(|| std::env::var("AUTOCLOW_SHELL").ok())
        .unwrap_or_else(|| "auto".to_string())
        .to_lowercase();
    let explicit = match requested.as_str() {
        "bash" => Some(ShellType::Bash),
        "powershell" => Some(ShellType::PowerShell),
        "cmd" => Some(ShellType::Cmd),
        "sh" => Some(ShellType::Sh),
        _ => None,
    };
    if let Some(shell) = explicit {
        if shell != ShellType::Bash || get_bash_path().is_some() {
            return shell;
        }
    }
    static AUTO: OnceLock<ShellType> = OnceLock::new();
    *AUTO.get_or_init(|| {
        if cfg!(windows) {
            if get_bash_path().is_some() {
                ShellType::Bash
            } else {
                ShellType::PowerShell
            }
        } else {
            ShellType::Sh
        }
    })
}

/// Windows tools emit GBK on Chinese-locale systems while Unix tools emit
/// UTF-8: strict UTF-8 decoding with a GBK fallback covers both.
pub fn smart_decode(bytes: &[u8]) -> String {
    if let Ok(text) = std::str::from_utf8(bytes) {
        return text.to_string();
    }
    let (text, _, _) = encoding_rs::GBK.decode(bytes);
    text.into_owned()
}

/// How one command is launched: the program and its arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invocation {
    pub program: PathBuf,
    pub args: Vec<String>,
}

pub fn shell_invocation(command: &str) -> Invocation {
    shell_invocation_for(command, resolve_shell_type(&AppConfig::default()))
}

/// The shell commands actually run in. On Windows the sandbox cannot host
/// Git Bash, so a sandboxed run uses PowerShell there instead; the system
/// prompt must describe that shell.
pub fn effective_shell_type(config: &AppConfig) -> ShellType {
    let resolved = resolve_shell_type(config);
    if cfg!(windows)
        && resolved == ShellType::Bash
        && crate::sandbox::resolve_sandbox_mode(config)
            != crate::sandbox::SandboxMode::DangerFullAccess
    {
        return ShellType::PowerShell;
    }
    resolved
}

/// How one command is launched in a given shell.
pub fn shell_invocation_for(command: &str, shell: ShellType) -> Invocation {
    match shell {
        ShellType::Bash => Invocation {
            // --noprofile/--norc: profile loading costs ~450ms per command;
            // PATH is handled by apply_spawn_env() instead.
            program: get_bash_path().unwrap().to_path_buf(),
            args: vec![
                "--noprofile".to_string(),
                "--norc".to_string(),
                "-c".to_string(),
                command.to_string(),
            ],
        },
        ShellType::PowerShell => Invocation {
            program: PathBuf::from("powershell.exe"),
            args: vec![
                "-NoProfile".to_string(),
                "-Command".to_string(),
                command.to_string(),
            ],
        },
        ShellType::Cmd => Invocation {
            program: std::env::var_os("ComSpec")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("cmd.exe")),
            args: vec![
                "/d".to_string(),
                "/s".to_string(),
                "/c".to_string(),
                command.to_string(),
            ],
        },
        ShellType::Sh => Invocation {
            program: PathBuf::from("/bin/sh"),
            args: vec!["-c".to_string(), command.to_string()],
        },
    }
}

pub fn kill_process_tree(pid: u32) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        let _ = Command::new("taskkill")
            .args(["/pid", &pid.to_string(), "/T", "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .status();
    }
    #[cfg(not(windows))]
    {
        // The negative pid targets the process group the child was given.
        let pgid = -(pid as i32);
        if unsafe { libc::kill(pgid, libc::SIGKILL) } != 0 {
            unsafe {
                libc::kill(pid as i32, libc::SIGKILL);
            }
        }
    }
}

#[cfg(windows)]
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Debug, Clone)]
pub struct ShellExecOptions {
    pub timeout_ms: u64,
    pub max_buffer: usize,
    /// The sandbox plan for this command; `None` runs it unrestricted.
    pub launch: Option<Launch>,
    /// Working directory of the command; `None` inherits AutoClaw's.
    pub cwd: Option<PathBuf>,
}

impl Default for ShellExecOptions {
    fn default() -> Self {
        ShellExecOptions {
            timeout_ms: 120_000,
            max_buffer: 10 * 1024 * 1024,
            launch: None,
            cwd: None,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ShellExecResult {
    pub stdout: String,
    pub stderr: String,
    pub timed_out: bool,
    pub truncated: bool,
}

/// State shared by the two pipe readers.
#[derive(Default)]
struct Capture {
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    total: usize,
    truncated: bool,
}

/// A shell command prepared for spawning: the program and arguments (the
/// shell, or the sandbox's wrapper around it), its environment, the sandbox
/// hook and its own process group are set. The caller decides where the
/// output goes and whether to wait for it.
pub fn prepare_shell_command(
    command: &str,
    launch: Option<Launch>,
    cwd: Option<&Path>,
) -> (tokio::process::Command, ShellType) {
    let shell_type = resolve_shell_type(&AppConfig::default());
    // The launch plan decides what runs and what is applied before it starts.
    let (invocation, hook, extra_env, helper) = match launch {
        Some(Launch::Hooked {
            invocation,
            hook,
            env,
        }) => (invocation, Some(hook), env, false),
        Some(Launch::Helper(invocation)) => (invocation, None, Vec::new(), true),
        Some(Launch::Plain) | None => (shell_invocation(command), None, Vec::new(), false),
    };

    let mut cmd = tokio::process::Command::new(&invocation.program);
    cmd.args(&invocation.args);
    cmd.envs(extra_env);
    if !helper {
        // Git's Unix tools are MSYS programs and cannot run inside the
        // Windows sandbox; leaving them off the PATH gives the model a
        // clear "command not found" instead of a failed program.
        apply_spawn_env(&mut cmd);
    }
    if let Some(cwd) = cwd {
        cmd.current_dir(cwd);
    }
    #[cfg(unix)]
    if let Some(hook) = hook {
        // Safety: the hook only makes syscalls, so it is safe to run in
        // the forked child of this multi-threaded process.
        unsafe {
            use std::os::unix::process::CommandExt as _;
            cmd.as_std_mut().pre_exec(move || hook());
        }
    }
    #[cfg(not(unix))]
    let _ = hook;
    #[cfg(windows)]
    {
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(unix)]
    {
        // Own process group, so the whole tree can be signalled at once.
        cmd.process_group(0);
    }
    (cmd, shell_type)
}

/// Runs `command` in the resolved shell, capturing both output streams up to
/// `max_buffer` bytes in total and killing the whole process tree on timeout
/// or buffer overflow.
pub async fn exec_shell_command(command: &str, opts: ShellExecOptions) -> ShellExecResult {
    let (mut cmd, shell_type) = prepare_shell_command(command, opts.launch, opts.cwd.as_deref());
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(err) => {
            return ShellExecResult {
                stdout: String::new(),
                stderr: format!("\n[shell] failed to start {}: {}", shell_type.as_str(), err),
                timed_out: false,
                truncated: false,
            };
        }
    };
    // A spawned child always has a pid; the kills below must never run with
    // pid 0 (signal 0 to a process group would target our own).
    let pid = child.id().expect("spawned child has a pid");
    let capture = std::sync::Arc::new(tokio::sync::Mutex::new(Capture::default()));

    let stdout = child.stdout.take().expect("stdout is piped");
    let stderr = child.stderr.take().expect("stderr is piped");
    let max_buffer = opts.max_buffer;

    let readers = async {
        let out = read_stream(
            stdout,
            false,
            std::sync::Arc::clone(&capture),
            max_buffer,
            pid,
        );
        let err = read_stream(
            stderr,
            true,
            std::sync::Arc::clone(&capture),
            max_buffer,
            pid,
        );
        tokio::join!(out, err);
    };
    tokio::pin!(readers);

    let mut timed_out = false;
    tokio::select! {
        // Both pipes reached EOF: the output is complete.
        () = &mut readers => {}
        // The direct child exited. Killed shells leave grandchildren holding
        // the pipes, so on natural exit only wait a short grace period for
        // the flush instead of waiting for EOF forever.
        status = child.wait() => {
            let _ = status;
            let _ = tokio::time::timeout(Duration::from_secs(1), &mut readers).await;
        }
        () = tokio::time::sleep(Duration::from_millis(opts.timeout_ms.max(1))) => {
            timed_out = true;
            kill_process_tree(pid);
        }
    }
    if timed_out {
        // Dropping the readers closes our ends of the pipes.
        let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
    }

    let capture = capture.lock().await;
    ShellExecResult {
        stdout: smart_decode(&capture.stdout),
        stderr: smart_decode(&capture.stderr),
        timed_out,
        truncated: capture.truncated,
    }
}

async fn read_stream<R: AsyncRead + Unpin>(
    mut stream: R,
    is_stderr: bool,
    capture: std::sync::Arc<tokio::sync::Mutex<Capture>>,
    max_buffer: usize,
    pid: u32,
) {
    let mut chunk = [0u8; 8192];
    loop {
        let n = match stream.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        let chunk = &chunk[..n];
        let kill_tree = {
            let mut state = capture.lock().await;
            if state.total >= max_buffer {
                true
            } else {
                state.total += chunk.len();
                let room = max_buffer - (state.total - chunk.len());
                if state.total > max_buffer {
                    let keep = &chunk[..room];
                    push(&mut state, is_stderr, keep);
                    state.truncated = true;
                    true
                } else {
                    push(&mut state, is_stderr, chunk);
                    false
                }
            }
        };
        if kill_tree {
            kill_process_tree(pid);
            break;
        }
    }
}

fn push(state: &mut Capture, is_stderr: bool, bytes: &[u8]) {
    if is_stderr {
        state.stderr.extend_from_slice(bytes);
    } else {
        state.stdout.extend_from_slice(bytes);
    }
}

pub fn build_shell_info(shell_type: ShellType) -> &'static str {
    match shell_type {
        ShellType::Bash => "Bash (POSIX). Standard Unix tools, pipes and $() substitution work.",
        ShellType::PowerShell => "Windows PowerShell. Use PowerShell syntax: $() works, but && does not on Windows PowerShell 5 — use ; or separate calls. Prefer cmdlets like Get-ChildItem.",
        ShellType::Cmd => "cmd.exe (Windows). Chain commands with && only, there is no $() command substitution, mkdir has no -p flag, and native tool output may be GBK-garbled. For system queries prefer: powershell -Command \"...\"",
        ShellType::Sh => "POSIX shell (sh). Standard Unix tools apply.",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_utf8_content() {
        assert_eq!(smart_decode("hello 中文".as_bytes()), "hello 中文");
    }

    #[test]
    fn falls_back_to_gbk_when_bytes_are_not_valid_utf8() {
        assert_eq!(smart_decode(&[0xd6, 0xd0, 0xce, 0xc4]), "中文");
    }

    #[test]
    fn handles_empty_output() {
        assert_eq!(smart_decode(&[]), "");
    }

    #[test]
    fn honors_an_explicit_config_override() {
        let mut config = AppConfig::default();
        config.set("shell", "cmd");
        assert_eq!(resolve_shell_type(&config), ShellType::Cmd);
        config.set("shell", "powershell");
        assert_eq!(resolve_shell_type(&config), ShellType::PowerShell);
    }

    #[test]
    fn auto_resolves_to_a_supported_shell() {
        let resolved = resolve_shell_type(&AppConfig::default());
        assert!(matches!(
            resolved,
            ShellType::Bash | ShellType::PowerShell | ShellType::Cmd | ShellType::Sh
        ));
    }

    #[test]
    fn describes_each_shell_dialect() {
        assert!(build_shell_info(ShellType::Cmd).contains("cmd.exe"));
        assert!(build_shell_info(ShellType::PowerShell).contains("PowerShell"));
        assert!(build_shell_info(ShellType::Bash).contains("Bash"));
        assert!(build_shell_info(ShellType::Sh).contains("POSIX"));
    }

    #[tokio::test]
    async fn runs_a_command_and_returns_decoded_stdout() {
        let result = exec_shell_command(
            "node -e \"console.log('hello shell')\"",
            ShellExecOptions {
                timeout_ms: 30_000,
                ..ShellExecOptions::default()
            },
        )
        .await;
        assert!(!result.timed_out, "stderr: {}", result.stderr);
        assert!(
            result.stdout.contains("hello shell"),
            "stdout: {}",
            result.stdout
        );
    }

    #[tokio::test]
    async fn kills_commands_that_exceed_the_timeout() {
        let result = exec_shell_command(
            "node -e \"setTimeout(()=>{},10000)\"",
            ShellExecOptions {
                timeout_ms: 300,
                ..ShellExecOptions::default()
            },
        )
        .await;
        assert!(result.timed_out);
    }

    #[tokio::test]
    async fn captures_stderr() {
        let result = exec_shell_command(
            "node -e \"console.error('to stderr')\"",
            ShellExecOptions {
                timeout_ms: 30_000,
                ..ShellExecOptions::default()
            },
        )
        .await;
        assert!(
            result.stderr.contains("to stderr"),
            "stderr: {}",
            result.stderr
        );
    }

    #[tokio::test]
    async fn truncates_output_at_the_buffer_limit() {
        let result = exec_shell_command(
            "node -e \"process.stdout.write('x'.repeat(200000))\"",
            ShellExecOptions {
                timeout_ms: 30_000,
                max_buffer: 4096,
                ..ShellExecOptions::default()
            },
        )
        .await;
        assert!(result.truncated);
        assert!(result.stdout.len() <= 4096);
    }
}
