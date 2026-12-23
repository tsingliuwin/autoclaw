//! The batch command end to end: the real executable, a mock model endpoint
//! on the loopback interface, and the files the command leaves behind.
//! Nothing here needs network access or an API key.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;
use tempfile::TempDir;

/// One child run gets this long before the test kills it and fails.
const RUN_TIMEOUT: Duration = Duration::from_secs(60);

/// What the mock model answers.
#[derive(Clone, Copy, PartialEq)]
enum Mode {
    /// A plain answer.
    Ok,
    /// Every request fails with an error that is not worth retrying.
    Fail,
    /// Every answer asks for the same tool, so a run never finishes.
    ToolLoop,
    /// The first request is answered, later ones never are.
    HangAfter,
    /// No request is ever answered.
    Hang,
}

/// Requests received, requests open right now, the most requests that were
/// ever open at once, the flag that ends the mock, and the last request
/// body received.
type Counters = (
    AtomicUsize,
    AtomicUsize,
    AtomicUsize,
    AtomicBool,
    std::sync::Mutex<String>,
);

/// The last chunk of a stream: no text, just the usage. As in the
/// TypeScript tests no chunk carries a `finish_reason`; the stream ends
/// with `data: [DONE]`.
const FINAL_CHUNK: &str = concat!(
    "{\"id\":\"mock\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"mock\",",
    "\"choices\":[{\"index\":0,\"delta\":{}}],",
    "\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":2,\"total_tokens\":12}}"
);

/// A minimal OpenAI-compatible chat endpoint: one request per connection,
/// the same answer for every task.
struct MockLlm {
    base_url: String,
    counters: Arc<Counters>,
}

impl MockLlm {
    fn start(mode: Mode, delay: Duration) -> MockLlm {
        MockLlm::launch(mode, delay, None)
    }

    /// Answers no request until `until_served` requests have arrived (or
    /// ten seconds pass), so a test of parallelism does not depend on how
    /// fast the machine is. Arrivals are counted rather than requests
    /// currently open: the first answer would otherwise release the hold.
    fn held(mode: Mode, until_served: usize) -> MockLlm {
        MockLlm::launch(mode, Duration::ZERO, Some(until_served))
    }

    fn launch(mode: Mode, delay: Duration, hold_until: Option<usize>) -> MockLlm {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind a loopback port");
        let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
        listener.set_nonblocking(true).unwrap();
        let counters = Arc::new((
            AtomicUsize::new(0),
            AtomicUsize::new(0),
            AtomicUsize::new(0),
            AtomicBool::new(false),
            std::sync::Mutex::new(String::new()),
        ));
        let accept_counters = Arc::clone(&counters);
        thread::spawn(move || {
            while !accept_counters.3.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let counters = Arc::clone(&accept_counters);
                        thread::spawn(move || serve(stream, mode, delay, hold_until, &counters));
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(2));
                    }
                    Err(_) => break,
                }
            }
        });
        MockLlm { base_url, counters }
    }

    /// Requests received so far.
    fn served(&self) -> usize {
        self.counters.0.load(Ordering::SeqCst)
    }

    /// The body of the most recent request, as the model endpoint saw it.
    fn last_request(&self) -> String {
        self.counters
            .4
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// The most requests that were open at the same time.
    fn peak_in_flight(&self) -> usize {
        self.counters.2.load(Ordering::SeqCst)
    }

    fn wait_until_served(&self, count: usize, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        while self.served() < count {
            if Instant::now() > deadline {
                return false;
            }
            thread::sleep(Duration::from_millis(10));
        }
        true
    }
}

impl Drop for MockLlm {
    /// Ends the accept loop and releases any handler holding a request
    /// open.
    fn drop(&mut self) {
        self.counters.3.store(true, Ordering::SeqCst);
    }
}

/// Serves one connection.
fn serve(
    mut stream: TcpStream,
    mode: Mode,
    delay: Duration,
    hold_until: Option<usize>,
    counters: &Counters,
) {
    // On Windows an accepted socket keeps the listener's non-blocking
    // mode: a read before the request arrived would fail instead of waiting.
    let _ = stream.set_nonblocking(false);
    let Some(request) = read_request(&mut stream) else {
        return;
    };
    *counters
        .4
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = request.clone();
    if !request.starts_with("POST ") || !request.contains("/chat/completions") {
        let _ =
            stream.write_all(http_response("404 Not Found", "application/json", "{}").as_bytes());
        return;
    }
    let number = counters.0.fetch_add(1, Ordering::SeqCst) + 1;
    let open = counters.1.fetch_add(1, Ordering::SeqCst) + 1;
    counters.2.fetch_max(open, Ordering::SeqCst);
    let hang = mode == Mode::Hang || (mode == Mode::HangAfter && number > 1);
    if hang {
        // Keep the connection without ever answering it.
        while !counters.3.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_millis(20));
        }
        return;
    }
    if let Some(until) = hold_until {
        let deadline = Instant::now() + Duration::from_secs(10);
        while counters.0.load(Ordering::SeqCst) < until && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
    } else {
        thread::sleep(delay);
    }
    let response = match mode {
        Mode::Fail => http_response(
            "400 Bad Request",
            "application/json",
            "{\"error\":{\"message\":\"mock server failure\",\"type\":\"invalid_request_error\"}}",
        ),
        Mode::ToolLoop => {
            let delta = concat!(
                "{\"tool_calls\":[{\"index\":0,\"id\":\"call-1\",\"type\":\"function\",",
                "\"function\":{\"name\":\"get_current_datetime\",\"arguments\":\"{}\"}}]}"
            );
            stream_response(&format!(
                "data: {{\"id\":\"mock\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"mock\",\"choices\":[{{\"index\":0,\"delta\":{delta}}}]}}\n\n"
            ))
        }
        _ => stream_response(
            "data: {\"id\":\"mock\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"mock\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Done\"}}]}\n\n",
        ),
    };
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.flush();
    counters.1.fetch_sub(1, Ordering::SeqCst);
}

/// The text chunks followed by the usage chunk and the end marker.
fn stream_response(first_chunks: &str) -> String {
    let body = format!("{first_chunks}data: {FINAL_CHUNK}\n\ndata: [DONE]\n\n");
    http_response("200 OK", "text/event-stream", &body)
}

fn http_response(status: &str, content_type: &str, body: &str) -> String {
    format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

/// Reads the request head and body. `None` when the client hangs up first.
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

    fn path(&self) -> &Path {
        self.dir.path()
    }

    /// AutoClaw pointed at the mock model, with the given arguments.
    fn command(&self, mock: &MockLlm, args: &[&str], extra_env: &[(&str, &str)]) -> Command {
        let mut command = Command::new(autoclaw());
        command
            .args(args)
            .current_dir(self.path())
            .env("HOME", &self.home)
            .env("USERPROFILE", &self.home)
            .env("OPENAI_API_KEY", "test-key")
            .env("OPENAI_BASE_URL", &mock.base_url)
            .env("OPENAI_MODEL", "mock")
            .env("NO_COLOR", "1")
            // Whatever the developer's shell has set must not leak in.
            .env_remove("AUTOCLOW_PROVIDER")
            .env_remove("AUTOCLOW_MAX_STEPS")
            .env_remove("AUTOCLOW_TASK_TIMEOUT_MS")
            .env_remove("AUTOCLOW_INCLUDE_USAGE")
            .env_remove("AUTOCLOW_SANDBOX")
            .stdin(Stdio::null());
        #[cfg(windows)]
        {
            // Its own process group, so an interrupt can be sent to it alone.
            use std::os::windows::process::CommandExt;
            const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
            command.creation_flags(CREATE_NEW_PROCESS_GROUP);
        }
        for (key, value) in extra_env {
            command.env(key, value);
        }
        command
    }

    fn write(&self, name: &str, contents: &str) -> PathBuf {
        let path = self.path().join(name);
        std::fs::write(&path, contents).unwrap();
        path
    }

    /// The results file as one value per line.
    fn results(&self, name: &str) -> Vec<Value> {
        result_lines(&self.path().join(name))
            .iter()
            .map(|line| serde_json::from_str(line).expect("one JSON object per line"))
            .collect()
    }
}

struct Run {
    code: i32,
    stdout: String,
    stderr: String,
}

/// Starts AutoClaw with its output captured.
fn spawn(command: &mut Command) -> Child {
    command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start AutoClaw")
}

/// Waits for the child, killing it (and failing the test) if it runs for
/// longer than the suite can afford.
fn finish(mut child: Child) -> Run {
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

fn run_cli(command: &mut Command) -> Run {
    finish(spawn(command))
}

fn autoclaw() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_autoclaw"))
}

/// The non-empty lines of a file; an unreadable file reads as empty.
fn result_lines(path: &Path) -> Vec<String> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect()
}

/// Sends the interrupt an orchestrator would send: SIGTERM on Unix,
/// Ctrl+Break on Windows. `false` when this process cannot deliver it.
fn interrupt(child: &mut Child) -> bool {
    #[cfg(unix)]
    {
        unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGTERM) == 0 }
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Console::{
            AttachConsole, GenerateConsoleCtrlEvent, GetConsoleCP, ATTACH_PARENT_PROCESS,
            CTRL_BREAK_EVENT,
        };
        // The event goes to a process group that shares the caller's
        // console, so the test runner has to have one.
        unsafe {
            if GetConsoleCP() == 0 && AttachConsole(ATTACH_PARENT_PROCESS) == 0 {
                return false;
            }
            GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, child.id()) != 0
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = child;
        false
    }
}

fn text(path: &Path) -> &str {
    path.to_str().expect("a path that is valid text")
}

#[test]
fn runs_a_batch_to_completion_and_exits_zero() {
    let mock = MockLlm::start(Mode::Ok, Duration::ZERO);
    let workspace = Workspace::new();
    let manifest = workspace.write(
        "tasks.jsonl",
        "{\"id\":\"t1\",\"task\":\"task one\"}\n{\"id\":\"t2\",\"task\":\"task two\"}\n",
    );

    let run = run_cli(&mut workspace.command(
        &mock,
        &["batch", text(&manifest), "-y"],
        &[("AUTOCLOW_INCLUDE_USAGE", "1")],
    ));

    assert_eq!(run.code, 0, "{}{}", run.stdout, run.stderr);
    assert!(
        run.stdout.contains("AutoClaw Batch 🦞  2 task(s)\n"),
        "{}",
        run.stdout
    );
    assert!(run.stdout.contains("Results: "), "{}", run.stdout);
    assert!(
        run.stdout.contains("[1/2] t1 -> completed"),
        "{}",
        run.stdout
    );
    assert!(
        run.stdout.contains("[2/2] t2 -> completed"),
        "{}",
        run.stdout
    );
    assert!(
        run.stdout
            .contains("Batch done: 2/2 completed, 0 failed in "),
        "{}",
        run.stdout
    );
    assert_eq!(mock.served(), 2);
    // Every task is told which skills are installed: the built-in ones,
    // unpacked into the isolated home. A build without the rendering engine
    // has none and says nothing about skills.
    let request = mock.last_request();
    if cfg!(feature = "render") {
        assert!(request.contains("INSTALLED SKILL PACKAGES"), "{request}");
        assert!(request.contains("code2media (v"), "{request}");
        assert!(request.contains(".autoclaw"), "{request}");
    } else {
        assert!(!request.contains("INSTALLED SKILL PACKAGES"), "{request}");
    }
    let results = workspace.results("tasks.results.jsonl");
    assert_eq!(results.len(), 2);
    assert_eq!(results[0]["id"], "t1");
    assert_eq!(results[0]["status"], "completed");
    assert_eq!(results[0]["steps"], 1);
    assert_eq!(results[0]["message"], "Done");
    assert_eq!(results[0]["usage"]["total_tokens"], 12);
    assert_eq!(results[1]["id"], "t2");
    assert_eq!(results[1]["status"], "completed");
}

#[test]
fn continues_past_a_failing_task_and_exits_one() {
    let mock = MockLlm::start(Mode::Fail, Duration::ZERO);
    let workspace = Workspace::new();
    let manifest = workspace.write(
        "failing.jsonl",
        "{\"id\":\"bad-1\",\"task\":\"will fail\"}\n{\"id\":\"bad-2\",\"task\":\"fails too\"}\n",
    );

    let run = run_cli(&mut workspace.command(
        &mock,
        &["batch", text(&manifest), "-y", "-o", "out.jsonl"],
        &[],
    ));

    assert_eq!(run.code, 1, "{}{}", run.stdout, run.stderr);
    assert!(
        run.stdout.contains("[1/2] bad-1 -> error"),
        "{}",
        run.stdout
    );
    assert!(
        run.stdout.contains("[2/2] bad-2 -> error"),
        "{}",
        run.stdout
    );
    assert!(
        run.stdout
            .contains("Batch done: 0/2 completed, 2 failed in "),
        "{}",
        run.stdout
    );
    assert_eq!(mock.served(), 2);
    let results = workspace.results("out.jsonl");
    assert_eq!(results.len(), 2);
    assert_eq!(results[0]["id"], "bad-1");
    assert_eq!(results[0]["status"], "error");
    assert!(
        results[0]["error"]
            .as_str()
            .is_some_and(|error| !error.is_empty()),
        "{}",
        results[0]
    );
    assert_eq!(results[1]["id"], "bad-2");
    assert_eq!(results[1]["status"], "error");
}

#[test]
fn a_malformed_manifest_line_becomes_an_error_result_without_stopping_the_batch() {
    let mock = MockLlm::start(Mode::Ok, Duration::ZERO);
    let workspace = Workspace::new();
    let manifest = workspace.write(
        "mixed.jsonl",
        "not json\n{\"id\":\"ok\",\"task\":\"fine\"}\n",
    );

    let run = run_cli(&mut workspace.command(&mock, &["batch", text(&manifest), "-y"], &[]));

    assert_eq!(run.code, 1, "{}{}", run.stdout, run.stderr);
    assert!(
        run.stdout.contains("[1/2] task-1 -> error"),
        "{}",
        run.stdout
    );
    assert!(
        run.stdout.contains("[2/2] ok -> completed"),
        "{}",
        run.stdout
    );
    assert!(
        run.stdout
            .contains("Batch done: 1/2 completed, 1 failed in "),
        "{}",
        run.stdout
    );
    // The bad line never reaches the model.
    assert_eq!(mock.served(), 1);
    let results = workspace.results("mixed.results.jsonl");
    assert_eq!(results.len(), 2);
    assert_eq!(results[0]["id"], "task-1");
    assert_eq!(results[0]["status"], "error");
    assert_eq!(
        results[0]["error"],
        "Manifest line 1: not valid JSON or missing \"task\" field"
    );
    assert_eq!(results[1]["id"], "ok");
    assert_eq!(results[1]["status"], "completed");
}

#[test]
fn maps_the_step_cap_to_exit_code_two_for_a_single_headless_run() {
    let mock = MockLlm::start(Mode::ToolLoop, Duration::ZERO);
    let workspace = Workspace::new();

    let run = run_cli(&mut workspace.command(
        &mock,
        &["do something repeatedly", "-y", "-n"],
        &[("AUTOCLOW_MAX_STEPS", "2")],
    ));

    assert_eq!(run.code, 2, "{}{}", run.stdout, run.stderr);
    assert!(run.stdout.contains("[MaxSteps]"), "{}", run.stdout);
}

#[test]
fn keeps_results_written_so_far_when_the_process_is_killed_mid_batch() {
    let mock = MockLlm::start(Mode::HangAfter, Duration::ZERO);
    let workspace = Workspace::new();
    let manifest = workspace.write(
        "crashy.jsonl",
        "{\"id\":\"first\",\"task\":\"finishes\"}\n{\"id\":\"second\",\"task\":\"hangs\"}\n",
    );
    let results = workspace.path().join("crashy.results.jsonl");

    let mut child = spawn(&mut workspace.command(&mock, &["batch", text(&manifest), "-y"], &[]));

    // Wait for the first result line to reach the disk, then hard-kill
    // AutoClaw: a crash or an out-of-memory kill, not a graceful signal.
    // The incremental writer must already have persisted task one.
    let deadline = Instant::now() + Duration::from_secs(30);
    while !result_lines(&results)
        .iter()
        .any(|line| line.contains("\"id\":\"first\""))
    {
        assert!(
            Instant::now() < deadline,
            "the first result never reached the disk"
        );
        thread::sleep(Duration::from_millis(20));
    }
    let _ = child.kill();
    let _ = child.wait();

    let lines = result_lines(&results);
    assert_eq!(lines.len(), 1, "{lines:?}");
    let first: Value = serde_json::from_str(&lines[0]).unwrap();
    assert_eq!(first["id"], "first");
    assert_eq!(first["status"], "completed");
    assert_eq!(first["message"], "Done");
}

#[test]
fn warns_when_a_batch_runs_without_yes() {
    let mock = MockLlm::start(Mode::Ok, Duration::ZERO);
    let workspace = Workspace::new();
    let manifest = workspace.write(
        "noyes.jsonl",
        "{\"id\":\"t1\",\"task\":\"no shell needed\"}\n",
    );

    // A spawned AutoClaw has no terminal on stdin: the unattended case
    // the warning exists for.
    let run = run_cli(&mut workspace.command(&mock, &["batch", text(&manifest)], &[]));

    assert_eq!(run.code, 0, "{}{}", run.stdout, run.stderr);
    assert!(
        run.stdout.contains("every shell command will be denied"),
        "{}",
        run.stdout
    );
    let results = workspace.results("noyes.results.jsonl");
    assert_eq!(results.len(), 1);
    assert_eq!(results[0]["id"], "t1");
    assert_eq!(results[0]["status"], "completed");
}

#[test]
fn resume_appends_only_newly_run_tasks() {
    let mock = MockLlm::start(Mode::Ok, Duration::ZERO);
    let workspace = Workspace::new();
    let manifest = workspace.write(
        "resume.jsonl",
        "{\"id\":\"r1\",\"task\":\"already done\"}\n{\"id\":\"r2\",\"task\":\"fresh\"}\n",
    );
    workspace.write(
        "resume.results.jsonl",
        "{\"id\":\"r1\",\"status\":\"completed\",\"steps\":1,\"message\":\"Done\",\"durationMs\":5}\n",
    );

    let run =
        run_cli(&mut workspace.command(&mock, &["batch", text(&manifest), "-y", "--resume"], &[]));

    assert_eq!(run.code, 0, "{}{}", run.stdout, run.stderr);
    assert!(run.stdout.contains(" [resume]\n"), "{}", run.stdout);
    assert!(run.stdout.contains("1 skipped (resume)"), "{}", run.stdout);
    assert!(
        run.stdout
            .contains("Batch done: 2/2 completed, 0 failed, 1 skipped (resume) in "),
        "{}",
        run.stdout
    );
    assert_eq!(mock.served(), 1);
    let results = workspace.results("resume.results.jsonl");
    assert_eq!(results.len(), 2);
    assert_eq!(results[0]["id"], "r1");
    assert_eq!(results[0]["durationMs"], 5);
    assert_eq!(results[1]["id"], "r2");
    assert_eq!(results[1]["status"], "completed");
}

#[test]
fn fail_fast_stops_after_the_first_failed_task() {
    let mock = MockLlm::start(Mode::Fail, Duration::ZERO);
    let workspace = Workspace::new();
    let manifest = workspace.write(
        "stop.jsonl",
        "{\"id\":\"a\",\"task\":\"fails\"}\n{\"id\":\"b\",\"task\":\"never started\"}\n{\"id\":\"c\",\"task\":\"never started\"}\n",
    );

    let run = run_cli(&mut workspace.command(
        &mock,
        &["batch", text(&manifest), "-y", "--fail-fast"],
        &[],
    ));

    assert_eq!(run.code, 1, "{}{}", run.stdout, run.stderr);
    assert_eq!(mock.served(), 1);
    assert!(run.stdout.contains("[1/3] a -> error"), "{}", run.stdout);
    assert!(
        run.stdout
            .contains("Batch done: 0/3 completed, 1 failed in "),
        "{}",
        run.stdout
    );
    let results = workspace.results("stop.results.jsonl");
    assert_eq!(results.len(), 1);
    assert_eq!(results[0]["id"], "a");
    assert_eq!(results[0]["status"], "error");
}

#[test]
fn runs_tasks_in_parallel_up_to_the_requested_concurrency() {
    // Answers are held until two requests are open at once: the tasks
    // really have to run side by side.
    let mock = MockLlm::held(Mode::Ok, 2);
    let workspace = Workspace::new();
    let manifest = workspace.write(
        "parallel.jsonl",
        "{\"id\":\"p1\",\"task\":\"one\"}\n{\"id\":\"p2\",\"task\":\"two\"}\n",
    );

    let run =
        run_cli(&mut workspace.command(&mock, &["batch", text(&manifest), "-y", "-c", "2"], &[]));

    assert_eq!(run.code, 0, "{}{}", run.stdout, run.stderr);
    assert!(
        run.stdout
            .contains("AutoClaw Batch 🦞  2 task(s) (concurrency 2)\n"),
        "{}",
        run.stdout
    );
    assert_eq!(mock.peak_in_flight(), 2);
    assert_eq!(mock.served(), 2);
    assert!(
        run.stdout
            .contains("Batch done: 2/2 completed, 0 failed in "),
        "{}",
        run.stdout
    );
    let results = workspace.results("parallel.results.jsonl");
    assert_eq!(results.len(), 2);
    assert_eq!(
        results
            .iter()
            .filter(|r| r["status"] == "completed")
            .count(),
        2
    );
}

#[test]
fn an_interrupted_batch_exits_130() {
    let mock = MockLlm::start(Mode::Hang, Duration::ZERO);
    let workspace = Workspace::new();
    let manifest = workspace.write(
        "hung.jsonl",
        "{\"id\":\"h1\",\"task\":\"never answered\"}\n",
    );
    let mut child = spawn(&mut workspace.command(&mock, &["batch", text(&manifest), "-y"], &[]));

    // The task is in flight: the model has the request and never answers.
    assert!(
        mock.wait_until_served(1, Duration::from_secs(30)),
        "AutoClaw never asked the model"
    );
    if !interrupt(&mut child) {
        let _ = child.kill();
        let _ = child.wait();
        // No console to send the event from (a CI runner without one).
        eprintln!("interrupt test skipped: no way to interrupt the child from here");
        return;
    }

    let run = finish(child);
    assert_eq!(run.code, 130, "{}{}", run.stdout, run.stderr);
    assert!(
        run.stdout.contains("Goodbye! (Interrupted)"),
        "{}",
        run.stdout
    );
    assert!(!run.stdout.contains("Batch done:"), "{}", run.stdout);
}

#[test]
fn a_missing_or_empty_manifest_exits_one() {
    let mock = MockLlm::start(Mode::Ok, Duration::ZERO);
    let workspace = Workspace::new();

    let run = run_cli(&mut workspace.command(&mock, &["batch", "missing.jsonl", "-y"], &[]));
    assert_eq!(run.code, 1);
    assert!(
        run.stderr.contains("Cannot read manifest missing.jsonl"),
        "{}",
        run.stderr
    );

    let empty = workspace.write("empty.jsonl", "\n# nothing to do\n   \n");
    let run = run_cli(&mut workspace.command(&mock, &["batch", text(&empty), "-y"], &[]));
    assert_eq!(run.code, 1);
    assert!(run.stderr.contains("contains no tasks"), "{}", run.stderr);
    assert_eq!(mock.served(), 0);
}
