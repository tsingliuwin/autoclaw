//! Linux sandbox: Landlock for the filesystem, a seccomp filter for the
//! network and dangerous syscalls, resource limits for runaway commands.
//!
//! Everything that needs memory is prepared in the parent — the Landlock
//! ruleset, the seccomp program, the process count. The hook that runs in
//! the child between `fork` and `exec` then only makes syscalls.

use std::io;
use std::os::fd::{AsRawFd, OwnedFd, RawFd};
use std::path::Path;
use std::sync::Arc;

use landlock::{
    Access, AccessFs, CompatLevel, Compatible, PathBeneath, PathFd, Ruleset, RulesetAttr,
    RulesetCreatedAttr, ABI,
};

use super::{rlimits, scratch_dir, Launch, PreExec, ResourceLimits, SandboxMode, SandboxPolicy};
use crate::shell::shell_invocation;

/// The ruleset's file descriptor, prepared in the parent and handed to the
/// child, which applies it to itself between `fork` and `exec`.
struct PreparedRuleset(OwnedFd);

/// Whether the running kernel offers Landlock (5.13 or newer).
pub fn supported() -> bool {
    match ruleset(
        &SandboxPolicy {
            mode: SandboxMode::ReadOnly,
            net: true,
            limits: ResourceLimits::default(),
        },
        Path::new("/"),
        Path::new("/"),
    ) {
        Ok(_) => true,
        Err(PrepareError::Unsupported) => false,
        Err(PrepareError::Other(_)) => false,
    }
}

/// Read everywhere, write only where the mode allows. Rights the kernel
/// does not know (truncating files arrived with Landlock ABI 3) are
/// dropped rather than refused, so one ruleset serves every kernel.
fn ruleset(
    policy: &SandboxPolicy,
    workspace: &Path,
    scratch: &Path,
) -> Result<PreparedRuleset, PrepareError> {
    const NEWEST: ABI = ABI::V3;
    let read = AccessFs::from_read(ABI::V1);
    let write = AccessFs::from_write(NEWEST);
    let ruleset = Ruleset::default()
        .set_compatibility(CompatLevel::BestEffort)
        .handle_access(AccessFs::from_all(NEWEST))
        .map_err(|err| {
            PrepareError::Other(format!("could not describe the Landlock ruleset: {err}"))
        })?
        .create()
        .map_err(|err| PrepareError::Other(format!("could not create a Landlock ruleset: {err}")))?
        .add_rule(PathBeneath::new(
            PathFd::new("/")
                .map_err(|err| PrepareError::Other(format!("could not open /: {err}")))?,
            read,
        ))
        .map_err(|err| PrepareError::Other(format!("could not grant read access to /: {err}")))?
        // Commands redirect to /dev/null all the time. A rule on /dev
        // grants opening the devices beneath it; the usual file
        // permissions still decide which devices are reachable.
        .add_rule(PathBeneath::new(
            PathFd::new("/dev")
                .map_err(|err| PrepareError::Other(format!("could not open /dev: {err}")))?,
            AccessFs::WriteFile,
        ))
        .map_err(|err| {
            PrepareError::Other(format!("could not grant write access to /dev: {err}"))
        })?;
    let ruleset = if policy.mode == SandboxMode::WorkspaceWrite {
        ruleset
            .add_rule(PathBeneath::new(
                PathFd::new(workspace).map_err(|err| {
                    PrepareError::Other(format!("could not open the workspace: {err}"))
                })?,
                write,
            ))
            .map_err(|err| {
                PrepareError::Other(format!(
                    "could not grant write access to the workspace: {err}"
                ))
            })?
            .add_rule(PathBeneath::new(
                PathFd::new(scratch).map_err(|err| {
                    PrepareError::Other(format!("could not open the scratch directory: {err}"))
                })?,
                write,
            ))
            .map_err(|err| {
                PrepareError::Other(format!(
                    "could not grant write access to the scratch directory: {err}"
                ))
            })?
    } else {
        ruleset
    };
    let fd: Option<OwnedFd> = ruleset.into();
    fd.map(PreparedRuleset).ok_or(PrepareError::Unsupported)
}

// --- seccomp -------------------------------------------------------------

const BPF_LD_W_ABS: u16 = 0x20;
const BPF_JEQ_K: u16 = 0x15;
const BPF_JSET_K: u16 = 0x45;
const BPF_JA: u16 = 0x05;
const BPF_RET_K: u16 = 0x06;
const SECCOMP_RET_ALLOW: u32 = 0x7fff_0000;
const SECCOMP_RET_ERRNO: u32 = 0x0005_0000;
const SECCOMP_ARCH: u32 = 4;
const SECCOMP_NR: u32 = 0;
const SECCOMP_ARG0_LO: u32 = 16;

#[cfg(target_arch = "x86_64")]
const AUDIT_ARCH: u32 = 0xc000_003e;
#[cfg(target_arch = "aarch64")]
const AUDIT_ARCH: u32 = 0xc000_00b7;
#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
const AUDIT_ARCH: u32 = 0;

/// Syscalls a sandboxed command has no business using: namespace changes,
/// tracing other processes, kernel keyrings, mounting, loading modules.
const DENIED_SYSCALLS: &[libc::c_long] = &[
    libc::SYS_unshare,
    libc::SYS_setns,
    libc::SYS_ptrace,
    libc::SYS_process_vm_readv,
    libc::SYS_process_vm_writev,
    libc::SYS_keyctl,
    libc::SYS_add_key,
    libc::SYS_request_key,
    libc::SYS_open_by_handle_at,
    libc::SYS_bpf,
    libc::SYS_perf_event_open,
    libc::SYS_userfaultfd,
    libc::SYS_mount,
    libc::SYS_umount2,
    libc::SYS_pivot_root,
    libc::SYS_swapon,
    libc::SYS_swapoff,
    libc::SYS_reboot,
    libc::SYS_init_module,
    libc::SYS_finit_module,
    libc::SYS_delete_module,
    libc::SYS_kexec_load,
    libc::SYS_acct,
    libc::SYS_syslog,
    libc::SYS_io_uring_setup,
];

/// `clone()` flags that create a new namespace. `clone3()` is refused with
/// ENOSYS instead, which makes libc fall back to `clone()`, where the flags
/// can be inspected.
const CLONE_NAMESPACE_FLAGS: u32 = 0x7c02_0080;

#[derive(Clone, Copy)]
enum To {
    Next,
    Label(&'static str),
}

/// Classic-BPF assembler with labels, so jump offsets cannot drift.
#[derive(Default)]
struct Filter {
    code: Vec<libc::sock_filter>,
    labels: Vec<(&'static str, usize)>,
    fixups: Vec<(usize, u8, To)>,
}

impl Filter {
    fn push(&mut self, code: u16, k: u32) {
        self.code.push(libc::sock_filter {
            code,
            jt: 0,
            jf: 0,
            k,
        });
    }

    fn load(&mut self, offset: u32) {
        self.push(BPF_LD_W_ABS, offset);
    }

    /// Jump to `equal` when the accumulator equals `value`, to `other`
    /// otherwise. Targets may be labels defined further below.
    fn jeq(&mut self, value: u32, equal: To, other: To) {
        let index = self.code.len();
        self.push(BPF_JEQ_K, value);
        self.fixups.push((index, 0, equal));
        self.fixups.push((index, 1, other));
    }

    /// Jump to `set` when any bit of `mask` is set, to `other` otherwise.
    fn jset(&mut self, mask: u32, set: To, other: To) {
        let index = self.code.len();
        self.push(BPF_JSET_K, mask);
        self.fixups.push((index, 0, set));
        self.fixups.push((index, 1, other));
    }

    fn jump(&mut self, to: To) {
        let index = self.code.len();
        self.push(BPF_JA, 0);
        // BPF_JA has no jt/jf: its skip count lives in `k`.
        self.fixups.push((index, 2, to));
    }

    fn ret(&mut self, value: u32) {
        self.push(BPF_RET_K, value);
    }

    fn label(&mut self, name: &'static str) {
        self.labels.push((name, self.code.len()));
    }

    /// Resolves every jump now that all labels are known.
    fn finish(mut self) -> Vec<libc::sock_filter> {
        for (index, field, to) in self.fixups {
            let target = match to {
                To::Next => index + 1,
                To::Label(name) => self
                    .labels
                    .iter()
                    .find(|(label, _)| *label == name)
                    .map(|(_, position)| *position)
                    .expect("filter label must exist"),
            };
            // Jumps are relative to the instruction after the jump.
            let delta = (target - (index + 1)) as u32;
            let instruction = &mut self.code[index];
            match field {
                0 => instruction.jt = delta as u8,
                1 => instruction.jf = delta as u8,
                _ => instruction.k = delta,
            }
        }
        self.code
    }
}

fn errno(value: libc::c_int) -> u32 {
    SECCOMP_RET_ERRNO | value as u32
}

/// Denies a fixed list of syscalls, plus internet sockets when
/// `block_network` is set; everything else is allowed. An unexpected
/// architecture is denied outright.
fn seccomp_filter(block_network: bool) -> Vec<libc::sock_filter> {
    let mut f = Filter::default();
    f.load(SECCOMP_ARCH);
    f.jeq(AUDIT_ARCH, To::Next, To::Label("deny"));
    f.load(SECCOMP_NR);
    f.jeq(libc::SYS_socket as u32, To::Label("socket"), To::Next);
    f.jeq(libc::SYS_clone as u32, To::Label("clone"), To::Next);
    f.jeq(libc::SYS_clone3 as u32, To::Label("enosys"), To::Next);
    for syscall in DENIED_SYSCALLS {
        f.jeq(*syscall as u32, To::Label("deny"), To::Next);
    }
    f.jump(To::Label("allow"));
    f.label("socket");
    if block_network {
        // Internet sockets only; local (AF_UNIX) sockets keep working.
        f.load(SECCOMP_ARG0_LO);
        f.jeq(libc::AF_INET as u32, To::Label("deny"), To::Next);
        f.jeq(libc::AF_INET6 as u32, To::Label("deny"), To::Next);
    }
    f.jump(To::Label("allow"));
    f.label("clone");
    f.load(SECCOMP_ARG0_LO);
    f.jset(CLONE_NAMESPACE_FLAGS, To::Label("deny"), To::Label("allow"));
    f.label("enosys");
    f.ret(errno(libc::ENOSYS));
    f.label("deny");
    f.ret(errno(libc::EPERM));
    f.label("allow");
    f.ret(SECCOMP_RET_ALLOW);
    f.finish()
}

unsafe fn syscall3(
    number: libc::c_long,
    a: libc::c_long,
    b: libc::c_long,
    c: libc::c_long,
) -> io::Result<()> {
    if libc::syscall(number, a, b, c, 0 as libc::c_long, 0 as libc::c_long) != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Runs in the child: syscalls only.
unsafe fn restrict(ruleset: RawFd, filter: &[libc::sock_filter]) -> io::Result<()> {
    // No setuid binary may regain the privileges the filter removes.
    syscall3(
        libc::SYS_prctl,
        libc::PR_SET_NO_NEW_PRIVS as libc::c_long,
        1,
        0,
    )?;
    syscall3(
        libc::SYS_landlock_restrict_self,
        ruleset as libc::c_long,
        0,
        0,
    )?;
    let program = libc::sock_fprog {
        len: filter.len() as u16,
        filter: filter.as_ptr() as *mut libc::sock_filter,
    };
    syscall3(
        libc::SYS_prctl,
        libc::PR_SET_SECCOMP as libc::c_long,
        libc::SECCOMP_MODE_FILTER as libc::c_long,
        &program as *const libc::sock_fprog as libc::c_long,
    )
}

fn hook(
    ruleset: PreparedRuleset,
    block_network: bool,
    limits: ResourceLimits,
    processes: Option<u64>,
) -> PreExec {
    let filter = seccomp_filter(block_network);
    Arc::new(move || {
        // The limits apply to every descendant of the launched command.
        rlimits::apply(limits, processes)?;
        unsafe { restrict(ruleset.0.as_raw_fd(), &filter) }
    })
}

fn limits_only(limits: ResourceLimits, processes: Option<u64>) -> PreExec {
    Arc::new(move || rlimits::apply(limits, processes))
}

/// The bubblewrap fallback, the same wrapper the TypeScript version used.
fn bubblewrap(
    policy: &SandboxPolicy,
    command: &str,
    workspace: &Path,
    scratch: &Path,
) -> Result<Launch, String> {
    let mut args: Vec<String> = vec!["--ro-bind".into(), "/".into(), "/".into()];
    if policy.mode == SandboxMode::WorkspaceWrite {
        args.extend([
            "--bind".into(),
            workspace.to_string_lossy().into_owned(),
            workspace.to_string_lossy().into_owned(),
        ]);
        args.extend([
            "--bind".into(),
            scratch.to_string_lossy().into_owned(),
            scratch.to_string_lossy().into_owned(),
        ]);
    }
    args.extend(["--dev-bind".into(), "/dev".into(), "/dev".into()]);
    args.extend(["--proc".into(), "/proc".into()]);
    if policy.mode == SandboxMode::WorkspaceWrite {
        args.extend(["--tmpfs".into(), "/tmp".into()]);
    }
    if !policy.net {
        args.push("--unshare-net".into());
    }
    args.push("--".into());
    let base = shell_invocation(command);
    args.push(base.program.to_string_lossy().into_owned());
    args.extend(base.args);
    Ok(Launch::Hooked {
        invocation: crate::shell::Invocation {
            program: "bwrap".into(),
            args,
        },
        hook: limits_only(policy.limits, process_limit(policy)?),
        env: vec![("TMPDIR".into(), scratch.to_string_lossy().into_owned())],
    })
}

/// The `RLIMIT_NPROC` value for the configured allowance, or an error the
/// tool returns when the limit cannot be enforced for this user.
fn process_limit(policy: &SandboxPolicy) -> Result<Option<u64>, String> {
    policy
        .limits
        .processes
        .map(|allowance| rlimits::process_limit(allowance).map_err(|err| err.to_string()))
        .transpose()
}

pub fn plan(policy: &SandboxPolicy, command: &str, workspace: &Path) -> Result<Launch, String> {
    if !policy.confined() {
        // Only the resource limits apply.
        return Ok(Launch::Hooked {
            invocation: shell_invocation(command),
            hook: limits_only(policy.limits, process_limit(policy)?),
            env: vec![],
        });
    }
    let scratch = scratch_dir();
    match prepare(policy, command, workspace, &scratch) {
        Ok(launch) => Ok(launch),
        Err(PrepareError::Unsupported) => bubblewrap(policy, command, workspace, &scratch),
        Err(PrepareError::Other(message)) => Err(message),
    }
}

enum PrepareError {
    /// This kernel has no Landlock.
    Unsupported,
    Other(String),
}

fn prepare(
    policy: &SandboxPolicy,
    command: &str,
    workspace: &Path,
    scratch: &Path,
) -> Result<Launch, PrepareError> {
    if !supported() {
        return Err(PrepareError::Unsupported);
    }
    if policy.mode == SandboxMode::WorkspaceWrite {
        std::fs::create_dir_all(scratch)
            .map_err(|err| {
                format!(
                    "Error: could not create the scratch directory {}: {err}",
                    scratch.display()
                )
            })
            .map_err(PrepareError::Other)?;
    }
    let ruleset = ruleset(policy, workspace, scratch)?;
    Ok(Launch::Hooked {
        invocation: shell_invocation(command),
        hook: hook(
            ruleset,
            !policy.net,
            policy.limits,
            process_limit(policy).map_err(PrepareError::Other)?,
        ),
        env: vec![("TMPDIR".into(), scratch.to_string_lossy().into_owned())],
    })
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn the_seccomp_program_is_well_formed() {
        for block_network in [false, true] {
            let filter = seccomp_filter(block_network);
            let last = filter.last().expect("non-empty filter");
            assert_eq!((last.code, last.k), (BPF_RET_K, SECCOMP_RET_ALLOW));
            // Every jump target stays inside the program.
            let far = filter.len() as u32;
            for (here, instruction) in filter.iter().enumerate() {
                let next = here as u32 + 1;
                if instruction.code == BPF_JA {
                    assert!(next + instruction.k <= far);
                } else if matches!(instruction.code, BPF_JEQ_K | BPF_JSET_K) {
                    assert!(next + instruction.jt as u32 <= far);
                    assert!(next + instruction.jf as u32 <= far);
                }
            }
        }
    }
}

/// The sandbox on this machine: real commands under real restrictions.
/// Workloads are this test binary's own tests (see `sandbox::workload`), so
/// nothing here depends on what happens to be installed.
#[cfg(all(test, target_os = "linux"))]
mod confined {
    use super::*;
    use crate::config::{home_dir, AppConfig};
    use crate::shell::{exec_shell_command, ShellExecOptions};
    use std::time::{Duration, Instant};

    fn config(mode: &str) -> AppConfig {
        let mut config = AppConfig::default();
        config.set("sandbox", mode);
        config
    }

    /// Runs one of this test binary's sandbox workloads as the sandboxed
    /// command. They are ignored tests, so the switch selects them.
    fn workload(name: &str) -> String {
        let exe = std::env::current_exe().unwrap();
        format!(
            "'{}' --exact sandbox::workload::{name} --ignored --nocapture",
            exe.display()
        )
    }

    async fn run(
        config: &AppConfig,
        command: &str,
        workspace: &Path,
        timeout_ms: u64,
    ) -> (String, String, bool, Duration) {
        let launch = crate::sandbox::plan(config, command, workspace)
            .unwrap_or_else(|message| panic!("planning the launch: {message}"));
        let started = Instant::now();
        let result = exec_shell_command(
            command,
            ShellExecOptions {
                timeout_ms,
                launch: Some(launch),
                cwd: Some(workspace.to_path_buf()),
                ..ShellExecOptions::default()
            },
        )
        .await;
        (
            result.stdout,
            result.stderr,
            result.timed_out,
            started.elapsed(),
        )
    }

    /// A file outside every workspace: in the user's home directory.
    fn outside_probe() -> std::path::PathBuf {
        home_dir().join(format!(".autoclaw-sandbox-test-{}.txt", std::process::id()))
    }

    #[tokio::test]
    async fn read_only_denies_writes_everywhere_and_allows_reads() {
        let workspace = tempfile::tempdir().unwrap();
        std::fs::write(workspace.path().join("readme.txt"), "read me").unwrap();
        let probe = outside_probe();
        let command = format!(
            "cat readme.txt; echo x > inside.txt; echo x > {}; echo x > \"$TMPDIR/inside.txt\"; mkdir newdir; rm readme.txt; echo hi > /dev/null && echo null-ok",
            probe.display()
        );
        let (stdout, stderr, _, _) =
            run(&config("read-only"), &command, workspace.path(), 30_000).await;
        assert!(stdout.contains("read me"), "{stdout}");
        assert!(stdout.contains("null-ok"), "{stdout}");
        // The three redirects: dash reports each as denied.
        assert!(stderr.matches("denied").count() >= 2, "{stderr}");
        assert!(!workspace.path().join("inside.txt").exists());
        assert!(!probe.exists());
        assert!(!workspace.path().join("newdir").exists());
        assert!(workspace.path().join("readme.txt").exists());
    }

    #[tokio::test]
    async fn workspace_write_allows_the_workspace_and_the_scratch_directory_only() {
        let workspace = tempfile::tempdir().unwrap();
        std::fs::write(workspace.path().join("existing.txt"), "old").unwrap();
        let probe = outside_probe();
        let tmp_probe = format!("/tmp/autoclaw-sandbox-test-{}.txt", std::process::id());
        let command = format!(
            "echo x > inside.txt && cat inside.txt; echo changed > existing.txt && cat existing.txt; mkdir -p a/b && echo y > a/b/c && cat a/b/c; echo t > \"$TMPDIR/scratch.txt\" && echo scratch-ok; echo x > {}; echo x > {tmp_probe}",
            probe.display()
        );
        let (stdout, stderr, _, _) = run(
            &config("workspace-write"),
            &command,
            workspace.path(),
            30_000,
        )
        .await;
        assert!(stdout.contains('x'), "{stdout}");
        assert!(stdout.contains("changed"), "{stdout}");
        assert!(stdout.contains('y'), "{stdout}");
        assert!(stdout.contains("scratch-ok"), "{stdout}");
        assert_eq!(
            std::fs::read_to_string(workspace.path().join("a/b/c"))
                .unwrap()
                .trim(),
            "y"
        );
        assert!(!probe.exists());
        assert!(!std::path::Path::new(&tmp_probe).exists());
        let _ = stderr;
    }

    #[tokio::test]
    async fn the_network_is_blocked_only_when_disabled() {
        let workspace = tempfile::tempdir().unwrap();
        let command = workload("open_inet_socket");
        let (allowed, _, _, _) = run(
            &config("workspace-write"),
            &command,
            workspace.path(),
            30_000,
        )
        .await;
        assert!(allowed.contains("inet socket: ok"), "{allowed}");

        let mut offline = config("workspace-write");
        offline.set("sandboxNet", false);
        let (blocked, _, _, _) = run(&offline, &command, workspace.path(), 30_000).await;
        assert!(blocked.contains("inet socket: failed"), "{blocked}");
    }

    #[tokio::test]
    async fn namespace_changes_are_blocked() {
        let workspace = tempfile::tempdir().unwrap();
        let command = workload("create_user_namespace");
        let (stdout, _, _, _) = run(
            &config("workspace-write"),
            &command,
            workspace.path(),
            30_000,
        )
        .await;
        assert!(stdout.contains("user namespace: failed"), "{stdout}");
    }

    #[tokio::test]
    async fn a_memory_limit_stops_allocations_above_it() {
        let workspace = tempfile::tempdir().unwrap();
        let mut config = config("workspace-write");
        config.set("maxMemoryMb", 256);
        let small = workload("allocate_100_mib");
        let (stdout, _, _, _) = run(&config, &small, workspace.path(), 30_000).await;
        assert!(stdout.contains("allocated 104857600"), "{stdout}");
        let large = workload("allocate_300_mib");
        let (stdout, stderr, _, _) = run(&config, &large, workspace.path(), 30_000).await;
        assert!(!stdout.contains("allocated"), "{stdout}");
        assert!(stderr.contains("failed"), "{stderr}");
    }

    #[tokio::test]
    async fn a_cpu_limit_ends_a_command_that_burns_cpu() {
        let workspace = tempfile::tempdir().unwrap();
        let mut config = config("workspace-write");
        config.set("maxCpuSeconds", 1);
        let started = Instant::now();
        let (_, _, timed_out, _) =
            run(&config, "while :; do :; done", workspace.path(), 15_000).await;
        assert!(!timed_out);
        assert!(started.elapsed() < Duration::from_secs(12));
    }

    #[tokio::test]
    async fn a_process_limit_caps_the_process_tree() {
        let workspace = tempfile::tempdir().unwrap();
        let command = workload("start_100_children");
        let (open, _, _, _) = run(
            &config("workspace-write"),
            &command,
            workspace.path(),
            60_000,
        )
        .await;
        assert!(open.contains("started 100 of 100"), "{open}");

        let mut capped = config("workspace-write");
        capped.set("maxProcesses", 5);
        // RLIMIT_NPROC counts every process of this user, and the other
        // tests of this binary start processes too. When they hold the
        // allowance, even the shell cannot fork; wait for them and retry.
        let mut output = String::new();
        for attempt in 0..5 {
            let (stdout, stderr, _, _) = run(&capped, &command, workspace.path(), 60_000).await;
            output = format!("{stdout}{stderr}");
            if output.contains("started ") || attempt == 4 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(400)).await;
        }
        let stdout = &output;
        let started: u32 = stdout
            .lines()
            .find_map(|line| {
                line.strip_prefix("started ")?
                    .split(' ')
                    .next()?
                    .parse()
                    .ok()
            })
            .unwrap_or_else(|| panic!("{stdout}"));
        // The limit is "what the user already had, plus five". Processes
        // of other tests that exit while this runs give the command more
        // room, so the exact count is not fixed; what must hold is that
        // the cap stops the children well short of the 100 requested.
        assert!(started < 100, "{stdout}");
    }
}
