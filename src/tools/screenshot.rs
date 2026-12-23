//! The screenshot tool. `take_screenshot` hands the page to the
//! `agent-browser` command-line tool (https://agent-browser.dev), which
//! owns the browser; AutoClaw contains no browser of its own, and the
//! result says how to install the tool when it is missing.
//!
//! Every screenshot runs in a session of its own, so the viewport it sets
//! does not touch the user's own `agent-browser` sessions, and the
//! session's browser is closed when the screenshot is over, whatever
//! happened. The commands, their arguments and the environment variable
//! that sets the User-Agent are the only part that depends on that
//! tool's version; they are all in [`screenshot`] and [`run`].

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use serde_json::{json, Value};
use tokio::process::Command;

use crate::tools::core::arg_str;
use crate::tools::{ToolEnv, ToolSpec};

/// The viewport of 1.3.8: 1280×720 CSS pixels at twice the density.
const VIEWPORT: [&str; 3] = ["1280", "720", "2"];
/// Seconds to wait for late content when the call does not say.
const DEFAULT_WAIT_SECONDS: f64 = 1.0;
/// Each command talks to the tool's browser daemon, which allows a command
/// 25 seconds; this leaves room for the slowest page and its download.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(90);
/// What the result says when the tool is not installed.
const NOT_INSTALLED: &str = "Error: agent-browser is not installed. Install it with `npm install -g agent-browser` (then `agent-browser install` to download the browser), or `brew install agent-browser`, to enable this feature.";
/// The User-Agent of 1.3.8: a desktop Chrome. The tool's browser would
/// otherwise say `HeadlessChrome`, which some sites refuse to serve.
const USER_AGENT: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36";

/// Distinguishes the sessions of one process.
static SESSIONS: AtomicU32 = AtomicU32::new(0);

pub const SCREENSHOT_TOOL: ToolSpec = ToolSpec {
    function_name: "take_screenshot",
    definition: || {
        json!({
            "type": "function",
            "function": {
                "name": "take_screenshot",
                "description": "Captures a screenshot of a specified website and saves it as an image file.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "url": {
                            "type": "string",
                            "description": "The full URL of the website to capture (e.g., https://google.com)."
                        },
                        "outputPath": {
                            "type": "string",
                            "description": "The file path where the screenshot should be saved (e.g., 'homepage.png')."
                        },
                        "fullPage": {
                            "type": "boolean",
                            "description": "If true (default), takes a screenshot of the full scrollable page. Set to false for viewport only."
                        },
                        "waitTime": {
                            "type": "number",
                            "description": "Optional delay in seconds to wait for page resources to load before capturing (default: 1)."
                        }
                    },
                    "required": ["url", "outputPath"]
                }
            }
        })
    },
    is_available: None,
    handler: |args, env| Box::pin(screenshot(args, env)),
};

/// `agent-browser` on PATH: the executable, or the npm shim (`.cmd`) on
/// Windows. `None` when it is not installed.
pub fn find_agent_browser() -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    let mut extensions = vec![String::new()];
    if cfg!(windows) {
        extensions = std::env::var("PATHEXT")
            .unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_string())
            .split(';')
            .filter(|extension| !extension.is_empty())
            .map(|extension| extension.to_ascii_lowercase())
            .collect();
    }
    find_in(std::env::split_paths(&path), &extensions)
}

/// The first `agent-browser` with one of `extensions` in one of `dirs`.
fn find_in(mut dirs: impl Iterator<Item = PathBuf>, extensions: &[String]) -> Option<PathBuf> {
    dirs.find_map(|dir| {
        extensions
            .iter()
            .map(|extension| dir.join(format!("agent-browser{extension}")))
            .find(|candidate| candidate.is_file())
    })
}

async fn screenshot(args: Value, env: ToolEnv) -> String {
    let url = arg_str(&args, "url").trim();
    let output_path = arg_str(&args, "outputPath");
    if url.is_empty() || output_path.is_empty() {
        return "Error: 'url' and 'outputPath' are required.".to_string();
    }
    // Full page unless the call says otherwise.
    let full_page = args
        .get("fullPage")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let wait_seconds = args
        .get("waitTime")
        .and_then(Value::as_f64)
        .unwrap_or(DEFAULT_WAIT_SECONDS);
    let Some(program) = env.agent_browser_program() else {
        return NOT_INSTALLED.to_string();
    };

    env.log(format!("Navigating to {url} for screenshot..."));
    let session = format!(
        "autoclaw-{}-{}",
        std::process::id(),
        SESSIONS.fetch_add(1, Ordering::Relaxed)
    );
    let mut steps = vec![
        vec![
            "set".to_string(),
            "viewport".to_string(),
            VIEWPORT[0].to_string(),
            VIEWPORT[1].to_string(),
            VIEWPORT[2].to_string(),
        ],
        vec!["open".to_string(), url.to_string()],
        // The load event does not mean the page's requests are done.
        vec![
            "wait".to_string(),
            "--load".to_string(),
            "networkidle".to_string(),
        ],
    ];
    if wait_seconds > 0.0 {
        let wait_ms = (wait_seconds * 1000.0).round() as u64;
        env.log(format!("Waiting for {wait_ms}ms..."));
        steps.push(vec!["wait".to_string(), wait_ms.to_string()]);
    }
    let mut capture = vec!["screenshot".to_string(), output_path.to_string()];
    if full_page {
        capture.push("--full".to_string());
    }
    steps.push(capture);

    let outcome = run_steps(&program, &session, &steps).await;
    // The session's browser is closed whatever happened.
    let _ = run(&program, &session, &["close".to_string()]).await;
    match outcome {
        Ok(()) if Path::new(&output_path).is_file() => {
            format!("Successfully captured screenshot of {url} and saved to {output_path}")
        }
        Ok(()) => format!(
            "Error taking screenshot: agent-browser reported no error, but {output_path} was not written"
        ),
        Err(message) => format!("Error taking screenshot: {message}"),
    }
}

/// Runs the commands of one screenshot in order; the first failure stops
/// the sequence. Every command repeats `--session`: each one is a separate
/// process that finds the browser through the session name.
async fn run_steps(program: &Path, session: &str, steps: &[Vec<String>]) -> Result<(), String> {
    for step in steps {
        run(program, session, step).await?;
    }
    Ok(())
}

/// One `agent-browser` command, in the given session. A failure is the
/// first line the tool printed, or its exit status when it printed nothing.
async fn run(program: &Path, session: &str, arguments: &[String]) -> Result<(), String> {
    let mut command = Command::new(program);
    command
        .arg("--session")
        .arg(session)
        .args(arguments)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    // The browser presents 1.3.8's User-Agent unless the user chose one.
    if std::env::var_os("AGENT_BROWSER_USER_AGENT").is_none() {
        command.env("AGENT_BROWSER_USER_AGENT", USER_AGENT);
    }
    #[cfg(windows)]
    command.creation_flags(crate::shell::CREATE_NO_WINDOW);
    // The command's name for messages: `set viewport`, `open`, `wait`…
    let what: Vec<&str> = arguments
        .iter()
        .take_while(|argument| argument.chars().all(|c| c.is_ascii_alphabetic()))
        .take(2)
        .map(String::as_str)
        .collect();
    let what = what.join(" ");
    let output = match tokio::time::timeout(COMMAND_TIMEOUT, command.output()).await {
        Ok(Ok(output)) => output,
        Ok(Err(err)) => return Err(format!("cannot start agent-browser: {err}")),
        Err(_) => {
            return Err(format!(
                "agent-browser {what} timed out after {} seconds",
                COMMAND_TIMEOUT.as_secs()
            ));
        }
    };
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let printed = stderr
        .lines()
        .chain(stdout.lines())
        .map(|line| line.trim().trim_start_matches("Error: ").trim())
        .find(|line| !line.is_empty());
    match printed {
        Some(line) => Err(line.to_string()),
        None => match output.status.code() {
            Some(code) => Err(format!("agent-browser {what} exited with status {code}")),
            None => Err(format!("agent-browser {what} was terminated")),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AppConfig;
    use crate::tools::BrowserCommand;
    use serde_json::json;

    /// A stand-in for `agent-browser`: it appends its arguments to
    /// `calls.txt` next to itself and, for `screenshot`, writes a file where
    /// the path argument says. Every call exits with `exit_code` and prints
    /// `complaint` on stderr first when it is not empty.
    fn fake_browser(dir: &Path, exit_code: i32, complaint: &str) -> PathBuf {
        // A space in the name exercises the quoting of the npm shim.
        #[cfg(windows)]
        let (name, script) = (
            "fake agent.cmd",
            format!(
                "@echo off\r\n\
                 >> \"%~dp0calls.txt\" echo %*\r\n\
                 {complaint_line}\
                 :loop\r\n\
                 if \"%~1\"==\"\" goto :end\r\n\
                 if \"%~1\"==\"screenshot\" goto :shot\r\n\
                 shift\r\n\
                 goto :loop\r\n\
                 :shot\r\n\
                 shift\r\n\
                 echo fake image> \"%~1\"\r\n\
                 :end\r\n\
                 exit /b {exit_code}\r\n",
                complaint_line = if complaint.is_empty() {
                    String::new()
                } else {
                    format!("echo {complaint} 1>&2\r\n")
                }
            ),
        );
        #[cfg(not(windows))]
        let (name, script) = (
            "fake agent",
            format!(
                "#!/bin/sh\n\
                 printf '%s\\n' \"$*\" >> \"$(dirname \"$0\")/calls.txt\"\n\
                 {complaint_line}\
                 until [ \"$1\" = screenshot ] || [ -z \"$1\" ]; do shift; done\n\
                 [ -z \"$1\" ] || {{ shift; echo 'fake image' > \"$1\"; }}\n\
                 exit {exit_code}\n",
                complaint_line = if complaint.is_empty() {
                    String::new()
                } else {
                    format!("echo '{complaint}' >&2\n")
                }
            ),
        );
        let program = dir.join(name);
        std::fs::write(&program, script).unwrap();
        #[cfg(not(windows))]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        program
    }

    fn calls(dir: &Path) -> Vec<String> {
        std::fs::read_to_string(dir.join("calls.txt"))
            .unwrap_or_default()
            .lines()
            .map(|line| line.trim_end_matches('\r').to_string())
            .collect()
    }

    /// The calls without their session prefix, with quotes dropped and
    /// the output path replaced by a fixed word, so the arguments can be
    /// compared exactly on every platform.
    fn commands(dir: &Path) -> Vec<String> {
        let output = dir.join("shot dir").join("shot.png");
        let unquoted = output.display().to_string();
        calls(dir)
            .iter()
            .map(|line| {
                let line = line.replace('"', "");
                let without_session = line.splitn(3, ' ').skip(2).collect::<Vec<_>>().join(" ");
                without_session.replace(&unquoted, "<path>")
            })
            .collect()
    }

    async fn capture(args: Value, dir: &Path, exit_code: i32, complaint: &str) -> String {
        let mut env = ToolEnv::new(AppConfig::default());
        env.agent_browser = BrowserCommand::Program(fake_browser(dir, exit_code, complaint));
        (SCREENSHOT_TOOL.handler)(args, env).await
    }

    fn output_path(dir: &Path) -> String {
        let path = dir.join("shot dir").join("shot.png");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        path.display().to_string()
    }

    #[tokio::test]
    async fn reports_how_to_install_the_tool_when_it_is_missing() {
        let mut env = ToolEnv::new(AppConfig::default());
        env.agent_browser = BrowserCommand::Missing;
        let result = (SCREENSHOT_TOOL.handler)(
            json!({ "url": "https://example.com", "outputPath": "shot.png" }),
            env,
        )
        .await;
        assert!(
            result.starts_with("Error: agent-browser is not installed."),
            "{result}"
        );
        assert!(result.contains("npm install -g agent-browser"), "{result}");
    }

    #[tokio::test]
    async fn captures_the_full_page_after_waiting() {
        let dir = tempfile::tempdir().unwrap();
        let output = output_path(dir.path());
        let result = capture(
            json!({ "url": "https://example.com/a?b=1", "outputPath": output, "waitTime": 2 }),
            dir.path(),
            0,
            "",
        )
        .await;
        assert_eq!(
            result,
            format!("Successfully captured screenshot of https://example.com/a?b=1 and saved to {output}")
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("shot dir").join("shot.png"))
                .unwrap()
                .trim(),
            "fake image"
        );
        assert_eq!(
            commands(dir.path()),
            [
                "set viewport 1280 720 2",
                "open https://example.com/a?b=1",
                "wait --load networkidle",
                "wait 2000",
                "screenshot <path> --full",
                "close",
            ]
        );
        // Every call names the same session of this process.
        let sessions: Vec<String> = calls(dir.path())
            .iter()
            .map(|line| line.split(' ').take(2).collect::<Vec<_>>().join(" "))
            .collect();
        assert!(
            sessions.windows(2).all(|pair| pair[0] == pair[1]),
            "{sessions:?}"
        );
        assert!(
            sessions[0].starts_with(&format!("--session autoclaw-{}-", std::process::id())),
            "{sessions:?}"
        );
    }

    #[tokio::test]
    async fn a_viewport_only_capture_without_waiting() {
        let dir = tempfile::tempdir().unwrap();
        let output = output_path(dir.path());
        let result = capture(
            json!({ "url": "https://example.com", "outputPath": output, "fullPage": false, "waitTime": 0 }),
            dir.path(),
            0,
            "",
        )
        .await;
        assert!(
            result.starts_with("Successfully captured screenshot of https://example.com"),
            "{result}"
        );
        assert_eq!(
            commands(dir.path()),
            [
                "set viewport 1280 720 2",
                "open https://example.com",
                "wait --load networkidle",
                "screenshot <path>",
                "close",
            ]
        );
    }

    #[tokio::test]
    async fn the_default_is_the_full_page_after_one_second() {
        let dir = tempfile::tempdir().unwrap();
        let output = output_path(dir.path());
        capture(
            json!({ "url": "https://example.com", "outputPath": output }),
            dir.path(),
            0,
            "",
        )
        .await;
        assert_eq!(
            commands(dir.path()),
            [
                "set viewport 1280 720 2",
                "open https://example.com",
                "wait --load networkidle",
                "wait 1000",
                "screenshot <path> --full",
                "close",
            ]
        );
    }

    #[tokio::test]
    async fn stops_at_the_first_failing_command_and_still_closes_the_session() {
        let dir = tempfile::tempdir().unwrap();
        let output = output_path(dir.path());
        let result = capture(
            json!({ "url": "https://example.com", "outputPath": output }),
            dir.path(),
            1,
            "",
        )
        .await;
        assert_eq!(
            result,
            "Error taking screenshot: agent-browser set viewport exited with status 1"
        );
        assert!(!dir.path().join("shot dir").join("shot.png").exists());
        assert_eq!(commands(dir.path()), ["set viewport 1280 720 2", "close"]);
    }

    #[tokio::test]
    async fn reports_what_the_tool_printed() {
        let dir = tempfile::tempdir().unwrap();
        let output = output_path(dir.path());
        let result = capture(
            json!({ "url": "https://example.com", "outputPath": output }),
            dir.path(),
            1,
            "Error: navigation timeout",
        )
        .await;
        assert_eq!(result, "Error taking screenshot: navigation timeout");
    }

    #[tokio::test]
    async fn a_missing_output_is_not_a_success() {
        // A program that succeeds without writing the file must not be
        // reported as a screenshot.
        let dir = tempfile::tempdir().unwrap();
        let mut env = ToolEnv::new(AppConfig::default());
        let quiet = dir
            .path()
            .join(if cfg!(windows) { "quiet.cmd" } else { "quiet" });
        let script = if cfg!(windows) {
            "@echo off\r\nexit /b 0\r\n"
        } else {
            "#!/bin/sh\nexit 0\n"
        };
        std::fs::write(&quiet, script).unwrap();
        #[cfg(not(windows))]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&quiet, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        env.agent_browser = BrowserCommand::Program(quiet);
        let result = (SCREENSHOT_TOOL.handler)(
            json!({ "url": "https://example.com", "outputPath": dir.path().join("never.png").display().to_string() }),
            env,
        )
        .await;
        assert!(
            result.starts_with("Error taking screenshot: agent-browser reported no error, but "),
            "{result}"
        );
        assert!(result.ends_with("never.png was not written"), "{result}");
    }

    #[tokio::test]
    async fn requires_the_url_and_the_output_path() {
        let result = (SCREENSHOT_TOOL.handler)(json!({}), ToolEnv::new(AppConfig::default())).await;
        assert_eq!(result, "Error: 'url' and 'outputPath' are required.");
        let result = (SCREENSHOT_TOOL.handler)(
            json!({ "url": "https://example.com" }),
            ToolEnv::new(AppConfig::default()),
        )
        .await;
        assert_eq!(result, "Error: 'url' and 'outputPath' are required.");
    }

    /// A stand-in that writes the User-Agent variable it was started with
    /// to `ua.txt` next to itself.
    fn agent_reporter(dir: &Path) -> PathBuf {
        #[cfg(windows)]
        let (name, script) = (
            "agent reporter.cmd",
            "@echo off\r\necho %AGENT_BROWSER_USER_AGENT%> \"%~dp0ua.txt\"\r\nexit /b 0\r\n",
        );
        #[cfg(not(windows))]
        let (name, script) = (
            "agent reporter",
            "#!/bin/sh\nprintf '%s' \"$AGENT_BROWSER_USER_AGENT\" > \"$(dirname \"$0\")/ua.txt\"\n",
        );
        let program = dir.join(name);
        std::fs::write(&program, script).unwrap();
        #[cfg(not(windows))]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        program
    }

    #[tokio::test]
    async fn the_browser_is_told_the_user_agent_of_1_3_8() {
        let dir = tempfile::tempdir().unwrap();
        let mut env = ToolEnv::new(AppConfig::default());
        env.agent_browser = BrowserCommand::Program(agent_reporter(dir.path()));
        let result = (SCREENSHOT_TOOL.handler)(
            json!({ "url": "https://example.com", "outputPath": "never.png" }),
            env,
        )
        .await;
        assert!(
            result.starts_with("Error taking screenshot: agent-browser"),
            "{result}"
        );
        let reported = std::fs::read_to_string(dir.path().join("ua.txt"))
            .unwrap()
            .trim()
            .to_string();
        assert_eq!(reported, USER_AGENT);
    }

    #[test]
    fn finds_the_program_on_the_path_with_the_platforms_extensions() {
        // The npm shim on Windows, and the bare executable of a native install.
        let shim = tempfile::tempdir().unwrap();
        std::fs::write(shim.path().join("agent-browser.cmd"), "@echo off").unwrap();
        let bare = tempfile::tempdir().unwrap();
        std::fs::write(bare.path().join("agent-browser"), "#!/bin/sh").unwrap();
        let dirs = || [shim.path().to_path_buf(), bare.path().to_path_buf()].into_iter();

        assert_eq!(
            find_in(dirs(), &[".exe".to_string(), ".cmd".to_string()]),
            Some(shim.path().join("agent-browser.cmd"))
        );
        assert_eq!(find_in(dirs(), &[".exe".to_string()]), None);
        // Without extensions, as on Unix: the bare name.
        assert_eq!(
            find_in(dirs(), &[String::new()]),
            Some(bare.path().join("agent-browser"))
        );
        assert_eq!(find_in(std::iter::empty(), &[String::new()]), None);
    }
}
