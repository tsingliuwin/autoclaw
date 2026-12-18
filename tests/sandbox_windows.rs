//! The Windows sandbox, exercised through the real executable. The tests
//! start AutoClaw with `--autoclaw-sandbox`, which is exactly how the shell
//! tool launches a sandboxed command, so the helper, the low-integrity
//! token, the Job Object and the workspace labels are all the real ones.
#![cfg(windows)]

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use tempfile::TempDir;

/// One sandboxed command, limited to 90 seconds so a broken helper fails
/// the test instead of hanging the suite.
struct Run {
    status: ExitStatus,
    stdout: String,
    stderr: String,
    elapsed: Duration,
}

fn autoclaw() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_autoclaw"))
}

fn scratch() -> PathBuf {
    PathBuf::from(std::env::var_os("USERPROFILE").unwrap_or_default())
        .join(".autoclaw")
        .join("tmp")
}

/// A file outside every workspace, in the user's profile.
fn profile_probe() -> PathBuf {
    PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default())
        .join(format!("autoclaw-sandbox-test-{}.txt", std::process::id()))
}

/// Windows tools may emit the console code page rather than UTF-8.
fn decode(bytes: Vec<u8>) -> String {
    match String::from_utf8(bytes) {
        Ok(text) => text,
        Err(err) => {
            let (text, _, _) = encoding_rs::GBK.decode(err.as_bytes());
            text.into_owned()
        }
    }
}

/// Runs a PowerShell command in `mode` under the three resource limits
/// (memory MiB, CPU seconds, processes; 0 means unlimited).
fn run(workspace: &Path, mode: &str, limits: [u64; 3], command: &str) -> Run {
    let tmp = if mode == "workspace-write" {
        scratch().to_string_lossy().into_owned()
    } else {
        "-".to_string()
    };
    let mut cmd = Command::new(autoclaw());
    cmd.arg("--autoclaw-sandbox")
        .arg(mode)
        .arg(limits[0].to_string())
        .arg(limits[1].to_string())
        .arg(limits[2].to_string())
        .arg(tmp)
        .arg("0")
        .arg("--")
        .args(["powershell.exe", "-NoProfile", "-Command", command])
        .current_dir(workspace)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let started = Instant::now();
    let mut child = cmd.spawn().expect("AutoClaw starts");
    // The pipes are drained while the command runs: a command that writes
    // more than a pipe buffer holds would otherwise wait forever.
    let drain = |pipe: Option<Box<dyn Read + Send>>| {
        thread::spawn(move || {
            let mut bytes = Vec::new();
            if let Some(mut pipe) = pipe {
                let _ = pipe.read_to_end(&mut bytes);
            }
            bytes
        })
    };
    let stdout = drain(
        child
            .stdout
            .take()
            .map(|pipe| Box::new(pipe) as Box<dyn Read + Send>),
    );
    let stderr = drain(
        child
            .stderr
            .take()
            .map(|pipe| Box::new(pipe) as Box<dyn Read + Send>),
    );
    let deadline = Instant::now() + Duration::from_secs(90);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(err) => panic!("waiting for the sandboxed command: {err}"),
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            panic!("the sandboxed command did not finish within 90 seconds");
        }
        thread::sleep(Duration::from_millis(10));
    };
    Run {
        status,
        stdout: decode(stdout.join().expect("stdout reader")),
        stderr: decode(stderr.join().expect("stderr reader")),
        elapsed: started.elapsed(),
    }
}

fn text(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

fn profile_write() -> String {
    let probe = profile_probe();
    let path = probe.to_string_lossy().replace('\'', "''");
    let _ = std::fs::remove_file(&probe);
    format!(
        "try {{ Set-Content -Path '{path}' -Value 'x' -ErrorAction Stop; 'profile: written' }} catch {{ 'profile: denied' }}"
    )
}

fn workspace_with_files() -> TempDir {
    let dir = TempDir::new().unwrap();
    std::fs::write(dir.path().join("readme.txt"), "read me").unwrap();
    std::fs::write(dir.path().join("existing.txt"), "old").unwrap();
    dir
}

#[test]
fn read_only_denies_writes_and_allows_reads() {
    let workspace = workspace_with_files();
    let run = run(
        workspace.path(),
        "read-only",
        [0, 0, 0],
        &format!(
            "try {{ Set-Content -Path inside.txt -Value 'x' -ErrorAction Stop; 'workspace: written' }} catch {{ 'workspace: denied' }}; \
             try {{ Set-Content -Path existing.txt -Value 'x' -ErrorAction Stop; 'existing: written' }} catch {{ 'existing: denied' }}; \
             {}; \
             'readme: ' + (Get-Content readme.txt)",
            profile_write()
        ),
    );
    assert!(
        run.status.success(),
        "status {:?}, stderr: {}",
        run.status,
        run.stderr
    );
    assert!(run.stdout.contains("workspace: denied"), "{}", run.stdout);
    assert!(run.stdout.contains("existing: denied"), "{}", run.stdout);
    assert!(run.stdout.contains("profile: denied"), "{}", run.stdout);
    assert!(run.stdout.contains("readme: read me"), "{}", run.stdout);
    assert!(!workspace.path().join("inside.txt").exists());
    assert_eq!(text(&workspace.path().join("existing.txt")), "old");
    assert!(!profile_probe().exists());
}

#[test]
fn workspace_write_allows_the_workspace_and_the_scratch_directory() {
    let workspace = workspace_with_files();
    let run = run(
        workspace.path(),
        "workspace-write",
        [0, 0, 0],
        &format!(
            "Set-Content -Path inside.txt -Value 'x'; 'inside: ' + (Get-Content inside.txt); \
             Set-Content -Path existing.txt -Value 'changed'; 'existing: ' + (Get-Content existing.txt); \
             New-Item -ItemType Directory -Path nested\\deeper | Out-Null; Set-Content -Path nested\\deeper\\file.txt -Value 'y'; 'nested: ' + (Get-Content nested\\deeper\\file.txt); \
             Set-Content -Path (Join-Path $env:TEMP 'autoclaw-test.txt') -Value 'z'; 'temp: ' + (Get-Content (Join-Path $env:TEMP 'autoclaw-test.txt')) + ' at ' + $env:TEMP; \
             {}",
            profile_write()
        ),
    );
    assert!(
        run.status.success(),
        "status {:?}, stderr: {}",
        run.status,
        run.stderr
    );
    assert!(run.stdout.contains("inside: x"), "{}", run.stdout);
    assert!(run.stdout.contains("existing: changed"), "{}", run.stdout);
    assert!(run.stdout.contains("nested: y"), "{}", run.stdout);
    // TEMP points at AutoClaw's scratch directory, which is writable.
    let temp_line = run
        .stdout
        .lines()
        .find(|line| line.starts_with("temp: "))
        .unwrap_or_else(|| panic!("{}", run.stdout));
    assert!(temp_line.contains("temp: z at "), "{}", run.stdout);
    assert!(temp_line.ends_with(".autoclaw\\tmp"), "{}", run.stdout);
    assert!(run.stdout.contains("profile: denied"), "{}", run.stdout);
    assert_eq!(
        text(&workspace.path().join("existing.txt")).trim_end(),
        "changed"
    );
    assert!(!profile_probe().exists());
    let _ = std::fs::remove_file(scratch().join("autoclaw-test.txt"));
}

#[test]
fn stdout_stderr_and_exit_code_come_back() {
    let workspace = TempDir::new().unwrap();
    let run = run(
        workspace.path(),
        "read-only",
        [0, 0, 0],
        "Write-Output 'to stdout'; [Console]::Error.WriteLine('to stderr'); exit 7",
    );
    assert_eq!(run.status.code(), Some(7));
    assert!(run.stdout.contains("to stdout"), "{}", run.stdout);
    assert!(run.stderr.contains("to stderr"), "{}", run.stderr);
}

#[test]
fn large_output_is_not_blocked_by_the_pipes() {
    let workspace = TempDir::new().unwrap();
    let run = run(
        workspace.path(),
        "read-only",
        [0, 0, 0],
        "[Console]::Out.Write(('x' * 200000) + [Environment]::NewLine)",
    );
    assert!(run.status.success(), "status {:?}", run.status);
    assert_eq!(run.stdout.trim_end().len(), 200_000);
}

#[test]
fn a_memory_limit_stops_allocations_above_it() {
    let workspace = TempDir::new().unwrap();
    let allocate = "try { $b = New-Object byte[] 314572800; 'allocated ' + $b.Length } catch { 'allocation failed' }";
    let room = run(workspace.path(), "read-only", [512, 0, 0], allocate);
    assert!(
        room.stdout.contains("allocated 314572800"),
        "{}",
        room.stdout
    );
    let capped = run(workspace.path(), "read-only", [256, 0, 0], allocate);
    assert!(
        capped.stdout.contains("allocation failed"),
        "{}",
        capped.stdout
    );
}

#[test]
fn a_cpu_limit_ends_a_command_that_burns_cpu() {
    let workspace = TempDir::new().unwrap();
    let run = run(
        workspace.path(),
        "read-only",
        [0, 1, 0],
        "$clock = [Diagnostics.Stopwatch]::StartNew(); while ($clock.Elapsed.TotalSeconds -lt 15) {}; 'finished'",
    );
    // The job ends the process once its CPU time passes the limit, well
    // before the loop would finish on its own.
    assert!(!run.stdout.contains("finished"), "{}", run.stdout);
    assert!(run.elapsed < Duration::from_secs(12), "{:?}", run.elapsed);
}

#[test]
fn a_process_limit_caps_the_process_tree() {
    let workspace = TempDir::new().unwrap();
    let start_six = "$started = 0; 1..6 | ForEach-Object { try { Start-Process -FilePath ping.exe -ArgumentList '-n','20','127.0.0.1' -WindowStyle Hidden -ErrorAction Stop | Out-Null; $started++ } catch {} }; 'started ' + $started";
    let capped = run(workspace.path(), "read-only", [0, 0, 2], start_six);
    // PowerShell itself is one of the two processes allowed.
    assert!(capped.stdout.contains("started 1"), "{}", capped.stdout);
    let open = run(workspace.path(), "read-only", [0, 0, 0], start_six);
    assert!(open.stdout.contains("started 6"), "{}", open.stdout);
}

#[test]
fn a_command_that_cannot_start_is_reported() {
    let workspace = TempDir::new().unwrap();
    let mut cmd = Command::new(autoclaw());
    let output = cmd
        .args([
            "--autoclaw-sandbox",
            "read-only",
            "0",
            "0",
            "0",
            "-",
            "0",
            "--",
        ])
        .arg("no-such-program-autoclaw.exe")
        .current_dir(workspace.path())
        .stdin(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(126));
    let stderr = decode(output.stderr);
    assert!(stderr.contains("could not be started"), "{stderr}");
}

#[test]
fn a_malformed_helper_invocation_is_reported() {
    let workspace = TempDir::new().unwrap();
    let output = Command::new(autoclaw())
        .args(["--autoclaw-sandbox", "read-only"])
        .current_dir(workspace.path())
        .stdin(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(126));
    let stderr = decode(output.stderr);
    assert!(stderr.contains("sandbox helper"), "{stderr}");
}
