//! Entry point: command-line parsing, exit codes and Ctrl+C handling.

mod agent;
mod config;
mod llm;
mod output;
mod providers;
mod retry;
mod sandbox;
mod shell;
mod tools;
mod ui;

#[cfg(test)]
mod testsupport;

use std::io::{BufRead, Write};
use std::sync::atomic::{AtomicI32, Ordering};

use agent::{Agent, RunStatus};
use clap::{Parser, Subcommand};
use config::CliOptions;

/// Exit code for a run interrupted by Ctrl+C. Interactive sessions exit 0;
/// a batch in flight is an interrupted job, not a success, so it reports
/// 130 (128 + SIGINT, the usual convention) to its orchestrator.
static INTERRUPTED_EXIT_CODE: AtomicI32 = AtomicI32::new(0);

/// Set by the batch runner while tasks are in flight.
pub fn set_interrupted_exit_code(code: i32) {
    INTERRUPTED_EXIT_CODE.store(code, Ordering::SeqCst);
}

#[derive(Parser, Debug)]
#[command(name = "autoclaw", version, about = "A lightweight AI agent CLI tool")]
pub struct Cli {
    /// Model to use
    #[arg(short = 'm', long, global = true)]
    pub model: Option<String>,

    /// Use a provider preset (openai, deepseek, moonshot, dashscope, zhipu, ark, siliconflow, openrouter, ollama)
    #[arg(short = 'P', long, global = true)]
    pub provider: Option<String>,

    /// Exit after processing the initial query (Headless mode)
    #[arg(short = 'n', long = "no-interactive", global = true)]
    pub no_interactive: bool,

    /// Auto-confirm all tool executions (e.g., shell commands)
    #[arg(short = 'y', long, global = true)]
    pub yes: bool,

    /// Let -y run clearly destructive commands (rm -rf, format, shutdown, ...) without the safety block
    #[arg(long, global = true)]
    pub allow_dangerous: bool,

    /// Emit NDJSON events on stdout (for orchestrators; use with -n)
    #[arg(long, global = true)]
    pub json: bool,

    /// The task to run
    #[arg(value_name = "query")]
    pub query: Vec<String>,

    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Subcommand, Debug)]
pub enum Command {
    /// Start the AI agent (default)
    Chat {
        /// The task to run
        #[arg(value_name = "query")]
        query: Vec<String>,
    },
}

impl Cli {
    fn options(&self) -> CliOptions {
        CliOptions {
            model: self.model.clone(),
            provider: self.provider.clone(),
            interactive: !self.no_interactive,
            yes: self.yes,
            allow_dangerous: self.allow_dangerous,
            json: self.json,
        }
    }

    fn query(&self) -> String {
        match &self.command {
            Some(Command::Chat { query }) => query.join(" "),
            None => self.query.join(" "),
        }
    }
}

#[tokio::main]
async fn main() {
    // AutoClaw's own `.env` is the only one it reads; real environment
    // variables keep precedence.
    config::load_env_file();
    // On Windows the sandbox launches commands by re-running this
    // executable as a helper; that run ends here.
    #[cfg(windows)]
    if let Some(code) = sandbox::windows::run_helper_if_invoked() {
        std::process::exit(code);
    }
    let cli = Cli::parse();
    let code = tokio::select! {
        code = dispatch(cli) => code,
        _ = tokio::signal::ctrl_c() => {
            println!("{}", ui::cyan("\n\nGoodbye! (Interrupted)"));
            INTERRUPTED_EXIT_CODE.load(Ordering::SeqCst)
        }
    };
    let _ = std::io::stdout().flush();
    std::process::exit(code);
}

async fn dispatch(cli: Cli) -> i32 {
    let query = cli.query();
    run_chat(&query, cli.options()).await
}

/// The default `chat` command: one task in headless mode, a conversation
/// loop otherwise.
async fn run_chat(query: &str, options: CliOptions) -> i32 {
    if options.interactive {
        println!("{}", ui::bold_cyan("Welcome to AutoClaw CLI 🦞"));
    }
    // Retention pruning runs once per process, before any agent starts.
    output::prune_run_artifacts(&config::autoclaw_dir());

    let runtime = config::resolve_runtime(&options);
    if runtime.api_key.is_empty() {
        println!("{}", ui::yellow("API Key not found."));
        eprintln!("{}", ui::red("API Key is required to proceed."));
        return 1;
    }
    let mut agent = match Agent::new(
        &runtime.api_key,
        runtime.base_url.as_deref(),
        &runtime.model,
        runtime.config,
    ) {
        Ok(agent) => agent,
        Err(err) => {
            eprintln!("{} {}", ui::red("Fatal Error:"), err);
            return 1;
        }
    };

    if options.interactive {
        println!(
            "{}",
            ui::green(format!("Agent initialized with model: {}", runtime.model))
        );
        println!("{}", ui::dim("Type 'exit' or 'quit' to leave."));
    }

    // Handle initial query if present
    if !query.is_empty() {
        if options.interactive {
            println!(
                "{}{}",
                ui::blue("\nProcessing initial request: "),
                ui::bold(query)
            );
        }
        let result = agent.chat(query).await;

        // Headless mode exit — the exit code is the orchestrator-facing
        // outcome: 0 completed, 1 hard failure, 2 unfinished (step cap or
        // wall-clock timeout).
        if !options.interactive {
            return match result.status {
                RunStatus::Completed => 0,
                RunStatus::MaxSteps | RunStatus::Timeout => 2,
                RunStatus::Error => 1,
            };
        }
    } else if !options.interactive {
        eprintln!(
            "{}",
            ui::red("Error: no query provided for headless mode (-n).")
        );
        return 1;
    }

    chat_loop(&mut agent).await
}

/// The interactive conversation loop: one task per line until the user
/// leaves or closes the input.
async fn chat_loop(agent: &mut Agent) -> i32 {
    loop {
        print!("{} You > ", ui::green("?"));
        let _ = std::io::stdout().flush();
        // The blocking read lives on its own thread so Ctrl+C (handled by
        // the caller) is never stuck behind it.
        let line = tokio::task::spawn_blocking(|| {
            let mut line = String::new();
            let read = std::io::stdin().lock().read_line(&mut line)?;
            Ok::<Option<String>, std::io::Error>((read > 0).then_some(line))
        })
        .await;
        let line = match line {
            Ok(Ok(Some(line))) => line,
            // End of input: nothing more to do.
            _ => return 0,
        };
        let input = line.trim_end_matches(['\r', '\n']);
        let normalized = input.to_lowercase();
        if normalized == "exit" || normalized == "quit" {
            println!("{}", ui::cyan("Goodbye!"));
            return 0;
        }
        if input.trim().is_empty() {
            continue;
        }
        agent.chat(input).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn global_options_parse_before_or_after_the_query() {
        let cli =
            Cli::try_parse_from(["autoclaw", "-n", "-y", "--json", "do", "the task"]).unwrap();
        assert!(cli.no_interactive && cli.yes && cli.json);
        assert_eq!(cli.query(), "do the task");
        assert!(!cli.options().interactive);

        let cli = Cli::try_parse_from(["autoclaw", "chat", "-n", "summarize", "this"]).unwrap();
        assert!(matches!(cli.command, Some(Command::Chat { .. })));
        assert_eq!(cli.query(), "summarize this");

        let cli = Cli::try_parse_from(["autoclaw", "-m", "gpt-4o", "-P", "deepseek"]).unwrap();
        assert_eq!(cli.model.as_deref(), Some("gpt-4o"));
        assert_eq!(cli.provider.as_deref(), Some("deepseek"));
        assert!(cli.options().interactive);
    }

    #[test]
    fn unknown_options_and_short_missing_values_are_rejected() {
        assert!(Cli::try_parse_from(["autoclaw", "--nope"]).is_err());
        assert!(Cli::try_parse_from(["autoclaw", "-m"]).is_err());
    }
}
