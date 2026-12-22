//! The task loop: stream one model turn, run the tool calls it asks for,
//! feed the results back, and stop when the model answers in plain text or
//! a cap (step limit, wall-clock budget) is reached.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::FutureExt;
use serde::Serialize;
use serde_json::{json, Value};

use crate::config::AppConfig;
use crate::llm::{ChatRequest, LlmClient, LlmError, Message, StreamEvent, TurnObserver, Usage};
use crate::output::{append_run_log, save_output, truncate_tool_output, TOOL_RESULT_TRIM_MARKER};
use crate::shell::{build_shell_info, effective_shell_type, ShellType};
use crate::tools::{capability_lines, execute_tool, tool_definitions, HandlerFuture, ToolEnv};
use crate::ui::{self, Spinner};

use std::io::IsTerminal;

pub const DEFAULT_MAX_STEPS: u32 = 25;
/// Tool results longer than this are saved in full and only previewed.
const MAX_PREVIEW_LINES: usize = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    Completed,
    Error,
    MaxSteps,
    Timeout,
}

impl RunStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            RunStatus::Completed => "completed",
            RunStatus::Error => "error",
            RunStatus::MaxSteps => "max_steps",
            RunStatus::Timeout => "timeout",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AgentRunResult {
    pub status: RunStatus,
    pub steps: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// The last text the model produced; `None` when it never answered in
    /// plain text.
    pub message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
}

/// Where a run's terminal output goes. JSON events, human progress and
/// streamed text are separate channels, so a batch worker can silence the
/// human-facing ones without touching the event stream.
pub trait RunOutput: Send + Sync {
    /// One NDJSON event; only called in JSON mode.
    fn event(&self, event: &Value);
    /// A progress line for a watching human; only called in verbose mode.
    fn progress(&self, line: &str);
    /// Streamed model text without a trailing newline; verbose mode only.
    fn write(&self, text: &str);
    /// An error line; verbose mode only.
    fn error(&self, line: &str);
    /// Whether stdout is a terminal a spinner can animate.
    fn is_terminal(&self) -> bool {
        false
    }
}

/// The real terminal: events and progress on stdout, errors on stderr.
pub struct ConsoleOutput;

impl RunOutput for ConsoleOutput {
    fn event(&self, event: &Value) {
        println!("{event}");
    }

    fn progress(&self, line: &str) {
        println!("{line}");
    }

    fn write(&self, text: &str) {
        use std::io::Write;
        let mut out = std::io::stdout().lock();
        let _ = out.write_all(text.as_bytes());
        let _ = out.flush();
    }

    fn error(&self, line: &str) {
        eprintln!("{line}");
    }

    fn is_terminal(&self) -> bool {
        std::io::stdout().is_terminal()
    }
}

/// Runs a tool call and returns the text handed back to the model.
pub type ToolRunner = Arc<dyn Fn(&str, Value, ToolEnv) -> HandlerFuture + Send + Sync>;

/// One agent = one conversation. Batch runs create a fresh agent per task
/// so contexts never leak between tasks.
pub struct Agent {
    client: LlmClient,
    http: reqwest::Client,
    messages: Vec<Message>,
    model: String,
    config: AppConfig,
    output: Arc<dyn RunOutput>,
    tool_runner: ToolRunner,
    /// The `~/.autoclaw` directory: saved tool output and the runs log.
    home: PathBuf,
    /// The last tool result saved in full, for `/view`.
    pub last_output_file: Option<String>,
}

impl Agent {
    pub fn new(
        api_key: &str,
        base_url: Option<&str>,
        model: &str,
        config: AppConfig,
    ) -> Result<Agent, LlmError> {
        let client = LlmClient::new(api_key, base_url)?;
        let mut config = config;
        // The tools that call the model themselves (the prompt optimizer, the
        // image generator) use the key, address and model this agent uses:
        // the resolved ones, not only what the configuration file lists.
        config.set("apiKey", api_key);
        if let Some(base_url) = base_url.filter(|base| !base.is_empty()) {
            config.set("baseUrl", base_url);
        }
        config.set("model", model);
        // The installed skills ride along as one line each.
        let skills_manifest = crate::skills::build_skills_manifest(&config, None);
        Ok(Agent {
            http: client.http_client().clone(),
            client,
            messages: vec![Message::System(build_system_prompt(
                &config,
                skills_manifest.as_deref(),
            ))],
            model: model.to_string(),
            config,
            output: Arc::new(ConsoleOutput),
            tool_runner: Arc::new(|name, args, env| {
                let name = name.to_string();
                Box::pin(async move { execute_tool(&name, args, env).await })
            }),
            home: crate::config::autoclaw_dir(),
            last_output_file: None,
        })
    }

    // The seams below exist for tests: a recording terminal, a fake tool
    // runner and an artifact home that is not the real `~/.autoclaw`.
    #[cfg(test)]
    pub fn with_output(mut self, output: Arc<dyn RunOutput>) -> Agent {
        self.output = output;
        self
    }

    #[cfg(test)]
    pub fn with_tool_runner(mut self, runner: ToolRunner) -> Agent {
        self.tool_runner = runner;
        self
    }

    #[cfg(test)]
    pub fn with_artifact_home(mut self, home: PathBuf) -> Agent {
        self.home = home;
        self
    }

    /// The conversation so far, for tests that check what the model was sent.
    #[cfg(test)]
    pub fn message_log(&self) -> &[Message] {
        &self.messages
    }

    fn emit(&self, event: Value) {
        if self.config.truthy("jsonMode") {
            self.output.event(&event);
        }
    }

    pub async fn chat(&mut self, user_input: &str) -> AgentRunResult {
        self.messages.push(Message::User(user_input.to_string()));

        let max_steps = resolve_max_steps(&self.config);
        let task_timeout_ms = resolve_task_timeout_ms(&self.config);
        // Verbose = a human is watching this terminal. JSON mode outputs NDJSON
        // events instead; quietProgress (concurrent batch workers) suppresses
        // all per-task detail so stdout carries only the batch's own summary.
        let verbose = !self.config.truthy("jsonMode") && !self.config.truthy("quietProgress");
        // Monotonic clock for the deadline: a wall-clock jump (NTP correction,
        // manual change) must never extend or shorten a task's timeout in an
        // unattended batch.
        let deadline =
            task_timeout_ms.map(|ms| Instant::now() + Duration::from_secs_f64(ms / 1000.0));
        let started_at = Instant::now();
        let mut step = 0u32;
        let mut status = RunStatus::Completed;
        let mut error_message: Option<String> = None;
        let mut last_content: Option<String> = None;
        let mut last_tool_signature: Option<String> = None;
        let mut consecutive_repeats = 0u32;
        let mut total_usage = Usage::default();
        let mut saw_usage = false;

        self.emit(json!({ "event": "run_start", "model": self.model, "task": user_input }));

        loop {
            if step >= max_steps {
                status = RunStatus::MaxSteps;
                if verbose {
                    self.output.progress(&ui::yellow(format!(
                        "\n[MaxSteps] Reached the {max_steps}-turn limit; stopping to avoid a runaway loop."
                    )));
                }
                break;
            }
            if deadline.is_some_and(|deadline| Instant::now() > deadline) {
                status = RunStatus::Timeout;
                if verbose {
                    self.output.progress(&ui::yellow(format!(
                        "\n[TaskTimeout] Wall-clock limit of {}ms reached; stopping.",
                        task_timeout_ms.unwrap_or_default()
                    )));
                }
                break;
            }
            self.trim_old_tool_results();
            step += 1;
            let mut display = TurnDisplay::new(verbose, self.output.as_ref());

            let tools = tool_definitions(&self.config);
            let request = ChatRequest {
                model: &self.model,
                messages: &self.messages,
                tools: &tools,
                include_usage: self.config.truthy("includeUsage"),
            };
            // Retries cover request setup and the header phase; a failure
            // after the stream started yielding chunks is not retried,
            // because partial output may already have been printed.
            let turn = match self
                .client
                .chat_stream(request, deadline, &mut display)
                .await
            {
                Ok(turn) => turn,
                Err(err) => {
                    display.spinner.fail("Error during processing");
                    if verbose {
                        self.output.error(&ui::red(err.message.as_str()));
                    }
                    if err.timed_out {
                        status = RunStatus::Timeout;
                        error_message = Some(format!(
                            "task wall-clock timeout after {}ms",
                            task_timeout_ms.unwrap_or_default()
                        ));
                    } else {
                        status = RunStatus::Error;
                        error_message = Some(err.message);
                    }
                    break;
                }
            };

            if verbose {
                if display.reasoning_started {
                    self.output.progress("");
                }
                if display.content_started {
                    self.output.progress("");
                }
                if !display.reasoning_started && !display.content_started {
                    display.spinner.stop();
                }
            }
            if let Some(usage) = &turn.usage {
                saw_usage = true;
                total_usage.add(*usage);
            }

            // Build the full message for history.
            let has_tool_calls = !turn.tool_calls.is_empty();
            self.messages.push(Message::Assistant {
                content: (!turn.content.is_empty()).then_some(turn.content.clone()),
                reasoning: (!turn.reasoning.is_empty()).then_some(turn.reasoning.clone()),
                tool_calls: turn.tool_calls.clone(),
            });
            if !turn.content.is_empty() {
                last_content = Some(turn.content.clone());
            }

            if !has_tool_calls {
                break;
            }

            for tool_call in &turn.tool_calls {
                let function_name = tool_call.name.as_str();
                let function_args: Value = match serde_json::from_str(
                    if tool_call.arguments.is_empty() {
                        "{}"
                    } else {
                        &tool_call.arguments
                    },
                ) {
                    Ok(args) => args,
                    Err(parse_error) => {
                        // Feed the failure back so the model can correct
                        // itself next turn.
                        if verbose {
                            self.output.progress(&ui::red(format!(
                                "\n[Tool] {function_name} — malformed arguments (not valid JSON)"
                            )));
                        }
                        self.messages.push(Message::Tool {
                            tool_call_id: tool_call.id.clone(),
                            content: format!(
                                "Error: arguments for {function_name} were not valid JSON ({parse_error}). Re-issue the tool call with well-formed JSON arguments."
                            ),
                        });
                        continue;
                    }
                };

                if self.config.truthy("jsonMode") {
                    self.emit(json!({ "event": "tool_call", "step": step, "tool": function_name, "args": function_args }));
                } else if verbose {
                    self.output
                        .progress(&ui::cyan(format!("\n[Tool] {function_name}")));
                    let args_str = serde_json::to_string_pretty(&function_args).unwrap_or_default();
                    let args_lines: Vec<&str> = args_str.lines().collect();
                    if args_lines.len() > 8 {
                        self.output.progress(&ui::dim(args_lines[..8].join("\n")));
                        self.output.progress(&ui::dim(format!(
                            "  ... ({} more lines)",
                            args_lines.len() - 8
                        )));
                    } else {
                        self.output.progress(&ui::dim(args_str));
                    }
                }

                let mut env = ToolEnv::new(self.config.clone());
                env.http = self.http.clone();
                // A panicking handler must not take an unattended batch down
                // with it; the model gets an error it can react to.
                let tool_result = std::panic::AssertUnwindSafe((self.tool_runner)(
                    function_name,
                    function_args.clone(),
                    env,
                ))
                .catch_unwind()
                .await
                .unwrap_or_else(|_| "Error: tool handler panicked".to_string());

                // Bound what goes back into the model context; the full
                // output is kept on disk for /view.
                let truncation = truncate_tool_output(&tool_result);
                let bounded_result = truncation.content;
                let result_lines: Vec<&str> = bounded_result.split('\n').collect();

                // Loop hygiene (idea from dsh repeat-tool-reminder): identical
                // consecutive calls get an escalating reminder so the model
                // changes approach early instead of burning turns until the
                // step cap.
                let signature = format!("{function_name}:{}", canonical_args(&function_args));
                if Some(&signature) == last_tool_signature.as_ref() {
                    consecutive_repeats += 1;
                } else {
                    consecutive_repeats = 1;
                    last_tool_signature = Some(signature);
                }
                let repeat_suffix = if consecutive_repeats < 3 {
                    String::new()
                } else if consecutive_repeats < 5 {
                    format!(
                        "\n[AutoClaw] Note: this is the {consecutive_repeats}th identical {function_name} call in a row. If it keeps returning the same result, change approach instead of repeating it."
                    )
                } else {
                    let preview: String = serde_json::to_string(&function_args)
                        .unwrap_or_default()
                        .chars()
                        .take(120)
                        .collect();
                    format!(
                        "\n[AutoClaw] You have now made the identical {function_name} call {consecutive_repeats} times in a row (arguments: {preview}). This exact call keeps returning the same result. Stop retrying it: change approach, fix the underlying problem, or finish the task with what you already have."
                    )
                };

                let mut output_file: Option<String> = None;
                if result_lines.len() > MAX_PREVIEW_LINES || truncation.truncated {
                    match save_output(&self.home, function_name, &tool_result) {
                        Ok(path) => {
                            output_file = Some(path.to_string_lossy().into_owned());
                            self.last_output_file = output_file.clone();
                        }
                        Err(_) => self.last_output_file = None,
                    }
                    if verbose {
                        self.output.progress(&ui::green("[Result]"));
                        self.output.progress(
                            &result_lines[..MAX_PREVIEW_LINES.min(result_lines.len())].join("\n"),
                        );
                        let remaining = result_lines.len().saturating_sub(MAX_PREVIEW_LINES);
                        if remaining > 0 {
                            self.output.progress(&ui::dim(format!(
                                "\n  ... {remaining} more lines ({} lines total)",
                                result_lines.len()
                            )));
                        }
                        self.output
                            .progress(&ui::dim("  Type '/view' to see full output"));
                    }
                } else if verbose {
                    self.output.progress(&ui::green("[Result]"));
                    self.output.progress(&bounded_result);
                    self.last_output_file = None;
                }

                if self.config.truthy("jsonMode") {
                    let mut event = json!({
                        "event": "tool_result",
                        "step": step,
                        "tool": function_name,
                        "truncated": truncation.truncated,
                        "bytes": truncation.total_bytes,
                    });
                    if let Some(output_file) = &output_file {
                        event["output_file"] = json!(output_file);
                    }
                    self.output.event(&event);
                }

                self.messages.push(Message::Tool {
                    tool_call_id: tool_call.id.clone(),
                    content: format!("{bounded_result}{repeat_suffix}"),
                });
            }

            if saw_usage {
                self.emit(json!({
                    "event": "usage",
                    "step": step,
                    "prompt_tokens": total_usage.prompt_tokens,
                    "completion_tokens": total_usage.completion_tokens,
                    "total_tokens": total_usage.total_tokens,
                }));
            }
        }

        let result = AgentRunResult {
            status,
            steps: step,
            error: error_message,
            message: last_content,
            usage: saw_usage.then_some(total_usage),
        };

        // Best-effort local run history: one line per run, for post-hoc
        // debugging of unattended batches. Logging must never fail a run.
        let mut record = json!({
            "time": jiff::Timestamp::now().strftime("%Y-%m-%dT%H:%M:%S%.3fZ").to_string(),
            "model": self.model,
            "task": user_input.chars().take(200).collect::<String>(),
            "status": result.status.as_str(),
            "steps": result.steps,
        });
        if let Some(error) = &result.error {
            record["error"] = json!(error.chars().take(300).collect::<String>());
        }
        if let Some(usage) = &result.usage {
            record["usage"] = json!(usage);
        }
        record["durationMs"] = json!(started_at.elapsed().as_secs_f64() * 1000.0);
        append_run_log(&self.home, &record);

        self.emit(run_end_event(&result));
        result
    }

    // Every turn resends the full history, so early large tool results
    // dominate context growth. Keep the most recent results intact and bound
    // older ones to a short excerpt (full output stays on disk via /view when
    // it was large enough to be saved).
    fn trim_old_tool_results(&mut self) {
        let tool_indexes: Vec<usize> = self
            .messages
            .iter()
            .enumerate()
            .filter(|(_, message)| matches!(message, Message::Tool { .. }))
            .map(|(index, _)| index)
            .collect();
        let cutoff = tool_indexes.len().saturating_sub(3);
        for index in tool_indexes.into_iter().take(cutoff) {
            let Message::Tool { content, .. } = &mut self.messages[index] else {
                continue;
            };
            let length = content.chars().count();
            if length > 512 && !content.contains(TOOL_RESULT_TRIM_MARKER) {
                let excerpt: String = content.chars().take(256).collect();
                *content = format!(
                    "{excerpt}\n[{TOOL_RESULT_TRIM_MARKER}: {length} bytes total; re-run the tool if you need the full output again]"
                );
            }
        }
    }
}

/// The `run_end` event mirrors the run result.
fn run_end_event(result: &AgentRunResult) -> Value {
    let mut event = json!({
        "event": "run_end",
        "status": result.status.as_str(),
        "steps": result.steps,
        "message": result.message,
    });
    if let Some(error) = &result.error {
        event["error"] = json!(error);
    }
    if let Some(usage) = &result.usage {
        event["usage"] = json!(usage);
    }
    event
}

/// `Number(config.maxSteps || AUTOCLOW_MAX_STEPS || 25)`, floored. Values
/// that are not finite or below 1 fall back to the default: an unguarded
/// NaN would silently disable the cap and let a runaway task burn tokens.
pub fn resolve_max_steps(config: &AppConfig) -> u32 {
    let from_env = std::env::var("AUTOCLOW_MAX_STEPS")
        .ok()
        .and_then(|value| value.trim().parse::<f64>().ok());
    let raw = config
        .number("maxSteps")
        .filter(|value| value.is_finite() && *value != 0.0)
        .or(from_env)
        .unwrap_or(DEFAULT_MAX_STEPS as f64);
    if raw.is_finite() && raw >= 1.0 {
        raw.floor().min(u32::MAX as f64) as u32
    } else {
        DEFAULT_MAX_STEPS
    }
}

/// `Number(config.taskTimeoutMs || AUTOCLOW_TASK_TIMEOUT_MS || 0)`; `None`
/// means no wall-clock limit.
pub fn resolve_task_timeout_ms(config: &AppConfig) -> Option<f64> {
    let from_env = std::env::var("AUTOCLOW_TASK_TIMEOUT_MS")
        .ok()
        .and_then(|value| value.trim().parse::<f64>().ok());
    config
        .number("taskTimeoutMs")
        .filter(|value| value.is_finite() && *value != 0.0)
        .or(from_env)
        .filter(|value| value.is_finite() && *value > 0.0)
}

/// Canonical JSON: sorted object keys, so equivalent arguments from
/// different model turns map to the same repeat signature.
fn canonical_args(args: &Value) -> String {
    fn sorted(value: &Value) -> Value {
        match value {
            Value::Object(map) => {
                let mut keys: Vec<&String> = map.keys().collect();
                keys.sort();
                Value::Object(
                    keys.into_iter()
                        .map(|key| (key.clone(), sorted(&map[key])))
                        .collect(),
                )
            }
            Value::Array(items) => Value::Array(items.iter().map(sorted).collect()),
            other => other.clone(),
        }
    }
    serde_json::to_string(&sorted(args)).unwrap_or_else(|_| args.to_string())
}

/// Shows one streaming turn to a watching human and tracks what has been
/// printed so far (the spinner yields to streamed text exactly once).
struct TurnDisplay<'a> {
    output: &'a dyn RunOutput,
    verbose: bool,
    spinner: Spinner,
    reasoning_started: bool,
    content_started: bool,
}

impl<'a> TurnDisplay<'a> {
    fn new(verbose: bool, output: &'a dyn RunOutput) -> TurnDisplay<'a> {
        TurnDisplay {
            output,
            verbose,
            spinner: Spinner::start(verbose && output.is_terminal(), "Thinking..."),
            reasoning_started: false,
            content_started: false,
        }
    }
}

impl TurnObserver for TurnDisplay<'_> {
    fn on_event(&mut self, event: StreamEvent<'_>) {
        match event {
            // Reasoning/thinking content (e.g. DeepSeek).
            StreamEvent::Reasoning(text) => {
                if !self.reasoning_started {
                    self.spinner.stop();
                    if self.verbose {
                        self.output.write(&ui::dim("\n[Thinking] "));
                    }
                    self.reasoning_started = true;
                }
                if self.verbose {
                    self.output.write(&ui::dim(text));
                }
            }
            StreamEvent::Content(text) => {
                if !self.content_started {
                    self.spinner.stop();
                    if self.verbose {
                        if self.reasoning_started {
                            self.output.write("\n");
                        }
                        self.output.write(&ui::blue("AutoClaw: "));
                    }
                    self.content_started = true;
                }
                if self.verbose {
                    self.output.write(text);
                }
            }
            StreamEvent::ToolCallStarted(name) => {
                self.spinner.stop();
                if self.verbose {
                    if self.content_started {
                        self.output.write("\n");
                    }
                    if self.reasoning_started && !self.content_started {
                        self.output.write("\n");
                    }
                    self.output.write(&ui::cyan(format!("[Calling] {name}\n")));
                }
            }
        }
    }

    fn on_retry(&mut self, error: &LlmError, next_attempt: u32, delay_ms: u64) {
        let seconds = (delay_ms as f64 / 1000.0).round();
        self.spinner.set_text(format!(
            "API error ({}); retrying in {seconds}s (attempt {next_attempt})...",
            error.message
        ));
    }
}

/// The system prompt: identity, environment facts, capabilities, rules.
pub fn build_system_prompt(config: &AppConfig, skills_manifest: Option<&str>) -> String {
    // The shell commands really run in: under the Windows sandbox that is
    // PowerShell, even when the unrestricted shell would be Git Bash.
    let shell_type = effective_shell_type(config);
    let capabilities = capability_lines(config).join("\n");
    let now = jiff::Zoned::now();
    let system_info = format!(
        "
System Information:
- OS: {} ({})
- Shell: {}
- Architecture: {}
- AutoClaw Version: {} (native build)
- Current Working Directory: {}
- User: {}
- Home Directory: {}
- Current Date: {}
",
        os_type(),
        std::env::consts::OS,
        build_shell_info(shell_type),
        std::env::consts::ARCH,
        env!("CARGO_PKG_VERSION"),
        std::env::current_dir()
            .map(|dir| dir.to_string_lossy().into_owned())
            .unwrap_or_else(|_| ".".to_string()),
        current_user(),
        crate::config::home_dir().display(),
        now.strftime("%Y-%m-%d %H:%M:%S"),
    );
    let shell_rule = match shell_type {
        ShellType::Cmd => {
            "\n8. Mind the shell noted above: on Windows it is cmd.exe, not bash — && only, no $(...) substitution, no mkdir -p, GBK output possible; prefer powershell -Command \"...\" for system queries."
        }
        ShellType::PowerShell => {
            "\n8. The shell is Windows PowerShell: use PowerShell syntax — $( ) works, but && does not in Windows PowerShell 5; use ; or separate tool calls instead."
        }
        _ => "",
    };
    // Skills ride along as one-line manifest entries; the body is only read
    // (via read_file) when a task actually matches.
    let skills_block = match skills_manifest {
        Some(manifest) => format!("\n{manifest}\n"),
        None => String::new(),
    };
    format!(
        "You are AutoClaw, a lightweight AI agent that operates directly in the terminal. You accomplish tasks by executing shell commands, reading and writing files, and using integrated tools — no GUI, no guesswork, deterministic results.

You may be running on a developer workstation, a headless server, inside a Docker container, or in a CI/CD pipeline. Adapt accordingly.
{system_info}
WHAT YOU CAN DO:
{capabilities}
{skills_block}
RULES OF ENGAGEMENT:
1. One shot, not one chat. Produce working results, not conversation. Be terse.
2. Use the right tool for the job. Shell for system ops. Files for content. Web tools for external info.
3. Always pass non-interactive flags: --yes for npx, -y for apt/apk, -f for rm, etc. Assume no human is watching. Set GIT_TERMINAL_PROMPT=0 for git commands that may need credentials so they fail fast instead of hanging.
4. Container-friendly: stick to standard Unix tools available in Alpine/Debian slim images. No GUI apps, no browser-based debug tools.
5. For creative or complex tasks (image prompts, long-form writing, intricate scripts): call optimize_prompt first. It significantly raises output quality.
6. If a command fails, diagnose and try one alternative. Don't retry the same thing, don't give up on first error.
7. Read before write. When modifying a file, read it first. When installing a package, check if it's already there.{shell_rule}
"
    )
}

/// The operating system name the way Node's `os.type()` reports it.
fn os_type() -> &'static str {
    if cfg!(windows) {
        "Windows_NT"
    } else if cfg!(target_os = "linux") {
        "Linux"
    } else if cfg!(target_os = "macos") {
        "Darwin"
    } else {
        std::env::consts::OS
    }
}

fn current_user() -> String {
    ["USERNAME", "USER", "LOGNAME"]
        .iter()
        .find_map(|key| std::env::var(key).ok().filter(|value| !value.is_empty()))
        .unwrap_or_else(|| "unknown".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testsupport::{sse, sse_usage, MockLlm, Scripted};
    use std::sync::Mutex as StdMutex;

    /// Captures everything a run prints, so tests can assert on it.
    #[derive(Default)]
    struct Recorder {
        events: StdMutex<Vec<Value>>,
        lines: StdMutex<Vec<String>>,
    }

    impl RunOutput for Recorder {
        fn event(&self, event: &Value) {
            self.events.lock().unwrap().push(event.clone());
        }
        fn progress(&self, line: &str) {
            self.lines.lock().unwrap().push(format!("line:{line}"));
        }
        fn write(&self, text: &str) {
            self.lines.lock().unwrap().push(format!("write:{text}"));
        }
        fn error(&self, line: &str) {
            self.lines.lock().unwrap().push(format!("error:{line}"));
        }
    }

    impl Recorder {
        fn event_names(&self) -> Vec<String> {
            self.events
                .lock()
                .unwrap()
                .iter()
                .map(|event| event["event"].as_str().unwrap_or_default().to_string())
                .collect()
        }
        fn find(&self, name: &str) -> Value {
            self.events
                .lock()
                .unwrap()
                .iter()
                .find(|event| event["event"] == name)
                .cloned()
                .unwrap_or(Value::Null)
        }
        fn text(&self) -> String {
            self.lines.lock().unwrap().join("\n")
        }
    }

    type ToolFn = Arc<dyn Fn(&str, Value) -> HandlerFuture + Send + Sync>;

    fn fixed_tool(result: &'static str) -> ToolFn {
        Arc::new(move |_, _| Box::pin(async move { result.to_string() }))
    }

    /// A tool that always answers with `text` (kept alive for the process).
    fn repeated_tool(text: String) -> ToolFn {
        fixed_tool(Box::leak(text.into_boxed_str()))
    }

    /// A tool answering with `count` numbered lines.
    fn lines_tool(count: usize) -> ToolFn {
        repeated_tool(
            (0..count)
                .map(|i| format!("line {i} {}", "x".repeat(70)))
                .collect::<Vec<_>>()
                .join("\n"),
        )
    }

    /// An agent wired to a mock endpoint, a recording terminal and a fake
    /// tool runner.
    struct Harness {
        agent: Agent,
        recorder: Arc<Recorder>,
        server: MockLlm,
        tool_calls: Arc<StdMutex<Vec<(String, Value)>>>,
        home: PathBuf,
    }

    async fn harness(script: Vec<Scripted>, mut config: AppConfig, tool: ToolFn) -> Harness {
        // Unless a test asks for skills, the agent under test must neither
        // read the developer's own skills nor unpack the built-in ones.
        if config.values.get("skillsEnabled").is_none() {
            config.set("skillsEnabled", false);
        }
        let server = MockLlm::start(script).await;
        let recorder = Arc::new(Recorder::default());
        let tool_calls = Arc::new(StdMutex::new(Vec::new()));
        let recorded = Arc::clone(&tool_calls);
        // The artifact home lives in a temp dir for the rest of the process.
        let home = tempfile::tempdir().unwrap();
        let home_path = home.path().to_path_buf();
        std::mem::forget(home);
        let agent = Agent::new("test-key", Some(&server.base_url), "test-model", config)
            .unwrap()
            .with_output(recorder.clone())
            .with_tool_runner(Arc::new(move |name, args, _env| {
                recorded
                    .lock()
                    .unwrap()
                    .push((name.to_string(), args.clone()));
                tool(name, args)
            }))
            .with_artifact_home(home_path.clone());
        Harness {
            agent,
            recorder,
            server,
            tool_calls,
            home: home_path,
        }
    }

    fn tool_call_frame(id: &str, name: &str, arguments: &str) -> String {
        sse(
            json!({ "tool_calls": [{ "index": 0, "id": id, "type": "function", "function": { "name": name, "arguments": arguments } }] }),
        )
    }

    fn tool_messages(request: &Value) -> Vec<&str> {
        request["messages"]
            .as_array()
            .expect("messages")
            .iter()
            .filter(|message| message["role"] == "tool")
            .filter_map(|message| message["content"].as_str())
            .collect()
    }

    #[tokio::test]
    async fn exits_after_a_plain_text_answer() {
        let mut h = harness(
            vec![Scripted::Stream(vec![sse(
                json!({ "content": "Hello from assistant" }),
            )])],
            AppConfig::default(),
            fixed_tool("unused"),
        )
        .await;
        let result = h.agent.chat("say hello").await;

        let requests = h.server.requests().await;
        assert_eq!(requests.len(), 1);
        let request = &requests[0];
        assert_eq!(request["model"], "test-model");
        assert_eq!(request["tool_choice"], "auto");
        assert_eq!(request["stream"], true);
        assert_eq!(
            request["tools"][0]["function"]["name"],
            "execute_shell_command"
        );
        assert!(request.get("stream_options").is_none());
        assert_eq!(request["messages"][0]["role"], "system");
        assert_eq!(
            request["messages"][1],
            json!({ "role": "user", "content": "say hello" })
        );

        assert!(h.tool_calls.lock().unwrap().is_empty());
        let text = h.recorder.text();
        assert!(text.contains("write:AutoClaw: "), "{text}");
        assert!(text.contains("write:Hello from assistant"), "{text}");
        assert!(!text.contains("Error during processing"), "{text}");
        assert_eq!(result.status, RunStatus::Completed);
        assert_eq!(result.steps, 1);
        assert_eq!(result.message.as_deref(), Some("Hello from assistant"));
        assert_eq!(result.error, None);
        assert_eq!(result.usage, None);
        assert_eq!(h.agent.message_log().len(), 3);
    }

    #[tokio::test]
    async fn runs_tool_calls_until_a_final_answer() {
        let mut h = harness(
            vec![
                Scripted::Stream(vec![tool_call_frame(
                    "call-1",
                    "read_file",
                    r#"{"path":"README.md"}"#,
                )]),
                Scripted::Stream(vec![sse(json!({ "content": "All done" }))]),
            ],
            AppConfig::default(),
            fixed_tool("file content"),
        )
        .await;
        let result = h.agent.chat("read the readme").await;

        assert_eq!(result.status, RunStatus::Completed);
        assert_eq!(result.steps, 2);
        assert_eq!(result.message.as_deref(), Some("All done"));
        let calls = h.tool_calls.lock().unwrap().clone();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, "read_file");
        assert_eq!(calls[0].1, json!({ "path": "README.md" }));

        let requests = h.server.requests().await;
        assert_eq!(requests.len(), 2);
        let second = &requests[1];
        let assistant = &second["messages"][2];
        assert_eq!(assistant["role"], "assistant");
        assert_eq!(assistant["tool_calls"][0]["id"], "call-1");
        assert_eq!(
            second["messages"][3],
            json!({ "role": "tool", "tool_call_id": "call-1", "content": "file content" })
        );

        let text = h.recorder.text();
        assert!(text.contains("line:\n[Tool] read_file"), "{text}");
        assert!(
            text.contains("write:[Calling] read_file\n")
                || text.contains("write:[Calling] read_file"),
            "{text}"
        );
        assert!(text.contains("line:[Result]"), "{text}");
        assert!(text.contains("line:file content"), "{text}");
    }

    #[tokio::test]
    async fn stops_with_an_error_when_the_request_fails() {
        let mut h = harness(
            vec![Scripted::Status(401, r#"{"error":{"message":"bad key"}}"#)],
            AppConfig::default(),
            fixed_tool("unused"),
        )
        .await;
        let result = h.agent.chat("fail please").await;

        assert_eq!(result.status, RunStatus::Error);
        assert_eq!(result.steps, 1);
        assert!(
            result
                .error
                .as_deref()
                .unwrap_or_default()
                .contains("status code 401"),
            "{result:?}"
        );
        let text = h.recorder.text();
        // Without a terminal there is no spinner line; the error goes to stderr.
        assert!(
            text.contains("error:Request failed with status code 401"),
            "{text}"
        );
        assert!(
            !text.contains("write:"),
            "no model text was streamed: {text}"
        );
    }

    #[tokio::test]
    async fn retries_transient_errors_before_the_stream_starts() {
        let mut h = harness(
            vec![
                Scripted::Status(503, r#"{"error":{"message":"overloaded"}}"#),
                Scripted::Stream(vec![sse(json!({ "content": "recovered" }))]),
            ],
            AppConfig::default(),
            fixed_tool("unused"),
        )
        .await;
        let result = h.agent.chat("retry me").await;

        assert_eq!(result.status, RunStatus::Completed, "{result:?}");
        assert_eq!(result.message.as_deref(), Some("recovered"));
        assert_eq!(h.server.requests().await.len(), 2);
        // The failure was recovered, so it is not shown as a run error.
        // (The retry notice itself only updates the spinner label.)
        assert!(!h.recorder.text().contains("Error during processing"));
    }

    #[tokio::test]
    async fn stops_at_the_step_cap() {
        let mut h = harness(
            vec![Scripted::Stream(vec![tool_call_frame(
                "call",
                "read_file",
                "{}",
            )])],
            AppConfig::default(),
            fixed_tool("x"),
        )
        .await;
        h.agent.config.set("maxSteps", 3);
        let result = h.agent.chat("loop forever").await;

        assert_eq!(result.status, RunStatus::MaxSteps);
        assert_eq!(result.steps, 3);
        assert_eq!(h.server.requests().await.len(), 3);
        let text = h.recorder.text();
        assert!(
            text.contains("[MaxSteps] Reached the 3-turn limit"),
            "{text}"
        );
        assert_eq!(result.message, None);
    }

    #[tokio::test]
    async fn feeds_malformed_arguments_back_to_the_model() {
        let mut h = harness(
            vec![
                Scripted::Stream(vec![tool_call_frame("call-1", "read_file", "{not json")]),
                Scripted::Stream(vec![sse(json!({ "content": "fixed" }))]),
            ],
            AppConfig::default(),
            fixed_tool("never reached"),
        )
        .await;
        let result = h.agent.chat("bad args").await;

        assert_eq!(result.status, RunStatus::Completed);
        assert!(h.tool_calls.lock().unwrap().is_empty());
        let requests = h.server.requests().await;
        let fed_back = tool_messages(&requests[1]);
        assert_eq!(fed_back.len(), 1);
        assert!(
            fed_back[0].starts_with("Error: arguments for read_file were not valid JSON ("),
            "{fed_back:?}"
        );
        assert!(fed_back[0].ends_with("Re-issue the tool call with well-formed JSON arguments."));
        let text = h.recorder.text();
        assert!(
            text.contains("malformed arguments (not valid JSON)"),
            "{text}"
        );
    }

    #[tokio::test]
    async fn bounds_oversized_results_and_keeps_the_full_output_on_disk() {
        let mut h = harness(
            vec![
                Scripted::Stream(vec![tool_call_frame(
                    "call-1",
                    "execute_shell_command",
                    "{}",
                )]),
                Scripted::Stream(vec![sse(json!({ "content": "done" }))]),
            ],
            AppConfig::default(),
            // 40 lines: over the 20-line preview, under the context truncation.
            lines_tool(40),
        )
        .await;
        let result = h.agent.chat("big output").await;

        assert_eq!(result.status, RunStatus::Completed);
        let requests = h.server.requests().await;
        let expected: String = (0..40)
            .map(|i| format!("line {i} {}", "x".repeat(70)))
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(tool_messages(&requests[1])[0], expected);
        let saved = h.agent.last_output_file.as_deref().expect("output saved");
        assert!(
            saved.starts_with(h.home.to_string_lossy().as_ref()),
            "{saved}"
        );
        assert_eq!(std::fs::read_to_string(saved).unwrap(), expected);
        let text = h.recorder.text();
        assert!(
            text.contains("... 20 more lines (40 lines total)"),
            "{text}"
        );
        assert!(text.contains("Type '/view' to see full output"), "{text}");
        // Only the first 20 lines are previewed, joined into one write.
        assert!(text.contains("\nline 19 "), "{text}");
        assert!(!text.contains("\nline 20 "), "{text}");
    }

    #[tokio::test]
    async fn truncates_results_that_exceed_the_context_budget() {
        let mut h = harness(
            vec![
                Scripted::Stream(vec![tool_call_frame("call-1", "read_file", "{}")]),
                Scripted::Stream(vec![sse(json!({ "content": "done" }))]),
            ],
            AppConfig::default(),
            repeated_tool("x".repeat(60 * 1024)),
        )
        .await;
        h.agent.chat("huge output").await;

        let requests = h.server.requests().await;
        let fed_back = tool_messages(&requests[1])[0];
        assert!(
            fed_back.contains("[Truncated: showing 0 of 1 lines"),
            "{fed_back}"
        );
        assert!(fed_back.len() < 200);
        assert!(h.agent.last_output_file.is_some());
    }

    #[tokio::test]
    async fn emits_ndjson_events_in_json_mode() {
        let mut config = AppConfig::default();
        config.set("jsonMode", true);
        let mut h = harness(
            vec![
                Scripted::Stream(vec![tool_call_frame(
                    "call-1",
                    "read_file",
                    r#"{"path":"README.md"}"#,
                )]),
                Scripted::Stream(vec![sse(json!({ "content": "All done" }))]),
            ],
            config,
            fixed_tool("file content"),
        )
        .await;
        let result = h.agent.chat("read the readme").await;

        assert_eq!(result.status, RunStatus::Completed);
        // JSON mode prints events only: nothing for a human.
        assert_eq!(h.recorder.text(), "");
        let events = h.recorder.event_names();
        assert_eq!(events, ["run_start", "tool_call", "tool_result", "run_end"]);
        assert_eq!(
            h.recorder.find("run_start"),
            json!({ "event": "run_start", "model": "test-model", "task": "read the readme" })
        );
        assert_eq!(
            h.recorder.find("tool_call"),
            json!({ "event": "tool_call", "step": 1, "tool": "read_file", "args": { "path": "README.md" } })
        );
        assert_eq!(
            h.recorder.find("tool_result"),
            json!({ "event": "tool_result", "step": 1, "tool": "read_file", "truncated": false, "bytes": 12 })
        );
        assert_eq!(
            h.recorder.find("run_end"),
            json!({ "event": "run_end", "status": "completed", "steps": 2, "message": "All done" })
        );
    }

    #[tokio::test]
    async fn reports_saved_output_files_and_usage_in_json_events() {
        let mut config = AppConfig::default();
        config.set("jsonMode", true);
        config.set("includeUsage", true);
        let mut h = harness(
            vec![
                Scripted::Stream(vec![
                    tool_call_frame("call-1", "read_file", "{}"),
                    sse_usage(120, 10),
                ]),
                Scripted::Stream(vec![sse(json!({ "content": "done" })), sse_usage(30, 5)]),
            ],
            config,
            repeated_tool("y\n".repeat(30)),
        )
        .await;
        let result = h.agent.chat("count tokens").await;

        let requests = h.server.requests().await;
        assert_eq!(
            requests[0]["stream_options"],
            json!({ "include_usage": true })
        );
        assert_eq!(
            result.usage,
            Some(Usage {
                prompt_tokens: 150,
                completion_tokens: 15,
                total_tokens: 165
            })
        );
        let names = h.recorder.event_names();
        assert_eq!(
            names,
            ["run_start", "tool_call", "tool_result", "usage", "run_end"]
        );
        let tool_result = h.recorder.find("tool_result");
        assert_eq!(tool_result["truncated"], false);
        assert!(tool_result["output_file"]
            .as_str()
            .is_some_and(|path| path.ends_with(".txt")));
        let usage = h.recorder.find("usage");
        assert_eq!(usage["step"], 1);
        assert_eq!(usage["prompt_tokens"], 120);
        let run_end = h.recorder.find("run_end");
        assert_eq!(run_end["usage"]["total_tokens"], 165);
    }

    #[tokio::test]
    async fn does_not_request_usage_tracking_by_default() {
        let mut h = harness(
            vec![Scripted::Stream(vec![
                sse(json!({ "content": "ok" })),
                sse_usage(5, 1),
            ])],
            AppConfig::default(),
            fixed_tool("unused"),
        )
        .await;
        let result = h.agent.chat("x").await;
        let requests = h.server.requests().await;
        assert!(requests[0].get("stream_options").is_none());
        // A provider may still send usage; it is reported when it does.
        assert_eq!(
            result.usage,
            Some(Usage {
                prompt_tokens: 5,
                completion_tokens: 1,
                total_tokens: 6
            })
        );
    }

    #[tokio::test]
    async fn trims_old_tool_results_from_history() {
        let mut h = harness(
            vec![Scripted::Stream(vec![tool_call_frame(
                "call",
                "read_file",
                "{}",
            )])],
            AppConfig::default(),
            repeated_tool("x".repeat(2000)),
        )
        .await;
        h.agent.config.set("maxSteps", 8);
        let result = h.agent.chat("read a lot").await;

        assert_eq!(result.status, RunStatus::MaxSteps);
        let requests = h.server.requests().await;
        let last = tool_messages(requests.last().unwrap());
        assert!(last.len() >= 5);
        // Early results are replaced by a bounded excerpt.
        assert!(last[0].contains(TOOL_RESULT_TRIM_MARKER));
        assert!(last[0].chars().count() < 400);
        // The three most recent results keep their full payload.
        for content in &last[last.len() - 3..] {
            assert!(!content.contains(TOOL_RESULT_TRIM_MARKER));
            assert!(content.starts_with(&"x".repeat(2000)));
        }
    }

    #[tokio::test]
    async fn appends_a_run_record() {
        let mut h = harness(
            vec![Scripted::Stream(vec![sse(json!({ "content": "logged" }))])],
            AppConfig::default(),
            fixed_tool("unused"),
        )
        .await;
        h.agent.chat("history marker XYZ").await;

        let log = h.home.join("logs").join("runs.jsonl");
        let raw = std::fs::read_to_string(&log).expect("runs.jsonl");
        let record: Value = raw
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .find(|record| record["task"] == "history marker XYZ")
            .expect("the run is logged");
        assert_eq!(record["status"], "completed");
        assert_eq!(record["model"], "test-model");
        assert_eq!(record["steps"], 1);
        assert!(record["time"].is_string());
        assert!(record["durationMs"].as_f64().is_some_and(|ms| ms >= 0.0));
        assert!(record.get("error").is_none());
    }

    #[tokio::test]
    async fn stops_with_timeout_when_the_budget_runs_out_between_steps() {
        let slow_tool: ToolFn = Arc::new(|_, _| {
            Box::pin(async {
                tokio::time::sleep(Duration::from_millis(150)).await;
                "slow".to_string()
            })
        });
        let mut config = AppConfig::default();
        config.set("taskTimeoutMs", 60);
        config.set("maxSteps", 100);
        let mut h = harness(
            vec![Scripted::Stream(vec![tool_call_frame(
                "call",
                "read_file",
                "{}",
            )])],
            config,
            slow_tool,
        )
        .await;
        let result = h.agent.chat("slow task").await;

        assert_eq!(result.status, RunStatus::Timeout);
        // One slow tool call was enough to burn the budget.
        assert_eq!(h.server.requests().await.len(), 1);
        assert_eq!(result.error, None);
        let text = h.recorder.text();
        assert!(
            text.contains("[TaskTimeout] Wall-clock limit of 60ms reached"),
            "{text}"
        );
    }

    #[tokio::test]
    async fn reports_timeout_when_the_stream_outlives_the_deadline() {
        let mut config = AppConfig::default();
        config.set("taskTimeoutMs", 300);
        let mut h = harness(vec![Scripted::Hang], config, fixed_tool("unused")).await;
        let result = h.agent.chat("hang").await;

        assert_eq!(result.status, RunStatus::Timeout);
        assert_eq!(
            result.error.as_deref(),
            Some("task wall-clock timeout after 300ms")
        );
    }

    #[tokio::test]
    async fn appends_escalating_reminders_for_identical_calls() {
        let mut h = harness(
            vec![Scripted::Stream(vec![tool_call_frame(
                "call",
                "read_file",
                r#"{"path":"same.txt"}"#,
            )])],
            AppConfig::default(),
            fixed_tool("same"),
        )
        .await;
        // The last request carries the results of the first five steps.
        h.agent.config.set("maxSteps", 6);
        let result = h.agent.chat("repeat").await;

        assert_eq!(result.status, RunStatus::MaxSteps);
        let requests = h.server.requests().await;
        let fed_back = tool_messages(requests.last().unwrap());
        assert_eq!(fed_back.len(), 5);
        for content in &fed_back[..2] {
            assert_eq!(*content, "same");
        }
        assert!(fed_back[2].ends_with("\n[AutoClaw] Note: this is the 3th identical read_file call in a row. If it keeps returning the same result, change approach instead of repeating it."));
        assert!(fed_back[3].contains("this is the 4th identical read_file call in a row"));
        assert!(fed_back[4].contains("You have now made the identical read_file call 5 times in a row (arguments: {\"path\":\"same.txt\"})"));
    }

    #[tokio::test]
    async fn resets_the_repeat_counter_when_the_call_changes() {
        let mut h = harness(
            vec![
                Scripted::Stream(vec![tool_call_frame(
                    "call",
                    "read_file",
                    r#"{"path":"a.txt"}"#,
                )]),
                Scripted::Stream(vec![tool_call_frame(
                    "call",
                    "read_file",
                    r#"{"path":"b.txt"}"#,
                )]),
                Scripted::Stream(vec![tool_call_frame(
                    "call",
                    "read_file",
                    r#"{"path":"a.txt"}"#,
                )]),
                Scripted::Stream(vec![tool_call_frame(
                    "call",
                    "read_file",
                    r#"{"path":"b.txt"}"#,
                )]),
                Scripted::Stream(vec![tool_call_frame(
                    "call",
                    "read_file",
                    r#"{"path":"a.txt"}"#,
                )]),
                Scripted::Stream(vec![tool_call_frame(
                    "call",
                    "read_file",
                    r#"{"path":"b.txt"}"#,
                )]),
            ],
            AppConfig::default(),
            fixed_tool("same"),
        )
        .await;
        h.agent.config.set("maxSteps", 6);
        h.agent.chat("alternate").await;

        let requests = h.server.requests().await;
        let fed_back = tool_messages(requests.last().unwrap());
        assert_eq!(fed_back.len(), 5);
        for content in fed_back {
            assert_eq!(
                content, "same",
                "changing the arguments resets the repeat counter"
            );
        }
    }

    #[test]
    fn treats_argument_order_as_the_same_call() {
        let canonical =
            canonical_args(&json!({ "b": 1, "a": { "d": 2, "c": [3, { "z": 1, "y": 2 }] } }));
        assert_eq!(canonical, r#"{"a":{"c":[3,{"y":2,"z":1}],"d":2},"b":1}"#);
    }

    #[tokio::test]
    async fn falls_back_to_the_default_step_cap_for_a_non_numeric_max_steps() {
        let mut h = harness(
            vec![Scripted::Stream(vec![tool_call_frame(
                "call",
                "read_file",
                "{}",
            )])],
            AppConfig::default(),
            fixed_tool("x"),
        )
        .await;
        h.agent.config.set("maxSteps", "not a number");
        let result = h.agent.chat("runaway").await;

        assert_eq!(result.status, RunStatus::MaxSteps);
        assert_eq!(result.steps, DEFAULT_MAX_STEPS);
    }

    #[tokio::test]
    async fn treats_a_non_numeric_timeout_as_no_timeout() {
        let mut config = AppConfig::default();
        config.set("taskTimeoutMs", "junk");
        let mut h = harness(
            vec![Scripted::Stream(vec![sse(json!({ "content": "fine" }))])],
            config,
            fixed_tool("unused"),
        )
        .await;
        let result = h.agent.chat("x").await;
        assert_eq!(result.status, RunStatus::Completed);
    }

    #[tokio::test]
    async fn stays_silent_in_quiet_progress_mode() {
        let mut config = AppConfig::default();
        config.set("quietProgress", true);
        let mut h = harness(
            vec![
                Scripted::Stream(vec![tool_call_frame("call", "read_file", "{}")]),
                Scripted::Stream(vec![sse(json!({ "content": "done" }))]),
            ],
            config,
            fixed_tool("x"),
        )
        .await;
        let result = h.agent.chat("quiet").await;

        assert_eq!(result.status, RunStatus::Completed);
        assert_eq!(h.recorder.text(), "");
        assert!(h.recorder.event_names().is_empty());
    }

    #[tokio::test]
    async fn a_panicking_tool_handler_becomes_an_error_result() {
        let mut h = harness(
            vec![
                Scripted::Stream(vec![tool_call_frame("call", "read_file", "{}")]),
                Scripted::Stream(vec![sse(json!({ "content": "recovered" }))]),
            ],
            AppConfig::default(),
            Arc::new(|_, _| Box::pin(async { panic!("tool exploded") })),
        )
        .await;
        let result = h.agent.chat("boom").await;

        assert_eq!(result.status, RunStatus::Completed);
        assert_eq!(
            tool_messages(&h.server.requests().await[1])[0],
            "Error: tool handler panicked"
        );
    }

    #[test]
    fn the_system_prompt_describes_the_environment_and_registered_tools() {
        let prompt = build_system_prompt(&AppConfig::default(), None);
        assert!(prompt.starts_with("You are AutoClaw, a lightweight AI agent"));
        assert!(
            prompt.contains("- Shell: execute_shell_command"),
            "{prompt}"
        );
        assert!(prompt.contains("- Files: read_file / write_file"));
        assert!(prompt.contains("- Utility: get_current_datetime"));
        assert!(prompt.contains("RULES OF ENGAGEMENT:"));
        // Only registered tools are advertised.
        assert!(!prompt.contains("web_search"), "{prompt}");
        assert!(prompt.contains(&format!(
            "- AutoClaw Version: {} (native build)",
            env!("CARGO_PKG_VERSION")
        )));

        let with_skills = build_system_prompt(
            &AppConfig::default(),
            Some("## Skills\n- demo (v1.0.0): shows a skill"),
        );
        assert!(with_skills.contains("- Utility: get_current_datetime — accurate system time for temporal reasoning\n\n## Skills\n- demo (v1.0.0): shows a skill\n\nRULES OF ENGAGEMENT:"));
    }

    // The scope override is process-wide, so this test holds the lock while
    // it awaits: the other tests that could take it are not running.
    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn the_system_prompt_lists_the_installed_skills() {
        let _guard = crate::skills::lock_default_scopes();
        let skills = tempfile::tempdir().unwrap();
        // One skill directory inside the scope, as discovery expects.
        let demo = skills.path().join("demo");
        std::fs::create_dir_all(&demo).unwrap();
        std::fs::write(
            demo.join("SKILL.md"),
            "---\nname: demo-skill\ndescription: Shows a skill\nversion: 1.0.0\n---\n# Demo\n",
        )
        .unwrap();
        crate::skills::set_default_scopes_for_tests(Some(vec![crate::skills::SkillScope {
            dir: skills.path().to_path_buf(),
            source: crate::skills::SkillSource::User,
        }]));
        // Skills are enabled explicitly: the harness turns them off unless
        // a test says otherwise.
        let mut config = AppConfig::default();
        config.set("maxSteps", 1);
        config.set("skillsEnabled", true);
        let mut h = harness(
            vec![Scripted::Stream(vec![sse(json!({ "content": "ok" }))])],
            config,
            fixed_tool("x"),
        )
        .await;
        h.agent.chat("hi").await;
        let requests = h.server.requests().await;
        let system = requests[0]["messages"][0]["content"]
            .as_str()
            .expect("the system prompt");
        assert!(system.contains("INSTALLED SKILL PACKAGES"), "{system}");
        assert!(
            system.contains(&format!(
                "- demo-skill (v1.0.0): Shows a skill [read {}]",
                demo.join("SKILL.md").display()
            )),
            "{system}"
        );
        crate::skills::set_default_scopes_for_tests(None);
    }

    #[test]
    fn the_shell_rule_matches_the_resolved_shell() {
        let mut config = AppConfig::default();
        config.set("shell", "cmd");
        let prompt = build_system_prompt(&config, None);
        assert!(
            prompt.contains("8. Mind the shell noted above: on Windows it is cmd.exe, not bash"),
            "{prompt}"
        );
        config.set("shell", "powershell");
        assert!(build_system_prompt(&config, None).contains("8. The shell is Windows PowerShell"));
    }

    #[test]
    fn step_cap_and_timeout_follow_the_precedence_rules() {
        let mut config = AppConfig::default();
        assert_eq!(resolve_max_steps(&config), DEFAULT_MAX_STEPS);
        config.set("maxSteps", 7.9);
        assert_eq!(resolve_max_steps(&config), 7);
        config.set("maxSteps", 0);
        assert_eq!(
            resolve_max_steps(&config),
            DEFAULT_MAX_STEPS,
            "0 falls through to the default"
        );
        config.set("maxSteps", -4);
        assert_eq!(resolve_max_steps(&config), DEFAULT_MAX_STEPS);
        assert_eq!(resolve_task_timeout_ms(&config), None);
        config.set("taskTimeoutMs", "2500");
        assert_eq!(resolve_task_timeout_ms(&config), Some(2500.0));
        config.set("taskTimeoutMs", -1);
        assert_eq!(resolve_task_timeout_ms(&config), None);
    }
}
