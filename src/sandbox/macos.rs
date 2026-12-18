//! macOS sandbox: the system's `sandbox-exec` with a file-write profile,
//! plus resource limits.
//!
//! `sandbox-exec` is deprecated by Apple but still shipped with macOS and is
//! the only sandbox usable without administrator rights.

use std::path::Path;
use std::sync::Arc;

use super::{rlimits, Launch, SandboxMode, SandboxPolicy};
use crate::shell::{shell_invocation, Invocation};

fn profile(mode: SandboxMode, net: bool, workspace: &str) -> String {
    let workspace = workspace.replace('"', "\\\"");
    let mut rules = String::from("(deny file-write*)");
    if mode == SandboxMode::WorkspaceWrite {
        rules.push_str(&format!(
            "(allow file-write* (subpath \"{workspace}\") (subpath \"/private/tmp\") (regex #\"^/private/var/folders/\"))"
        ));
    }
    if !net {
        rules.push_str("(deny network*)");
    }
    format!("(version 1)(allow default){rules}")
}

fn process_limit(policy: &SandboxPolicy) -> Result<Option<u64>, String> {
    policy
        .limits
        .processes
        .map(|allowance| rlimits::process_limit(allowance).map_err(|err| err.to_string()))
        .transpose()
}

pub fn plan(policy: &SandboxPolicy, command: &str, workspace: &Path) -> Result<Launch, String> {
    // Owned copies: the hooks outlive this call.
    let limits = policy.limits;
    let processes = process_limit(policy)?;
    if !policy.confined() {
        // Only the resource limits apply.
        return Ok(Launch::Hooked {
            invocation: shell_invocation(command),
            hook: Arc::new(move || rlimits::apply(limits, processes)),
            env: vec![],
        });
    }
    if !Path::new("/usr/bin/sandbox-exec").exists() {
        return Err(format!(
            "Error: sandbox mode \"{}\" is configured but no sandbox backend is available: sandbox-exec missing (unexpected on macOS)",
            policy.mode.as_str()
        ));
    }
    let base = shell_invocation(command);
    let mut args = vec![
        "-p".to_string(),
        profile(policy.mode, policy.net, &workspace.to_string_lossy()),
    ];
    args.push(base.program.to_string_lossy().into_owned());
    args.extend(base.args);
    Ok(Launch::Hooked {
        invocation: Invocation {
            program: "/usr/bin/sandbox-exec".into(),
            args,
        },
        hook: Arc::new(move || rlimits::apply(limits, processes)),
        env: vec![],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_only_denies_every_write_and_allows_the_network() {
        let text = profile(SandboxMode::ReadOnly, true, "/ws");
        assert!(text.contains("(deny file-write*)"));
        assert!(!text.contains("allow file-write*"));
        assert!(!text.contains("network"));
    }

    #[test]
    fn workspace_write_lists_the_workspace_and_the_temp_directories() {
        let text = profile(SandboxMode::WorkspaceWrite, true, "/ws");
        assert!(text.contains("(subpath \"/ws\")"));
        assert!(text.contains("/private/var/folders/"));
    }

    #[test]
    fn a_disabled_network_adds_a_deny_rule() {
        let text = profile(SandboxMode::WorkspaceWrite, false, "/ws");
        assert!(text.contains("(deny network*)"));
    }
}
