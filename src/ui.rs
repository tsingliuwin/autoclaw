//! Terminal styling and the progress spinner.

use std::io::{IsTerminal, Write};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::Arc;

use owo_colors::OwoColorize;

fn styled(text: String, color: fn(&str) -> String) -> String {
    let no_color = std::env::var_os("NO_COLOR").is_some() || !std::io::stdout().is_terminal();
    if no_color {
        text
    } else {
        color(&text)
    }
}

pub fn red(text: impl Into<String>) -> String {
    styled(text.into(), |s| s.red().to_string())
}

pub fn green(text: impl Into<String>) -> String {
    styled(text.into(), |s| s.green().to_string())
}

pub fn yellow(text: impl Into<String>) -> String {
    styled(text.into(), |s| s.yellow().to_string())
}

pub fn blue(text: impl Into<String>) -> String {
    styled(text.into(), |s| s.blue().to_string())
}

pub fn cyan(text: impl Into<String>) -> String {
    styled(text.into(), |s| s.cyan().to_string())
}

pub fn bold_cyan(text: impl Into<String>) -> String {
    styled(text.into(), |s| s.bold().cyan().to_string())
}

pub fn bold(text: impl Into<String>) -> String {
    styled(text.into(), |s| s.bold().to_string())
}

pub fn dim(text: impl Into<String>) -> String {
    styled(text.into(), |s| s.dimmed().to_string())
}

const FRAMES: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

/// A terminal spinner with a mutable label. Creating one never prints unless
/// the spinner is enabled, so JSON and quiet modes can use the same code path.
pub struct Spinner {
    enabled: bool,
    text: String,
    running: Arc<AtomicBool>,
    frame: Arc<AtomicU8>,
}

impl Spinner {
    /// `enabled` is false when nobody is watching this output (JSON mode,
    /// concurrent batch workers).
    pub fn start(enabled: bool, text: impl Into<String>) -> Spinner {
        let spinner = Spinner {
            enabled,
            text: text.into(),
            running: Arc::new(AtomicBool::new(enabled)),
            frame: Arc::new(AtomicU8::new(0)),
        };
        if enabled {
            let running = Arc::clone(&spinner.running);
            let frame = Arc::clone(&spinner.frame);
            std::thread::spawn(move || {
                while running.load(Ordering::Relaxed) {
                    let index = frame.fetch_add(1, Ordering::Relaxed) % FRAMES.len() as u8;
                    print!(
                        "\r{} {}",
                        cyan(FRAMES[index as usize].to_string()),
                        dim("Thinking...")
                    );
                    let _ = std::io::stdout().flush();
                    std::thread::sleep(std::time::Duration::from_millis(80));
                }
            });
        }
        spinner
    }

    pub fn set_text(&mut self, text: impl Into<String>) {
        self.text = text.into();
        if self.enabled {
            print!("\r{}", dim(format!("{} ", self.text)));
            let _ = std::io::stdout().flush();
        }
    }

    fn finish(&self) {
        if self.enabled {
            self.running.store(false, Ordering::Relaxed);
            print!("\r\x1b[2K");
            let _ = std::io::stdout().flush();
        }
    }

    pub fn stop(&self) {
        self.finish();
    }

    pub fn fail(&self, message: &str) {
        self.finish();
        if self.enabled {
            println!("{} {}", red("✖"), red(message.to_string()));
        }
    }
}
