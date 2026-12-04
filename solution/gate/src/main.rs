use clap::{Parser, Subcommand};
use std::process::ExitCode;

#[derive(Parser)]
#[command(name = "gate", about = "Project rules for Claude Code, enforced from hooks")]
struct Cli {
    /// Decide and print, but write nothing to the store.
    #[arg(long, global = true)]
    dry_run: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run as a Claude Code hook: reads the hook JSON on stdin.
    Hook { event: String },
    /// Save a rule: TOML on stdin. `--none`: this turn holds no rule.
    Persist {
        #[arg(long)]
        none: bool,
    },
    /// Record that the operator corrected a breach of a rule.
    Violation { id: String },
    /// Operator: remove a rule's promotion and counter.
    Demote { id: String },
    /// Operator: mark a rule stale.
    Stale { id: String },
    /// Operator: delete ended and stale rules.
    Prune,
    /// Operator: let one call through a hard rule.
    Bypass { id: String },
    /// Check that gate is installed and working.
    Doctor,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let _ = (cli.dry_run, cli.command);
    eprintln!("gate: not implemented yet");
    ExitCode::from(1)
}
