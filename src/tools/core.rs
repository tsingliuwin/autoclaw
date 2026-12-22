//! Core tools: shell execution, file read/write and the current time, plus
//! the gates every command-launching tool passes through.

use std::path::Path;
use std::sync::OnceLock;

use serde_json::{json, Value};

use crate::config::{home_dir, AppConfig};
use crate::sandbox;
use crate::shell::{exec_shell_command, ShellExecOptions};
use crate::tools::{ToolEnv, ToolSpec};

const DEFAULT_SHELL_TIMEOUT_MS: f64 = 120_000.0;
const SHELL_MAX_BUFFER: usize = 10 * 1024 * 1024;
/// Bounded reads keep a huge file from exhausting memory or the model
/// context; the agent-level truncation applies on top of this.
const READ_FILE_MAX_BYTES: usize = 1024 * 1024;

// Even with -y, an unattended agent must not execute clearly destructive
// commands — a poisoned tool result (e.g. prompt injection via a web page)
// would otherwise reach the shell directly. Matched commands are refused
// with a message the model can act on; --allow-dangerous overrides.
struct DangerousPattern {
    pattern: &'static str,
    label: &'static str,
}

const DANGEROUS_PATTERNS: &[DangerousPattern] = &[
    DangerousPattern {
        pattern: r"\brm\s+(?:-\w+\s+)*-\w*[rR]\w*[fF]\b",
        label: "rm with recursive+force",
    },
    DangerousPattern {
        pattern: r"\b(?:rd|rmdir|del|erase)\s+/[sS]\b",
        label: "Windows recursive delete (rd/del /s)",
    },
    DangerousPattern {
        pattern: r"(?i)\bRemove-Item\b[^;\n]*-(?:Recurse[^;\n]*Force|Force[^;\n]*Recurse)",
        label: "PowerShell Remove-Item -Recurse -Force",
    },
    DangerousPattern {
        pattern: r"(?i)\b(?:format|diskpart)\b",
        label: "disk format / diskpart",
    },
    DangerousPattern {
        pattern: r"(?i)\bmkfs(?:\.\w+)?\b",
        label: "mkfs",
    },
    DangerousPattern {
        pattern: r"(?i)\bdd\b[^|]*\bof=",
        label: "dd raw write",
    },
    DangerousPattern {
        pattern: r"(?i)(?:>>?|tee)\s*/dev/(?:sd|nvme|hd|vd)[a-z]",
        label: "write to block device",
    },
    DangerousPattern {
        pattern: r"(?i)\b(?:shutdown|reboot|halt|poweroff)\b",
        label: "host power control",
    },
    DangerousPattern {
        pattern: r"(?i)\breg\s+delete\b",
        label: "registry delete",
    },
];

pub fn match_dangerous_pattern(command: &str) -> Option<&'static str> {
    static COMPILED: std::sync::OnceLock<Vec<(regex::Regex, &'static str)>> =
        std::sync::OnceLock::new();
    let compiled = COMPILED.get_or_init(|| {
        DANGEROUS_PATTERNS
            .iter()
            .map(|p| {
                (
                    regex::Regex::new(p.pattern).expect("valid pattern"),
                    p.label,
                )
            })
            .collect()
    });
    compiled
        .iter()
        .find(|(re, _)| re.is_match(command))
        .map(|(_, label)| *label)
}

/// The destructive-command gate shared by every tool that launches a
/// command: a matched command is refused even with --yes unless
/// --allow-dangerous is set. Returns the refusal for the model, or `None`
/// when the command may run.
pub fn destructive_command_refusal(
    command: &str,
    config: &AppConfig,
    not_done: &str,
    log: impl FnOnce(String),
) -> Option<String> {
    if config.truthy("allowDangerous") {
        return None;
    }
    let label = match_dangerous_pattern(command)?;
    log(crate::ui::red(format!("\n[blocked] {label}")));
    Some(format!(
        "Error: command blocked by AutoClaw safety policy (matched: {label}). It was NOT {not_done}. If this task genuinely requires it, the user must restart AutoClaw with --allow-dangerous; otherwise find a safer way to achieve the same goal."
    ))
}

/// An unattended agent reads web pages and repos; a prompt injection must not
/// end up reading AutoClaw's own credential stores (or classic .env files)
/// and exfiltrating them. Blocked for read_file/write_file unless
/// --allow-dangerous. execute_shell_command is not path-restricted here.
pub fn is_sensitive_path(path: &str) -> bool {
    let norm = lexical_normalize(path).to_lowercase();
    let protected = [
        home_dir().join(".autoclaw").join("setting.json"),
        home_dir().join(".autoclaw").join(".env"),
        std::env::current_dir()
            .unwrap_or_else(|_| Path::new(".").to_path_buf())
            .join(".autoclaw")
            .join("setting.json"),
    ];
    if protected
        .iter()
        .any(|p| lexical_normalize(&p.to_string_lossy()).to_lowercase() == norm)
    {
        return true;
    }
    let basename = norm.rsplit(['/', '\\']).next().unwrap_or("");
    basename.starts_with(".env")
}

/// Resolves `.` and `..` segments without touching the filesystem.
fn lexical_normalize(path: &str) -> String {
    let absolute =
        path.starts_with('/') || path.starts_with('\\') || path.as_bytes().get(1) == Some(&b':');
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split(['/', '\\']) {
        match part {
            "" | "." => {}
            ".." => {
                if parts.last().is_some_and(|part| *part != "..") {
                    parts.pop();
                } else if !absolute {
                    // A relative path's leading `..` cannot be resolved here.
                    parts.push("..");
                }
            }
            other => parts.push(other),
        }
    }
    let joined = parts.join("/");
    if absolute {
        // Keep a drive prefix intact ("C:" was split off as its own part).
        let prefixed = if joined.len() == 1 && joined.ends_with(':') {
            format!("{joined}/")
        } else {
            joined
        };
        if path.starts_with('\\') || path.starts_with('/') {
            format!("/{prefixed}")
        } else {
            prefixed
        }
    } else {
        joined
    }
}

fn sensitive_path_block(path: &str, verb: &str) -> String {
    format!(
        "Error: {path} is blocked by AutoClaw safety policy (credential/secret store). It was NOT {verb}. If this task genuinely requires it, restart AutoClaw with --allow-dangerous."
    )
}

use std::error::Error as _;

/// Whether the URL names this machine (`localhost`, `127.0.0.0/8`,
/// `[::1]`). Such requests bypass proxies: the proxy environment variables
/// common on developer machines would otherwise send a local service (or a
/// test double) through the proxy, which cannot reach it.
pub(crate) fn is_loopback_url(url: &str) -> bool {
    let after_scheme = url.split_once("://").map(|(_, rest)| rest).unwrap_or(url);
    let authority = after_scheme.split(['/', '?', '#']).next().unwrap_or("");
    let host = authority
        .rsplit_once(':')
        .map(|(host, _)| host)
        .unwrap_or(authority);
    let host = host.trim_start_matches('[').trim_end_matches(']');
    host.eq_ignore_ascii_case("localhost")
        || host == "::1"
        || host
            .parse::<std::net::Ipv4Addr>()
            .is_ok_and(|ip| ip.is_loopback())
}

/// The client for requests to this machine: no proxy, whatever the
/// environment says.
fn loopback_client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .no_proxy()
            .build()
            .expect("a client without a proxy")
    })
}

/// A POST through the shared client, or through the proxy-free one when the
/// address is this machine's.
pub(crate) fn post(http: &reqwest::Client, url: &str) -> reqwest::RequestBuilder {
    if is_loopback_url(url) {
        loopback_client().post(url)
    } else {
        http.post(url)
    }
}

/// A GET, like [`post`].
pub(crate) fn get(http: &reqwest::Client, url: &str) -> reqwest::RequestBuilder {
    if is_loopback_url(url) {
        loopback_client().get(url)
    } else {
        http.get(url)
    }
}

/// A network failure in a few words, for the tool results: the cause,
/// without the address, which for a webhook carries its token.
pub(crate) fn transport_message(err: &reqwest::Error) -> String {
    if err.is_timeout() {
        return "request timed out".to_string();
    }
    if err.is_connect() {
        return "connection failed".to_string();
    }
    err.source()
        .map(|source| source.to_string())
        .unwrap_or_else(|| "network error".to_string())
}

/// What the confirmation gate decided for a command.
#[derive(Debug, PartialEq, Eq)]
pub enum Confirmation {
    /// --yes is set; the command may run.
    Approved,
    /// Nobody can approve it; carries the message for the model.
    Denied(String),
    /// A terminal is attached; the user has to be asked.
    Ask,
}

/// The confirmation gate shared by every tool that launches a command: --yes
/// approves everything; otherwise a human on an attached terminal is asked,
/// and an unattended run is denied rather than left hanging on a prompt
/// nobody can answer.
pub fn confirm_command_run(env: &ToolEnv, subject: &str) -> Confirmation {
    if env.config.truthy("autoConfirm") {
        env.log(crate::ui::dim(
            "(Auto-confirming command execution due to --yes flag)",
        ));
        return Confirmation::Approved;
    }
    if !env.stdin_is_terminal() {
        return Confirmation::Denied(format!(
            "Denied: this {subject} requires user confirmation, but no interactive terminal is attached. Re-run with --yes (or -y) to allow unattended execution."
        ));
    }
    Confirmation::Ask
}

/// Asks the user on the terminal. Test seams short-circuit the real prompt.
pub async fn ask_confirmation(env: &ToolEnv) -> bool {
    if let Some(answer) = env.confirm_answer {
        return answer;
    }
    tokio::task::spawn_blocking(|| {
        inquire::Confirm::new("Do you want to run this command?")
            .with_default(false)
            .prompt()
            .unwrap_or(false)
    })
    .await
    .unwrap_or(false)
}

/// Resolves the sandbox policy for a command: `Ok(None)` leaves it to the
/// plain shell path, `Ok(Some(launch))` describes a launch under the
/// sandbox or with resource limits, `Err(message)` when the policy cannot
/// be enforced.
pub fn sandboxed_launch(env: &ToolEnv, command: &str) -> Result<Option<sandbox::Launch>, String> {
    let workspace = std::env::current_dir()
        .map_err(|err| format!("Error: cannot determine the working directory: {err}"))?;
    sandbox::plan(&env.config, command, &workspace).map(Some)
}
pub(crate) fn arg_str<'a>(args: &'a Value, key: &str) -> &'a str {
    args.get(key).and_then(Value::as_str).unwrap_or("")
}

/// `config.shellTimeout`, then `AUTOCLOW_SHELL_TIMEOUT`, then the default.
/// Zero, blank and non-numeric values fall through to the next source.
fn shell_timeout_ms(config: &AppConfig) -> u64 {
    let from_env = || {
        std::env::var("AUTOCLOW_SHELL_TIMEOUT")
            .ok()
            .and_then(|v| v.trim().parse::<f64>().ok())
    };
    [config.number("shellTimeout"), from_env()]
        .into_iter()
        .flatten()
        .find(|ms| ms.is_finite() && *ms > 0.0)
        .map(|ms| ms as u64)
        .unwrap_or(DEFAULT_SHELL_TIMEOUT_MS as u64)
}

pub static SHELL_TOOL: ToolSpec = ToolSpec {
    module_name: "Shell Execution",
    function_name: "execute_shell_command",
    definition: || {
        json!({
            "type": "function",
            "function": {
                "name": "execute_shell_command",
                "description": "Execute a shell command on the host machine. Use this to run scripts, list files, or interact with the system.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "command": { "type": "string", "description": "The shell command to execute." },
                        "rationale": { "type": "string", "description": "Explain why you are running this command." }
                    },
                    "required": ["command", "rationale"]
                }
            }
        })
    },
    is_available: None,
    handler: |args, env| Box::pin(shell_handler(args, env)),
};

async fn shell_handler(args: Value, env: ToolEnv) -> String {
    let command = arg_str(&args, "command");
    env.log(format!(
        "{}{}",
        crate::ui::yellow("\nAI wants to execute: "),
        crate::ui::bold(command)
    ));
    env.log(crate::ui::dim(format!(
        "Reason: {}",
        arg_str(&args, "rationale")
    )));

    // Gate order: destructive commands, sandbox policy, confirmation.
    if let Some(refusal) =
        destructive_command_refusal(command, &env.config, "executed", |line| env.log(line))
    {
        return refusal;
    }
    let launch = match sandboxed_launch(&env, command) {
        Ok(launch) => launch,
        Err(message) => return message,
    };
    match confirm_command_run(&env, "shell command") {
        Confirmation::Denied(message) => return message,
        Confirmation::Ask => {
            if !ask_confirmation(&env).await {
                return "User denied command execution.".to_string();
            }
        }
        Confirmation::Approved => {}
    }

    let timeout_ms = shell_timeout_ms(&env.config);

    let result = exec_shell_command(
        command,
        ShellExecOptions {
            timeout_ms,
            max_buffer: SHELL_MAX_BUFFER,
            launch,
            cwd: None,
        },
    )
    .await;
    if result.timed_out {
        return format!(
            "Command timed out after {timeout_ms}ms and was terminated.\nStdout: {}\nStderr: {}",
            result.stdout, result.stderr
        );
    }
    let mut out = result.stdout;
    if result.truncated {
        out.push_str("\n[AutoClaw] Output truncated at the buffer limit.");
    }
    if !result.stderr.is_empty() {
        out.push_str("\nStderr: ");
        out.push_str(&result.stderr);
    }
    out
}

pub static READ_FILE_TOOL: ToolSpec = ToolSpec {
    module_name: "File Reader",
    function_name: "read_file",
    definition: || {
        json!({
            "type": "function",
            "function": {
                "name": "read_file",
                "description": "Read the content of a file.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "The path to the file to read." }
                    },
                    "required": ["path"]
                }
            }
        })
    },
    is_available: None,
    handler: |args, env| Box::pin(read_file_handler(args, env)),
};

async fn read_file_handler(args: Value, env: ToolEnv) -> String {
    let path = arg_str(&args, "path");
    if !env.config.truthy("allowDangerous") && is_sensitive_path(path) {
        return sensitive_path_block(path, "read");
    }
    let read = async {
        use tokio::io::AsyncReadExt;
        let file = tokio::fs::File::open(path).await?;
        let mut bytes = Vec::new();
        file.take(READ_FILE_MAX_BYTES as u64)
            .read_to_end(&mut bytes)
            .await?;
        Ok::<Vec<u8>, std::io::Error>(bytes)
    };
    let bytes = match read.await {
        Ok(bytes) => bytes,
        Err(err) => return format!("Error reading file: {}", err),
    };
    // NUL bytes are the reliable tell for binary content; returning them
    // as text would only hand the model mojibake.
    if bytes.contains(&0) {
        return format!(
            "Error: {path} looks like a binary file ({} bytes read). Inspect it with execute_shell_command instead (e.g. strings, xxd, file).",
            bytes.len()
        );
    }
    let content = String::from_utf8_lossy(&bytes);
    if bytes.len() >= READ_FILE_MAX_BYTES {
        let size = tokio::fs::metadata(path)
            .await
            .map(|m| m.len())
            .unwrap_or(bytes.len() as u64);
        return format!(
            "{content}\n[AutoClaw] File truncated at {READ_FILE_MAX_BYTES} bytes (file is {size} bytes). Use execute_shell_command to read specific ranges."
        );
    }
    content.into_owned()
}

pub static WRITE_FILE_TOOL: ToolSpec = ToolSpec {
    module_name: "File Writer",
    function_name: "write_file",
    definition: || {
        json!({
            "type": "function",
            "function": {
                "name": "write_file",
                "description": "Write content to a file. Overwrites existing files.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "The path to the file to write." },
                        "content": { "type": "string", "description": "The content to write." }
                    },
                    "required": ["path", "content"]
                }
            }
        })
    },
    is_available: None,
    handler: |args, env| Box::pin(write_file_handler(args, env)),
};

async fn write_file_handler(args: Value, env: ToolEnv) -> String {
    let path = arg_str(&args, "path");
    if !env.config.truthy("allowDangerous") && is_sensitive_path(path) {
        return sensitive_path_block(path, "written");
    }
    let Some(content) = args.get("content").and_then(Value::as_str) else {
        return "Error writing file: content must be a string".to_string();
    };
    let write = async {
        if let Some(parent) = Path::new(path).parent() {
            if !parent.as_os_str().is_empty() {
                tokio::fs::create_dir_all(parent).await?;
            }
        }
        tokio::fs::write(path, content).await
    };
    match write.await {
        Ok(()) => format!("Successfully wrote to {path}"),
        Err(err) => format!("Error writing file: {err}"),
    }
}

pub static DATETIME_TOOL: ToolSpec = ToolSpec {
    module_name: "Date & Time",
    function_name: "get_current_datetime",
    definition: || {
        json!({
            "type": "function",
            "function": {
                "name": "get_current_datetime",
                "description": "Get the current system date and time. Use this when the user refers to relative dates (like 'today', 'next week', 'this March') to ensure accuracy.",
                "parameters": { "type": "object", "properties": {}, "required": [] }
            }
        })
    },
    is_available: None,
    handler: |_, _env| Box::pin(datetime_handler()),
};

async fn datetime_handler() -> String {
    let now = jiff::Zoned::now();
    let value = json!({
        "iso": jiff::Timestamp::now().to_string(),
        "local": now.strftime("%Y-%m-%d %H:%M:%S").to_string(),
        "timezone": local_time_zone(&now),
        "weekday": now.strftime("%A").to_string(),
    });
    serde_json::to_string_pretty(&value).unwrap_or_default()
}

/// The IANA name of the local zone when the platform records one (jiff
/// prints it as `2026-12-18T14:00:00+08:00[Asia/Shanghai]`), otherwise its
/// UTC offset — a fixed offset carries the same information for the model.
fn local_time_zone(now: &jiff::Zoned) -> String {
    let text = now.to_string();
    match text.rsplit_once('[') {
        Some((_, annotation)) => annotation.trim_end_matches(']').to_string(),
        None => text
            .rsplit_once('T')
            .and_then(|(_, time)| time.rfind(['+', '-']).map(|at| time[at..].to_string()))
            .unwrap_or_default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env_with(config: AppConfig) -> ToolEnv {
        let mut env = ToolEnv::new(config);
        // Tests never have a terminal on stdin; say so explicitly.
        env.stdin_is_tty = Some(false);
        env
    }

    #[tokio::test]
    async fn writes_content_and_creates_parent_directories() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("file.txt");
        let result = execute(
            WRITE_FILE_TOOL.function_name,
            json!({ "path": path.to_string_lossy(), "content": "hello from autoclaw tests" }),
            AppConfig::default(),
        )
        .await;
        assert!(result.contains("Successfully wrote to"), "{result}");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "hello from autoclaw tests"
        );
    }

    async fn execute(name: &str, args: Value, config: AppConfig) -> String {
        crate::tools::execute_tool(name, args, env_with(config)).await
    }

    #[tokio::test]
    async fn reads_file_contents() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("readme.txt");
        std::fs::write(&path, "read me").unwrap();
        let result = execute(
            READ_FILE_TOOL.function_name,
            json!({ "path": path.to_string_lossy() }),
            AppConfig::default(),
        )
        .await;
        assert_eq!(result, "read me");
    }

    #[tokio::test]
    async fn reports_a_missing_file() {
        let result = execute(
            READ_FILE_TOOL.function_name,
            json!({ "path": "Z:/definitely/missing/file.txt" }),
            AppConfig::default(),
        )
        .await;
        assert!(result.contains("Error reading file:"), "{result}");
    }

    #[tokio::test]
    async fn truncates_large_files_with_a_notice() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("big.txt");
        std::fs::write(&path, "a".repeat(READ_FILE_MAX_BYTES + 100)).unwrap();
        let result = execute(
            READ_FILE_TOOL.function_name,
            json!({ "path": path.to_string_lossy() }),
            AppConfig::default(),
        )
        .await;
        assert!(
            result.contains("File truncated at 1048576 bytes"),
            "{result}"
        );
        assert!(result.len() < READ_FILE_MAX_BYTES + 200);
    }

    #[tokio::test]
    async fn refuses_binary_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bin.dat");
        std::fs::write(&path, [0x00, 0x01, 0x00, 0x02]).unwrap();
        let result = execute(
            READ_FILE_TOOL.function_name,
            json!({ "path": path.to_string_lossy() }),
            AppConfig::default(),
        )
        .await;
        assert!(result.contains("looks like a binary file"), "{result}");
    }

    #[tokio::test]
    async fn overwrites_existing_content() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.txt");
        execute(
            WRITE_FILE_TOOL.function_name,
            json!({ "path": path.to_string_lossy(), "content": "first" }),
            AppConfig::default(),
        )
        .await;
        execute(
            WRITE_FILE_TOOL.function_name,
            json!({ "path": path.to_string_lossy(), "content": "second" }),
            AppConfig::default(),
        )
        .await;
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "second");
    }

    #[tokio::test]
    async fn blocks_access_to_credential_files() {
        let setting = home_dir().join(".autoclaw").join("setting.json");
        let result = execute(
            READ_FILE_TOOL.function_name,
            json!({ "path": setting.to_string_lossy() }),
            AppConfig::default(),
        )
        .await;
        assert!(
            result.contains("blocked by AutoClaw safety policy"),
            "{result}"
        );

        let dir = tempfile::tempdir().unwrap();
        let dot_env = dir.path().join(".env.local");
        let result = execute(
            READ_FILE_TOOL.function_name,
            json!({ "path": dot_env.to_string_lossy() }),
            AppConfig::default(),
        )
        .await;
        assert!(
            result.contains("blocked by AutoClaw safety policy"),
            "{result}"
        );
    }

    #[tokio::test]
    async fn allows_credential_access_only_with_allow_dangerous() {
        let dir = tempfile::tempdir().unwrap();
        let dot_env = dir.path().join(".env");
        let mut config = AppConfig::default();
        config.set("autoConfirm", true);
        let path = dot_env.to_string_lossy().to_string();
        let result = execute(
            WRITE_FILE_TOOL.function_name,
            json!({ "path": path, "content": "A=1" }),
            config.clone(),
        )
        .await;
        assert!(result.contains("It was NOT written"), "{result}");

        config.set("allowDangerous", true);
        let result = execute(
            WRITE_FILE_TOOL.function_name,
            json!({ "path": path, "content": "A=1" }),
            config,
        )
        .await;
        assert!(result.contains("Successfully wrote"), "{result}");
        assert_eq!(std::fs::read_to_string(&dot_env).unwrap(), "A=1");
    }

    #[tokio::test]
    async fn datetime_returns_json_with_expected_fields() {
        let result = execute(DATETIME_TOOL.function_name, json!({}), AppConfig::default()).await;
        let parsed: Value = serde_json::from_str(&result).unwrap();
        for field in ["iso", "local", "timezone", "weekday"] {
            assert!(parsed[field].is_string(), "{field}");
        }
        let iso = parsed["iso"].as_str().unwrap();
        assert!(iso.parse::<jiff::Timestamp>().is_ok(), "{iso}");
    }

    #[tokio::test]
    async fn denies_execution_without_a_terminal() {
        let result = execute(
            SHELL_TOOL.function_name,
            json!({ "command": "echo hi", "rationale": "test" }),
            AppConfig::default(),
        )
        .await;
        assert!(
            result.contains("no interactive terminal is attached"),
            "{result}"
        );
        assert!(result.contains("--yes"), "{result}");
    }

    #[tokio::test]
    async fn executes_commands_when_auto_confirm_is_enabled() {
        let mut config = AppConfig::default();
        config.set("autoConfirm", true);
        let result = execute(
            SHELL_TOOL.function_name,
            json!({ "command": "node -e \"console.log(41+1)\"", "rationale": "test" }),
            config,
        )
        .await;
        assert!(result.contains('4').then_some(()).is_some(), "{result}");
        assert!(result.contains("42"), "{result}");
    }

    #[tokio::test]
    async fn blocks_destructive_commands_even_with_auto_confirm() {
        let mut config = AppConfig::default();
        config.set("autoConfirm", true);
        let result = execute(
            SHELL_TOOL.function_name,
            json!({ "command": "rm -rf /", "rationale": "test" }),
            config.clone(),
        )
        .await;
        assert!(
            result.contains("blocked by AutoClaw safety policy"),
            "{result}"
        );
        assert!(result.contains("rm with recursive+force"), "{result}");
        assert!(result.contains("--allow-dangerous"), "{result}");

        for command in [
            "Remove-Item C:\\data -Recurse -Force",
            "format D: /q",
            "shutdown /r",
        ] {
            let result = execute(
                SHELL_TOOL.function_name,
                json!({ "command": command, "rationale": "test" }),
                config.clone(),
            )
            .await;
            assert!(
                result.contains("blocked by AutoClaw safety policy"),
                "{command}: {result}"
            );
        }
    }

    #[tokio::test]
    async fn runs_benign_commands_without_blocking() {
        let mut config = AppConfig::default();
        config.set("autoConfirm", true);
        let result = execute(
            SHELL_TOOL.function_name,
            json!({ "command": "node -e \"console.log('cleanup done')\"", "rationale": "test" }),
            config,
        )
        .await;
        assert!(!result.contains("blocked"), "{result}");
        assert!(result.contains("cleanup done"), "{result}");
    }

    #[tokio::test]
    async fn allows_destructive_commands_only_with_allow_dangerous() {
        let mut config = AppConfig::default();
        config.set("autoConfirm", true);
        config.set("allowDangerous", true);
        let result = execute(
            SHELL_TOOL.function_name,
            json!({ "command": "echo rm -rf demo", "rationale": "test" }),
            config,
        )
        .await;
        assert!(!result.contains("blocked"), "{result}");
        assert!(result.contains("rm -rf demo"), "{result}");
    }

    #[tokio::test]
    async fn kills_commands_that_exceed_the_timeout() {
        let mut config = AppConfig::default();
        config.set("autoConfirm", true);
        config.set("shellTimeout", 300);
        let result = execute(
            SHELL_TOOL.function_name,
            json!({ "command": "node -e \"setTimeout(()=>{},10000)\"", "rationale": "test" }),
            config,
        )
        .await;
        assert!(result.contains("timed out after 300ms"), "{result}");
    }

    #[tokio::test]
    async fn refuses_a_network_blacklist_on_windows() {
        // The Windows sandbox cannot restrict network access, so the
        // request fails closed instead of being silently dropped.
        if !cfg!(windows) {
            return;
        }
        let mut config = AppConfig::default();
        config.set("autoConfirm", true);
        config.set("sandbox", "workspace-write");
        config.set("sandboxNet", false);
        let result = execute(
            SHELL_TOOL.function_name,
            json!({ "command": "echo 1", "rationale": "test" }),
            config,
        )
        .await;
        assert!(
            result.contains("cannot restrict network access"),
            "{result}"
        );
    }

    #[tokio::test]
    async fn still_executes_normally_under_danger_full_access() {
        let mut config = AppConfig::default();
        config.set("autoConfirm", true);
        let result = execute(
            SHELL_TOOL.function_name,
            json!({ "command": "node -e \"console.log('ok sandbox off')\"", "rationale": "test" }),
            config,
        )
        .await;
        assert!(result.contains("ok sandbox off"), "{result}");
    }

    #[test]
    fn the_confirmation_gate_branches_three_ways() {
        let mut config = AppConfig::default();
        let mut env = env_with(config.clone());
        assert!(matches!(
            confirm_command_run(&env, "shell command"),
            Confirmation::Denied(_)
        ));

        env.stdin_is_tty = Some(true);
        assert_eq!(
            confirm_command_run(&env, "shell command"),
            Confirmation::Ask
        );

        config.set("autoConfirm", true);
        env.config = config;
        assert_eq!(
            confirm_command_run(&env, "shell command"),
            Confirmation::Approved
        );
    }

    #[tokio::test]
    async fn an_attached_terminal_is_asked_and_its_answer_respected() {
        let mut env = env_with(AppConfig::default());
        env.stdin_is_tty = Some(true);
        env.confirm_answer = Some(false);
        let result =
            (SHELL_TOOL.handler)(json!({ "command": "echo hi", "rationale": "test" }), env).await;
        assert_eq!(result, "User denied command execution.");
    }

    #[test]
    fn lexical_normalization_resolves_dot_segments() {
        assert_eq!(lexical_normalize("a/./b/../c"), "a/c");
        assert_eq!(lexical_normalize("../../x"), "../../x");
        assert_eq!(lexical_normalize("C:\\a\\..\\b"), "C:/b");
    }
}

#[cfg(test)]
mod loopback_tests {
    use super::*;

    #[test]
    fn only_loopback_addresses_bypass_proxies() {
        for local in [
            "http://127.0.0.1:11434/v1",
            "http://localhost:8080",
            "http://[::1]:9/v1",
            "http://127.5.6.7",
            "https://LOCALHOST/hook?x=1",
        ] {
            assert!(is_loopback_url(local), "{local}");
        }
        for remote in [
            "",
            "https://api.openai.com/v1",
            "http://10.0.0.2:8000/v1",
            "http://localhost.example.com",
            "http://127.0.0.1.evil.com/",
        ] {
            assert!(!is_loopback_url(remote), "{remote:?}");
        }
    }
}
