//! The background process tools: a long-lived command started without
//! blocking the agent's turn, its output read from a log file later, and
//! its termination. Handles live for the current AutoClaw process; the log
//! files stay under `~/.autoclaw/output/`. A start passes the same
//! destructive-command, sandbox and confirmation gates as
//! `execute_shell_command`, in the same order.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use super::core::{
    arg_str, ask_confirmation, confirm_command_run, destructive_command_refusal, sandboxed_launch,
    Confirmation,
};
use super::{ToolEnv, ToolSpec};
use crate::shell::kill_process_tree;

/// A started process, whether or not it has already ended.
#[derive(Debug, Clone)]
struct Handle {
    pid: u32,
    command: String,
    log_path: PathBuf,
    started_at: Instant,
    /// `None` while it runs; `Some(None)` when it was killed by a signal.
    exit_code: Option<Option<i32>>,
}

/// Everything started in this process, by handle id.
static HANDLES: LazyLock<Mutex<HashMap<String, Handle>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// The most processes tracked at once; a batch of agents shares this table.
const MAX_TRACKED: usize = 20;
/// Finished handles are forgotten after this long.
const RETENTION: Duration = Duration::from_secs(3600);
/// Bytes of the log a check reports.
const TAIL_BYTES: u64 = 4000;

pub static START_BACKGROUND_TOOL: ToolSpec = ToolSpec {
    module_name: "Background Process Starter",
    function_name: "start_background_process",
    definition: || {
        json!({
            "type": "function",
            "function": {
                "name": "start_background_process",
                "description": "Start a long-lived command in the background without blocking: dev servers, watchers, long builds. Output is written to a log file you can read later. Passes the same confirmation, destructive-command gate and sandbox policy as execute_shell_command.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "command": { "type": "string", "description": "The command to run in the background." },
                        "rationale": { "type": "string", "description": "Explain why this command should run in the background." }
                    },
                    "required": ["command", "rationale"]
                }
            }
        })
    },
    is_available: None,
    handler: |args, env| Box::pin(start(args, env)),
};

pub static CHECK_BACKGROUND_TOOL: ToolSpec = ToolSpec {
    module_name: "Background Process Checker",
    function_name: "check_background_process",
    definition: || {
        json!({
            "type": "function",
            "function": {
                "name": "check_background_process",
                "description": "Check a background process started with start_background_process: running/exited status and the tail of its output log.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "id": { "type": "string", "description": "The handle id returned by start_background_process." }
                    },
                    "required": ["id"]
                }
            }
        })
    },
    is_available: None,
    handler: |args, _env| Box::pin(async move { check(&args) }),
};

pub static STOP_BACKGROUND_TOOL: ToolSpec = ToolSpec {
    module_name: "Background Process Stopper",
    function_name: "stop_background_process",
    definition: || {
        json!({
            "type": "function",
            "function": {
                "name": "stop_background_process",
                "description": "Terminate a background process started with start_background_process (kills the whole process tree).",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "id": { "type": "string", "description": "The handle id returned by start_background_process." }
                    },
                    "required": ["id"]
                }
            }
        })
    },
    is_available: None,
    handler: |args, _env| Box::pin(async move { stop(&args) }),
};

async fn start(args: Value, env: ToolEnv) -> String {
    let command = arg_str(&args, "command").trim();
    if command.is_empty() {
        return "Error: \"command\" is required.".to_string();
    }
    env.log(format!(
        "{}{}",
        crate::ui::yellow("\nAI wants to start in the background: "),
        crate::ui::bold(command)
    ));
    env.log(crate::ui::dim(format!(
        "Reason: {}",
        arg_str(&args, "rationale")
    )));

    // Same gates as the foreground shell tool, in the same order. A
    // background start is a shell execution: without --yes an unattended
    // run must deny it too, or it becomes a way around the confirmation.
    if let Some(refusal) =
        destructive_command_refusal(command, &env.config, "started", |line| env.log(line))
    {
        return refusal;
    }
    let launch = match sandboxed_launch(&env, command) {
        Ok(launch) => launch,
        Err(message) => return message,
    };
    match confirm_command_run(&env, "background process") {
        Confirmation::Denied(message) => return message,
        Confirmation::Ask => {
            if !ask_confirmation(&env).await {
                return "User denied command execution.".to_string();
            }
        }
        Confirmation::Approved => {}
    }

    // Forget long-finished handles, then make room for one more.
    {
        let mut handles = HANDLES.lock().unwrap();
        handles.retain(|_, handle| {
            handle.exit_code.is_none() || handle.started_at.elapsed() < RETENTION
        });
        if handles.len() >= MAX_TRACKED {
            return format!(
                "Error: too many tracked background processes ({MAX_TRACKED}). Stop finished ones first or wait for them to exit."
            );
        }
    }

    let id = new_handle_id();
    let log_dir = crate::config::autoclaw_dir().join("output");
    if let Err(err) = std::fs::create_dir_all(&log_dir) {
        return format!(
            "Error: failed to start background process: cannot create {}: {err}",
            log_dir.display()
        );
    }
    let log_path = log_dir.join(format!("bg-{id}.log"));
    // Plain write mode, not append: the shell on Windows cannot write to an
    // append-only handle. Stdout and stderr are duplicates of one file object
    // and share its position, so the output still lands in order.
    let log = match std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(&log_path)
    {
        Ok(log) => log,
        Err(err) => {
            return format!(
                "Error: failed to start background process: cannot open {}: {err}",
                log_path.display()
            );
        }
    };
    let stdout = match log.try_clone() {
        Ok(stdout) => stdout,
        Err(err) => return format!("Error: failed to start background process: {err}"),
    };

    let (mut cmd, _) = crate::shell::prepare_shell_command(command, launch, None);
    cmd.stdin(std::process::Stdio::null())
        .stdout(stdout)
        .stderr(log);
    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(err) => return format!("Error: failed to start background process: {err}"),
    };
    let pid = child.id().expect("a spawned child has a pid");
    {
        let mut handles = HANDLES.lock().unwrap();
        handles.insert(
            id.clone(),
            Handle {
                pid,
                command: command.to_string(),
                log_path: log_path.clone(),
                started_at: Instant::now(),
                exit_code: None,
            },
        );
    }
    // The child is not killed when this task or AutoClaw ends: the task
    // only waits, so the exit status reaches the handle.
    let watched = id.clone();
    tokio::spawn(async move {
        let status = child.wait().await.ok();
        let mut handles = HANDLES.lock().unwrap();
        if let Some(handle) = handles.get_mut(&watched) {
            handle.exit_code = Some(status.and_then(|status| status.code()));
        }
    });

    format!(
        "Background process started.\n- handle id: {id}\n- pid: {pid}\n- log: {}\nUse check_background_process with this id to read output, or stop_background_process to terminate it.",
        log_path.display()
    )
}

fn check(args: &Value) -> String {
    let id = arg_str(args, "id");
    let handle = HANDLES.lock().unwrap().get(id).cloned();
    let Some(handle) = handle else {
        return format!(
            "Error: unknown background process id \"{id}\". Handles live for the current AutoClaw process only; the log file may still exist under ~/.autoclaw/output/."
        );
    };
    let status = match handle.exit_code {
        Some(code) => format!(
            "exited (code: {})",
            code.map_or_else(|| "unknown".to_string(), |code| code.to_string())
        ),
        None => format!(
            "running (pid: {}, {}s elapsed)",
            handle.pid,
            handle.started_at.elapsed().as_secs()
        ),
    };
    format!(
        "Background process {id}: {status}\nCommand: {}\nLog tail:\n{}",
        handle.command,
        tail_of(&handle.log_path)
    )
}

fn stop(args: &Value) -> String {
    let id = arg_str(args, "id");
    let handle = HANDLES.lock().unwrap().get(id).cloned();
    let Some(handle) = handle else {
        return format!("Error: unknown background process id \"{id}\".");
    };
    if let Some(code) = handle.exit_code {
        return format!(
            "Background process {id} already exited (code: {}). Log: {}",
            code.map_or_else(|| "unknown".to_string(), |code| code.to_string()),
            handle.log_path.display()
        );
    }
    kill_process_tree(handle.pid);
    // Marked at once: the watcher may see the kill as a signal exit.
    HANDLES
        .lock()
        .unwrap()
        .get_mut(id)
        .expect("the handle was just read")
        .exit_code = Some(None);
    format!(
        "Background process {id} terminated.\nLog: {}\nLog tail:\n{}",
        handle.log_path.display(),
        tail_of(&handle.log_path)
    )
}

/// The last `bytes` of the log, decoded, with a note when there is more.
fn tail_of(log_path: &std::path::Path) -> String {
    let read = || -> std::io::Result<String> {
        let mut file = std::fs::File::open(log_path)?;
        let size = file.metadata()?.len();
        let start = size.saturating_sub(TAIL_BYTES);
        std::io::Seek::seek(&mut file, std::io::SeekFrom::Start(start))?;
        let mut bytes = Vec::with_capacity((size - start) as usize);
        std::io::Read::read_to_end(&mut file, &mut bytes)?;
        let text = crate::shell::smart_decode(&bytes);
        Ok(if start > 0 {
            format!("…(earlier output omitted)\n{text}")
        } else {
            text
        })
    };
    match std::fs::metadata(log_path) {
        Err(_) => "(no output yet)".to_string(),
        Ok(_) => match read() {
            Ok(tail) => tail,
            Err(err) => format!("(could not read log: {err})"),
        },
    }
}

/// `bg-<time in base 36>-<random in base 36>`, as 1.3.8 named them.
fn new_handle_id() -> String {
    let time = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_millis());
    format!(
        "bg-{}-{}",
        to_base36(time as u64),
        to_base36(fastrand::u64(0..1_000_000))
    )
}

fn to_base36(mut number: u64) -> String {
    const DIGITS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut text = Vec::new();
    loop {
        text.push(DIGITS[(number % 36) as usize]);
        number /= 36;
        if number == 0 {
            break;
        }
    }
    text.reverse();
    String::from_utf8(text).expect("base-36 digits are ASCII")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AppConfig;
    use crate::shell::ShellType;

    /// A command that works in every shell the tests may run under: bash
    /// (Git Bash on Windows) and sh.
    fn portable(command: &str) -> bool {
        matches!(
            crate::shell::effective_shell_type(&AppConfig::default()),
            ShellType::Bash | ShellType::Sh
        ) || {
            eprintln!("no POSIX shell on this machine: the background process test did not run ({command})");
            false
        }
    }

    async fn execute(name: &str, args: Value, env: ToolEnv) -> String {
        (crate::tools::REGISTRY
            .iter()
            .find(|tool| tool.function_name == name)
            .expect("a registered tool")
            .handler)(args, env)
        .await
    }

    fn approved() -> ToolEnv {
        let mut config = AppConfig::default();
        config.set("autoConfirm", true);
        ToolEnv::new(config)
    }

    /// The part of a report after `Log tail:`, so a check tests the log and
    /// not the command line the report repeats.
    fn log_tail(report: &str) -> &str {
        report.split("Log tail:").nth(1).unwrap_or("")
    }

    async fn wait_until(mut condition: impl FnMut() -> bool) -> bool {
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline {
            if condition() {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        condition()
    }

    #[tokio::test]
    async fn starts_a_process_reports_its_output_and_observes_its_exit() {
        if !portable("start") {
            return;
        }
        let start = execute(
            "start_background_process",
            json!({ "command": "echo bg hello; sleep 1; exit 0", "rationale": "test" }),
            approved(),
        )
        .await;
        assert!(start.contains("Background process started."), "{start}");
        let id = start
            .lines()
            .find_map(|line| line.strip_prefix("- handle id: "))
            .expect("a handle id")
            .to_string();
        assert!(id.starts_with("bg-"));
        let log_path = PathBuf::from(
            start
                .lines()
                .find_map(|line| line.strip_prefix("- log: "))
                .expect("a log path"),
        );
        assert!(log_path.is_file(), "{}", log_path.display());
        assert!(log_path.ends_with(format!("bg-{id}.log")));

        let during = check(&json!({ "id": id }));
        assert!(
            during.contains(&id) && (during.contains("running") || during.contains("exited")),
            "{during}"
        );

        assert!(
            wait_until(|| check(&json!({ "id": id })).contains("exited (code: 0)")).await,
            "{}",
            check(&json!({ "id": id }))
        );
        let final_report = check(&json!({ "id": id }));
        assert!(
            log_tail(&final_report).contains("bg hello"),
            "{final_report}"
        );
        let _ = std::fs::remove_file(&log_path);
    }

    #[tokio::test]
    async fn stops_a_long_running_process_with_its_whole_tree() {
        if !portable("stop") {
            return;
        }
        let start = execute(
            "start_background_process",
            json!({ "command": "while true; do echo tick; sleep 0.2; done", "rationale": "test" }),
            approved(),
        )
        .await;
        let id = start
            .lines()
            .find_map(|line| line.strip_prefix("- handle id: "))
            .expect("a handle id")
            .to_string();
        assert!(
            wait_until(|| log_tail(&check(&json!({ "id": id }))).contains("tick")).await,
            "{}",
            check(&json!({ "id": id }))
        );

        let stopped = stop(&json!({ "id": id }));
        assert!(stopped.contains("terminated"), "{stopped}");
        let after = check(&json!({ "id": id }));
        assert!(after.contains("exited"), "{after}");
        // A second stop reports the exit instead of killing again.
        assert!(stop(&json!({ "id": id })).contains("already exited"));
    }

    #[tokio::test]
    async fn blocks_destructive_background_commands_even_with_auto_confirm() {
        let result = execute(
            "start_background_process",
            json!({ "command": "rm -rf /", "rationale": "test" }),
            approved(),
        )
        .await;
        assert!(
            result.contains("blocked by AutoClaw safety policy")
                && result.contains("--allow-dangerous"),
            "{result}"
        );
        assert!(!result.contains("Background process started."));
    }

    #[tokio::test]
    async fn denies_the_start_without_yes_when_no_terminal_is_attached() {
        if !portable("deny") {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("denied.marker");
        let mut env = ToolEnv::new(AppConfig::default());
        env.stdin_is_tty = Some(false);
        let result = execute(
            "start_background_process",
            json!({ "command": format!("echo denied > \"{}\"", marker.display()), "rationale": "test" }),
            env,
        )
        .await;
        assert!(
            result.contains("no interactive terminal is attached") && result.contains("--yes"),
            "{result}"
        );
        assert!(!result.contains("Background process started."));
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(!marker.exists());
    }

    #[tokio::test]
    async fn asks_before_starting_when_a_terminal_is_attached() {
        if !portable("ask") {
            return;
        }
        let mut env = ToolEnv::new(AppConfig::default());
        env.stdin_is_tty = Some(true);
        env.confirm_answer = Some(false);
        let denied = execute(
            "start_background_process",
            json!({ "command": "echo never", "rationale": "test" }),
            env.clone(),
        )
        .await;
        assert_eq!(denied, "User denied command execution.");

        env.confirm_answer = Some(true);
        let start = execute(
            "start_background_process",
            json!({ "command": "echo approved", "rationale": "test" }),
            env,
        )
        .await;
        assert!(start.contains("Background process started."), "{start}");
        let id = start
            .lines()
            .find_map(|line| line.strip_prefix("- handle id: "))
            .expect("a handle id")
            .to_string();
        let final_report = check(&json!({ "id": id }));
        assert!(
            wait_until(|| check(&json!({ "id": id })).contains("exited (code: 0)")).await,
            "{final_report}"
        );
        assert!(
            log_tail(&check(&json!({ "id": id }))).contains("approved"),
            "{start}"
        );
    }

    #[tokio::test]
    async fn reports_unknown_handles_and_a_missing_command() {
        assert!(check(&json!({ "id": "bg-nope" })).contains("unknown background process id"));
        assert!(stop(&json!({ "id": "bg-nope" })).contains("unknown background process id"));
        let result = execute(
            "start_background_process",
            json!({ "command": "  ", "rationale": "test" }),
            approved(),
        )
        .await;
        assert_eq!(result, "Error: \"command\" is required.");
    }

    #[test]
    fn handle_ids_are_named_as_in_1_3_8() {
        let id = new_handle_id();
        assert!(
            id.starts_with("bg-") && id.matches('-').count() == 2,
            "{id}"
        );
        assert_eq!(to_base36(0), "0");
        assert_eq!(to_base36(35), "z");
        assert_eq!(to_base36(36), "10");
        assert_eq!(to_base36(1_000_000), "lfls");
    }
}
