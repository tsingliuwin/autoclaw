//! Command-line definitions: the global options and every subcommand.
//!
//! `chat` is the default command: a query given without a subcommand is a
//! chat task. The global options are accepted before or after the
//! subcommand, as they were in the TypeScript version.

use std::path::PathBuf;

use clap::{Parser, Subcommand};

use crate::config::CliOptions;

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
    /// Run tasks from a JSONL manifest, each in a fresh agent ({"id":"...","task":"..."})
    Batch {
        manifest: PathBuf,
        /// Per-task results as JSONL (default: <manifest base>.results.jsonl)
        #[arg(short = 'o', long)]
        output: Option<PathBuf>,
        /// Stop on the first failed task
        #[arg(long)]
        fail_fast: bool,
        /// Skip tasks already completed in the results file
        #[arg(long)]
        resume: bool,
        /// Max tasks to run in parallel (default: 1)
        #[arg(short = 'c', long)]
        concurrency: Option<String>,
    },
    /// Manage skill packages (SKILL.md format, WorkBuddy-store compatible)
    Skill {
        #[command(subcommand)]
        action: SkillAction,
    },
}

#[derive(Subcommand, Debug)]
pub enum SkillAction {
    /// List discovered skills across builtin / user / project scopes
    List,
    /// Install a skill from an https .zip URL, a local .zip, or a directory (default: ~/.autoclaw/skills/; -p: .autoclaw/skills/)
    Install {
        target: String,
        /// Install into the project scope (.autoclaw/skills/) instead of the user scope — commit it to share skills with a team
        #[arg(short = 'p', long)]
        project: bool,
    },
    /// Remove a user-installed skill (~/.autoclaw/skills/)
    Remove { name: String },
    /// Package a skill directory into a store-upload zip (skills/<name>/ at zip root)
    Pack {
        dir: PathBuf,
        /// Output zip path (default: <name>-skill.zip in cwd)
        #[arg(short = 'o', long)]
        output: Option<PathBuf>,
    },
}

impl Cli {
    pub fn options(&self) -> CliOptions {
        CliOptions {
            model: self.model.clone(),
            provider: self.provider.clone(),
            interactive: !self.no_interactive,
            yes: self.yes,
            allow_dangerous: self.allow_dangerous,
            json: self.json,
        }
    }

    /// The chat task, whether it was given as `chat <query>` or bare.
    pub fn query(&self) -> String {
        match &self.command {
            Some(Command::Chat { query }) => query.join(" "),
            _ => self.query.join(" "),
        }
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

    #[test]
    fn batch_takes_a_manifest_and_its_own_options() {
        let cli = Cli::try_parse_from(["autoclaw", "batch", "tasks.jsonl", "-y"]).unwrap();
        let Some(Command::Batch {
            manifest,
            output,
            fail_fast,
            resume,
            concurrency,
        }) = cli.command
        else {
            panic!("expected the batch command");
        };
        assert_eq!(manifest, PathBuf::from("tasks.jsonl"));
        assert!(output.is_none() && !fail_fast && !resume && concurrency.is_none());
        assert!(cli.yes);

        let cli = Cli::try_parse_from([
            "autoclaw",
            "-y",
            "batch",
            "big.jsonl",
            "-o",
            "out.jsonl",
            "--fail-fast",
            "--resume",
            "-c",
            "4",
        ])
        .unwrap();
        let Some(Command::Batch {
            output,
            fail_fast,
            resume,
            concurrency,
            ..
        }) = cli.command
        else {
            panic!("expected the batch command");
        };
        assert_eq!(output, Some(PathBuf::from("out.jsonl")));
        assert!(fail_fast && resume);
        assert_eq!(concurrency.as_deref(), Some("4"));
    }

    #[test]
    fn batch_needs_a_manifest() {
        assert!(Cli::try_parse_from(["autoclaw", "batch"]).is_err());
        assert!(Cli::try_parse_from(["autoclaw", "batch", "a.jsonl", "b.jsonl"]).is_err());
    }
}
