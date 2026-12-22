//! `autoclaw doctor`: headless self-diagnosis. Every check says whether it
//! passed, whether it is critical and gives a detail line, so the command
//! draws ✓ ✗ ! and derives its exit code without any interaction: `0` is
//! ready, `1` is a critical check that failed.

use std::path::PathBuf;

use crate::config::AppConfig;
use crate::setup::{self, ConnectionResult};
use crate::shell::{get_bash_path, resolve_shell_type};
use crate::skills;
use crate::tools::{self, screenshot};
use crate::ui;

/// What the doctor examines: the resolved runtime and where the config
/// files are.
#[derive(Debug, Clone)]
pub struct DoctorConfig {
    pub api_key: String,
    pub base_url: Option<String>,
    pub model: String,
    pub provider_label: String,
    pub global_file: PathBuf,
    pub project_file: PathBuf,
    pub global_exists: bool,
    pub project_exists: bool,
    pub tool_config: AppConfig,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoctorCheck {
    pub name: &'static str,
    pub ok: bool,
    /// A failed critical check makes the exit code `1`.
    pub critical: bool,
    pub detail: String,
}

/// The key as the doctor shows it: enough to tell two keys apart.
fn mask_key(key: &str) -> String {
    let chars: Vec<char> = key.chars().collect();
    if chars.is_empty() {
        return "missing".to_string();
    }
    if chars.len() < 8 {
        return "***".to_string();
    }
    let head: String = chars[..6].iter().collect();
    let tail: String = chars[chars.len() - 4..].iter().collect();
    format!("{head}***{tail}")
}

pub async fn collect_doctor_checks(cfg: DoctorConfig) -> Vec<DoctorCheck> {
    let mut checks = Vec::new();
    let path = |path: &PathBuf| path.display().to_string();

    checks.push(DoctorCheck {
        name: "Global config",
        ok: cfg.global_exists,
        critical: true,
        detail: if cfg.global_exists {
            path(&cfg.global_file)
        } else {
            format!("{} (missing — run: autoclaw setup)", path(&cfg.global_file))
        },
    });
    checks.push(DoctorCheck {
        name: "Project config",
        ok: true,
        critical: false,
        detail: if cfg.project_exists {
            path(&cfg.project_file)
        } else {
            "(none)".to_string()
        },
    });
    checks.push(DoctorCheck {
        name: "API key",
        ok: !cfg.api_key.is_empty(),
        critical: true,
        detail: mask_key(&cfg.api_key),
    });
    checks.push(DoctorCheck {
        name: "Endpoint",
        ok: cfg.base_url.is_some(),
        critical: true,
        detail: format!(
            "{} | {} | model: {}",
            cfg.provider_label,
            cfg.base_url.clone().unwrap_or_else(|| "?".to_string()),
            cfg.model
        ),
    });

    // One tiny real prompt through the configured endpoint.
    let connection = match (&cfg.base_url, cfg.api_key.is_empty()) {
        (Some(base_url), false) => {
            let ConnectionResult { ok, message, .. } =
                setup::test_connection(&reqwest::Client::new(), base_url, &cfg.api_key, &cfg.model)
                    .await;
            Some(DoctorCheck {
                name: "Connection",
                ok,
                critical: true,
                detail: message,
            })
        }
        _ => None,
    };
    checks.push(connection.unwrap_or(DoctorCheck {
        name: "Connection",
        ok: false,
        critical: true,
        detail: "skipped (key / baseUrl / model missing)".to_string(),
    }));

    let shell_type = resolve_shell_type(&cfg.tool_config);
    let bash_path = if shell_type == crate::shell::ShellType::Bash {
        get_bash_path().map(|path| path.display().to_string())
    } else {
        None
    };
    checks.push(DoctorCheck {
        name: "Shell",
        ok: true,
        critical: false,
        detail: match bash_path {
            Some(path) => format!("{} ({path})", shell_type.as_str()),
            None => shell_type.as_str().to_string(),
        },
    });

    let registered = tools::tool_definitions(&cfg.tool_config).len();
    let missing = tools::unavailable_tools(&cfg.tool_config);
    let mut detail = format!("{registered} registered");
    if !missing.is_empty() {
        detail.push_str(&format!(" (not configured: {})", missing.join(", ")));
    }
    checks.push(DoctorCheck {
        name: "Tools",
        ok: true,
        critical: false,
        detail,
    });

    // A broken skill directory is skipped at discovery; it is named here,
    // so "why is my skill not triggering" has a headless answer.
    let mut skills_ok = true;
    let found = skills::discover_skills(&skills::default_skill_scopes());
    let mut skill_detail = format!("{} discovered", found.skills.len());
    if !found.warnings.is_empty() {
        skills_ok = false;
        skill_detail.push_str(&format!(
            ", {} skipped — run: autoclaw skill list ({})",
            found.warnings.len(),
            found.warnings[0]
        ));
    }
    checks.push(DoctorCheck {
        name: "Skills",
        ok: skills_ok,
        critical: false,
        detail: skill_detail,
    });

    checks.push(DoctorCheck {
        name: "Browser tool",
        ok: screenshot::find_agent_browser().is_some(),
        critical: false,
        detail: match screenshot::find_agent_browser() {
            Some(program) => program.display().to_string(),
            None => "agent-browser not installed (optional: `npm install -g agent-browser`; take_screenshot needs it)".to_string(),
        },
    });

    checks
}

/// The report as the command prints it: one line per check, then the
/// verdict. Returns the lines and whether every critical check passed.
pub fn render(checks: &[DoctorCheck]) -> (Vec<String>, bool) {
    let mut lines = Vec::new();
    for check in checks {
        let mark = if check.ok {
            ui::green("✓")
        } else if check.critical {
            ui::red("✗")
        } else {
            ui::yellow("!")
        };
        lines.push(format!(
            "{mark} {:<20} {}",
            check.name,
            ui::dim(&check.detail)
        ));
    }
    let failed = checks
        .iter()
        .filter(|check| check.critical && !check.ok)
        .count();
    if failed == 0 {
        lines.push(ui::green("\nAll critical checks passed."));
    } else {
        lines.push(ui::red(format!("\n{failed} critical check(s) failed.")));
    }
    (lines, failed == 0)
}

/// `autoclaw doctor`: prints the report and returns the exit code.
pub async fn run(options: &crate::config::CliOptions) -> i32 {
    let options = crate::config::CliOptions {
        interactive: false,
        ..options.clone()
    };
    let runtime = crate::config::resolve_runtime(&options);
    println!("{}", ui::bold_cyan("AutoClaw Doctor 🦞\n"));
    let mut tool_config = runtime.config.clone();
    if !runtime.api_key.is_empty() {
        tool_config.set("apiKey", runtime.api_key.clone());
    }

    let checks = collect_doctor_checks(DoctorConfig {
        api_key: runtime.api_key.clone(),
        base_url: runtime.base_url.clone(),
        model: runtime.model.clone(),
        provider_label: runtime
            .provider
            .clone()
            .unwrap_or_else(|| "custom".to_string()),
        global_file: crate::config::global_config_file(),
        project_file: crate::config::local_config_file(),
        global_exists: crate::config::global_config_file().exists(),
        project_exists: crate::config::local_config_file().exists(),
        // The tools see the resolved key, as the agent's do: a key that
        // comes from the environment registers the tools that need one.
        tool_config,
    })
    .await;
    let (lines, passed) = render(&checks);
    for line in lines {
        println!("{line}");
    }
    if passed {
        0
    } else {
        1
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AppConfig;
    use crate::testsupport::MockHttp;

    fn config(overrides: impl FnOnce(&mut DoctorConfig)) -> DoctorConfig {
        let mut cfg = DoctorConfig {
            api_key: "sk-test-key-123".to_string(),
            base_url: Some("https://api.example.com/v1".to_string()),
            model: "test-model".to_string(),
            provider_label: "custom".to_string(),
            global_file: PathBuf::from("/tmp/global-setting.json"),
            project_file: PathBuf::from("/tmp/project-setting.json"),
            global_exists: true,
            project_exists: false,
            tool_config: AppConfig::default(),
        };
        overrides(&mut cfg);
        cfg
    }

    fn check<'a>(checks: &'a [DoctorCheck], name: &str) -> &'a DoctorCheck {
        checks
            .iter()
            .find(|check| check.name == name)
            .expect("the check")
    }

    #[tokio::test]
    async fn a_working_configuration_passes_its_critical_checks() {
        let mock = MockHttp::start(|_| (200, b"{}".to_vec())).await;
        let checks = collect_doctor_checks(config(|cfg| {
            cfg.base_url = Some(format!("{}/v1", mock.base_url));
        }))
        .await;
        let failed: Vec<&str> = checks
            .iter()
            .filter(|check| check.critical && !check.ok)
            .map(|check| check.name)
            .collect();
        assert_eq!(failed, Vec::<&str>::new(), "{checks:#?}");
        assert_eq!(
            check(&checks, "Connection").detail,
            "Connection OK — test-model responded."
        );
        let tools = check(&checks, "Tools");
        assert!(tools.ok && !tools.critical);
        assert!(
            tools
                .detail
                .starts_with(&format!("{} registered", registered_here())),
            "{}",
            tools.detail
        );
        assert!(
            tools.detail.contains("(not configured: "),
            "{}",
            tools.detail
        );
        assert!(tools.detail.contains("web_search"), "{}", tools.detail);
    }

    /// The tools a configuration without any service key registers.
    fn registered_here() -> usize {
        tools::tool_definitions(&AppConfig::default()).len()
    }

    #[tokio::test]
    async fn a_missing_key_fails_the_critical_checks_and_skips_the_connection() {
        let mock = MockHttp::start(|_| (200, b"{}".to_vec())).await;
        let checks = collect_doctor_checks(config(|cfg| {
            cfg.api_key = String::new();
            cfg.base_url = Some(format!("{}/v1", mock.base_url));
        }))
        .await;
        let key = check(&checks, "API key");
        assert!(!key.ok && key.critical);
        assert_eq!(key.detail, "missing");
        let connection = check(&checks, "Connection");
        assert!(!connection.ok && connection.critical);
        assert!(
            connection.detail.contains("skipped"),
            "{}",
            connection.detail
        );
        assert!(
            mock.requests().await.is_empty(),
            "no prompt is sent without a key"
        );
    }

    #[tokio::test]
    async fn a_rejected_key_is_a_critical_failure() {
        let mock = MockHttp::start(|_| (401, b"bad key".to_vec())).await;
        let checks = collect_doctor_checks(config(|cfg| {
            cfg.base_url = Some(format!("{}/v1", mock.base_url));
        }))
        .await;
        let connection = check(&checks, "Connection");
        assert!(!connection.ok && connection.critical);
        assert!(
            connection.detail.contains("API key rejected"),
            "{}",
            connection.detail
        );
    }

    #[tokio::test]
    async fn environment_information_never_fails() {
        let mock = MockHttp::start(|_| (200, b"{}".to_vec())).await;
        let checks = collect_doctor_checks(config(|cfg| {
            cfg.base_url = Some(format!("{}/v1", mock.base_url));
        }))
        .await;
        for name in ["Project config", "Shell", "Tools", "Skills", "Browser tool"] {
            let found = check(&checks, name);
            assert!(!found.critical, "{name} is information");
            assert!(!found.detail.is_empty(), "{name}");
        }
        assert_eq!(check(&checks, "Project config").detail, "(none)");
        assert!(
            check(&checks, "Skills").detail.contains("discovered"),
            "{}",
            check(&checks, "Skills").detail
        );
        assert!(check(&checks, "Browser tool")
            .detail
            .contains("agent-browser"));
    }

    #[tokio::test]
    async fn a_missing_global_config_is_critical() {
        let mock = MockHttp::start(|_| (200, b"{}".to_vec())).await;
        let checks = collect_doctor_checks(config(|cfg| {
            cfg.global_exists = false;
            cfg.base_url = Some(format!("{}/v1", mock.base_url));
        }))
        .await;
        let global = check(&checks, "Global config");
        assert!(!global.ok && global.critical);
        assert!(
            global.detail.contains("autoclaw setup"),
            "{}",
            global.detail
        );
    }

    #[test]
    fn the_report_names_the_checks_and_the_verdict() {
        let mut checks = vec![
            DoctorCheck {
                name: "Global config",
                ok: true,
                critical: true,
                detail: "/home/u/.autoclaw/setting.json".to_string(),
            },
            DoctorCheck {
                name: "API key",
                ok: false,
                critical: true,
                detail: "missing".to_string(),
            },
            DoctorCheck {
                name: "Skills",
                ok: false,
                critical: false,
                detail: "2 discovered, 1 skipped — run: autoclaw skill list (broken)".to_string(),
            },
        ];
        let (lines, passed) = render(&checks);
        assert!(!passed);
        assert_eq!(lines.len(), 4);
        assert!(lines[0].contains("Global config   "), "{}", lines[0]);
        assert!(
            lines[0].contains("✓") && lines[1].contains("✗") && lines[2].contains("!"),
            "{lines:?}"
        );
        assert!(
            lines[3].contains("1 critical check(s) failed."),
            "{lines:?}"
        );

        checks[1].ok = true;
        let (lines, passed) = render(&checks);
        assert!(passed);
        assert!(
            lines[3].contains("All critical checks passed."),
            "{lines:?}"
        );
    }

    #[test]
    fn keys_are_masked() {
        assert_eq!(mask_key(""), "missing");
        assert_eq!(mask_key("short"), "***");
        assert_eq!(mask_key("sk-test-key-123"), "sk-tes***-123");
        assert_eq!(mask_key("密钥密钥密钥密钥密钥"), "密钥密钥密钥***密钥密钥");
    }
}
