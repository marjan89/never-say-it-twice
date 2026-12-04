use clap::{Parser, Subcommand};
use gate::commands::{self, Outcome};
use gate::hooks::{self, Event};
use gate::redact::Redactor;
use serde_json::json;
use std::io::{Read, Write};
use std::process::ExitCode;
use std::sync::Mutex;

#[derive(Parser)]
#[command(
    name = "gate",
    about = "Project rules for Claude Code, enforced from hooks"
)]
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
        /// The Claude Code session, as gate's own messages give it.
        #[arg(long)]
        session: Option<String>,
    },
    /// Record that the operator corrected a breach of a rule.
    Violation {
        id: String,
        #[arg(long)]
        session: Option<String>,
    },
    /// End a rule that no longer applies (asks the operator for gated rules).
    End {
        id: String,
        #[arg(long)]
        reason: Option<String>,
    },
    /// Operator: remove a rule's promotion and counter.
    Demote { id: String },
    /// Operator: mark a rule stale.
    Stale { id: String },
    /// Operator: delete ended and stale rules.
    Prune,
    /// Operator: let one call through a gated rule.
    Bypass {
        id: String,
        /// Only this session may use the bypass.
        #[arg(long)]
        session: Option<String>,
    },
    /// Check that gate is installed and working.
    Doctor,
}

/// The message of the last panic, so a crash is reported, never swallowed.
static PANIC: Mutex<Option<String>> = Mutex::new(None);

fn main() -> ExitCode {
    std::panic::set_hook(Box::new(|info| {
        if let Ok(mut slot) = PANIC.lock() {
            *slot = Some(info.to_string());
        }
    }));
    let cli = Cli::parse();
    match cli.command {
        Command::Hook { event } => hook(&event, cli.dry_run),
        command => command_main(command, cli.dry_run),
    }
}

/// Run `f`, turning a panic into an error.
fn guarded<T>(f: impl FnOnce() -> anyhow::Result<T>) -> anyhow::Result<T> {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
        Ok(result) => result,
        Err(_) => {
            let msg = PANIC
                .lock()
                .ok()
                .and_then(|mut p| p.take())
                .unwrap_or_else(|| "unknown panic".into());
            Err(anyhow::anyhow!("gate crashed: {msg}"))
        }
    }
}

/// Redacts text before it leaves gate. Without a redactor nothing that could
/// hold a secret is printed.
struct Cleaner(Option<Redactor>);

impl Cleaner {
    fn for_project(stdin: Option<&str>) -> Cleaner {
        let cwd = stdin
            .and_then(|s| serde_json::from_str::<serde_json::Value>(s).ok())
            .and_then(|v| v["cwd"].as_str().map(std::path::PathBuf::from));
        let root = gate::store::project_root(cwd.as_deref())
            .or_else(|_| std::env::current_dir().map_err(anyhow::Error::from));
        Cleaner(root.ok().and_then(|r| guarded(|| Redactor::new(&r)).ok()))
    }

    fn clean(&self, text: &str) -> String {
        match &self.0 {
            Some(r) => r.redact(text).text,
            None => {
                "[gate withheld this text: the secret redactor did not load; run `gate doctor`]"
                    .into()
            }
        }
    }
}

fn hook(name: &str, dry_run: bool) -> ExitCode {
    let Some(event) = Event::from_cli(name) else {
        eprintln!(
            "gate: unknown hook event {name:?}; expected session-start, user-prompt-submit, pre-tool-use, \
             post-tool-use, post-tool-use-failure or stop"
        );
        return ExitCode::from(2);
    };
    let mut stdin = String::new();
    let read = std::io::stdin().read_to_string(&mut stdin);
    // Everything, redaction and rendering included, runs under the panic
    // guard: a panic that escaped would exit 101 and let a PreToolUse call through.
    let answer = guarded(|| {
        read?;
        if dry_run {
            anyhow::bail!("--dry-run is for gate's commands, not for hooks");
        }
        let answer = hooks::run(event, &stdin)?;
        let cleaner = Cleaner::for_project(Some(&stdin));
        if cleaner.0.is_none()
            && (answer.decision.is_some()
                || !answer.context.is_empty()
                || !answer.reasons.is_empty())
        {
            anyhow::bail!("the secret redactor did not load, so gate cannot answer safely");
        }
        Ok(answer.to_json(event, &|t| cleaner.clean(t)))
    });
    match answer {
        Ok(json) => {
            if let Some(json) = json {
                println!("{json}");
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            let detail = format!("{e:#}");
            let msg = guarded(|| Ok(Cleaner::for_project(Some(&stdin)).clean(&detail)))
                .unwrap_or_else(|_| "[details withheld: the secret redactor failed]".into());
            hook_failed(event, &stdin, &msg)
        }
    }
}

/// Triage 1: a failure must never let a ruled call through, and must never
/// erase the operator's prompt or trap the agent in a Stop loop.
fn hook_failed(event: Event, stdin: &str, msg: &str) -> ExitCode {
    let loud = format!("gate failed: {msg}");
    match event {
        Event::PreToolUse
            if guarded(|| Ok(hooks::project_has_no_rules(stdin))).unwrap_or(false) =>
        {
            print_json(
                json!({ "systemMessage": format!("{loud}\n(This project has no gate rules, so the call was let through.)") }),
            );
            ExitCode::SUCCESS
        }
        Event::PreToolUse => {
            eprintln!(
                "{loud}\ngate blocked this call because it could not check it against the project's rules. \
                 Tell the operator; `gate doctor` shows what is wrong."
            );
            ExitCode::from(2)
        }
        Event::Stop => {
            let active = serde_json::from_str::<serde_json::Value>(stdin)
                .map(|v| v["stop_hook_active"] == true)
                .unwrap_or(true);
            if active {
                print_json(json!({ "systemMessage": loud }));
            } else {
                print_json(json!({
                    "systemMessage": loud,
                    "decision": "block",
                    "reason": format!("{loud}\nTell the operator that gate is not working (`gate doctor` shows why), then stop."),
                }));
            }
            ExitCode::SUCCESS
        }
        _ => {
            print_json(json!({
                "systemMessage": loud,
                "hookSpecificOutput": {
                    "hookEventName": event.name(),
                    "additionalContext": format!("{loud}\nThe project's rules may not be enforced or recalled. Tell the operator."),
                },
            }));
            ExitCode::SUCCESS
        }
    }
}

fn print_json(value: serde_json::Value) {
    println!("{value}");
}

fn command_main(command: Command, dry_run: bool) -> ExitCode {
    let mut stdin = String::new();
    let result = guarded(|| match command {
        Command::Persist { none, session } => {
            if !none {
                std::io::stdin().read_to_string(&mut stdin)?;
            }
            commands::persist(session.as_deref(), none, &stdin, dry_run)
        }
        Command::Violation { id, session } => commands::violation(&id, session.as_deref(), dry_run),
        Command::End { id, reason } => commands::end(&id, reason.as_deref(), dry_run),
        Command::Demote { id } => commands::demote(&id, dry_run),
        Command::Stale { id } => commands::stale(&id, dry_run),
        Command::Prune => commands::prune(dry_run),
        Command::Bypass { id, session } => commands::bypass(&id, session.as_deref(), dry_run),
        Command::Doctor => commands::doctor(),
        Command::Hook { .. } => unreachable!("hooks are dispatched in main"),
    });
    let cleaner = Cleaner::for_project(None);
    match result {
        Ok(Outcome {
            stdout,
            stderr,
            code,
        }) => {
            print!("{}", cleaner.clean(&stdout));
            eprint!("{}", cleaner.clean(&stderr));
            let _ = std::io::stdout().flush();
            ExitCode::from(code)
        }
        Err(e) => {
            eprintln!("gate: {}", cleaner.clean(&format!("{e:#}")));
            ExitCode::FAILURE
        }
    }
}
