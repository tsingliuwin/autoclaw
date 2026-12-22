//! Batch mode turns AutoClaw into a swarm worker: a JSONL manifest goes
//! in, one isolated agent run per task, a JSONL result file comes out.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::io::{IsTerminal, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::agent::{Agent, AgentRunResult, RunStatus};
use crate::config::{AppConfig, CliOptions};
use crate::llm::Usage;
use crate::providers::resolve_provider;
use crate::ui;

/// What a manifest line that is not a usable task is told.
const NOT_A_TASK: &str = "not valid JSON or missing \"task\" field";

#[derive(Debug, Clone, PartialEq)]
pub struct ManifestEntry {
    pub line_no: usize,
    pub id: String,
    pub task: String,
    pub max_steps: Option<f64>,
    pub task_timeout_ms: Option<f64>,
    pub model: Option<String>,
    pub provider: Option<String>,
    /// Set when the line is not a usable task. The entry still gets a
    /// result line, so the results file accounts for every line submitted.
    pub error: Option<String>,
}

/// One line of the results file. The JSON keeps the TypeScript version's
/// shape: a task that ran carries `steps` and `message`, one that did not
/// carries neither.
#[derive(Debug, Clone)]
pub struct BatchResult {
    pub id: String,
    pub status: RunStatus,
    pub steps: Option<u32>,
    /// `None` for a task that did not run; `Some(None)` for a task that ran
    /// but whose model never answered in plain text.
    pub message: Option<Option<String>>,
    pub error: Option<String>,
    pub usage: Option<Usage>,
    pub duration_ms: u64,
}

impl BatchResult {
    fn failed(id: &str, error: String) -> BatchResult {
        BatchResult {
            id: id.to_string(),
            status: RunStatus::Error,
            steps: None,
            message: None,
            error: Some(error),
            usage: None,
            duration_ms: 0,
        }
    }

    fn from_run(id: &str, run: AgentRunResult, elapsed: Duration) -> BatchResult {
        BatchResult {
            id: id.to_string(),
            status: run.status,
            steps: Some(run.steps),
            message: Some(run.message),
            error: run.error,
            usage: run.usage,
            duration_ms: elapsed.as_millis() as u64,
        }
    }

    /// The line as it is written to the results file.
    pub fn to_json(&self) -> Value {
        let mut object = serde_json::Map::new();
        object.insert("id".into(), json!(self.id));
        object.insert("status".into(), json!(self.status));
        if let Some(steps) = self.steps {
            object.insert("steps".into(), json!(steps));
        }
        if let Some(message) = &self.message {
            object.insert("message".into(), json!(message));
        } else if self.steps.is_some() {
            object.insert("message".into(), Value::Null);
        }
        if let Some(error) = &self.error {
            object.insert("error".into(), json!(error));
        }
        if let Some(usage) = &self.usage {
            object.insert("usage".into(), json!(usage));
        }
        object.insert("durationMs".into(), json!(self.duration_ms));
        Value::Object(object)
    }

    /// A result line from an earlier run, read leniently: it is only used
    /// for the summary, never written back.
    fn from_previous(line: &Value) -> Option<BatchResult> {
        let id = line.get("id")?.as_str()?.trim();
        if id.is_empty() {
            return None;
        }
        let status = match line.get("status").and_then(Value::as_str) {
            Some("completed") => RunStatus::Completed,
            Some("max_steps") => RunStatus::MaxSteps,
            Some("timeout") => RunStatus::Timeout,
            _ => RunStatus::Error,
        };
        let usage = line.get("usage").map(|usage| {
            let number = |key: &str| usage.get(key).and_then(Value::as_u64).unwrap_or_default();
            Usage {
                prompt_tokens: number("prompt_tokens"),
                completion_tokens: number("completion_tokens"),
                total_tokens: number("total_tokens"),
            }
        });
        Some(BatchResult {
            id: id.to_string(),
            status,
            steps: line
                .get("steps")
                .and_then(Value::as_u64)
                .map(|steps| steps as u32),
            message: Some(
                line.get("message")
                    .and_then(Value::as_str)
                    .map(str::to_string),
            ),
            error: line
                .get("error")
                .and_then(Value::as_str)
                .filter(|error| !error.is_empty())
                .map(str::to_string),
            usage,
            duration_ms: line
                .get("durationMs")
                .and_then(Value::as_u64)
                .unwrap_or_default(),
        })
    }
}

#[derive(Debug, Default)]
pub struct BatchOutcome {
    pub results: Vec<BatchResult>,
    pub completed: usize,
    pub failed: usize,
    pub skipped: usize,
}

/// Blank lines and lines starting with '#' are skipped. Malformed lines are
/// kept as errored entries (in manifest order) rather than dropped, so the
/// result file accounts for every task the user submitted.
pub fn parse_manifest(raw: &str) -> Vec<ManifestEntry> {
    // A byte order mark from a Windows editor is not part of the first task.
    let raw = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    raw.split('\n')
        .enumerate()
        .filter_map(|(index, line)| {
            let line_no = index + 1;
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                return None;
            }
            let parsed: Option<Value> = serde_json::from_str(trimmed).ok();
            let fields = parsed.as_ref().and_then(Value::as_object);
            let text = |key: &str| {
                fields
                    .and_then(|fields| fields.get(key))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
            };
            let number = |key: &str| {
                fields
                    .and_then(|fields| fields.get(key))
                    .and_then(Value::as_f64)
                    .filter(|value| *value > 0.0)
            };
            let id = text("id")
                .map(str::to_string)
                .unwrap_or_else(|| format!("task-{line_no}"));
            let Some(task) = text("task") else {
                return Some(ManifestEntry {
                    line_no,
                    id,
                    task: String::new(),
                    max_steps: None,
                    task_timeout_ms: None,
                    model: None,
                    provider: None,
                    error: Some(NOT_A_TASK.to_string()),
                });
            };
            Some(ManifestEntry {
                line_no,
                id,
                task: task.to_string(),
                max_steps: number("maxSteps"),
                task_timeout_ms: number("taskTimeoutMs"),
                model: text("model").map(str::to_string),
                provider: text("provider").map(str::to_string),
                error: None,
            })
        })
        .collect()
}

/// `-c` as the TypeScript version read it: a leading integer, anything
/// else counts as 1, and never below 1.
pub fn parse_concurrency(value: Option<&str>) -> usize {
    let parsed = value.and_then(|value| {
        let value = value.trim_start();
        let (negative, digits) = match value.as_bytes().first() {
            Some(b'-') => (true, &value[1..]),
            Some(b'+') => (false, &value[1..]),
            _ => (false, value),
        };
        let end = digits
            .bytes()
            .position(|byte| !byte.is_ascii_digit())
            .unwrap_or(digits.len());
        (end > 0).then(|| {
            let magnitude: i64 = digits[..end].parse().unwrap_or(i64::MAX);
            if negative {
                -magnitude
            } else {
                magnitude
            }
        })
    });
    usize::try_from(parsed.unwrap_or(0).max(1)).unwrap_or(usize::MAX)
}

/// `<manifest base>.results.jsonl`: only the file name's extension is
/// replaced, so a directory with a dot in its name stays as it is.
pub fn default_results_path(manifest: &Path) -> PathBuf {
    manifest.with_extension("results.jsonl")
}

#[derive(Debug, Default)]
pub struct ResumeState {
    pub completed_ids: HashSet<String>,
    pub previous_by_id: HashMap<String, BatchResult>,
}

/// Reads an earlier results file: what it says about each task.
pub fn read_previous_results(raw: &str) -> ResumeState {
    let mut state = ResumeState::default();
    for line in raw.split('\n') {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        // Malformed lines in the previous results file are ignored.
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let Some(result) = BatchResult::from_previous(&value) else {
            continue;
        };
        if result.status == RunStatus::Completed {
            state.completed_ids.insert(result.id.clone());
        }
        state.previous_by_id.insert(result.id.clone(), result);
    }
    state
}

#[derive(Default)]
pub struct RunBatchOptions {
    pub fail_fast: bool,
    pub concurrency: Option<usize>,
    pub resume: Option<ResumeState>,
}

/// What is shared between the workers of one batch: the next task index,
/// the fail-fast flag and the tally. Each task's run itself is private to
/// its worker.
struct Shared<'a> {
    entries: &'a [ManifestEntry],
    resume: Option<&'a ResumeState>,
    fail_fast: bool,
    next: AtomicUsize,
    stopped: AtomicBool,
    tally: tokio::sync::Mutex<BatchOutcome>,
    on_result: &'a (dyn Fn(&ManifestEntry, &BatchResult, usize, usize) + Send + Sync),
}

/// Runs every entry through `execute`, at most `concurrency` at a time.
/// Results come back in completion order. `on_result` is called once per
/// entry, with the number of entries finished so far.
pub async fn run_batch<E, Fut>(
    entries: &[ManifestEntry],
    execute: E,
    options: RunBatchOptions,
    on_result: &(dyn Fn(&ManifestEntry, &BatchResult, usize, usize) + Send + Sync),
) -> BatchOutcome
where
    E: Fn(&ManifestEntry) -> Fut + Sync,
    Fut: Future<Output = Result<BatchResult, String>>,
{
    let total = entries.len();
    let shared = Shared {
        entries,
        resume: options.resume.as_ref(),
        fail_fast: options.fail_fast,
        next: AtomicUsize::new(0),
        stopped: AtomicBool::new(false),
        tally: tokio::sync::Mutex::new(BatchOutcome::default()),
        on_result,
    };
    let concurrency = options.concurrency.unwrap_or(1).max(1).min(total.max(1));
    let workers = (0..concurrency).map(|_| worker(&shared, &execute));
    futures_util::future::join_all(workers).await;
    shared.tally.into_inner()
}

async fn worker<E, Fut>(shared: &Shared<'_>, execute: &E)
where
    E: Fn(&ManifestEntry) -> Fut + Sync,
    Fut: Future<Output = Result<BatchResult, String>>,
{
    while !shared.stopped.load(Ordering::SeqCst) {
        let index = shared.next.fetch_add(1, Ordering::SeqCst);
        if index >= shared.entries.len() {
            break;
        }
        run_entry(shared, &shared.entries[index], execute).await;
    }
}

async fn run_entry<E, Fut>(shared: &Shared<'_>, entry: &ManifestEntry, execute: &E)
where
    E: Fn(&ManifestEntry) -> Fut + Sync,
    Fut: Future<Output = Result<BatchResult, String>>,
{
    let already_done = shared
        .resume
        .is_some_and(|resume| resume.completed_ids.contains(&entry.id));
    let result = if let Some(error) = &entry.error {
        BatchResult::failed(
            &entry.id,
            format!("Manifest line {}: {error}", entry.line_no),
        )
    } else if already_done {
        shared.tally.lock().await.skipped += 1;
        match shared
            .resume
            .and_then(|resume| resume.previous_by_id.get(&entry.id))
        {
            Some(previous) => previous.clone(),
            None => BatchResult::failed(&entry.id, "missing previous result".to_string()),
        }
    } else {
        match execute(entry).await {
            Ok(result) => result,
            Err(message) => BatchResult::failed(&entry.id, message),
        }
    };

    let done = {
        let mut tally = shared.tally.lock().await;
        if result.status == RunStatus::Completed {
            tally.completed += 1;
        } else {
            tally.failed += 1;
        }
        tally.results.push(result.clone());
        tally.results.len()
    };
    (shared.on_result)(entry, &result, done, shared.entries.len());
    if shared.fail_fast && result.status != RunStatus::Completed {
        shared.stopped.store(true, Ordering::SeqCst);
    }
}

pub struct BatchArgs {
    pub manifest: PathBuf,
    pub output: Option<PathBuf>,
    pub fail_fast: bool,
    pub resume: bool,
    pub concurrency: Option<String>,
}

/// The model, endpoint and configuration a single task runs with: the
/// task's own overrides beat the resolved defaults.
fn task_runtime(
    base: &AppConfig,
    default_model: &str,
    default_base_url: Option<&str>,
    entry: &ManifestEntry,
    quiet: bool,
) -> (AppConfig, String, Option<String>) {
    let preset = resolve_provider(entry.provider.as_deref());
    let model = entry
        .model
        .clone()
        .or_else(|| preset.map(|preset| preset.default_model.to_string()))
        .unwrap_or_else(|| default_model.to_string());
    let base_url = preset
        .map(|preset| preset.base_url.to_string())
        .or_else(|| default_base_url.map(str::to_string));
    let mut config = base.clone();
    // The results file is the machine-readable contract in batch mode.
    config.set("jsonMode", false);
    // Concurrent workers suppress per-task progress so stdout carries only
    // the batch's own summary lines.
    config.set("quietProgress", quiet);
    if let Some(max_steps) = entry.max_steps {
        config.set("maxSteps", max_steps);
    }
    if let Some(task_timeout_ms) = entry.task_timeout_ms {
        config.set("taskTimeoutMs", task_timeout_ms);
    }
    (config, model, base_url)
}

/// `autoclaw batch`: returns the process exit code.
pub async fn run_command(args: BatchArgs, options: CliOptions) -> i32 {
    let runtime = crate::config::resolve_runtime(&options);
    if runtime.api_key.is_empty() {
        println!("{}", ui::yellow("API Key not found."));
        eprintln!("{}", ui::red("API Key is required to proceed."));
        return 1;
    }
    crate::output::prune_run_artifacts(&crate::config::autoclaw_dir());

    let manifest = args.manifest.display().to_string();
    let raw = match std::fs::read(&args.manifest) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(err) => {
            eprintln!(
                "{}",
                ui::red(format!("Cannot read manifest {manifest}: {err}"))
            );
            return 1;
        }
    };
    let entries = parse_manifest(&raw);
    if entries.is_empty() {
        eprintln!(
            "{}",
            ui::red(format!(
                "Manifest {manifest} contains no tasks (blank lines and '#' comments are skipped)."
            ))
        );
        return 1;
    }

    let output = args
        .output
        .clone()
        .unwrap_or_else(|| default_results_path(&args.manifest));
    let output_text = output.display().to_string();
    let resume = if args.resume {
        match std::fs::read_to_string(&output) {
            Ok(previous) => Some(read_previous_results(&previous)),
            Err(_) => {
                println!(
                    "{}",
                    ui::yellow(format!(
                        "--resume: no previous results at {output_text}; starting fresh."
                    ))
                );
                Some(ResumeState::default())
            }
        }
    } else {
        None
    };
    let concurrency = parse_concurrency(args.concurrency.as_deref());

    // Results are persisted incrementally: one line per task, appended the
    // moment it finishes. A crashed or killed batch therefore keeps
    // everything that completed, and --resume has something to read on the
    // next attempt. With --resume the previous file is the starting point
    // (skipped tasks' lines are already in it); without it a fresh run
    // truncates first.
    if resume.is_none() {
        if let Err(err) = std::fs::write(&output, b"") {
            eprintln!(
                "{}",
                ui::red(format!("Cannot write results to {output_text}: {err}"))
            );
            return 1;
        }
    }

    println!(
        "{}",
        ui::bold_cyan(format!(
            "AutoClaw Batch 🦞  {} task(s){}{}",
            entries.len(),
            if concurrency > 1 {
                format!(" (concurrency {concurrency})")
            } else {
                String::new()
            },
            if resume.is_some() { " [resume]" } else { "" }
        ))
    );
    // An unattended batch without --yes: no human can answer a confirmation
    // prompt, so every execute_shell_command will be denied. That is almost
    // always an accident — say so before hours of tasks burn their step caps.
    if !runtime.config.truthy("autoConfirm") && !std::io::stdin().is_terminal() {
        println!(
            "{}",
            ui::yellow(
                "Warning: no --yes and stdin is not a terminal — every shell command will be denied (file/web tools still work). If the tasks need the shell, re-run with -y."
            )
        );
    }
    println!("{}", ui::dim(format!("Results: {output_text}\n")));

    let started = Instant::now();
    // A batch in flight is an interrupted job, not a success: Ctrl+C makes
    // the process exit 130.
    crate::set_interrupted_exit_code(130);

    let quiet = concurrency > 1;
    let execute = |entry: &ManifestEntry| {
        let (config, model, base_url) = task_runtime(
            &runtime.config,
            &runtime.model,
            runtime.base_url.as_deref(),
            entry,
            quiet,
        );
        let api_key = runtime.api_key.clone();
        // Owned copies: the future must not borrow from the shared entry.
        let task = entry.task.clone();
        let id = entry.id.clone();
        async move {
            let started = Instant::now();
            let mut agent = Agent::new(&api_key, base_url.as_deref(), &model, config)
                .map_err(|err| err.message)?;
            let run = agent.chat(&task).await;
            Ok(BatchResult::from_run(&id, run, started.elapsed()))
        }
    };
    // Which tasks' result lines are already in the results file.
    let recorded: Arc<HashSet<String>> = resume
        .as_ref()
        .map(|state| Arc::new(state.completed_ids.clone()))
        .unwrap_or_default();
    let on_result = |entry: &ManifestEntry, result: &BatchResult, done: usize, total: usize| {
        if !recorded.contains(&entry.id) {
            append_result(&output, result);
        }
        let line = if result.status == RunStatus::Completed {
            ui::green
        } else {
            ui::red
        };
        println!(
            "{}",
            line(format!(
                "[{done}/{total}] {} -> {} ({}s)",
                entry.id,
                result.status.as_str(),
                (result.duration_ms as f64 / 1000.0).round() as u64
            ))
        );
    };
    let outcome = run_batch(
        &entries,
        execute,
        RunBatchOptions {
            fail_fast: args.fail_fast,
            concurrency: Some(concurrency),
            resume,
        },
        &on_result,
    )
    .await;

    crate::set_interrupted_exit_code(0);
    let skip_note = if outcome.skipped > 0 {
        format!(", {} skipped (resume)", outcome.skipped)
    } else {
        String::new()
    };
    println!(
        "{}",
        ui::cyan(format!(
            "\nBatch done: {}/{} completed, {} failed{skip_note} in {}s -> {output_text}",
            outcome.completed,
            entries.len(),
            outcome.failed,
            (started.elapsed().as_secs_f64()).round() as u64
        ))
    );
    i32::from(outcome.failed > 0)
}

/// Adds one result line to the results file. A failure to append is
/// reported and the batch goes on.
fn append_result(output: &Path, result: &BatchResult) {
    let appended = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(output)
        .and_then(|mut file| writeln!(file, "{}", result.to_json()));
    if let Err(err) = appended {
        eprintln!(
            "{}",
            ui::yellow(format!(
                "Warning: failed to append result for '{}' to {}: {err}",
                result.id,
                output.display()
            ))
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str) -> ManifestEntry {
        ManifestEntry {
            line_no: 1,
            id: id.to_string(),
            task: id.to_string(),
            max_steps: None,
            task_timeout_ms: None,
            model: None,
            provider: None,
            error: None,
        }
    }

    fn done(id: &str, duration_ms: u64) -> BatchResult {
        BatchResult {
            id: id.to_string(),
            status: RunStatus::Completed,
            steps: Some(1),
            message: Some(Some("Done".to_string())),
            error: None,
            usage: None,
            duration_ms,
        }
    }

    #[test]
    fn parses_tasks_and_falls_back_to_line_number_ids() {
        let entries = parse_manifest(
            "{\"task\":\"do a\"}\n{\"id\":\"custom\",\"task\":\"do b\",\"maxSteps\":5,\"model\":\"m1\",\"provider\":\"deepseek\"}",
        );
        assert_eq!(entries.len(), 2);
        assert_eq!(
            entries[0],
            ManifestEntry {
                task: "do a".to_string(),
                ..entry("task-1")
            }
        );
        assert_eq!(entries[1].id, "custom");
        assert_eq!(entries[1].task, "do b");
        assert_eq!(entries[1].max_steps, Some(5.0));
        assert_eq!(entries[1].model.as_deref(), Some("m1"));
        assert_eq!(entries[1].provider.as_deref(), Some("deepseek"));
        assert!(entries[1].error.is_none());
    }

    #[test]
    fn marks_malformed_lines_as_errored_entries_instead_of_dropping_them() {
        let entries = parse_manifest(
            "not json\n{\"id\":\"ok\",\"task\":\"fine\"}\n{\"id\":\"no-task\"}\n\"just a string\"",
        );
        assert_eq!(entries.len(), 4);
        assert_eq!(entries[0].line_no, 1);
        assert_eq!(entries[0].id, "task-1");
        assert_eq!(entries[0].error.as_deref(), Some(NOT_A_TASK));
        assert_eq!(entries[1].id, "ok");
        assert_eq!(entries[1].task, "fine");
        assert_eq!(entries[2].line_no, 3);
        assert_eq!(entries[2].id, "no-task");
        assert!(entries[2].error.is_some());
        assert!(entries[3].error.is_some());
    }

    #[test]
    fn skips_blank_lines_and_comments_while_keeping_original_line_numbers() {
        let entries = parse_manifest("\n# a comment\n{\"task\":\"x\"}\n   \n");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].line_no, 3);
        assert_eq!(entries[0].task, "x");
    }

    #[test]
    fn a_byte_order_mark_and_blank_identifiers_do_not_hide_a_task() {
        let entries = parse_manifest(
            "\u{feff}{\"id\":\"  \",\"task\":\"x\"}\n{\"id\":\"ok\",\"task\":\" \"}",
        );
        assert_eq!(entries.len(), 2);
        // A blank id falls back to the line number; a blank task is not a task.
        assert_eq!(entries[0].id, "task-1");
        assert!(entries[1].error.is_some());
    }

    #[test]
    fn the_default_results_file_replaces_only_the_file_name_extension() {
        assert_eq!(
            default_results_path(Path::new("tasks.jsonl")),
            Path::new("tasks.results.jsonl")
        );
        assert_eq!(
            default_results_path(Path::new("tasks")),
            Path::new("tasks.results.jsonl")
        );
        assert_eq!(
            default_results_path(Path::new("tasks.a.b")),
            Path::new("tasks.a.results.jsonl")
        );
        // A dot in a directory name is not an extension.
        assert_eq!(
            default_results_path(Path::new("releases/1.2/tasks")),
            Path::new("releases/1.2/tasks.results.jsonl")
        );
    }

    #[test]
    fn concurrency_is_a_leading_integer_and_never_below_one() {
        assert_eq!(parse_concurrency(None), 1);
        assert_eq!(parse_concurrency(Some("")), 1);
        assert_eq!(parse_concurrency(Some("abc")), 1);
        assert_eq!(parse_concurrency(Some("0")), 1);
        assert_eq!(parse_concurrency(Some("-2")), 1);
        assert_eq!(parse_concurrency(Some(" 3abc")), 3);
        assert_eq!(parse_concurrency(Some("+4")), 4);
        assert_eq!(parse_concurrency(Some("1e3")), 1);
        // Larger than any task count; only the task count caps it.
        assert!(parse_concurrency(Some("99999999999999999999")) >= i64::MAX as usize);
    }

    #[test]
    fn result_lines_keep_the_typescript_shape() {
        let ran = done("t1", 5);
        assert_eq!(
            serde_json::to_string(&ran.to_json()).unwrap(),
            "{\"id\":\"t1\",\"status\":\"completed\",\"steps\":1,\"message\":\"Done\",\"durationMs\":5}"
        );
        let never_ran = BatchResult::failed("t2", "boom".to_string());
        assert_eq!(
            serde_json::to_string(&never_ran.to_json()).unwrap(),
            "{\"id\":\"t2\",\"status\":\"error\",\"error\":\"boom\",\"durationMs\":0}"
        );
        let no_message = BatchResult {
            message: Some(None),
            ..done("t3", 1)
        };
        assert!(serde_json::to_string(&no_message.to_json())
            .unwrap()
            .contains("\"message\":null"));
    }

    #[test]
    fn previous_results_are_read_leniently() {
        let state = read_previous_results(
            "{\"id\":\"a\",\"status\":\"completed\",\"steps\":1,\"message\":\"Done\",\"durationMs\":5}\n\
             not json\n\
             {\"id\":\"b\",\"status\":\"error\",\"error\":\"x\",\"durationMs\":3}\n\
             {\"status\":\"completed\"}\n",
        );
        assert!(state.completed_ids.contains("a"));
        assert!(!state.completed_ids.contains("b"));
        assert_eq!(state.previous_by_id.len(), 2);
        assert_eq!(
            state.previous_by_id["a"].message,
            Some(Some("Done".to_string()))
        );
        assert_eq!(state.previous_by_id["b"].status, RunStatus::Error);
    }

    fn entries() -> Vec<ManifestEntry> {
        vec![entry("a"), entry("b"), entry("c")]
    }

    fn noop(_entry: &ManifestEntry, _result: &BatchResult, _done: usize, _total: usize) {}

    #[tokio::test]
    async fn continues_after_failures_and_reports_counts() {
        let executed = std::sync::atomic::AtomicUsize::new(0);
        let outcome = run_batch(
            &entries(),
            |entry: &ManifestEntry| {
                executed.fetch_add(1, Ordering::SeqCst);
                let id = entry.id.clone();
                async move {
                    if id == "b" {
                        Err("boom".to_string())
                    } else {
                        Ok(done(&id, 1))
                    }
                }
            },
            RunBatchOptions::default(),
            &noop,
        )
        .await;
        assert_eq!(executed.load(Ordering::SeqCst), 3);
        assert_eq!(outcome.completed, 2);
        assert_eq!(outcome.failed, 1);
        assert_eq!(outcome.results.len(), 3);
        assert_eq!(outcome.results[1].id, "b");
        assert_eq!(outcome.results[1].status, RunStatus::Error);
        assert_eq!(outcome.results[1].error.as_deref(), Some("boom"));
        assert_eq!(outcome.results[1].duration_ms, 0);
    }

    #[tokio::test]
    async fn fail_fast_stops_at_the_first_failure() {
        let executed = std::sync::atomic::AtomicUsize::new(0);
        let outcome = run_batch(
            &entries(),
            |entry: &ManifestEntry| {
                executed.fetch_add(1, Ordering::SeqCst);
                let id = entry.id.clone();
                async move {
                    if id == "a" {
                        Ok(BatchResult::failed("a", "x".to_string()))
                    } else {
                        Ok(done(&id, 1))
                    }
                }
            },
            RunBatchOptions {
                fail_fast: true,
                ..RunBatchOptions::default()
            },
            &noop,
        )
        .await;
        assert_eq!(executed.load(Ordering::SeqCst), 1);
        assert_eq!(outcome.failed, 1);
        assert_eq!(outcome.results.len(), 1);
    }

    #[tokio::test]
    async fn reports_manifest_errors_without_invoking_the_executor() {
        let executed = std::sync::atomic::AtomicUsize::new(0);
        let with_error = vec![ManifestEntry {
            error: Some("no task field".to_string()),
            ..entry("bad")
        }];
        let outcome = run_batch(
            &with_error,
            |entry: &ManifestEntry| {
                executed.fetch_add(1, Ordering::SeqCst);
                let id = entry.id.clone();
                async move { Ok(done(&id, 1)) }
            },
            RunBatchOptions::default(),
            &noop,
        )
        .await;
        assert_eq!(executed.load(Ordering::SeqCst), 0);
        assert_eq!(outcome.failed, 1);
        assert!(outcome.results[0]
            .error
            .as_deref()
            .is_some_and(|error| error.contains("no task field")));
        assert_eq!(
            outcome.results[0].error.as_deref(),
            Some("Manifest line 1: no task field")
        );
    }

    #[tokio::test]
    async fn reports_progress_with_done_and_total_counters() {
        let seen = std::sync::Mutex::new(Vec::new());
        let outcome = run_batch(
            &entries(),
            |entry: &ManifestEntry| {
                let id = entry.id.clone();
                async move { Ok(done(&id, 1)) }
            },
            RunBatchOptions::default(),
            &|_entry, _result, done, total| seen.lock().unwrap().push((done, total)),
        )
        .await;
        assert_eq!(outcome.completed, 3);
        let seen = seen.into_inner().unwrap();
        assert_eq!(seen, vec![(1, 3), (2, 3), (3, 3)]);
    }

    #[tokio::test]
    async fn resume_skips_already_completed_tasks_without_executing_them() {
        let executed = std::sync::atomic::AtomicUsize::new(0);
        let mut previous = ResumeState::default();
        previous.completed_ids.insert("a".to_string());
        previous
            .previous_by_id
            .insert("a".to_string(), done("a", 5));
        let outcome = run_batch(
            &entries(),
            |entry: &ManifestEntry| {
                executed.fetch_add(1, Ordering::SeqCst);
                let id = entry.id.clone();
                async move { Ok(done(&id, 1)) }
            },
            RunBatchOptions {
                resume: Some(previous),
                ..RunBatchOptions::default()
            },
            &noop,
        )
        .await;
        assert_eq!(executed.load(Ordering::SeqCst), 2);
        assert_eq!(outcome.skipped, 1);
        assert_eq!(outcome.completed, 3);
        assert_eq!(outcome.failed, 0);
        assert_eq!(outcome.results[0].id, "a");
        assert_eq!(outcome.results[0].duration_ms, 5);
        assert_eq!(
            outcome
                .results
                .iter()
                .map(|result| result.id.as_str())
                .collect::<Vec<_>>(),
            vec!["a", "b", "c"]
        );
    }

    #[tokio::test]
    async fn runs_tasks_concurrently_up_to_the_limit() {
        let in_flight = Arc::new(AtomicUsize::new(0));
        let peak = AtomicUsize::new(0);
        let outcome = run_batch(
            &entries(),
            |entry: &ManifestEntry| {
                let id = entry.id.clone();
                let in_flight = Arc::clone(&in_flight);
                let now = in_flight.fetch_add(1, Ordering::SeqCst) + 1;
                peak.fetch_max(now, Ordering::SeqCst);
                async move {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                    in_flight.fetch_sub(1, Ordering::SeqCst);
                    Ok(done(&id, 1))
                }
            },
            RunBatchOptions {
                concurrency: Some(3),
                ..RunBatchOptions::default()
            },
            &noop,
        )
        .await;
        assert_eq!(peak.load(Ordering::SeqCst), 3);
        assert_eq!(outcome.completed, 3);
        assert_eq!(outcome.failed, 0);
        assert_eq!(outcome.results.len(), 3);
    }

    #[tokio::test]
    async fn fail_fast_with_concurrency_stops_scheduling_new_tasks() {
        let entries = vec![entry("a"), entry("b"), entry("c"), entry("d")];
        let started = std::sync::Mutex::new(Vec::new());
        let outcome = run_batch(
            &entries,
            |entry: &ManifestEntry| {
                started.lock().unwrap().push(entry.id.clone());
                let id = entry.id.clone();
                async move {
                    // `b` starts beside `a` and finishes long after `a`
                    // failed; nothing may be scheduled after that.
                    if id == "a" {
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        Ok(BatchResult::failed("a", "x".to_string()))
                    } else {
                        tokio::time::sleep(Duration::from_millis(500)).await;
                        Ok(done(&id, 1))
                    }
                }
            },
            RunBatchOptions {
                concurrency: Some(2),
                fail_fast: true,
                ..RunBatchOptions::default()
            },
            &noop,
        )
        .await;
        let mut started = started.into_inner().unwrap();
        started.sort();
        assert_eq!(started, vec!["a", "b"]);
        assert_eq!(outcome.failed, 1);
        assert_eq!(outcome.completed, 1);
        assert_eq!(outcome.results.len(), 2);
    }

    #[tokio::test]
    async fn the_concurrency_is_capped_by_the_number_of_tasks() {
        let executed = std::sync::atomic::AtomicUsize::new(0);
        let outcome = run_batch(
            &entries()[..1],
            |entry: &ManifestEntry| {
                executed.fetch_add(1, Ordering::SeqCst);
                let id = entry.id.clone();
                async move { Ok(done(&id, 1)) }
            },
            RunBatchOptions {
                concurrency: Some(8),
                ..RunBatchOptions::default()
            },
            &noop,
        )
        .await;
        assert_eq!(executed.load(Ordering::SeqCst), 1);
        assert_eq!(outcome.completed, 1);
    }

    #[tokio::test]
    async fn an_empty_batch_finishes_with_nothing_done() {
        let outcome = run_batch(
            &[],
            |_entry: &ManifestEntry| async { unreachable!() },
            RunBatchOptions::default(),
            &noop,
        )
        .await;
        assert_eq!(outcome.results.len(), 0);
        assert_eq!(
            (outcome.completed, outcome.failed, outcome.skipped),
            (0, 0, 0)
        );
    }
}
