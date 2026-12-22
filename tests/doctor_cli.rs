//! The commands that need no model — `doctor` and `setup` — and the
//! conversation loop, end to end: the real executable, a mock endpoint on
//! the loopback interface and an isolated home directory. Nothing here
//! needs network access or an API key.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use tempfile::TempDir;

/// One child run gets this long before the test kills it and fails.
const RUN_TIMEOUT: Duration = Duration::from_secs(60);

/// A mock OpenAI-compatible endpoint: `/chat/completions` is answered
/// with `chat_status` (a plain JSON answer when it is 200), `/models` with
/// a small catalog.
struct MockEndpoint {
    base_url: String,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl MockEndpoint {
    fn start(chat_status: u16) -> MockEndpoint {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind a loopback port");
        let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
        listener.set_nonblocking(true).unwrap();
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stopping = std::sync::Arc::clone(&stop);
        thread::spawn(move || {
            while !stopping.load(std::sync::atomic::Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        thread::spawn(move || serve(stream, chat_status));
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(2));
                    }
                    Err(_) => break,
                }
            }
        });
        MockEndpoint { base_url, stop }
    }
}

impl Drop for MockEndpoint {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

fn serve(mut stream: TcpStream, chat_status: u16) {
    // On Windows an accepted socket keeps the listener's non-blocking
    // mode: a read before the request arrived would fail instead of waiting.
    let _ = stream.set_nonblocking(false);
    let Some(request) = read_request(&mut stream) else {
        return;
    };
    let (status, content_type, body) = if request.starts_with("GET ") && request.contains("/models")
    {
        (
            200,
            "application/json",
            r#"{"data":[{"id":"mock-a"},{"id":"mock-b"}]}"#.to_string(),
        )
    } else if chat_status == 200 {
        // A streamed answer, as the agent's requests ask for.
        (
            200,
            "text/event-stream",
            concat!(
                "data: {\"id\":\"mock\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"mock\",",
                "\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Done\"}}]}\n\n",
                "data: {\"id\":\"mock\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"mock\",",
                "\"choices\":[{\"index\":0,\"delta\":{}}]}\n\n",
                "data: [DONE]\n\n"
            )
            .to_string(),
        )
    } else {
        (
            chat_status,
            "application/json",
            r#"{"error":{"message":"bad key"}}"#.to_string(),
        )
    };
    let _ = stream.write_all(
        format!(
            "HTTP/1.1 {status} X\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .as_bytes(),
    );
}

/// Reads the request head and body; `None` when the client hangs up first.
fn read_request(stream: &mut TcpStream) -> Option<String> {
    stream
        .set_read_timeout(Some(Duration::from_secs(120)))
        .ok()?;
    let mut reader = BufReader::new(stream.try_clone().ok()?);
    let mut text = String::new();
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;
    text.push_str(&line);
    let mut length = 0usize;
    loop {
        line.clear();
        if reader.read_line(&mut line).ok()? == 0 {
            return None;
        }
        text.push_str(&line);
        if line == "\r\n" {
            break;
        }
        if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            length = value.trim().parse().ok()?;
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).ok()?;
    text.push_str(&String::from_utf8_lossy(&body));
    Some(text)
}

/// The executable under test, in a scratch directory with an isolated home
/// directory, so the real `~/.autoclaw` is never read or written.
struct Workspace {
    dir: TempDir,
    home: PathBuf,
}

impl Workspace {
    fn new() -> Workspace {
        let dir = tempfile::tempdir().expect("a scratch directory");
        let home = dir.path().join("home");
        std::fs::create_dir(&home).unwrap();
        Workspace { dir, home }
    }

    /// The global config of the isolated home.
    fn setting_file(&self) -> PathBuf {
        self.home.join(".autoclaw").join("setting.json")
    }

    /// Writes the global config of the isolated home.
    fn write_settings(&self, json: &str) {
        std::fs::create_dir_all(self.setting_file().parent().unwrap()).unwrap();
        std::fs::write(self.setting_file(), json).unwrap();
    }

    /// AutoClaw with the given arguments. No key is set unless the caller
    /// sets one: the tests are about where the key comes from.
    fn command(&self, args: &[&str], extra_env: &[(&str, &str)]) -> Command {
        let mut command = Command::new(autoclaw());
        command
            .args(args)
            .current_dir(self.dir.path())
            .env("HOME", &self.home)
            .env("USERPROFILE", &self.home)
            .env("NO_COLOR", "1")
            // Whatever the developer's shell has set must not leak in.
            .env_remove("OPENAI_API_KEY")
            .env_remove("OPENAI_BASE_URL")
            .env_remove("OPENAI_MODEL")
            .env_remove("AUTOCLOW_PROVIDER")
            .env_remove("HTTP_PROXY")
            .env_remove("HTTPS_PROXY")
            .env_remove("http_proxy")
            .env_remove("https_proxy")
            .stdin(Stdio::null());
        for (key, value) in extra_env {
            command.env(key, value);
        }
        command
    }
}

struct Run {
    code: i32,
    stdout: String,
    stderr: String,
}

/// Runs AutoClaw to the end, with the given lines on its standard input.
fn run_cli(command: &mut Command, input: &str) -> Run {
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .stdin(Stdio::piped())
        .spawn()
        .expect("start AutoClaw");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(input.as_bytes())
        .expect("write the input");
    let stdout = drain(child.stdout.take());
    let stderr = drain(child.stderr.take());
    let deadline = Instant::now() + RUN_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(20)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                panic!("AutoClaw did not exit within {RUN_TIMEOUT:?}");
            }
            Err(err) => panic!("waiting for AutoClaw: {err}"),
        }
    };
    Run {
        code: status.code().unwrap_or(-1),
        stdout: stdout.join().unwrap(),
        stderr: stderr.join().unwrap(),
    }
}

/// Drains one pipe on its own thread, so a talkative child cannot block on
/// a full pipe.
fn drain<R: Read + Send + 'static>(pipe: Option<R>) -> thread::JoinHandle<String> {
    thread::spawn(move || {
        let mut text = String::new();
        if let Some(mut pipe) = pipe {
            let _ = pipe.read_to_string(&mut text);
        }
        text
    })
}

fn autoclaw() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_autoclaw"))
}

fn line_of(output: &str, name: &str) -> String {
    output
        .lines()
        .find(|line| line.contains(name))
        .unwrap_or_else(|| panic!("no {name} line in:\n{output}"))
        .to_string()
}

#[test]
fn doctor_passes_with_a_working_config_file() {
    let mock = MockEndpoint::start(200);
    let workspace = Workspace::new();
    workspace.write_settings(&format!(
        r#"{{"apiKey": "sk-file-key-123456", "baseUrl": "{}", "model": "mock"}}"#,
        mock.base_url
    ));
    let run = run_cli(&mut workspace.command(&["doctor"], &[]), "");
    assert_eq!(run.code, 0, "{}\n{}", run.stdout, run.stderr);
    assert!(run.stdout.contains("AutoClaw Doctor"), "{}", run.stdout);
    assert!(run.stdout.contains("✓ Global config"), "{}", run.stdout);
    assert!(
        line_of(&run.stdout, "API key").contains("sk-fil***3456"),
        "{}",
        run.stdout
    );
    assert!(
        line_of(&run.stdout, "Endpoint")
            .contains(&format!("custom | {} | model: mock", mock.base_url)),
        "{}",
        run.stdout
    );
    assert!(
        line_of(&run.stdout, "Connection").contains("Connection OK — mock responded."),
        "{}",
        run.stdout
    );
    assert!(
        run.stdout.contains("All critical checks passed."),
        "{}",
        run.stdout
    );
    assert!(
        run.stdout.contains("registered (not configured: "),
        "{}",
        run.stdout
    );
    assert!(run.stdout.contains("agent-browser"), "{}", run.stdout);
}

#[test]
fn doctor_takes_the_key_from_the_environment_and_fails_without_one() {
    let mock = MockEndpoint::start(200);
    let workspace = Workspace::new();
    // The key comes from the environment; the address from the file.
    workspace.write_settings(&format!(r#"{{"baseUrl": "{}"}}"#, mock.base_url));
    let run = run_cli(
        &mut workspace.command(&["doctor"], &[("OPENAI_API_KEY", "sk-env-key-123456")]),
        "",
    );
    assert_eq!(run.code, 0, "{}\n{}", run.stdout, run.stderr);
    assert!(
        line_of(&run.stdout, "API key").contains("sk-env***3456"),
        "{}",
        run.stdout
    );
    assert!(
        line_of(&run.stdout, "API key").starts_with("✓"),
        "{}",
        run.stdout
    );

    let workspace = Workspace::new();
    let run = run_cli(
        &mut workspace.command(&["doctor"], &[("OPENAI_BASE_URL", &mock.base_url)]),
        "",
    );
    assert_eq!(run.code, 1, "{}\n{}", run.stdout, run.stderr);
    assert!(
        line_of(&run.stdout, "API key").starts_with("✗"),
        "{}",
        run.stdout
    );
    assert!(
        line_of(&run.stdout, "API key").ends_with("missing"),
        "{}",
        run.stdout
    );
    assert!(
        line_of(&run.stdout, "Connection").contains("skipped (key / baseUrl / model missing)"),
        "{}",
        run.stdout
    );
    assert!(
        line_of(&run.stdout, "Global config").contains("run: autoclaw setup"),
        "{}",
        run.stdout
    );
    assert!(
        run.stdout.contains("critical check(s) failed."),
        "{}",
        run.stdout
    );
}

#[test]
fn doctor_reports_a_rejected_key_as_a_failure() {
    let mock = MockEndpoint::start(401);
    let workspace = Workspace::new();
    workspace.write_settings(&format!(
        r#"{{"apiKey": "sk-file-key-123456", "baseUrl": "{}", "model": "mock"}}"#,
        mock.base_url
    ));
    let run = run_cli(&mut workspace.command(&["doctor"], &[]), "");
    assert_eq!(run.code, 1, "{}\n{}", run.stdout, run.stderr);
    assert!(
        line_of(&run.stdout, "Connection").contains("API key rejected (401)"),
        "{}",
        run.stdout
    );
    assert!(
        run.stdout.contains("critical check(s) failed."),
        "{}",
        run.stdout
    );
}

#[test]
fn setup_without_a_terminal_explains_and_writes_nothing() {
    let workspace = Workspace::new();
    let run = run_cli(&mut workspace.command(&["setup"], &[]), "");
    assert_eq!(run.code, 1, "{}\n{}", run.stdout, run.stderr);
    assert!(
        run.stderr.contains("Setup needs an interactive terminal"),
        "{}",
        run.stderr
    );
    assert!(
        run.stderr
            .contains(&workspace.setting_file().display().to_string()),
        "{}",
        run.stderr
    );
    assert!(!workspace.setting_file().exists());
}

#[test]
fn a_key_from_the_environment_is_enough_to_start() {
    // Headless with no key anywhere: the message says what is missing.
    let workspace = Workspace::new();
    let run = run_cli(&mut workspace.command(&["-n", "do something"], &[]), "");
    assert_eq!(run.code, 1, "{}\n{}", run.stdout, run.stderr);
    assert!(run.stdout.contains("API Key not found."), "{}", run.stdout);
    assert!(
        run.stderr.contains("API Key is required to proceed."),
        "{}",
        run.stderr
    );

    // The conversation loop with input from a pipe: a task, the `/view`
    // command with nothing saved yet, then the way out.
    let mock = MockEndpoint::start(200);
    let run = run_cli(
        &mut workspace.command(
            &["-y", "say hello"],
            &[
                ("OPENAI_API_KEY", "test-key"),
                ("OPENAI_BASE_URL", &mock.base_url),
                ("OPENAI_MODEL", "mock"),
            ],
        ),
        "/view\nexit\n",
    );
    assert_eq!(run.code, 0, "{}\n{}", run.stdout, run.stderr);
    assert!(
        run.stdout.contains("Welcome to AutoClaw CLI"),
        "{}",
        run.stdout
    );
    assert!(
        run.stdout.contains("Processing initial request: say hello"),
        "{}",
        run.stdout
    );
    assert!(run.stdout.contains("Done"), "{}", run.stdout);
    assert!(
        run.stdout.contains("No tool output to view."),
        "{}",
        run.stdout
    );
    assert!(run.stdout.contains("Goodbye!"), "{}", run.stdout);
}

#[test]
fn the_conversation_loop_reads_until_the_input_ends() {
    let mock = MockEndpoint::start(200);
    let workspace = Workspace::new();
    // Two tasks, then end of input: the agent runs both and leaves.
    let run = run_cli(
        &mut workspace.command(
            &["-y"],
            &[
                ("OPENAI_API_KEY", "test-key"),
                ("OPENAI_BASE_URL", &mock.base_url),
                ("OPENAI_MODEL", "mock"),
            ],
        ),
        "first task\nsecond task\n",
    );
    assert_eq!(run.code, 0, "{}\n{}", run.stdout, run.stderr);
    assert_eq!(run.stdout.matches("Done").count(), 2, "{}", run.stdout);
    assert!(run.stdout.contains("You > "), "{}", run.stdout);
    assert!(!workspace.setting_file().exists());
}

#[test]
fn the_executable_offers_the_new_commands_in_its_help() {
    let workspace = Workspace::new();
    let run = run_cli(&mut workspace.command(&["--help"], &[]), "");
    assert_eq!(run.code, 0, "{}\n{}", run.stdout, run.stderr);
    for expected in [
        "setup",
        "doctor",
        "Run the interactive setup wizard",
        "Diagnose configuration and environment",
    ] {
        assert!(
            run.stdout.contains(expected),
            "{expected} missing from:\n{}",
            run.stdout
        );
    }
}
