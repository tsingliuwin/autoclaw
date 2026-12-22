//! Tool registry. Every tool is a `ToolSpec`: a JSON schema the model sees,
//! an optional availability rule, and a handler that returns the text handed
//! back to the model.

pub mod background;
pub mod browser;
pub mod core;
pub mod email;
pub mod image;
pub mod notify;
pub mod prompt_optimizer;
#[cfg(feature = "render")]
pub mod render;
pub mod screenshot;
pub mod search;

use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;

use serde_json::Value;

use crate::config::AppConfig;

pub type HandlerFuture = Pin<Box<dyn Future<Output = String> + Send>>;
pub type Handler = fn(Value, ToolEnv) -> HandlerFuture;

pub struct ToolSpec {
    pub function_name: &'static str,
    /// The OpenAI tool definition, in registration order.
    pub definition: fn() -> Value,
    /// When present, the tool is only registered (and only advertised in the
    /// system prompt) if this returns true for the resolved config — every
    /// turn pays for every tool definition, so unconfigured capabilities
    /// should not ride along.
    pub is_available: Option<fn(&AppConfig) -> bool>,
    pub handler: Handler,
}

/// What a handler may use: the merged config and shared clients.
#[derive(Clone)]
pub struct ToolEnv {
    pub config: AppConfig,
    /// Shared HTTP client for the tools that talk to the network.
    pub http: reqwest::Client,
    /// Test seam: `None` asks the real stdin whether it is a terminal.
    pub stdin_is_tty: Option<bool>,
    /// Test seam: the answer the confirmation prompt would get.
    pub confirm_answer: Option<bool>,
    /// Test seam: where `web_search` sends its query; `None` is Tavily.
    pub tavily_url: Option<String>,
    /// How `take_screenshot` finds `agent-browser`.
    pub agent_browser: BrowserCommand,
}

/// Where `take_screenshot` finds the `agent-browser` program. The
/// last two variants are test seams.
#[cfg_attr(not(test), allow(dead_code))]
#[derive(Clone, Debug, Default)]
pub enum BrowserCommand {
    /// On PATH, the way the user installed it.
    #[default]
    Lookup,
    /// This program instead; the tests run a fake that records its calls.
    Program(PathBuf),
    /// Behave as if the program is not installed.
    Missing,
}

impl ToolEnv {
    pub fn new(config: AppConfig) -> ToolEnv {
        ToolEnv {
            config,
            http: reqwest::Client::new(),
            stdin_is_tty: None,
            confirm_answer: None,
            tavily_url: None,
            agent_browser: BrowserCommand::Lookup,
        }
    }

    /// The program `take_screenshot` runs, or `None` when it is not
    /// installed.
    pub fn agent_browser_program(&self) -> Option<PathBuf> {
        match &self.agent_browser {
            BrowserCommand::Program(program) => Some(program.clone()),
            BrowserCommand::Missing => None,
            BrowserCommand::Lookup => screenshot::find_agent_browser(),
        }
    }

    /// Tools print progress through here: on stderr when stdout carries
    /// machine-readable events or belongs to the batch summary.
    pub fn log(&self, line: impl AsRef<str>) {
        let quiet = self.config.truthy("jsonMode") || self.config.truthy("quietProgress");
        let line = line.as_ref();
        if quiet {
            eprintln!("{line}");
        } else {
            println!("{line}");
        }
    }

    pub fn stdin_is_terminal(&self) -> bool {
        self.stdin_is_tty
            .unwrap_or_else(|| std::io::stdin().is_terminal())
    }
}

use std::io::IsTerminal as _;

/// The registry, in the order tools are sent to the model.
pub static REGISTRY: &[&ToolSpec] = &[
    &core::SHELL_TOOL,
    &core::READ_FILE_TOOL,
    &core::WRITE_FILE_TOOL,
    &core::DATETIME_TOOL,
    &prompt_optimizer::PROMPT_OPTIMIZER_TOOL,
    &email::EMAIL_TOOL,
    &search::SEARCH_TOOL,
    &notify::NOTIFY_TOOL,
    &browser::BROWSER_TOOL,
    &screenshot::SCREENSHOT_TOOL,
    &image::IMAGE_TOOL,
    #[cfg(feature = "render")]
    &render::RENDER_IMAGE_TOOL,
    #[cfg(feature = "render")]
    &render::RENDER_PDF_TOOL,
    &background::START_BACKGROUND_TOOL,
    &background::CHECK_BACKGROUND_TOOL,
    &background::STOP_BACKGROUND_TOOL,
];

pub fn tool_definitions(config: &AppConfig) -> Vec<Value> {
    REGISTRY
        .iter()
        .filter(|tool| tool.is_available.is_none_or(|available| available(config)))
        .map(|tool| (tool.definition)())
        .collect()
}

pub fn unavailable_tools(config: &AppConfig) -> Vec<&'static str> {
    REGISTRY
        .iter()
        .filter(|tool| {
            tool.is_available
                .is_some_and(|available| !available(config))
        })
        .map(|tool| tool.function_name)
        .collect()
}

/// The capability list of the system prompt, in reading order rather than
/// registry order. Each line belongs to a tool; a line only appears when its
/// tool is both registered and available, so the prompt never advertises a
/// tool the model cannot call.
const CAPABILITY_LINES: &[(&str, &str)] = &[
    ("execute_shell_command", "- Shell: execute_shell_command — run scripts, install packages, manage processes, interact with the OS"),
    ("read_file", "- Files: read_file / write_file — inspect logs, generate configs, produce reports"),
    ("web_search", "- Web: web_search — real-time information lookup"),
    ("read_website", "- Web: read_website — extract article content from a URL"),
    ("take_screenshot", "- Web: take_screenshot — capture page visuals"),
    ("start_background_process", "- Processes: start_background_process / check_background_process / stop_background_process — run long-lived commands (servers, watchers) in the background and poll their output"),
    ("send_email", "- Communication: send_email — SMTP email delivery"),
    ("send_notification", "- Communication: send_notification — push to Feishu/DingTalk/WeCom"),
    ("generate_image", "- Creation: generate_image — AI image generation (DALL-E compatible)"),
    ("optimize_prompt", "- Creation: optimize_prompt — refine raw prompts for creative/complex tasks (recommended before creative work)"),
    ("get_current_datetime", "- Utility: get_current_datetime — accurate system time for temporal reasoning"),
];

pub fn capability_lines(config: &AppConfig) -> Vec<&'static str> {
    let definitions = tool_definitions(config);
    let registered: Vec<&str> = definitions
        .iter()
        .filter_map(|definition| definition.pointer("/function/name").and_then(Value::as_str))
        .collect();
    CAPABILITY_LINES
        .iter()
        .filter(|(tool, _)| registered.contains(tool))
        .map(|(_, line)| *line)
        .collect()
}

pub async fn execute_tool(name: &str, args: Value, env: ToolEnv) -> String {
    match REGISTRY.iter().find(|tool| tool.function_name == name) {
        Some(tool) => (tool.handler)(args, env).await,
        None => format!("Error: Tool {name} not found."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn exposes_the_core_tool_definitions() {
        let definitions = tool_definitions(&AppConfig::default());
        let names: Vec<&str> = definitions
            .iter()
            .filter_map(|d| d.pointer("/function/name").and_then(Value::as_str))
            .collect();
        for expected in [
            "execute_shell_command",
            "read_file",
            "write_file",
            "get_current_datetime",
        ] {
            assert!(names.contains(&expected), "{expected}");
        }
    }

    #[tokio::test]
    async fn returns_an_explicit_error_for_unknown_tools() {
        let result = execute_tool(
            "nonexistent_tool",
            json!({}),
            ToolEnv::new(AppConfig::default()),
        )
        .await;
        assert_eq!(result, "Error: Tool nonexistent_tool not found.");
    }

    #[test]
    fn every_definition_is_a_function_tool_with_a_unique_name() {
        let mut names = std::collections::HashSet::new();
        for tool in REGISTRY {
            let definition = (tool.definition)();
            assert_eq!(definition["type"], "function", "{}", tool.function_name);
            assert_eq!(definition["function"]["name"], tool.function_name);
            assert!(names.insert(tool.function_name), "duplicate tool name");
            assert!(definition["function"]["description"].is_string());
        }
    }
}
