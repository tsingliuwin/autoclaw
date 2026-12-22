//! Entry point: interrupt handling and exit codes. The command-line
//! definitions live in `cli.rs`, the commands in their own modules.

mod agent;
mod batch;
mod cli;
mod config;
mod doctor;
mod llm;
mod output;
mod providers;
#[cfg(feature = "render")]
mod render;
#[cfg(feature = "render")]
mod render_cmd;
mod retry;
mod sandbox;
mod setup;
mod shell;
mod skill_cmd;
mod skills;
mod tools;
mod ui;
mod zip;

#[cfg(test)]
mod testsupport;

use std::io::{BufRead, IsTerminal, Write};
use std::path::Path;
use std::sync::atomic::{AtomicI32, Ordering};

use agent::{Agent, RunStatus};
use batch::BatchArgs;
use clap::Parser;
use cli::{Cli, Command};
use config::CliOptions;

/// Exit code for a run interrupted by Ctrl+C. Interactive sessions exit 0;
/// a batch in flight is an interrupted job, not a success, so it reports
/// 130 (128 + SIGINT, the usual convention) to its orchestrator.
static INTERRUPTED_EXIT_CODE: AtomicI32 = AtomicI32::new(0);

/// Set by the batch runner while tasks are in flight.
pub fn set_interrupted_exit_code(code: i32) {
    INTERRUPTED_EXIT_CODE.store(code, Ordering::SeqCst);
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
    let options = cli.options();
    let code = tokio::select! {
        code = dispatch(cli, options) => code,
        _ = interrupted() => {
            println!("{}", ui::cyan("\n\nGoodbye! (Interrupted)"));
            INTERRUPTED_EXIT_CODE.load(Ordering::SeqCst)
        }
    };
    let _ = std::io::stdout().flush();
    std::process::exit(code);
}

/// Resolves on the first interrupt the user or an orchestrator can send:
/// Ctrl+C everywhere, SIGTERM on Unix (what a container stop, a cluster
/// eviction or `kill` sends) and Ctrl+Break on Windows.
async fn interrupted() {
    #[cfg(unix)]
    {
        let mut terminate =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
                .expect("installing the SIGTERM handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = terminate.recv() => {}
        }
    }
    #[cfg(windows)]
    {
        // Without a Ctrl+Break listener (it cannot always be installed)
        // Ctrl+C alone ends the wait.
        let mut ctrl_break = tokio::signal::windows::ctrl_break().ok();
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = async {
                match ctrl_break.as_mut() {
                    Some(signal) => {
                        signal.recv().await;
                    }
                    None => std::future::pending::<()>().await,
                }
            } => {}
        }
    }
}

async fn dispatch(cli: Cli, options: CliOptions) -> i32 {
    let query = cli.query();
    match cli.command {
        Some(Command::Batch {
            manifest,
            output,
            fail_fast,
            resume,
            concurrency,
        }) => {
            batch::run_command(
                BatchArgs {
                    manifest,
                    output,
                    fail_fast,
                    resume,
                    concurrency,
                },
                options,
            )
            .await
        }
        Some(Command::Skill { action }) => skill_cmd::run(action).await,
        // Diagnosis reads the configuration and sends one prompt; the
        // wizard writes the configuration. Neither needs an agent.
        Some(Command::Doctor) => doctor::run(&options).await,
        Some(Command::Setup { project }) => run_setup_command(project).await,
        // Rendering needs no model and reads no configuration.
        #[cfg(feature = "render")]
        Some(Command::Render { args }) => render_cmd::render(args),
        #[cfg(feature = "render")]
        Some(Command::RenderSeries { args }) => render_cmd::render_series(args),
        _ => run_chat(&query, options).await,
    }
}

/// `autoclaw setup`: the wizard on this terminal.
async fn run_setup_command(project: bool) -> i32 {
    let paths = setup::setup_paths();
    let mut prompter = setup::Terminal;
    match setup::run_setup(&mut prompter, &paths, project, &reqwest::Client::new()).await {
        Ok(_) => 0,
        Err(setup::SetupError::Write(message)) => {
            eprintln!("{}", ui::red(format!("Failed to write config: {message}")));
            1
        }
        Err(setup::SetupError::Cancelled) => {
            if std::io::stdin().is_terminal() {
                println!("{}", ui::cyan("\nGoodbye!"));
                0
            } else {
                // Nobody can answer the questions; say where the answers go.
                eprintln!(
                    "{}",
                    ui::red(format!(
                        "Setup needs an interactive terminal. Edit {} by hand instead.",
                        paths.target_file(project).display()
                    ))
                );
                1
            }
        }
    }
}

/// The default `chat` command: one task in headless mode, a conversation
/// loop otherwise.
async fn run_chat(query: &str, options: CliOptions) -> i32 {
    if options.interactive {
        println!("{}", ui::bold_cyan("Welcome to AutoClaw CLI 🦞"));
    }
    // Retention pruning runs once per process, before any agent starts.
    output::prune_run_artifacts(&config::autoclaw_dir());

    let mut runtime = config::resolve_runtime(&options);
    if runtime.api_key.is_empty() {
        println!("{}", ui::yellow("API Key not found."));
        if options.interactive && std::io::stdin().is_terminal() {
            let do_setup = tokio::task::spawn_blocking(|| {
                inquire::Confirm::new("Would you like to run the setup wizard now?")
                    .with_default(true)
                    .prompt()
                    .is_ok_and(|answer| answer)
            })
            .await
            .unwrap_or(false);
            if do_setup {
                run_setup_command(false).await;
                runtime = config::resolve_runtime(&options);
            }
        }
    }
    if runtime.api_key.is_empty() {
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
        if normalized == "/view" {
            match agent
                .last_output_file
                .as_deref()
                .filter(|file| Path::new(file).exists())
            {
                Some(file) => show_in_pager(file).await,
                None => println!("{}", ui::yellow("No tool output to view.")),
            }
            continue;
        }
        if input.trim().is_empty() {
            continue;
        }
        agent.chat(input).await;
    }
}

/// Opens the last saved tool output in a pager: `more` on Windows, the
/// user's `$PAGER` or `less -R` elsewhere.
async fn show_in_pager(file: &str) {
    #[cfg(windows)]
    let (program, arguments): (&str, Vec<&str>) = ("more", Vec::new());
    #[cfg(not(windows))]
    let (program, arguments): (String, Vec<&str>) = match std::env::var("PAGER") {
        Ok(pager) if !pager.is_empty() => (pager, Vec::new()),
        _ => ("less".to_string(), vec!["-R"]),
    };
    let mut command = tokio::process::Command::new(program);
    command
        .args(&arguments)
        .arg(file)
        .stdin(std::process::Stdio::inherit())
        .stdout(std::process::Stdio::inherit())
        .stderr(std::process::Stdio::inherit());
    match command.spawn() {
        Ok(mut child) => {
            let _ = child.wait().await;
        }
        Err(err) => {
            eprintln!("{}", ui::red(format!("Failed to open pager: {err}")));
            println!("{}", ui::dim(format!("You can manually view: {file}")));
        }
    }
}
