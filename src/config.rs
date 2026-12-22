//! Hierarchical configuration.
//!
//! Priority (highest first): CLI arguments, environment variables, the
//! project config (`./.autoclaw/setting.json`), the global config
//! (`~/.autoclaw/setting.json`), then the provider preset.

use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::providers::{provider_names, resolve_provider};
use crate::ui;

pub const DEFAULT_MODEL: &str = "gpt-5.6";

/// The resolved runtime: credentials and endpoint for the model, plus the
/// merged configuration every tool reads.
#[derive(Debug, Clone)]
pub struct Runtime {
    /// Empty when no key is configured; the caller decides what to do.
    pub api_key: String,
    pub base_url: Option<String>,
    pub model: String,
    /// The provider preset that was asked for by name, if any.
    pub provider: Option<String>,
    pub config: AppConfig,
}

/// The global command-line options shared by every subcommand.
#[derive(Debug, Clone, Default)]
pub struct CliOptions {
    pub model: Option<String>,
    pub provider: Option<String>,
    pub interactive: bool,
    pub yes: bool,
    pub allow_dangerous: bool,
    pub json: bool,
}

/// A configuration object with loose typing: `setting.json` is hand-edited
/// and the TypeScript version accepted numbers and strings interchangeably,
/// so values are kept raw and converted on read.
#[derive(Clone, Debug, Default)]
pub struct AppConfig {
    pub values: Map<String, Value>,
}

/// Environment variables that override the matching config keys when set.
const ENV_OVERRIDES: &[(&str, &str)] = &[
    ("SMTP_HOST", "smtpHost"),
    ("SMTP_PORT", "smtpPort"),
    ("SMTP_USER", "smtpUser"),
    ("SMTP_PASS", "smtpPass"),
    ("TAVILY_API_KEY", "tavilyApiKey"),
    ("FEISHU_WEBHOOK", "feishuWebhook"),
    ("FEISHU_KEYWORD", "feishuKeyword"),
    ("DINGTALK_WEBHOOK", "dingtalkWebhook"),
    ("DINGTALK_KEYWORD", "dingtalkKeyword"),
    ("WECOM_WEBHOOK", "wecomWebhook"),
    ("WECOM_KEYWORD", "wecomKeyword"),
];

pub fn home_dir() -> PathBuf {
    #[cfg(windows)]
    {
        std::env::var_os("USERPROFILE")
            .or_else(|| std::env::var_os("HOME"))
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("C:\\"))
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/"))
    }
}

pub fn autoclaw_dir() -> PathBuf {
    home_dir().join(".autoclaw")
}

pub fn global_config_file() -> PathBuf {
    autoclaw_dir().join("setting.json")
}

pub fn local_config_file() -> PathBuf {
    std::env::current_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
        .join(".autoclaw")
        .join("setting.json")
}

pub fn global_env_file() -> PathBuf {
    autoclaw_dir().join(".env")
}

/// Reads a JSON config file. A missing file is an empty config; a broken one
/// only warns, never fails startup.
pub fn load_json_config(path: &Path) -> AppConfig {
    let raw = match std::fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(_) => return AppConfig::default(),
    };
    match serde_json::from_str::<Value>(&raw) {
        Ok(Value::Object(values)) => AppConfig { values },
        _ => {
            eprintln!(
                "{}",
                ui::yellow(format!(
                    "Warning: Failed to parse config file at {}",
                    path.display()
                ))
            );
            AppConfig::default()
        }
    }
}

/// Loads `~/.autoclaw/.env` — the only `.env` AutoClaw reads. Variables that
/// are already set keep their value.
pub fn load_env_file() {
    let path = global_env_file();
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return;
    };
    for (key, value) in parse_env_file(&raw) {
        if std::env::var_os(&key).is_none() {
            std::env::set_var(key, value);
        }
    }
}

/// The `KEY=VALUE` subset of dotenv: blank lines and `#` comments are
/// skipped, an optional `export` prefix is dropped, matching quotes are
/// stripped.
fn parse_env_file(raw: &str) -> Vec<(String, String)> {
    let mut pairs = Vec::new();
    for line in raw.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line.strip_prefix("export ").unwrap_or(line);
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        if key.is_empty() {
            continue;
        }
        let mut value = value.trim();
        if value.len() >= 2
            && ((value.starts_with('"') && value.ends_with('"'))
                || (value.starts_with('\'') && value.ends_with('\'')))
        {
            value = &value[1..value.len() - 1];
        }
        pairs.push((key.to_string(), value.to_string()));
    }
    pairs
}

impl AppConfig {
    pub fn get(&self, key: &str) -> Option<&Value> {
        self.values.get(key)
    }

    /// JavaScript truthiness of a value.
    pub fn truthy(&self, key: &str) -> bool {
        self.get(key).is_some_and(is_truthy)
    }

    /// A non-empty string. Numbers are stringified, because keys such as
    /// `smtpPort` are written either way.
    pub fn string(&self, key: &str) -> Option<String> {
        match self.get(key)? {
            Value::String(s) => Some(s.clone()).filter(|s| !s.is_empty()),
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        }
    }

    /// `Number(value)` for numbers or numeric strings.
    pub fn number(&self, key: &str) -> Option<f64> {
        match self.get(key)? {
            Value::Number(n) => n.as_f64(),
            Value::String(s) => s.trim().parse::<f64>().ok(),
            _ => None,
        }
    }

    pub fn set(&mut self, key: &str, value: impl Into<Value>) {
        self.values.insert(key.to_string(), value.into());
    }

    /// Stores the value unless it is empty, in which case the key goes away.
    pub fn set_non_empty(&mut self, key: &str, value: Option<String>) {
        match value {
            Some(value) if !value.is_empty() => self.set(key, value),
            _ => {
                self.values.remove(key);
            }
        }
    }

    /// Every key of `other` wins over this config.
    pub fn merge_from(&mut self, other: &AppConfig) {
        for (key, value) in &other.values {
            self.values.insert(key.clone(), value.clone());
        }
    }
}

fn is_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

fn non_empty_env(key: &str) -> Option<String> {
    std::env::var(key).ok().filter(|v| !v.is_empty())
}

/// Resolves credentials, endpoint, model and runtime flags. A missing key
/// resolves to an empty string instead of failing, so `doctor` can report it.
pub fn resolve_runtime(options: &CliOptions) -> Runtime {
    let mut config = load_json_config(&global_config_file());
    let local = load_json_config(&local_config_file());
    if !local.values.is_empty() && options.interactive {
        println!(
            "{}",
            ui::dim(format!(
                "Loaded project config from {}",
                local_config_file().display()
            ))
        );
    }
    config.merge_from(&local);

    for (env_key, config_key) in ENV_OVERRIDES {
        if let Some(value) = non_empty_env(env_key) {
            config.set(config_key, value);
        }
    }

    let provider_name = options
        .provider
        .clone()
        .filter(|p| !p.is_empty())
        .or_else(|| non_empty_env("AUTOCLOW_PROVIDER"))
        .or_else(|| config.string("provider"));
    let preset = resolve_provider(provider_name.as_deref());
    if provider_name.is_some() && preset.is_none() {
        // A warning, so it goes to stderr: stdout may be an NDJSON stream.
        eprintln!(
            "{}",
            ui::yellow(format!(
                "Unknown provider '{}'. Known providers: {}",
                provider_name.as_deref().unwrap_or_default(),
                provider_names().join(", ")
            ))
        );
    }

    let api_key = non_empty_env("OPENAI_API_KEY")
        .or_else(|| config.string("apiKey"))
        .or_else(|| preset.and_then(|p| p.api_key_env).and_then(non_empty_env))
        .unwrap_or_default();
    let base_url = non_empty_env("OPENAI_BASE_URL")
        .or_else(|| config.string("baseUrl"))
        .or_else(|| preset.map(|p| p.base_url.to_string()));
    let model = options
        .model
        .clone()
        .filter(|m| !m.is_empty())
        .or_else(|| non_empty_env("OPENAI_MODEL"))
        .or_else(|| config.string("model"))
        .or_else(|| preset.map(|p| p.default_model.to_string()))
        .unwrap_or_else(|| DEFAULT_MODEL.to_string());

    config.set("autoConfirm", options.yes);
    config.set("allowDangerous", options.allow_dangerous);
    config.set("jsonMode", options.json);
    // Usage tracking is opt-in: not every OpenAI-compatible provider accepts
    // stream_options.include_usage.
    let include_usage = config.truthy("includeUsage")
        || matches!(
            non_empty_env("AUTOCLOW_INCLUDE_USAGE").as_deref(),
            Some("1" | "true")
        );
    config.set("includeUsage", include_usage);

    Runtime {
        api_key,
        base_url,
        model,
        provider: provider_name,
        config,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loose_values_follow_javascript_semantics() {
        let config = AppConfig {
            values: serde_json::from_str(
                r#"{"smtpPort": 587, "maxSteps": "12", "off": 0, "blank": "", "on": true}"#,
            )
            .unwrap(),
        };
        assert_eq!(config.string("smtpPort").as_deref(), Some("587"));
        assert_eq!(config.number("maxSteps"), Some(12.0));
        assert!(!config.truthy("off"));
        assert!(!config.truthy("blank"));
        assert!(config.truthy("on"));
        assert_eq!(config.number("missing"), None);
    }

    #[test]
    fn later_configs_override_earlier_ones() {
        let mut config = AppConfig::default();
        config.set("model", "a");
        let mut project = AppConfig::default();
        project.set("model", "b");
        project.set("baseUrl", "https://x");
        config.merge_from(&project);
        assert_eq!(config.string("model").as_deref(), Some("b"));
        assert_eq!(config.string("baseUrl").as_deref(), Some("https://x"));
    }

    #[test]
    fn env_file_parsing_skips_comments_and_strips_quotes() {
        let pairs = parse_env_file("# comment\n\nA=1\nexport B=\"two\"\nC='three'\nBAD\n");
        assert_eq!(
            pairs,
            vec![
                ("A".to_string(), "1".to_string()),
                ("B".to_string(), "two".to_string()),
                ("C".to_string(), "three".to_string()),
            ]
        );
    }
}
