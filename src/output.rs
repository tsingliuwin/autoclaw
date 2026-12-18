//! Tool-output handling: bound what goes back into the model context, keep
//! the full output on disk, and prune unattended runs' artifacts.

use std::io::Write;
use std::path::Path;

use serde_json::Value;

pub const DEFAULT_MAX_LINES: usize = 2000;
pub const DEFAULT_MAX_BYTES: usize = 50 * 1024;
const OUTPUT_RETENTION_DAYS: u64 = 7;
const RUNS_LOG_MAX_BYTES: u64 = 2 * 1024 * 1024;

/// Appended to old tool results when they are excerpted from the context.
pub const TOOL_RESULT_TRIM_MARKER: &str = "older tool output trimmed";

/// The limit every tool result passes through before it enters the model
/// context.
pub fn truncate_tool_output(content: &str) -> Truncation {
    truncate_output(content, DEFAULT_MAX_LINES, DEFAULT_MAX_BYTES)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Truncation {
    pub content: String,
    pub truncated: bool,
    pub total_lines: usize,
    pub total_bytes: usize,
    pub emitted_lines: usize,
    pub emitted_bytes: usize,
}

/// Keeps the first lines of `content` within a line and a UTF-8 byte budget
/// and appends a notice describing what was left out.
pub fn truncate_output(content: &str, max_lines: usize, max_bytes: usize) -> Truncation {
    let total_bytes = content.len();
    let lines: Vec<&str> = if content.is_empty() {
        Vec::new()
    } else {
        content.split('\n').collect()
    };
    let total_lines = lines.len();
    if total_lines <= max_lines && total_bytes <= max_bytes {
        return Truncation {
            content: content.to_string(),
            truncated: false,
            total_lines,
            total_bytes,
            emitted_lines: total_lines,
            emitted_bytes: total_bytes,
        };
    }

    let mut kept: Vec<&str> = Vec::new();
    let mut emitted_bytes = 0usize;
    for (index, line) in lines.iter().enumerate() {
        if kept.len() + 1 > max_lines {
            break;
        }
        // The newline separator counts for every line but the last one.
        let line_bytes = line.len() + usize::from(index + 1 != total_lines);
        if emitted_bytes + line_bytes > max_bytes {
            break;
        }
        kept.push(line);
        emitted_bytes += line_bytes;
    }
    let emitted_lines = kept.len();
    let notice = format!(
        "[Truncated: showing {emitted_lines} of {total_lines} lines, {emitted_bytes} of {total_bytes} bytes]"
    );
    let mut out = kept.join("\n");
    if !kept.is_empty() {
        out.push('\n');
    }
    out.push_str(&notice);
    Truncation {
        content: out,
        truncated: true,
        total_lines,
        total_bytes,
        emitted_lines,
        emitted_bytes,
    }
}

/// The artifact home is `~/.autoclaw`; callers pass it in explicitly so a
/// run (and its tests) never have to touch the real one.
fn output_dir(home: &Path) -> std::path::PathBuf {
    home.join("output")
}

fn logs_dir(home: &Path) -> std::path::PathBuf {
    home.join("logs")
}

/// Saves a full tool result under `<home>/output` and returns its path.
pub fn save_output(
    home: &Path,
    function_name: &str,
    content: &str,
) -> std::io::Result<std::path::PathBuf> {
    let dir = output_dir(home);
    std::fs::create_dir_all(&dir)?;
    let stamp = jiff::Timestamp::now().to_string().replace([':', '.'], "-");
    let path = dir.join(format!("{function_name}_{stamp}.txt"));
    let mut file = std::fs::File::create(&path)?;
    file.write_all(content.as_bytes())?;
    Ok(path)
}

/// Best-effort retention for unattended runs: tool-output files older than
/// OUTPUT_RETENTION_DAYS are deleted and the runs log is rotated down to
/// roughly half its cap. Called once per process, before any agent starts.
pub fn prune_run_artifacts(home: &Path) {
    let dir = output_dir(home);
    if let Ok(entries) = std::fs::read_dir(&dir) {
        let cutoff = std::time::SystemTime::now()
            - std::time::Duration::from_secs(OUTPUT_RETENTION_DAYS * 24 * 60 * 60);
        for entry in entries.flatten() {
            let path = entry.path();
            if let Ok(meta) = entry.metadata() {
                if meta.modified().map(|t| t < cutoff).unwrap_or(false) {
                    let _ = std::fs::remove_file(path);
                }
            }
        }
    }

    let log_path = logs_dir(home).join("runs.jsonl");
    let Ok(meta) = std::fs::metadata(&log_path) else {
        return;
    };
    if meta.len() <= RUNS_LOG_MAX_BYTES {
        return;
    }
    let Ok(raw) = std::fs::read_to_string(&log_path) else {
        return;
    };
    let mut kept: Vec<&str> = Vec::new();
    let mut size = 0usize;
    for line in raw.lines().rev() {
        if line.is_empty() {
            continue;
        }
        size += line.len() + 1;
        if size as u64 > RUNS_LOG_MAX_BYTES / 2 {
            break;
        }
        kept.push(line);
    }
    kept.reverse();
    let mut out = kept.join("\n");
    out.push('\n');
    let _ = std::fs::write(&log_path, out);
}

/// Appends one JSON line to `<home>/logs/runs.jsonl`. Logging must never
/// fail a run, so every error is ignored.
pub fn append_run_log(home: &Path, record: &Value) {
    let dir = logs_dir(home);
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let line = format!("{record}\n");
    let _ = write_line(&dir.join("runs.jsonl"), &line);
}

fn write_line(path: &Path, line: &str) -> std::io::Result<()> {
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    file.write_all(line.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn returns_content_unchanged_when_within_both_limits() {
        let result = truncate_output("line1\nline2\nline3", DEFAULT_MAX_LINES, DEFAULT_MAX_BYTES);
        assert!(!result.truncated);
        assert_eq!(result.content, "line1\nline2\nline3");
        assert_eq!(result.total_lines, 3);
    }

    #[test]
    fn truncates_by_line_count_and_appends_a_notice() {
        let content = (0..3000)
            .map(|i| format!("line-{i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let result = truncate_output(&content, DEFAULT_MAX_LINES, usize::MAX);
        assert!(result.truncated);
        assert_eq!(result.emitted_lines, 2000);
        assert_eq!(result.total_lines, 3000);
        assert!(result
            .content
            .contains("[Truncated: showing 2000 of 3000 lines"));
        assert!(result.content.contains("line-1999"));
        assert!(!result.content.contains("line-2000"));
    }

    #[test]
    fn truncates_by_byte_count_across_multiple_lines() {
        let content = (0..100)
            .map(|_| "x".repeat(1024))
            .collect::<Vec<_>>()
            .join("\n");
        let result = truncate_output(&content, DEFAULT_MAX_LINES, DEFAULT_MAX_BYTES);
        assert!(result.truncated);
        assert!(result.emitted_bytes <= DEFAULT_MAX_BYTES);
        assert!(result.emitted_lines > 40 && result.emitted_lines < 100);
    }

    #[test]
    fn counts_utf8_bytes_for_multi_byte_characters() {
        let result = truncate_output(
            &"中".repeat(20 * 1024),
            DEFAULT_MAX_LINES,
            DEFAULT_MAX_BYTES,
        );
        assert!(result.truncated);
        assert!(result.emitted_bytes <= DEFAULT_MAX_BYTES);
    }

    #[test]
    fn respects_custom_limits() {
        let result = truncate_output("a\nb\nc\nd", 2, usize::MAX);
        assert_eq!(result.emitted_lines, 2);
        // Each kept line is counted together with the newline after it.
        assert_eq!(
            result.content,
            "a\nb\n[Truncated: showing 2 of 4 lines, 4 of 7 bytes]"
        );
    }

    #[test]
    fn emits_only_the_notice_when_the_first_line_exceeds_the_byte_limit() {
        let result = truncate_output(&"y".repeat(60 * 1024), DEFAULT_MAX_LINES, 1024);
        assert_eq!(result.emitted_lines, 0);
        assert!(result.content.contains("[Truncated: showing 0 of 1 lines"));
    }

    #[test]
    fn saved_outputs_live_under_the_artifact_home_and_keep_the_full_text() {
        let home = tempfile::tempdir().unwrap();
        let truncated = truncate_tool_output(&"x".repeat(60 * 1024));
        assert!(truncated.truncated);
        let path =
            save_output(home.path(), "execute_shell_command", &"x".repeat(60 * 1024)).unwrap();
        assert!(path.starts_with(home.path().join("output")));
        assert!(path
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("execute_shell_command_"));
        assert_eq!(std::fs::metadata(&path).unwrap().len() as usize, 60 * 1024);
    }

    #[test]
    fn appends_one_json_line_per_run() {
        let home = tempfile::tempdir().unwrap();
        append_run_log(
            home.path(),
            &serde_json::json!({ "task": "first", "status": "completed" }),
        );
        append_run_log(
            home.path(),
            &serde_json::json!({ "task": "second", "status": "error" }),
        );
        let raw = std::fs::read_to_string(home.path().join("logs").join("runs.jsonl")).unwrap();
        let lines: Vec<Value> = raw
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[1]["task"], "second");
        assert!(raw.ends_with('\n'));
    }

    #[test]
    fn pruning_deletes_old_outputs_and_rotates_a_bloated_log() {
        let home = tempfile::tempdir().unwrap();
        let output_dir = home.path().join("output");
        std::fs::create_dir_all(&output_dir).unwrap();
        let logs_dir = home.path().join("logs");
        std::fs::create_dir_all(&logs_dir).unwrap();

        let fresh = output_dir.join("fresh.txt");
        std::fs::write(&fresh, "keep me").unwrap();
        let old = output_dir.join("old.txt");
        std::fs::write(&old, "stale").unwrap();
        let stale =
            std::time::SystemTime::now() - std::time::Duration::from_secs(10 * 24 * 60 * 60);
        let file = std::fs::File::options().write(true).open(&old).unwrap();
        file.set_modified(stale).unwrap();
        drop(file);

        // A log past its cap keeps only the most recent half.
        let log = logs_dir.join("runs.jsonl");
        let mut bloated = String::new();
        for i in 0..30_000 {
            bloated.push_str(&format!("{{\"task\":\"line {i} {}\"}}\n", "z".repeat(60)));
        }
        std::fs::write(&log, &bloated).unwrap();

        prune_run_artifacts(home.path());

        assert!(fresh.exists());
        assert!(!old.exists());
        let kept = std::fs::read_to_string(&log).unwrap();
        assert!(
            kept.len() as u64 > RUNS_LOG_MAX_BYTES / 2 - 200
                && kept.len() as u64 <= RUNS_LOG_MAX_BYTES / 2
        );
        assert!(kept.contains("line 29999"));
        assert!(!kept.contains("line 0 \""));
    }
}
