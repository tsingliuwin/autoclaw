//! The setup wizard and the connection helpers it shares with `doctor`.
//!
//! [`normalize_base_url`], [`test_connection`] and [`fetch_model_ids`] do
//! the network work and ask nothing, so they are unit-testable. The wizard
//! itself ([`run_setup`]) asks its questions through a [`Prompter`]: the
//! terminal one draws the prompts, a scripted one lets a test walk the
//! whole flow.

use std::future::Future;
use std::io::IsTerminal as _;
use std::path::{Path, PathBuf};
use std::pin::Pin;

use serde_json::{json, Value};

use crate::config::{load_json_config, AppConfig, DEFAULT_MODEL};
use crate::providers::{provider_names, resolve_provider, ProviderPreset};
use crate::tools::core::{get, post, transport_message};
use crate::ui;

/// The helpers wait this long for a provider to answer.
const TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);
/// How much of a provider's error text the connection test quotes.
const DETAIL_LIMIT: usize = 300;

/// Adds `https://` to a bare address and drops trailing slashes.
pub fn normalize_base_url(url: &str) -> String {
    let url = url.trim();
    let lower = url.to_ascii_lowercase();
    let with_scheme = if lower.starts_with("http://") || lower.starts_with("https://") {
        url.to_string()
    } else {
        format!("https://{url}")
    };
    with_scheme.trim_end_matches('/').to_string()
}

/// Which part of the configuration a failed connection points at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionKind {
    Ok,
    Auth,
    NotFound,
    Model,
    Network,
    Server,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionResult {
    pub ok: bool,
    pub kind: ConnectionKind,
    pub message: String,
}

/// Sends one tiny real prompt through the exact endpoint the user
/// configured, and maps failures to the field that is most likely wrong.
pub async fn test_connection(
    http: &reqwest::Client,
    base_url: &str,
    api_key: &str,
    model: &str,
) -> ConnectionResult {
    let url = format!("{}/chat/completions", normalize_base_url(base_url));
    let result = test_at(http, &url, api_key, model).await;
    match result {
        Ok(result) => result,
        Err(message) => ConnectionResult {
            ok: false,
            kind: ConnectionKind::Network,
            message: format!(
                "Cannot reach {url} ({message}). Check the Base URL and your network."
            ),
        },
    }
}

async fn test_at(
    http: &reqwest::Client,
    url: &str,
    api_key: &str,
    model: &str,
) -> Result<ConnectionResult, String> {
    let response = post(http, url)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .header(reqwest::header::AUTHORIZATION, format!("Bearer {api_key}"))
        .timeout(TIMEOUT)
        .json(&json!({
            "model": model,
            "messages": [{ "role": "user", "content": "ping" }],
            "stream": false
        }))
        .send()
        .await
        .map_err(|err| transport_message(&err))?;
    let status = response.status().as_u16();
    let body = response.text().await.unwrap_or_default();
    if (200..300).contains(&status) {
        return Ok(ConnectionResult {
            ok: true,
            kind: ConnectionKind::Ok,
            message: format!("Connection OK — {model} responded."),
        });
    }
    let detail: String = body.chars().take(DETAIL_LIMIT).collect();
    let (kind, message) = match status {
        401 | 403 => (
            ConnectionKind::Auth,
            format!("API key rejected ({status}). Double-check the key. {detail}"),
        ),
        404 => (
            ConnectionKind::NotFound,
            format!("Endpoint not found (404). The Base URL is likely wrong. {detail}"),
        ),
        400 => (
            ConnectionKind::Model,
            format!(
                "Request rejected (400). The model name \"{model}\" is likely wrong for this endpoint. {detail}"
            ),
        ),
        status => (
            ConnectionKind::Server,
            format!("Provider returned {status}. {detail}"),
        ),
    };
    Ok(ConnectionResult {
        ok: false,
        kind,
        message,
    })
}

/// The provider's model IDs, sorted; `None` when the endpoint offers no
/// catalog, and the wizard then asks for the model by hand.
pub async fn fetch_model_ids(
    http: &reqwest::Client,
    base_url: &str,
    api_key: &str,
) -> Option<Vec<String>> {
    let url = format!("{}/models", normalize_base_url(base_url));
    let mut request = get(http, &url).timeout(TIMEOUT);
    if !api_key.is_empty() {
        request = request.header(reqwest::header::AUTHORIZATION, format!("Bearer {api_key}"));
    }
    let response = request.send().await.ok()?;
    if !response.status().is_success() {
        return None;
    }
    let data: Value = response.json().await.ok()?;
    let mut ids: Vec<String> = data
        .get("data")
        .and_then(Value::as_array)?
        .iter()
        .filter_map(|model| model.get("id").and_then(Value::as_str))
        .filter(|id| !id.is_empty())
        .map(str::to_string)
        .collect();
    ids.sort();
    (!ids.is_empty()).then_some(ids)
}

/// A secret in a prompt: enough to recognise it, not enough to copy it.
pub fn mask_secret(secret: &str) -> String {
    let chars: Vec<char> = secret.chars().collect();
    if chars.len() < 8 {
        return "******".to_string();
    }
    let head: String = chars[..3].iter().collect();
    let tail: String = chars[chars.len() - 4..].iter().collect();
    format!("{head}...{tail}")
}

/// Why a wizard stopped before writing anything.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cancelled;

/// One question of the wizard.
#[derive(Debug, Clone)]
pub enum Question {
    /// A choice among `(label, value)` pairs; the default is a value.
    Select {
        message: String,
        choices: Vec<(String, String)>,
        default: Option<String>,
    },
    /// A hidden input: empty means "keep the current one" where there is one.
    Password { message: String },
    /// A free input with a default.
    Input {
        message: String,
        default: Option<String>,
    },
    /// A yes or no.
    Confirm { message: String, default: bool },
}

impl Question {
    #[cfg(test)]
    pub fn message(&self) -> &str {
        match self {
            Question::Select { message, .. }
            | Question::Password { message }
            | Question::Input { message, .. }
            | Question::Confirm { message, .. } => message,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    Choice(String),
    Text(String),
    Flag(bool),
}

pub type AnswerFuture<'a> = Pin<Box<dyn Future<Output = Result<Answer, Cancelled>> + Send + 'a>>;

/// What the wizard asks its questions through. The terminal implementation
/// draws them with `inquire`; a test scripts them.
pub trait Prompter: Send {
    fn ask(&mut self, question: Question) -> AnswerFuture<'_>;
}

/// The terminal's prompts. Any failure — no terminal, Esc, Ctrl+C — ends
/// the wizard.
pub struct Terminal;

impl Prompter for Terminal {
    fn ask(&mut self, question: Question) -> AnswerFuture<'_> {
        Box::pin(async move {
            // A terminal reads keys through the console, so a closed or
            // redirected standard input would make the prompt wait for ever.
            if !std::io::stdin().is_terminal() {
                return Err(Cancelled);
            }
            tokio::task::spawn_blocking(move || ask_terminal(question))
                .await
                .unwrap_or(Err(Cancelled))
        })
    }
}

/// The value behind a choice's label.
fn labels_of(choices: &[(String, String)], label: &str) -> Option<String> {
    choices
        .iter()
        .find(|(candidate, _)| candidate == label)
        .map(|(_, value)| value.clone())
}

fn ask_terminal(question: Question) -> Result<Answer, Cancelled> {
    use inquire::InquireError;
    // No terminal, Esc or Ctrl+C: the wizard ends either way.
    let cancelled = |_: InquireError| Cancelled;
    match question {
        Question::Select {
            message,
            choices,
            default,
        } => {
            let labels: Vec<String> = choices.iter().map(|(label, _)| label.clone()).collect();
            let mut prompt = inquire::Select::new(&message, labels);
            if let Some(index) = default.and_then(|value| {
                choices
                    .iter()
                    .position(|(_, candidate)| candidate == &value)
            }) {
                prompt = prompt.with_starting_cursor(index);
            }
            let chosen = prompt.prompt().map_err(cancelled)?;
            Ok(Answer::Choice(
                labels_of(&choices, &chosen).unwrap_or_default(),
            ))
        }
        Question::Password { message } => Ok(Answer::Text(
            inquire::Password::new(&message)
                .without_confirmation()
                .prompt()
                .map_err(cancelled)?,
        )),
        Question::Input { message, default } => {
            let kept = default.clone().unwrap_or_default();
            let mut prompt = inquire::Text::new(&message);
            if default.is_some() {
                prompt = prompt.with_default(&kept);
            }
            Ok(Answer::Text(prompt.prompt().map_err(cancelled)?))
        }
        Question::Confirm { message, default } => Ok(Answer::Flag(
            inquire::Confirm::new(&message)
                .with_default(default)
                .prompt()
                .map_err(cancelled)?,
        )),
    }
}

/// The files the wizard reads and writes.
#[derive(Debug, Clone)]
pub struct SetupPaths {
    /// `~/.autoclaw/setting.json`.
    pub global_file: PathBuf,
    /// `./.autoclaw/setting.json`.
    pub project_file: PathBuf,
}

impl SetupPaths {
    /// `project` writes the project config; otherwise the global one.
    pub fn target_file(&self, project: bool) -> PathBuf {
        if project {
            self.project_file.clone()
        } else {
            self.global_file.clone()
        }
    }
}

/// The key, the address and the model the wizard will save.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Connection {
    api_key: String,
    base_url: String,
    model: String,
}

/// The files the wizard uses on this machine.
pub fn setup_paths() -> SetupPaths {
    SetupPaths {
        global_file: crate::config::global_config_file(),
        project_file: crate::config::local_config_file(),
    }
}

/// Asks for the key, the address and the model, offering the provider's
/// own catalog before a hand-typed name.
async fn ask_connection(
    prompter: &mut dyn Prompter,
    current: &AppConfig,
    preset: Option<&'static ProviderPreset>,
    http: &reqwest::Client,
) -> Result<Connection, Cancelled> {
    let default_key = current.string("apiKey").unwrap_or_default();
    let default_base = current
        .string("baseUrl")
        .or_else(|| preset.map(|p| p.base_url.to_string()))
        .unwrap_or_else(|| "https://api.openai.com/v1".to_string());
    let default_model = current
        .string("model")
        .or_else(|| preset.map(|p| p.default_model.to_string()))
        .unwrap_or_else(|| DEFAULT_MODEL.to_string());
    loop {
        let key_message = if !default_key.is_empty() {
            format!(
                "Enter API Key (Leave empty to keep {}):",
                mask_secret(&default_key)
            )
        } else {
            format!(
                "Enter API Key{}:",
                preset
                    .and_then(|p| p.api_key_env)
                    .map(|env| format!(" (or set {env} in your environment)"))
                    .unwrap_or_default()
            )
        };
        let typed = text(
            prompter,
            Question::Password {
                message: key_message,
            },
        )
        .await?;
        if typed.is_empty() && default_key.is_empty() {
            println!("{}", ui::red("API Key cannot be empty."));
            continue;
        }
        let api_key = if typed.is_empty() {
            default_key.clone()
        } else {
            typed
        };
        let typed_base = text(
            prompter,
            Question::Input {
                message: "Enter API Base URL:".to_string(),
                default: Some(default_base.clone()),
            },
        )
        .await?;
        let base_url = normalize_base_url(&typed_base);

        // Prefer the provider's own catalog over guessing model names.
        println!("{}", ui::dim("Fetching available models..."));
        let ids = fetch_model_ids(http, &base_url, &api_key).await;
        let model = match ids {
            Some(ids) => {
                println!("{}", ui::dim(format!("Found {} models.", ids.len())));
                let mut choices = vec![("✎ Enter manually".to_string(), MANUAL.to_string())];
                choices.extend(ids.iter().map(|id| (id.clone(), id.clone())));
                let default = ids.contains(&default_model).then(|| default_model.clone());
                let picked = choice(
                    prompter,
                    Question::Select {
                        message: "Select default Model:".to_string(),
                        choices,
                        default,
                    },
                )
                .await?;
                if picked == MANUAL {
                    text(
                        prompter,
                        Question::Input {
                            message: "Enter default Model:".to_string(),
                            default: Some(default_model.clone()),
                        },
                    )
                    .await?
                } else {
                    picked
                }
            }
            None => {
                text(
                    prompter,
                    Question::Input {
                        message: "Enter default Model (catalog unavailable):".to_string(),
                        default: Some(default_model.clone()),
                    },
                )
                .await?
            }
        };
        return Ok(Connection {
            api_key,
            base_url,
            model,
        });
    }
}

/// The value of the "enter it by hand" choice of the model list.
const MANUAL: &str = "__manual__";

async fn text(prompter: &mut dyn Prompter, question: Question) -> Result<String, Cancelled> {
    match prompter.ask(question).await? {
        Answer::Text(text) => Ok(text.trim().to_string()),
        _ => Err(Cancelled),
    }
}

async fn choice(prompter: &mut dyn Prompter, question: Question) -> Result<String, Cancelled> {
    match prompter.ask(question).await? {
        Answer::Choice(value) => Ok(value),
        _ => Err(Cancelled),
    }
}

async fn flag(prompter: &mut dyn Prompter, question: Question) -> Result<bool, Cancelled> {
    match prompter.ask(question).await? {
        Answer::Flag(flag) => Ok(flag),
        _ => Err(Cancelled),
    }
}

/// A password: typed, or the current one when nothing was typed.
/// A password: typed, or the current one when nothing was typed. The
/// message is the whole prompt; a `current` secret is kept by leaving the
/// input empty.
async fn secret(
    prompter: &mut dyn Prompter,
    label: &str,
    current: Option<String>,
    extra: &str,
) -> Result<String, Cancelled> {
    let message = match &current {
        Some(current) => {
            let extra = if extra.is_empty() {
                String::new()
            } else {
                format!(", {extra}")
            };
            format!(
                "{label} (Leave empty to keep {}{extra}):",
                mask_secret(current)
            )
        }
        None => {
            let extra = if extra.is_empty() {
                String::new()
            } else {
                format!(" ({extra})")
            };
            format!("{label}{extra}:")
        }
    };
    let typed = text(prompter, Question::Password { message }).await?;
    Ok(if typed.is_empty() {
        current.unwrap_or_default()
    } else {
        typed
    })
}

impl From<Cancelled> for SetupError {
    fn from(_: Cancelled) -> Self {
        SetupError::Cancelled
    }
}

/// Why the wizard did not write a configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SetupError {
    /// The user left, or there is no terminal to ask on.
    Cancelled,
    /// The file could not be written.
    Write(String),
}

/// Runs the wizard and returns the file it wrote. `project` saves to the
/// project config instead of the global one.
pub async fn run_setup(
    prompter: &mut dyn Prompter,
    paths: &SetupPaths,
    project: bool,
    http: &reqwest::Client,
) -> Result<PathBuf, SetupError> {
    let target_file = paths.target_file(project);
    println!("{}", ui::bold_cyan("AutoClaw Setup Wizard 🦞\n"));
    println!(
        "{}",
        ui::dim(format!(
            "Config will be saved to: {}",
            target_file.display()
        ))
    );

    // The current values are the defaults. For the global target the
    // global values win over the project's; for the project target the
    // project's do, as at run time.
    let global = load_json_config(&paths.global_file);
    let local = load_json_config(&paths.project_file);
    let (existing, first, second) = if project {
        (&local, &global, &local)
    } else {
        (&global, &local, &global)
    };
    let mut current = first.clone();
    current.merge_from(second);

    let mut choices: Vec<(String, String)> = provider_names()
        .iter()
        .map(|name| {
            let preset = resolve_provider(Some(name)).expect("a preset by its own name");
            (format!("{} ({name})", preset.label), (*name).to_string())
        })
        .collect();
    choices.push((
        "Custom OpenAI-compatible endpoint".to_string(),
        "custom".to_string(),
    ));
    let provider = choice(
        prompter,
        Question::Select {
            message: "Select your LLM provider:".to_string(),
            choices,
            default: Some(
                current
                    .string("provider")
                    .unwrap_or_else(|| "openai".to_string()),
            ),
        },
    )
    .await?;
    let preset = resolve_provider((provider != "custom").then_some(provider.as_str()));

    // The connection is asked for in a loop with a live test, so typos
    // never make it into the saved file.
    let mut connection = ask_connection(prompter, &current, preset, http).await?;
    println!(
        "{}",
        ui::dim(
            "Running connection test (sends one tiny prompt — normal provider billing applies)..."
        )
    );
    let mut test = test_connection(
        http,
        &connection.base_url,
        &connection.api_key,
        &connection.model,
    )
    .await;
    while !test.ok {
        println!("\n{}", ui::red(format!("✗ {}", test.message)));
        let next = choice(
            prompter,
            Question::Select {
                message: "Connection test failed. What next?".to_string(),
                choices: vec![
                    (
                        "Re-enter API key / Base URL / model".to_string(),
                        "edit".to_string(),
                    ),
                    ("Test again".to_string(), "retry".to_string()),
                    (
                        "Save anyway (e.g. the provider is temporarily down)".to_string(),
                        "save".to_string(),
                    ),
                ],
                default: Some("edit".to_string()),
            },
        )
        .await?;
        if next == "save" {
            break;
        }
        if next == "edit" {
            connection = ask_connection(prompter, &current, preset, http).await?;
        }
        println!("{}", ui::dim("Running connection test..."));
        test = test_connection(
            http,
            &connection.base_url,
            &connection.api_key,
            &connection.model,
        )
        .await;
    }
    if test.ok {
        println!("{}", ui::green("✓ Connection test passed."));
    }

    let has = |key: &str| current.string(key);
    let configure_image = flag(
        prompter,
        Question::Confirm {
            message: match has("imageApiKey") {
                Some(key) => format!(
                    "Do you want to reconfigure Image Generation (DALL-E)? (current: {})",
                    mask_secret(&key)
                ),
                None => "Do you want to configure a separate Image Generation Service (DALL-E)?"
                    .to_string(),
            },
            default: false,
        },
    )
    .await?;
    let configure_email = flag(
        prompter,
        Question::Confirm {
            message: match (has("smtpUser"), has("smtpHost")) {
                (Some(user), Some(host)) => {
                    format!("Do you want to reconfigure Email (SMTP)? (current: {user}@{host})")
                }
                _ => "Do you want to configure the Email Tool (SMTP)?".to_string(),
            },
            default: false,
        },
    )
    .await?;
    let configure_search = flag(
        prompter,
        Question::Confirm {
            message: match has("tavilyApiKey") {
                Some(key) => format!(
                    "Do you want to reconfigure Web Search (Tavily)? (current: {})",
                    mask_secret(&key)
                ),
                None => "Do you want to configure Web Search (Tavily)?".to_string(),
            },
            default: false,
        },
    )
    .await?;
    let configure_notify = flag(
        prompter,
        Question::Confirm {
            message: "Do you want to configure Group Bots (Feishu/DingTalk/WeCom)?".to_string(),
            default: false,
        },
    )
    .await?;

    // The target file keeps the keys the wizard does not manage.
    let mut config = existing.clone();
    config.set("apiKey", connection.api_key.clone());
    config.set("baseUrl", connection.base_url.clone());
    config.set("model", connection.model.clone());
    if preset.is_some() {
        config.set("provider", provider.clone());
    } else {
        config.values.remove("provider");
    }

    if configure_image {
        let api_key = secret(
            prompter,
            "Enter Image Service API Key",
            has("imageApiKey"),
            "or leave empty to use main API key",
        )
        .await?;
        let base_url = text(
            prompter,
            Question::Input {
                message: "Enter Image Service Base URL:".to_string(),
                default: Some(
                    has("imageBaseUrl")
                        .or_else(|| has("baseUrl"))
                        .unwrap_or_else(|| "https://api.openai.com/v1".to_string()),
                ),
            },
        )
        .await?;
        let model = text(
            prompter,
            Question::Input {
                message: "Default Image Model:".to_string(),
                default: Some(has("imageModel").unwrap_or_else(|| "dall-e-3".to_string())),
            },
        )
        .await?;
        config.set_non_empty("imageApiKey", Some(api_key));
        config.set_non_empty("imageBaseUrl", Some(base_url));
        config.set_non_empty("imageModel", Some(model));
    }

    if configure_email {
        let host = text(
            prompter,
            Question::Input {
                message: "SMTP Host:".to_string(),
                default: has("smtpHost"),
            },
        )
        .await?;
        let port = text(
            prompter,
            Question::Input {
                message: "SMTP Port:".to_string(),
                default: Some(has("smtpPort").unwrap_or_else(|| "587".to_string())),
            },
        )
        .await?;
        let user = text(
            prompter,
            Question::Input {
                message: "SMTP Username:".to_string(),
                default: has("smtpUser"),
            },
        )
        .await?;
        let pass = secret(prompter, "SMTP Password", has("smtpPass"), "").await?;
        let mut from = text(
            prompter,
            Question::Input {
                message: "Sender Email Address (From):".to_string(),
                default: Some(has("smtpFrom").unwrap_or_else(|| user.clone())),
            },
        )
        .await?;
        if from.is_empty() {
            from = user.clone();
        }
        config.set_non_empty("smtpHost", Some(host));
        config.set_non_empty("smtpPort", Some(port));
        config.set_non_empty("smtpUser", Some(user));
        config.set_non_empty("smtpPass", Some(pass));
        config.set_non_empty("smtpFrom", Some(from));
    }

    if configure_search {
        let api_key = secret(
            prompter,
            "Tavily API Key (Free at tavily.com)",
            has("tavilyApiKey"),
            "",
        )
        .await?;
        config.set_non_empty("tavilyApiKey", Some(api_key));
    }

    if configure_notify {
        let feishu = secret(
            prompter,
            "Feishu Webhook (Optional)",
            has("feishuWebhook"),
            "",
        )
        .await?;
        let feishu_keyword = text(
            prompter,
            Question::Input {
                message: "Feishu Security Keyword (Optional):".to_string(),
                default: has("feishuKeyword"),
            },
        )
        .await?;
        let dingtalk = secret(
            prompter,
            "DingTalk Webhook (Optional)",
            has("dingtalkWebhook"),
            "",
        )
        .await?;
        let dingtalk_keyword = text(
            prompter,
            Question::Input {
                message: "DingTalk Security Keyword (Optional):".to_string(),
                default: has("dingtalkKeyword"),
            },
        )
        .await?;
        let wecom = secret(
            prompter,
            "WeCom Webhook (Optional)",
            has("wecomWebhook"),
            "",
        )
        .await?;
        let wecom_keyword = text(
            prompter,
            Question::Input {
                message: "WeCom Security Keyword (Optional):".to_string(),
                default: has("wecomKeyword"),
            },
        )
        .await?;
        config.set_non_empty("feishuWebhook", Some(feishu));
        config.set_non_empty("feishuKeyword", Some(feishu_keyword));
        config.set_non_empty("dingtalkWebhook", Some(dingtalk));
        config.set_non_empty("dingtalkKeyword", Some(dingtalk_keyword));
        config.set_non_empty("wecomWebhook", Some(wecom));
        config.set_non_empty("wecomKeyword", Some(wecom_keyword));
    }

    write_config(&target_file, &config).map_err(SetupError::Write)?;
    println!(
        "\n{}",
        ui::green(format!(
            "✅ Configuration saved to {}",
            target_file.display()
        ))
    );
    println!(
        "{}",
        ui::dim(format!(
            "   provider: {}  |  baseUrl: {}  |  model: {}",
            provider, connection.base_url, connection.model
        ))
    );
    println!(
        "{}",
        ui::dim(format!(
            "   connection test: {}",
            if test.ok {
                "passed ✓"
            } else {
                "skipped (saved without a passing test)"
            }
        ))
    );
    println!(
        "{}",
        ui::cyan("You can now run 'autoclaw' to start using the agent.")
    );
    Ok(target_file)
}

/// Writes the configuration with two-space indentation, readable by its
/// owner only.
fn write_config(path: &Path, config: &AppConfig) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|err| err.to_string())?;
    }
    let json = serde_json::to_string_pretty(&Value::Object(config.values.clone()))
        .map_err(|err| err.to_string())?;
    std::fs::write(path, json + "\n").map_err(|err| err.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
            .map_err(|err| err.to_string())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testsupport::MockHttp;
    use serde_json::json;
    use std::collections::VecDeque;
    use std::sync::Arc;

    #[test]
    fn base_urls_get_a_scheme_and_lose_trailing_slashes() {
        assert_eq!(
            normalize_base_url(" api.example.com/v1 "),
            "https://api.example.com/v1"
        );
        assert_eq!(
            normalize_base_url("https://api.deepseek.com/v1/"),
            "https://api.deepseek.com/v1"
        );
        assert_eq!(
            normalize_base_url("http://localhost:11434/v1//"),
            "http://localhost:11434/v1"
        );
        assert_eq!(normalize_base_url("HTTPS://X.Y"), "HTTPS://X.Y");
        // The slashes of the added scheme go too, as in the wizard of 1.3.8.
        assert_eq!(normalize_base_url(""), "https:");
    }

    #[test]
    fn secrets_are_masked_for_prompts() {
        assert_eq!(mask_secret("sk-test-key-123"), "sk-...-123");
        assert_eq!(mask_secret("short"), "******");
        assert_eq!(mask_secret(""), "******");
        assert_eq!(mask_secret("秘钥秘钥秘钥"), "******");
    }

    /// A mock provider answering `/chat/completions` with `chat_status`
    /// and `/models` with a small catalog.
    async fn provider(chat_status: u16, chat_body: &'static str) -> MockHttp {
        MockHttp::start(move |recorded| {
            if recorded.path == "/v1/models" {
                return (
                    200,
                    json!({ "data": [{ "id": "model-b" }, { "id": "model-a" }, { "nope": 1 }, { "id": "" }] })
                        .to_string()
                        .into_bytes(),
                );
            }
            (chat_status, chat_body.as_bytes().to_vec())
        })
        .await
    }

    #[tokio::test]
    async fn a_connection_test_passes_on_success() {
        let mock = provider(200, "{}").await;
        let http = reqwest::Client::new();
        let result =
            test_connection(&http, &format!("{}/v1/", mock.base_url), "sk-key", "m1").await;
        assert_eq!(result.kind, ConnectionKind::Ok);
        assert!(result.ok, "{}", result.message);
        assert_eq!(result.message, "Connection OK — m1 responded.");

        let requests = mock.requests().await;
        assert_eq!(requests[0].method, "POST");
        assert_eq!(requests[0].path, "/v1/chat/completions");
        assert_eq!(requests[0].header("authorization"), Some("Bearer sk-key"));
        assert_eq!(requests[0].header("content-type"), Some("application/json"));
        assert_eq!(
            requests[0].json(),
            json!({ "model": "m1", "messages": [{ "role": "user", "content": "ping" }], "stream": false })
        );
    }

    #[tokio::test]
    async fn failures_point_at_the_field_that_is_likely_wrong() {
        let http = reqwest::Client::new();
        let cases: [(u16, &'static str, ConnectionKind, &str); 5] = [
            (401, "bad key", ConnectionKind::Auth, "API key rejected (401). Double-check the key. bad key"),
            (403, "", ConnectionKind::Auth, "API key rejected (403). Double-check the key. "),
            (404, "nope", ConnectionKind::NotFound, "Endpoint not found (404). The Base URL is likely wrong. nope"),
            (400, "model not exist", ConnectionKind::Model, "Request rejected (400). The model name \"wrong-model\" is likely wrong for this endpoint. model not exist"),
            (500, "boom", ConnectionKind::Server, "Provider returned 500. boom"),
        ];
        for (status, body, kind, message) in cases {
            let mock = provider(status, body).await;
            let model = if kind == ConnectionKind::Model {
                "wrong-model"
            } else {
                "m1"
            };
            let result = test_connection(&http, &mock.base_url, "k", model).await;
            assert!(!result.ok);
            assert_eq!(result.kind, kind, "{status}");
            assert_eq!(result.message, message, "{status}");
        }
    }

    #[tokio::test]
    async fn an_unreachable_endpoint_is_a_network_problem() {
        let http = reqwest::Client::new();
        let result = test_connection(&http, "http://127.0.0.1:9/v1", "k", "m1").await;
        assert_eq!(result.kind, ConnectionKind::Network);
        assert!(!result.ok);
        assert!(
            result
                .message
                .starts_with("Cannot reach http://127.0.0.1:9/v1/chat/completions (connection failed). Check the Base URL and your network."),
            "{}",
            result.message
        );
    }

    #[tokio::test]
    async fn the_model_catalog_is_sorted_and_filtered() {
        let mock = provider(200, "{}").await;
        let http = reqwest::Client::new();
        assert_eq!(
            fetch_model_ids(&http, &base(&mock), "k").await,
            Some(vec!["model-a".to_string(), "model-b".to_string()])
        );
        assert_eq!(mock.requests().await[0].path, "/v1/models");
        assert_eq!(
            mock.requests().await[0].header("authorization"),
            Some("Bearer k")
        );
    }

    #[tokio::test]
    async fn no_catalog_means_no_model_list() {
        for (status, body) in [
            (404, "{}"),
            (200, r#"{"weird": true}"#),
            (200, r#"{"data": [{"nope": 1}]}"#),
            (200, r#"{"data": "not a list"}"#),
            (200, "not json"),
        ] {
            let mock = MockHttp::start(move |_| (status, body.as_bytes().to_vec())).await;
            let http = reqwest::Client::new();
            assert_eq!(
                fetch_model_ids(&http, &mock.base_url, "k").await,
                None,
                "{status} {body}"
            );
        }
        let http = reqwest::Client::new();
        assert_eq!(
            fetch_model_ids(&http, "http://127.0.0.1:9", "k").await,
            None
        );
    }

    /// A mock whose connection test fails until `failures` calls have been
    /// made; the catalog is always there.
    async fn flaky_provider(failures: usize) -> MockHttp {
        let failures = Arc::new(std::sync::Mutex::new(failures));
        MockHttp::start(move |recorded| {
            if recorded.path == "/v1/models" {
                return (
                    200,
                    json!({ "data": [{ "id": "model-a" }, { "id": "model-b" }] })
                        .to_string()
                        .into_bytes(),
                );
            }
            let failing = {
                let mut left = failures.lock().unwrap();
                let failing = *left > 0;
                *left = left.saturating_sub(1);
                failing
            };
            if failing {
                (401, "rejected".as_bytes().to_vec())
            } else {
                (200, b"{}".to_vec())
            }
        })
        .await
    }

    /// Answers the wizard's questions in order and remembers what it was
    /// asked.
    struct Scripted {
        answers: VecDeque<Result<Answer, Cancelled>>,
        asked: Vec<String>,
    }

    impl Scripted {
        fn new(answers: Vec<Result<Answer, Cancelled>>) -> Scripted {
            Scripted {
                answers: answers.into(),
                asked: Vec::new(),
            }
        }

        fn choice(value: &str) -> Result<Answer, Cancelled> {
            Ok(Answer::Choice(value.to_string()))
        }

        fn typed(value: &str) -> Result<Answer, Cancelled> {
            Ok(Answer::Text(value.to_string()))
        }

        fn flag(value: bool) -> Result<Answer, Cancelled> {
            Ok(Answer::Flag(value))
        }
    }

    impl Prompter for Scripted {
        fn ask(&mut self, question: Question) -> AnswerFuture<'_> {
            self.asked.push(question.message().to_string());
            let answer = self.answers.pop_front().unwrap_or(Err(Cancelled));
            // Like the terminal, an empty input means its default.
            let answer = match (answer, &question) {
                (
                    Ok(Answer::Text(text)),
                    Question::Input {
                        default: Some(default),
                        ..
                    },
                ) if text.is_empty() => Ok(Answer::Text(default.clone())),
                (answer, _) => answer,
            };
            Box::pin(async move { answer })
        }
    }

    /// The base URL of a mock that answers under `/v1`.
    fn base(mock: &MockHttp) -> String {
        format!("{}/v1", mock.base_url)
    }

    fn paths_in(dir: &Path) -> SetupPaths {
        SetupPaths {
            global_file: dir.join("home").join("setting.json"),
            project_file: dir.join("project").join("setting.json"),
        }
    }

    fn saved(paths: &SetupPaths, project: bool) -> AppConfig {
        load_json_config(&paths.target_file(project))
    }

    /// The answers of the connection part for a provider with a catalog.
    fn connection_answers(base_url: &str) -> Vec<Result<Answer, Cancelled>> {
        vec![
            Scripted::typed("sk-new-key-123"),
            Scripted::typed(base_url),
            Scripted::choice("model-a"),
        ]
    }

    #[tokio::test]
    async fn the_wizard_saves_a_tested_connection() {
        let mock = flaky_provider(0).await;
        let dir = tempfile::tempdir().unwrap();
        let paths = paths_in(dir.path());
        let mut prompter = Scripted::new({
            let mut answers = vec![Scripted::choice("deepseek")];
            answers.extend(connection_answers(&base(&mock)));
            answers.extend(std::iter::repeat_with(|| Scripted::flag(false)).take(4));
            answers
        });
        let written = run_setup(&mut prompter, &paths, false, &reqwest::Client::new())
            .await
            .unwrap();
        assert_eq!(written, paths.global_file);

        let config = saved(&paths, false);
        assert_eq!(config.string("apiKey").as_deref(), Some("sk-new-key-123"));
        assert_eq!(
            config.string("baseUrl").as_deref(),
            Some(base(&mock).as_str())
        );
        assert_eq!(config.string("model").as_deref(), Some("model-a"));
        assert_eq!(config.string("provider").as_deref(), Some("deepseek"));
        assert!(config.get("tavilyApiKey").is_none(), "{:?}", config.values);

        assert_eq!(
            prompter.asked,
            [
                "Select your LLM provider:",
                "Enter API Key (or set DEEPSEEK_API_KEY in your environment):",
                "Enter API Base URL:",
                "Select default Model:",
                "Do you want to configure a separate Image Generation Service (DALL-E)?",
                "Do you want to configure the Email Tool (SMTP)?",
                "Do you want to configure Web Search (Tavily)?",
                "Do you want to configure Group Bots (Feishu/DingTalk/WeCom)?",
            ]
        );
        let raw = std::fs::read_to_string(&paths.global_file).unwrap();
        assert!(
            raw.starts_with("{\n  \"apiKey\": \"sk-new-key-123\",\n"),
            "{raw}"
        );
    }

    #[tokio::test]
    async fn a_failed_test_can_be_retried_edited_or_skipped() {
        // One failure, then "Test again".
        let mock = flaky_provider(1).await;
        let dir = tempfile::tempdir().unwrap();
        let paths = paths_in(dir.path());
        let mut prompter = Scripted::new({
            let mut answers = vec![Scripted::choice("custom")];
            answers.extend(connection_answers(&base(&mock)));
            answers.push(Scripted::choice("retry"));
            answers.extend(std::iter::repeat_with(|| Scripted::flag(false)).take(4));
            answers
        });
        run_setup(&mut prompter, &paths, false, &reqwest::Client::new())
            .await
            .unwrap();
        assert_eq!(saved(&paths, false).string("provider"), None);
        assert_eq!(
            mock.requests()
                .await
                .iter()
                .filter(|r| r.path == "/v1/chat/completions")
                .count(),
            2
        );
        assert!(prompter
            .asked
            .contains(&"Connection test failed. What next?".to_string()));

        // The test fails once and "Re-enter" is chosen: the connection is
        // asked for again and the next test passes.
        let mock = flaky_provider(1).await;
        let dir = tempfile::tempdir().unwrap();
        let paths = paths_in(dir.path());
        let mut answers = vec![Scripted::choice("custom")];
        answers.extend(connection_answers(&base(&mock)));
        answers.push(Scripted::choice("edit"));
        answers.extend(connection_answers(&base(&mock)));
        answers.extend(vec![Scripted::flag(false); 4]);
        let mut prompter = Scripted::new(answers);
        run_setup(&mut prompter, &paths, false, &reqwest::Client::new())
            .await
            .unwrap();
        assert_eq!(
            prompter
                .asked
                .iter()
                .filter(|question| *question == "Enter API Base URL:")
                .count(),
            2
        );
        assert_eq!(
            saved(&paths, false).string("model").as_deref(),
            Some("model-a")
        );

        // A provider that is down: "Save anyway" writes what was typed.
        let mock = flaky_provider(5).await;
        let dir = tempfile::tempdir().unwrap();
        let paths = paths_in(dir.path());
        let mut answers = vec![Scripted::choice("custom")];
        answers.extend(connection_answers(&base(&mock)));
        answers.push(Scripted::choice("save"));
        answers.extend(vec![Scripted::flag(false); 4]);
        let mut prompter = Scripted::new(answers);
        run_setup(&mut prompter, &paths, false, &reqwest::Client::new())
            .await
            .unwrap();
        assert_eq!(
            saved(&paths, false).string("baseUrl").as_deref(),
            Some(base(&mock).as_str())
        );
    }

    #[tokio::test]
    async fn an_empty_key_is_asked_for_again() {
        let mock = flaky_provider(0).await;
        let dir = tempfile::tempdir().unwrap();
        let paths = paths_in(dir.path());
        let mut prompter = Scripted::new({
            let mut answers = vec![Scripted::choice("custom"), Scripted::typed("")];
            answers.extend(connection_answers(&base(&mock)));
            answers.extend(std::iter::repeat_with(|| Scripted::flag(false)).take(4));
            answers
        });
        run_setup(&mut prompter, &paths, false, &reqwest::Client::new())
            .await
            .unwrap();
        assert_eq!(prompter.asked[1], "Enter API Key:");
        assert_eq!(prompter.asked[2], "Enter API Key:");
    }

    #[tokio::test]
    async fn optional_services_keep_their_current_secrets_and_unmanaged_keys() {
        let mock = flaky_provider(0).await;
        let dir = tempfile::tempdir().unwrap();
        let paths = paths_in(dir.path());
        std::fs::create_dir_all(paths.global_file.parent().unwrap()).unwrap();
        std::fs::write(
            &paths.global_file,
            json!({
                "apiKey": "old-key-123456",
                "model": "model-b",
                "provider": "openai",
                "maxSteps": 50,
                "tavilyApiKey": "tvly-old-123456",
                "smtpHost": "smtp.example.com",
                "smtpUser": "mailer",
                "feishuWebhook": "https://hook.example/old",
                "imageApiKey": "img-old-123456"
            })
            .to_string(),
        )
        .unwrap();
        let mut prompter = Scripted::new({
            let mut answers = vec![Scripted::choice("custom")];
            answers.extend(connection_answers(&base(&mock)));
            // All four services are asked about first.
            answers.extend(std::iter::repeat_with(|| Scripted::flag(true)).take(4));
            answers.extend([
                // image: keep the key, new address and model
                Scripted::typed(""),
                Scripted::typed("https://images.example/v1"),
                Scripted::typed("dall-e-3"),
                // email: new host and password, port and sender by default
                Scripted::typed("mail.example.com"),
                Scripted::typed(""),
                Scripted::typed("mailer"),
                Scripted::typed("mail-pass-123"),
                Scripted::typed(""),
                // search: keep
                Scripted::typed(""),
                // bots: keep the Feishu hook, set a keyword, add a DingTalk one
                Scripted::typed(""),
                Scripted::typed("hello"),
                Scripted::typed("https://oapi.dingtalk.com/robot/send?access_token=abc"),
                Scripted::typed(""),
                Scripted::typed(""),
                Scripted::typed(""),
            ]);
            answers
        });
        run_setup(&mut prompter, &paths, false, &reqwest::Client::new())
            .await
            .unwrap();
        let config = saved(&paths, false);
        assert_eq!(config.string("apiKey").as_deref(), Some("sk-new-key-123"));
        assert_eq!(
            config.get("maxSteps"),
            Some(&json!(50)),
            "an unmanaged key survives"
        );
        assert_eq!(config.get("provider"), None, "custom has no provider");
        assert_eq!(
            config.string("imageApiKey").as_deref(),
            Some("img-old-123456")
        );
        assert_eq!(
            config.string("imageBaseUrl").as_deref(),
            Some("https://images.example/v1")
        );
        assert_eq!(config.string("imageModel").as_deref(), Some("dall-e-3"));
        assert_eq!(
            config.string("smtpHost").as_deref(),
            Some("mail.example.com")
        );
        assert_eq!(config.string("smtpPort").as_deref(), Some("587"));
        assert_eq!(config.string("smtpUser").as_deref(), Some("mailer"));
        assert_eq!(config.string("smtpPass").as_deref(), Some("mail-pass-123"));
        assert_eq!(
            config.string("smtpFrom").as_deref(),
            Some("mailer"),
            "the user is the sender by default"
        );
        assert_eq!(
            config.string("tavilyApiKey").as_deref(),
            Some("tvly-old-123456")
        );
        assert_eq!(
            config.string("feishuWebhook").as_deref(),
            Some("https://hook.example/old")
        );
        assert_eq!(config.string("feishuKeyword").as_deref(), Some("hello"));
        assert_eq!(
            config.string("dingtalkWebhook").as_deref(),
            Some("https://oapi.dingtalk.com/robot/send?access_token=abc")
        );
        assert!(config.get("wecomWebhook").is_none());

        // The prompts say which secret is kept, and never show it whole.
        let prompts = prompter
            .asked
            .iter()
            .find(|q| q.starts_with("Enter Image Service API Key"))
            .unwrap();
        assert_eq!(
            *prompts,
            "Enter Image Service API Key (Leave empty to keep img...3456, or leave empty to use main API key):"
        );
        assert!(
            prompter.asked.contains(&"SMTP Password:".to_string()),
            "{:?}",
            prompter.asked
        );
        assert!(
            prompter.asked.iter().any(|q| q
                == "Do you want to reconfigure Email (SMTP)? (current: mailer@smtp.example.com)"),
            "{:?}",
            prompter.asked
        );
        assert!(
            !prompter.asked.iter().any(|q| q.contains("old-key-123456")),
            "{:?}",
            prompter.asked
        );
    }

    #[tokio::test]
    async fn a_project_setup_writes_the_project_file() {
        let mock = flaky_provider(0).await;
        let dir = tempfile::tempdir().unwrap();
        let paths = paths_in(dir.path());
        std::fs::create_dir_all(paths.global_file.parent().unwrap()).unwrap();
        std::fs::write(
            &paths.global_file,
            json!({ "apiKey": "global-key-123456", "model": "model-b" }).to_string(),
        )
        .unwrap();
        let mut prompter = Scripted::new({
            let mut answers = vec![Scripted::choice("custom")];
            answers.extend(connection_answers(&base(&mock)));
            answers.extend(std::iter::repeat_with(|| Scripted::flag(false)).take(4));
            answers
        });
        let written = run_setup(&mut prompter, &paths, true, &reqwest::Client::new())
            .await
            .unwrap();
        assert_eq!(written, paths.project_file);
        assert_eq!(
            saved(&paths, true).string("model").as_deref(),
            Some("model-a")
        );
        assert!(
            saved(&paths, false).string("apiKey").as_deref() == Some("global-key-123456"),
            "the global file is untouched"
        );
    }

    #[tokio::test]
    async fn leaving_the_wizard_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths_in(dir.path());
        let mut prompter = Scripted::new(vec![Scripted::choice("custom"), Err(Cancelled)]);
        let result = run_setup(&mut prompter, &paths, false, &reqwest::Client::new()).await;
        assert_eq!(result.unwrap_err(), SetupError::Cancelled);
        assert!(!paths.global_file.exists());

        // Without answers the wizard stops as well, whatever it was asked.
        let mut prompter = Scripted::new(vec![Scripted::choice("custom")]);
        let result = run_setup(&mut prompter, &paths, false, &reqwest::Client::new()).await;
        assert_eq!(result.unwrap_err(), SetupError::Cancelled);
    }

    #[tokio::test]
    async fn a_file_that_cannot_be_written_is_reported() {
        let mock = flaky_provider(0).await;
        let dir = tempfile::tempdir().unwrap();
        // A file where the configuration directory should be.
        std::fs::write(dir.path().join("home"), "in the way").unwrap();
        let paths = paths_in(dir.path());
        let mut prompter = Scripted::new({
            let mut answers = vec![Scripted::choice("custom")];
            answers.extend(connection_answers(&base(&mock)));
            answers.extend(std::iter::repeat_with(|| Scripted::flag(false)).take(4));
            answers
        });
        let result = run_setup(&mut prompter, &paths, false, &reqwest::Client::new()).await;
        assert!(matches!(result, Err(SetupError::Write(_))), "{result:?}");
    }
}
