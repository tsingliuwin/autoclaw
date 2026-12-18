//! Sandbox policy for command execution.
//!
//! Modes borrow their vocabulary from DeepSeek Harness: `read-only`,
//! `workspace-write`, `danger-full-access`. A platform backend turns a mode
//! into restrictions on the launched command; when a platform has no backend,
//! non-default modes fail closed instead of pretending to confine.

use std::path::Path;

use crate::config::AppConfig;
use crate::shell::{shell_invocation, Invocation};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SandboxMode {
    ReadOnly,
    WorkspaceWrite,
    DangerFullAccess,
}

impl SandboxMode {
    pub fn as_str(self) -> &'static str {
        match self {
            SandboxMode::ReadOnly => "read-only",
            SandboxMode::WorkspaceWrite => "workspace-write",
            SandboxMode::DangerFullAccess => "danger-full-access",
        }
    }
}

/// The platforms with distinct sandbox backends. Kept explicit so the
/// platform-specific wrapping can be unit-tested on any host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    Linux,
    Macos,
    Other,
}

pub fn current_platform() -> Platform {
    if cfg!(target_os = "linux") {
        Platform::Linux
    } else if cfg!(target_os = "macos") {
        Platform::Macos
    } else {
        Platform::Other
    }
}

pub fn resolve_sandbox_mode(config: &AppConfig) -> SandboxMode {
    let requested = config
        .string("sandbox")
        .or_else(|| std::env::var("AUTOCLOW_SANDBOX").ok())
        .unwrap_or_else(|| "danger-full-access".to_string())
        .to_lowercase();
    match requested.as_str() {
        "read-only" => SandboxMode::ReadOnly,
        "workspace-write" => SandboxMode::WorkspaceWrite,
        "danger-full-access" => SandboxMode::DangerFullAccess,
        _ => SandboxMode::DangerFullAccess,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SandboxBackend {
    pub backend: &'static str,
    pub available: bool,
    pub detail: String,
}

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

pub fn sandbox_backend(platform: Platform) -> SandboxBackend {
    match platform {
        Platform::Linux => {
            let available = has_executable("bwrap");
            SandboxBackend {
                backend: "bwrap",
                available,
                detail: if available {
                    "bubblewrap found".to_string()
                } else {
                    "bubblewrap (bwrap) not found — install it (e.g. apt install bubblewrap) or set sandbox to danger-full-access".to_string()
                },
            }
        }
        Platform::Macos => {
            let available = Path::new("/usr/bin/sandbox-exec").exists();
            SandboxBackend {
                backend: "sandbox-exec",
                available,
                detail: if available {
                    "sandbox-exec found".to_string()
                } else {
                    "sandbox-exec missing (unexpected on macOS)".to_string()
                },
            }
        }
        Platform::Other => SandboxBackend {
            backend: "none",
            available: false,
            detail: "no sandbox backend on this platform yet. Set sandbox to danger-full-access to run unrestricted.".to_string(),
        },
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Sandboxed {
    Invocation(Invocation),
    Blocked { detail: String },
}

/// Wraps the platform shell invocation so the command can only write where
/// the mode allows. `danger-full-access` returns the command unchanged;
/// the other modes need the platform backend, which the caller checks first
/// (fail-closed otherwise).
pub fn sandboxed_invocation(
    command: &str,
    mode: SandboxMode,
    workspace: &str,
    platform: Platform,
) -> Sandboxed {
    let base = shell_invocation(command);
    if mode == SandboxMode::DangerFullAccess {
        return Sandboxed::Invocation(base);
    }

    match platform {
        Platform::Linux => Sandboxed::Invocation(match mode {
            SandboxMode::ReadOnly => Invocation {
                program: "bwrap".into(),
                args: wrap(
                    &[
                        "--ro-bind",
                        "/",
                        "/",
                        "--dev-bind",
                        "/dev",
                        "/dev",
                        "--proc",
                        "/proc",
                        "--",
                    ],
                    &base,
                ),
            },
            _ => Invocation {
                program: "bwrap".into(),
                args: wrap(
                    &[
                        "--ro-bind",
                        "/",
                        "/",
                        "--bind",
                        workspace,
                        workspace,
                        "--dev-bind",
                        "/dev",
                        "/dev",
                        "--proc",
                        "/proc",
                        "--tmpfs",
                        "/tmp",
                        "--",
                    ],
                    &base,
                ),
            },
        }),
        Platform::Macos => {
            let workspace = workspace.replace('"', "\\\"");
            let profile = match mode {
                SandboxMode::ReadOnly => "(version 1)(allow default)(deny file-write*)".to_string(),
                _ => format!(
                    "(version 1)(allow default)(deny file-write*)(allow file-write* (subpath \"{workspace}\") (subpath \"/private/tmp\") (regex #\"^/private/var/folders/\"))"
                ),
            };
            Sandboxed::Invocation(Invocation {
                program: "/usr/bin/sandbox-exec".into(),
                args: {
                    let mut args = vec!["-p".to_string(), profile];
                    args.push(base.program.to_string_lossy().into_owned());
                    args.extend(base.args);
                    args
                },
            })
        }
        Platform::Other => Sandboxed::Blocked {
            detail: sandbox_backend(platform).detail,
        },
    }
}

fn wrap(prefix: &[&str], base: &Invocation) -> Vec<String> {
    let mut args: Vec<String> = prefix.iter().map(|s| s.to_string()).collect();
    args.push(base.program.to_string_lossy().into_owned());
    args.extend(base.args.iter().cloned());
    args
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
    fn reports_no_backend_on_platforms_without_one() {
        let backend = sandbox_backend(Platform::Other);
        assert_eq!(backend.backend, "none");
        assert!(!backend.available);
        assert!(backend.detail.contains("danger-full-access"));
    }

    #[test]
    fn uses_the_platform_backends_elsewhere() {
        let linux = sandbox_backend(Platform::Linux);
        assert_eq!(linux.backend, "bwrap");
        let mac = sandbox_backend(Platform::Macos);
        assert_eq!(mac.backend, "sandbox-exec");
    }

    #[test]
    fn passes_the_command_through_unchanged_under_danger_full_access() {
        let sandboxed = sandboxed_invocation(
            "echo hi",
            SandboxMode::DangerFullAccess,
            "/ws",
            Platform::Linux,
        );
        assert_eq!(
            sandboxed,
            Sandboxed::Invocation(shell_invocation("echo hi"))
        );
    }

    #[test]
    fn wraps_linux_modes_with_bubblewrap() {
        let Sandboxed::Invocation(read_only) =
            sandboxed_invocation("echo hi", SandboxMode::ReadOnly, "/ws", Platform::Linux)
        else {
            panic!("expected an invocation");
        };
        assert_eq!(read_only.program, Path::new("bwrap"));
        assert!(read_only.args.contains(&"--ro-bind".to_string()));
        assert!(!read_only.args.contains(&"--bind".to_string()));

        let Sandboxed::Invocation(workspace) = sandboxed_invocation(
            "echo hi",
            SandboxMode::WorkspaceWrite,
            "/ws",
            Platform::Linux,
        ) else {
            panic!("expected an invocation");
        };
        let bind = workspace
            .args
            .iter()
            .position(|a| a == "--bind")
            .expect("--bind");
        assert_eq!(workspace.args[bind + 1], "/ws");
        assert!(workspace.args.contains(&"--tmpfs".to_string()));
    }

    #[test]
    fn wraps_macos_modes_with_a_sandbox_profile() {
        let Sandboxed::Invocation(read_only) =
            sandboxed_invocation("echo hi", SandboxMode::ReadOnly, "/ws", Platform::Macos)
        else {
            panic!("expected an invocation");
        };
        assert_eq!(read_only.program, Path::new("/usr/bin/sandbox-exec"));
        assert!(read_only.args[1].contains("(deny file-write*)"));

        let Sandboxed::Invocation(workspace) = sandboxed_invocation(
            "echo hi",
            SandboxMode::WorkspaceWrite,
            "/ws",
            Platform::Macos,
        ) else {
            panic!("expected an invocation");
        };
        assert!(workspace.args[1].contains("/ws"));
    }

    #[test]
    fn fails_closed_on_platforms_without_a_backend() {
        let sandboxed = sandboxed_invocation(
            "echo hi",
            SandboxMode::WorkspaceWrite,
            "/ws",
            Platform::Other,
        );
        let Sandboxed::Blocked { detail } = sandboxed else {
            panic!("expected the command to be blocked");
        };
        assert!(detail.contains("no sandbox backend"));
    }
}
