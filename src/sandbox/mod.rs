//! Sandbox policy for command execution.
//!
//! Modes borrow their vocabulary from DeepSeek Harness: `read-only`,
//! `workspace-write`, `danger-full-access`. Each platform has a native
//! backend that turns a mode into restrictions on the launched command:
//!
//! - Linux: Landlock limits writes, a seccomp filter blocks network and
//!   dangerous syscalls, resource limits cap memory, CPU time and processes.
//!   Kernels without Landlock fall back to bubblewrap when it is installed.
//! - Windows: AutoClaw re-runs itself as a helper that launches the command
//!   with a low-integrity token inside a Job Object.
//! - macOS: `sandbox-exec` with a file-write profile, plus resource limits.
//!
//! A platform that cannot enforce the requested policy fails closed instead
//! of pretending to confine.

#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(unix)]
pub mod rlimits;
#[cfg(windows)]
pub mod windows;

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::Value;

use crate::config::AppConfig;
use crate::shell::Invocation;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SandboxMode {
    ReadOnly,
    WorkspaceWrite,
    DangerFullAccess,
}

impl SandboxMode {
    /// Only the Windows backend formats the mode into text.
    #[allow(dead_code)]
    pub fn as_str(self) -> &'static str {
        match self {
            SandboxMode::ReadOnly => "read-only",
            SandboxMode::WorkspaceWrite => "workspace-write",
            SandboxMode::DangerFullAccess => "danger-full-access",
        }
    }

    pub fn parse(value: &str) -> Option<SandboxMode> {
        match value.trim().to_lowercase().as_str() {
            "read-only" => Some(SandboxMode::ReadOnly),
            "workspace-write" => Some(SandboxMode::WorkspaceWrite),
            "danger-full-access" => Some(SandboxMode::DangerFullAccess),
            _ => None,
        }
    }
}

/// The platforms with distinct sandbox backends. Kept explicit so the
/// policy layer can be unit-tested on any host. `doctor` reports them
/// (added in a later phase); until then the non-test build does not read
/// them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub enum Platform {
    Linux,
    Macos,
    Windows,
    Other,
}

#[allow(dead_code)]
pub fn current_platform() -> Platform {
    if cfg!(target_os = "linux") {
        Platform::Linux
    } else if cfg!(target_os = "macos") {
        Platform::Macos
    } else if cfg!(windows) {
        Platform::Windows
    } else {
        Platform::Other
    }
}

pub fn resolve_sandbox_mode(config: &AppConfig) -> SandboxMode {
    let requested = config
        .string("sandbox")
        .or_else(|| std::env::var("AUTOCLOW_SANDBOX").ok())
        .unwrap_or_else(|| "danger-full-access".to_string());
    SandboxMode::parse(&requested).unwrap_or(SandboxMode::DangerFullAccess)
}

/// Per-command resource limits. `None` means unlimited.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ResourceLimits {
    /// Memory a command and its children may commit, in MiB.
    pub memory_mb: Option<u64>,
    /// CPU time one process may use, in seconds.
    pub cpu_seconds: Option<u64>,
    /// Processes a command may have running at once.
    pub processes: Option<u64>,
}

impl ResourceLimits {
    fn from_config(config: &AppConfig) -> ResourceLimits {
        let limit = |key: &str| {
            config
                .number(key)
                .filter(|value| value.is_finite() && *value >= 1.0)
                .map(|value| value as u64)
        };
        ResourceLimits {
            memory_mb: limit("maxMemoryMb"),
            cpu_seconds: limit("maxCpuSeconds"),
            processes: limit("maxProcesses"),
        }
    }

    pub fn is_empty(self) -> bool {
        self == ResourceLimits::default()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SandboxPolicy {
    pub mode: SandboxMode,
    /// Whether sandboxed commands may open internet sockets.
    pub net: bool,
    pub limits: ResourceLimits,
}

impl SandboxPolicy {
    pub fn from_config(config: &AppConfig) -> SandboxPolicy {
        let net = match config.get("sandboxNet") {
            None => true,
            Some(Value::Bool(flag)) => *flag,
            Some(Value::Number(number)) => number.as_f64() != Some(0.0),
            Some(Value::String(text)) => !text.is_empty() && !text.eq_ignore_ascii_case("false"),
            Some(_) => true,
        };
        SandboxPolicy {
            mode: resolve_sandbox_mode(config),
            net,
            limits: ResourceLimits::from_config(config),
        }
    }

    pub fn confined(self) -> bool {
        self.mode != SandboxMode::DangerFullAccess
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(dead_code)]
pub struct SandboxBackend {
    pub backend: &'static str,
    pub available: bool,
    pub detail: String,
}

#[allow(dead_code)]
fn has_executable(name: &str) -> bool {
    std::env::var_os("PATH")
        .map(|paths| {
            std::env::split_paths(&paths).any(|dir| {
                let candidate = dir.join(name);
                #[cfg(windows)]
                {
                    candidate.exists()
                }
                #[cfg(not(windows))]
                {
                    candidate.is_file()
                }
            })
        })
        .unwrap_or(false)
}

/// What enforces the sandbox on `platform`, for diagnostics. Availability
/// here is the cheap check; the launch itself fails closed if the kernel
/// then refuses the restrictions.
#[allow(dead_code)]
pub fn sandbox_backend(platform: Platform) -> SandboxBackend {
    match platform {
        Platform::Linux => {
            if linux_supported() {
                SandboxBackend {
                    backend: "landlock+seccomp",
                    available: true,
                    detail: "Landlock, seccomp and resource limits".to_string(),
                }
            } else if has_executable("bwrap") {
                SandboxBackend {
                    backend: "bwrap",
                    available: true,
                    detail: "kernel without Landlock; bubblewrap found".to_string(),
                }
            } else {
                SandboxBackend {
                    backend: "landlock+seccomp",
                    available: false,
                    detail: "this Linux kernel has no Landlock (needs 5.13 or newer) and bubblewrap (bwrap) is not installed — install it (e.g. apt install bubblewrap) or set sandbox to danger-full-access".to_string(),
                }
            }
        }
        Platform::Macos => {
            let available = Path::new("/usr/bin/sandbox-exec").exists();
            SandboxBackend {
                backend: "sandbox-exec",
                available,
                detail: if available {
                    "sandbox-exec and resource limits".to_string()
                } else {
                    "sandbox-exec missing (unexpected on macOS)".to_string()
                },
            }
        }
        Platform::Windows => SandboxBackend {
            backend: "restricted token",
            available: true,
            detail: "low-integrity token and Job Object; network access cannot be restricted".to_string(),
        },
        Platform::Other => SandboxBackend {
            backend: "none",
            available: false,
            detail: "no sandbox backend on this platform yet. Set sandbox to danger-full-access to run unrestricted.".to_string(),
        },
    }
}

#[cfg(target_os = "linux")]
#[allow(dead_code)]
fn linux_supported() -> bool {
    linux::supported()
}

#[cfg(not(target_os = "linux"))]
#[allow(dead_code)]
fn linux_supported() -> bool {
    false
}

/// A function run in the child between `fork` and `exec`. It must not
/// allocate or take locks held by other threads: AutoClaw is a multi-threaded
/// process at the time of the fork.
pub type PreExec = Arc<dyn Fn() -> io::Result<()> + Send + Sync>;

/// How a command reaches the operating system. The hook inside cannot be
/// printed, so `Debug` only names the variant.
#[derive(Clone)]
pub enum Launch {
    /// Nothing to enforce: the command runs through the plain shell path.
    Plain,
    /// The shell invocation (or a wrapper program around it), with a hook
    /// applied to the child before `exec` and extra environment variables.
    /// Only Unix backends construct it.
    #[allow(dead_code)]
    Hooked {
        invocation: Invocation,
        hook: PreExec,
        env: Vec<(String, String)>,
    },
    /// Windows: AutoClaw re-runs its own executable as the sandbox helper.
    /// Only the Windows backend constructs it.
    #[allow(dead_code)]
    Helper(Invocation),
}

impl std::fmt::Debug for Launch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let name = match self {
            Launch::Plain => "Plain",
            Launch::Hooked { .. } => "Hooked",
            Launch::Helper(_) => "Helper",
        };
        f.write_str(name)
    }
}

/// The directory sandboxed commands may use as their temporary directory.
/// The Linux and Windows backends give it to the command; the macOS profile
/// allows the system's temporary directories instead.
#[cfg_attr(not(any(target_os = "linux", windows)), allow(dead_code))]
pub fn scratch_dir() -> PathBuf {
    crate::config::autoclaw_dir().join("tmp")
}

/// Plans how `command` runs under the configured policy, with `workspace`
/// as the working directory of the command. `Err(message)` when the policy
/// cannot be enforced; the message is what the tool returns.
pub fn plan(config: &AppConfig, command: &str, workspace: &Path) -> Result<Launch, String> {
    let policy = SandboxPolicy::from_config(config);
    if !policy.confined() && policy.limits.is_empty() {
        return Ok(Launch::Plain);
    }
    #[cfg(target_os = "linux")]
    {
        linux::plan(&policy, command, workspace)
    }
    #[cfg(target_os = "macos")]
    {
        macos::plan(&policy, command, workspace)
    }
    #[cfg(windows)]
    {
        windows::plan(
            &policy,
            command,
            workspace,
            crate::shell::effective_shell_type(config),
        )
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        let _ = (policy, command, workspace);
        Err("Error: no sandbox backend is available on this platform. Set sandbox to danger-full-access to run unrestricted.".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_to_danger_full_access() {
        assert_eq!(
            resolve_sandbox_mode(&AppConfig::default()),
            SandboxMode::DangerFullAccess
        );
        let mut config = AppConfig::default();
        config.set("sandbox", "weird");
        assert_eq!(resolve_sandbox_mode(&config), SandboxMode::DangerFullAccess);
    }

    #[test]
    fn honors_config_overrides() {
        let mut config = AppConfig::default();
        config.set("sandbox", "read-only");
        assert_eq!(resolve_sandbox_mode(&config), SandboxMode::ReadOnly);
        config.set("sandbox", "WORKSPACE-WRITE");
        assert_eq!(resolve_sandbox_mode(&config), SandboxMode::WorkspaceWrite);
    }

    #[test]
    fn network_is_allowed_unless_disabled() {
        let mut config = AppConfig::default();
        assert!(SandboxPolicy::from_config(&config).net);
        config.set("sandboxNet", false);
        assert!(!SandboxPolicy::from_config(&config).net);
        config.set("sandboxNet", "false");
        assert!(!SandboxPolicy::from_config(&config).net);
        config.set("sandboxNet", 0);
        assert!(!SandboxPolicy::from_config(&config).net);
        config.set("sandboxNet", "true");
        assert!(SandboxPolicy::from_config(&config).net);
        config.set("sandboxNet", "yes");
        assert!(SandboxPolicy::from_config(&config).net);
    }

    #[test]
    fn resource_limits_default_to_unlimited_and_read_numbers_or_strings() {
        let mut config = AppConfig::default();
        assert!(ResourceLimits::from_config(&config).is_empty());
        config.set("maxMemoryMb", "256");
        config.set("maxCpuSeconds", 30);
        config.set("maxProcesses", 0);
        config.set("maxBogus", 5);
        assert_eq!(
            ResourceLimits::from_config(&config),
            ResourceLimits {
                memory_mb: Some(256),
                cpu_seconds: Some(30),
                processes: None,
            }
        );
    }

    #[test]
    fn full_access_without_limits_needs_no_sandbox() {
        let config = AppConfig::default();
        let launch = plan(&config, "echo hi", Path::new(".")).unwrap();
        assert!(matches!(launch, Launch::Plain));
    }

    #[test]
    fn reports_no_backend_on_platforms_without_one() {
        let backend = sandbox_backend(Platform::Other);
        assert_eq!(backend.backend, "none");
        assert!(!backend.available);
        assert!(backend.detail.contains("danger-full-access"));
    }

    #[test]
    fn describes_each_platform_backend() {
        let linux = sandbox_backend(Platform::Linux);
        assert!(!linux.backend.is_empty());
        let mac = sandbox_backend(Platform::Macos);
        assert_eq!(mac.backend, "sandbox-exec");
        let windows = sandbox_backend(Platform::Windows);
        assert!(windows.available);
        assert!(windows.detail.contains("network"));
    }
}

/// Workloads for the sandbox tests, on every platform. A sandboxed command
/// runs one of them as `<test binary> --exact <name> --ignored --nocapture`,
/// which is how the tests learn what a confined process can do without
/// depending on external tools.
///
/// They are ignored in a normal test run. `start_100_children` alone would
/// otherwise put a hundred processes of this user on the machine in the
/// middle of the suite, and the Linux process limit counts exactly those.
#[cfg(test)]
pub(crate) mod workload {
    #[test]
    #[ignore = "a sandbox workload: the sandbox tests run it with --ignored"]
    fn allocate_100_mib() {
        allocate(100);
    }

    #[test]
    #[ignore = "a sandbox workload: the sandbox tests run it with --ignored"]
    fn allocate_300_mib() {
        allocate(300);
    }

    fn allocate(mib: usize) {
        let bytes = mib * 1024 * 1024;
        let block = vec![0u8; bytes];
        println!("allocated {}", block.len());
    }

    #[cfg(unix)]
    #[test]
    #[ignore = "a sandbox workload: the sandbox tests run it with --ignored"]
    fn open_inet_socket() {
        let result = unsafe {
            let fd = libc::socket(libc::AF_INET, libc::SOCK_STREAM, 0);
            if fd < 0 {
                Err(std::io::Error::last_os_error())
            } else {
                libc::close(fd);
                Ok(())
            }
        };
        match result {
            Ok(()) => println!("inet socket: ok"),
            Err(err) => println!("inet socket: failed ({err})"),
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "a sandbox workload: the sandbox tests run it with --ignored"]
    fn create_user_namespace() {
        let result = unsafe {
            if libc::syscall(libc::SYS_unshare, libc::CLONE_NEWUSER) == 0 {
                Ok(())
            } else {
                Err(std::io::Error::last_os_error())
            }
        };
        match result {
            Ok(()) => println!("user namespace: ok"),
            Err(err) => println!("user namespace: failed ({err})"),
        }
    }

    /// Starts 100 children that block on stdin until this process lets them
    /// go, so they are all alive at once.
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "a sandbox workload: the sandbox tests run it with --ignored"]
    fn start_100_children() {
        use std::process::{Command, Stdio};
        let mut started = 0;
        let mut blocked = Vec::new();
        for _ in 0..100 {
            let child = Command::new("/bin/sh")
                .args(["-c", "read line"])
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn();
            if let Ok(mut child) = child {
                started += 1;
                if let Some(stdin) = child.stdin.take() {
                    blocked.push((child, stdin));
                }
            }
        }
        println!("started {started} of 100");
        for (mut child, stdin) in blocked {
            drop(stdin);
            let _ = child.wait();
        }
    }
}
