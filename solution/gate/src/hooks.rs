//! Claude Code hooks: what gate answers on each event.
//! Output shapes follow https://code.claude.com/docs/en/hooks and the
//! payloads captured in tests/fixtures/hooks.

use crate::claude_md;
use crate::guard::{self, AGENT_COMMANDS, OPERATOR_COMMANDS};
use crate::matcher;
use crate::schema::{
    End, Level, PathEvent, PromotedLevel, Promotion, Rule, Status, Violation, WRITING_TOOLS,
};
use crate::shell::{self, Env, Invocation};
use crate::state::{self, Failure, Session, State};
use crate::store::{self, Config, FailMode, Rules, Store};
use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    SessionStart,
    UserPromptSubmit,
    PreToolUse,
    PostToolUse,
    PostToolUseFailure,
    Stop,
}

impl Event {
    pub fn from_cli(name: &str) -> Option<Event> {
        Some(match name {
            "session-start" => Event::SessionStart,
            "user-prompt-submit" => Event::UserPromptSubmit,
            "pre-tool-use" => Event::PreToolUse,
            "post-tool-use" => Event::PostToolUse,
            "post-tool-use-failure" => Event::PostToolUseFailure,
            "stop" => Event::Stop,
            _ => return None,
        })
    }

    /// The `hook_event_name` / `hookEventName` Claude Code uses.
    pub fn name(self) -> &'static str {
        match self {
            Event::SessionStart => "SessionStart",
            Event::UserPromptSubmit => "UserPromptSubmit",
            Event::PreToolUse => "PreToolUse",
            Event::PostToolUse => "PostToolUse",
            Event::PostToolUseFailure => "PostToolUseFailure",
            Event::Stop => "Stop",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Decision {
    Allow,
    Ask,
    Deny,
}

impl Decision {
    fn as_str(self) -> &'static str {
        match self {
            Decision::Allow => "allow",
            Decision::Ask => "ask",
            Decision::Deny => "deny",
        }
    }
}

/// gate's answer to one hook event.
#[derive(Debug, Default)]
pub struct Answer {
    /// PreToolUse only. None: gate stays out of the permission decision.
    pub decision: Option<Decision>,
    /// Why, for the agent (PreToolUse reason, Stop reason).
    pub reasons: Vec<String>,
    /// additionalContext for the model.
    pub context: Vec<String>,
    /// systemMessage, shown to the operator.
    pub notices: Vec<String>,
    /// Stop: keep the agent working with this reason.
    pub block_stop: bool,
}

impl Answer {
    fn decide(&mut self, decision: Decision, reason: String) {
        self.decision = Some(self.decision.map_or(decision, |d| d.max(decision)));
        self.reasons.push(reason);
    }

    /// The JSON Claude Code reads, or None when gate has nothing to say.
    /// `clean` redacts every string that leaves gate.
    pub fn to_json(&self, event: Event, clean: &dyn Fn(&str) -> String) -> Option<Value> {
        let join = |parts: &[String]| clean(&parts.join("\n\n"));
        let mut out = serde_json::Map::new();
        if !self.notices.is_empty() {
            out.insert("systemMessage".into(), json!(join(&self.notices)));
        }
        match event {
            Event::Stop => {
                if self.block_stop {
                    out.insert("decision".into(), json!("block"));
                    out.insert("reason".into(), json!(join(&self.reasons)));
                }
            }
            _ => {
                let mut specific = serde_json::Map::new();
                if event == Event::PreToolUse
                    && let Some(d) = self.decision
                {
                    specific.insert("permissionDecision".into(), json!(d.as_str()));
                    specific.insert(
                        "permissionDecisionReason".into(),
                        json!(join(&self.reasons)),
                    );
                }
                if !self.context.is_empty() {
                    specific.insert("additionalContext".into(), json!(join(&self.context)));
                }
                if !specific.is_empty() {
                    specific.insert("hookEventName".into(), json!(event.name()));
                    out.insert("hookSpecificOutput".into(), Value::Object(specific));
                }
            }
        }
        if out.is_empty() {
            None
        } else {
            Some(Value::Object(out))
        }
    }
}

/// The parts of a hook payload gate reads.
#[derive(Debug, Clone)]
pub struct Payload {
    pub session: String,
    pub transcript_path: String,
    pub cwd: Option<PathBuf>,
    pub prompt_id: String,
    pub raw: Value,
}

impl Payload {
    pub fn parse(event: Event, stdin: &str) -> Result<Payload> {
        let raw: Value =
            serde_json::from_str(stdin).context("the hook payload on stdin is not JSON")?;
        let named = raw["hook_event_name"].as_str().unwrap_or("");
        if named != event.name() {
            bail!("gate hook {} got a {named:?} payload", event.name());
        }
        let session = raw["session_id"]
            .as_str()
            .ok_or_else(|| anyhow!("the hook payload has no session_id"))?;
        state::check_session_id(session)?;
        let text = |k: &str| raw[k].as_str().unwrap_or("").to_string();
        let cwd = raw["cwd"]
            .as_str()
            .filter(|c| !c.is_empty())
            .map(PathBuf::from);
        Ok(Payload {
            session: session.to_string(),
            transcript_path: text("transcript_path"),
            prompt_id: text("prompt_id"),
            cwd,
            raw,
        })
    }
}

/// The plugin's launcher, as the agent should call it: GATE_LAUNCHER, set by
/// the launcher script, else this binary.
pub fn launcher() -> PathBuf {
    std::env::var_os("GATE_LAUNCHER")
        .filter(|l| !l.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::current_exe().ok())
        .unwrap_or_else(|| PathBuf::from("gate"))
}

struct Ctx {
    store: Store,
    payload: Payload,
    launcher: String,
    /// The payload cwd with symlinks resolved, falling back to the root.
    cwd: PathBuf,
}

impl Ctx {
    fn state(&self) -> State<'_> {
        State::new(&self.store)
    }

    fn session(&self) -> &str {
        &self.payload.session
    }

    /// Lock, re-apply modes, restore from the shadow copy. Returns notices.
    fn prepare(&mut self) -> Result<Vec<String>> {
        self.store.lock()?;
        self.store.apply_modes()?;
        self.store.sync_shadow()
    }
}

/// Run one hook. Errors are mapped to exit codes by the caller (main).
pub fn run(event: Event, stdin: &str) -> Result<Answer> {
    let payload = Payload::parse(event, stdin)?;
    let root = store::project_root(payload.cwd.as_deref())?;
    let store = Store::open(&root);
    let cwd = payload
        .cwd
        .as_deref()
        .map(guard::real_path)
        .unwrap_or_else(|| store.root.clone());
    let mut ctx = Ctx {
        store,
        payload,
        launcher: launcher().to_string_lossy().into_owned(),
        cwd,
    };
    match event {
        Event::SessionStart => session_start(&mut ctx),
        Event::UserPromptSubmit => user_prompt_submit(&mut ctx),
        Event::PreToolUse => pre_tool_use(&mut ctx).map(tell_operator),
        Event::PostToolUse => post_tool_use(&mut ctx),
        Event::PostToolUseFailure => post_tool_use_failure(&mut ctx),
        Event::Stop => stop(&mut ctx),
    }
}

/// Every deny and ask is shown to the operator too (systemMessage), not
/// only to the agent.
fn tell_operator(mut ans: Answer) -> Answer {
    let verb = match ans.decision {
        Some(Decision::Deny) => "denied",
        Some(Decision::Ask) => "asks you about",
        _ => return ans,
    };
    ans.notices.push(format!(
        "gate {verb} this call:\n{}",
        ans.reasons.join("\n")
    ));
    ans
}

/// For the PreToolUse failure mapping: true only when gate can see that the
/// project has no rule files at all, so a failure cannot let a ruled call through.
pub fn project_has_no_rules(stdin: &str) -> bool {
    let Ok(payload) = Payload::parse(Event::PreToolUse, stdin) else {
        return false;
    };
    let Ok(root) = store::project_root(payload.cwd.as_deref()) else {
        return false;
    };
    let store = Store::open(&root);
    if store.shadow_has_rules() {
        return false;
    }
    let dir = store.rules_dir();
    match std::fs::read_dir(&dir) {
        Ok(entries) => entries
            .filter_map(|e| e.ok())
            .all(|e| e.file_name().to_string_lossy().starts_with('.')),
        Err(e) => e.kind() == std::io::ErrorKind::NotFound && !dir.exists(),
    }
}

fn load(store: &Store) -> Result<(Config, Rules)> {
    Ok((store.config()?, store.load_rules()?))
}

fn active(rules: &Rules) -> impl Iterator<Item = &Rule> {
    rules.rules.iter().filter(|r| r.status == Status::Active)
}

fn broken_notice(rules: &Rules) -> Option<String> {
    (!rules.broken.is_empty()).then(|| {
        format!(
            "gate: these rule files cannot be loaded, so their rules are NOT enforced. Fix them or run `gate doctor`:\n{}",
            rules.broken_report()
        )
    })
}

fn rule_ref(rule: &Rule) -> String {
    format!("[{}] {}", rule.id, rule.rule)
}

fn recall_text(rule: &Rule) -> String {
    format!("gate recall: {} (why: {})", rule_ref(rule), rule.why)
}

// ---------------------------------------------------------------- SessionStart

/// Real runs: "never run make deploy" was saved without a violation block,
/// so gate had nothing to enforce.
const FORBID: &str = "A rule that forbids a command or text needs a [[violation]] block, or gate cannot enforce it.";

/// Job 5 (operator decision): gate never edits hand-written CLAUDE.md lines
/// (D2); this tells the model what to do with one a new rule repeats or
/// contradicts. A real run otherwise left the line and gate's block saying
/// the same thing twice.
const HAND_WRITTEN: &str = "A hand-written CLAUDE.md line that a new rule repeats or contradicts: remove it when the rule \
                            shows in gate's block (general, or '(enforced)'), otherwise change it, so CLAUDE.md says it once.";

fn usage_line(launcher: &str, session: &str) -> String {
    format!(
        "gate keeps this project's rules in .claude/gate/ and enforces them from hooks. \
Your commands (always pass this session's id):\n\
- save a rule the operator set: `{launcher} persist --session {session} <<'EOF'` then TOML lines \
(rule = \"...\", why = \"...\", optional [scope], [[violation]], [[end]]) and `EOF`\n\
\x20 [scope] paths = [\"src/ui/**\"] (recalled only when working there)\n\
\x20 [[violation]] tool = \"Bash\", command = [\"make\", \"deploy\"], optional args_any = [\"--force\"], hint = \"...\"; \
for file content: tool = \"Edit\", content = 'regex', hint = \"...\"\n\
\x20 [[end]] one of: git_merged = \"branch\" | path = \"glob\", event = \"deleted\" | prose = \"...\"\n\
\x20 {FORBID}\n\
\x20 {HAND_WRITTEN}\n\
- nothing to save this turn: `{launcher} persist --none --session {session}`\n\
- the operator corrected a breach of a rule: `{launcher} violation <id> --session {session}`\n\
- a rule no longer applies: `{launcher} end <id> --reason \"...\"`"
    )
}

fn session_start(ctx: &mut Ctx) -> Result<Answer> {
    let mut ans = Answer::default();
    ctx.store.check_identity = true;
    ctx.store.init()?;
    ans.notices.extend(ctx.prepare()?);
    if ctx.store.identity_unknown() {
        let n = "gate: could not tell which repo this is (`git rev-list --max-parents=0 --all --reflog` failed or timed out); \
                 the shadow copy of the rules is trusted as this project's. `gate doctor` shows why."
            .to_string();
        ans.context.push(n.clone());
        ans.notices.push(n);
    }
    if let Err(reason) = turn_on_pipefail() {
        let n = format!(
            "gate: could not turn on pipefail ({reason}); a failing command piped into another can look like success."
        );
        ans.context.push(n.clone());
        ans.notices.push(n);
    }
    if let Some(other) = ctx.store.foreign_shadow() {
        let n = format!(
            "gate: found rules from another project at this path (repo {other}); not restored. \
             `gate prune` clears them."
        );
        ans.context.push(n.clone());
        ans.notices.push(n);
    }
    for warning in ctx.store.redactor()?.warnings() {
        let n =
            format!("gate: the secret-file search was incomplete: {warning}. Run `gate doctor`.");
        ans.context.push(n.clone());
        ans.notices.push(n);
    }
    let (config, rules) = load(&ctx.store)?;
    if let Some(n) = broken_notice(&rules) {
        ans.context.push(n.clone());
        ans.notices.push(n);
    }
    let session = ctx.session().to_string();
    let state = ctx.state();
    let source = ctx.payload.raw["source"].as_str().unwrap_or("");
    if matches!(source, "compact" | "clear") {
        state.clear_recalled(&session)?;
    }
    state.take_failures(&session)?;
    let mut s = state.session(&session)?.unwrap_or_default();
    s.transcript_path = ctx.payload.transcript_path.clone();
    state.write_session(&session, &s)?;

    let changes = check_ends(ctx, &rules)?;
    ans.context.extend(changes.iter().cloned());
    ans.notices.extend(changes);
    let rules = ctx.store.load_rules()?;
    claude_md::sync(&ctx.store, &config, &rules.rules)?;

    ans.context.push(usage_line(&ctx.launcher, &session));
    ans.context.extend(claude_md_notes(ctx, &config)?);
    ans.context.extend(proposal_notes(ctx, &rules)?);
    let mut prose = vec![];
    let repo = crate::git::find(&ctx.store.root);
    for r in active(&rules) {
        for e in &r.end {
            match e {
                End::Prose { prose: text } => prose.push(format!(
                    "- {}: ends \"{text}\". Has this happened? If so, run `{} end {} --reason \"...\"`",
                    rule_ref(r),
                    ctx.launcher,
                    r.id
                )),
                // A merged branch is usually deleted; gate cannot tell
                // whether it was merged before it went, so it asks.
                End::GitMerged { git_merged } => {
                    let gone = repo.as_ref().is_some_and(|repo| {
                        crate::git::resolve_ref(repo, &format!("refs/heads/{git_merged}")).is_none()
                    });
                    if gone {
                        let line = format!(
                            "- {}: branch `{git_merged}` does not exist here (deleted, or never checked out); if it was merged, run `{} end {} --reason \"merged\"`",
                            rule_ref(r),
                            ctx.launcher,
                            r.id
                        );
                        ans.notices.push(format!("gate: {}", line.trim_start_matches("- ")));
                        prose.push(line);
                    }
                }
                _ => {}
            }
        }
    }
    if !prose.is_empty() {
        ans.context.push(format!(
            "gate: rules that end on a condition only you can judge:\n{}",
            prose.join("\n")
        ));
    }
    if !ctx.store.has_shadow() {
        let n = "gate: CLAUDE_PLUGIN_DATA is not set, so gate keeps no shadow copy of its rules; \
                 a git checkout could drop a rule or a promotion unnoticed. Run `gate doctor`."
            .to_string();
        ans.context.push(n.clone());
        ans.notices.push(n);
    }
    Ok(ans)
}

/// The line SessionStart adds to CLAUDE_ENV_FILE (operator decision,
/// revises D6): Claude Code sources that file before each Bash command, so
/// `cmd | tail` fails when cmd fails and PostToolUseFailure sees it.
pub const PIPEFAIL_LINE: &str =
    "set -o pipefail 2>/dev/null || true # gate: failing pipeline stages fail the call";

/// Add PIPEFAIL_LINE to CLAUDE_ENV_FILE once. Err: why it could not.
fn turn_on_pipefail() -> std::result::Result<(), String> {
    let Some(path) = std::env::var_os("CLAUDE_ENV_FILE").filter(|p| !p.is_empty()) else {
        return Err("CLAUDE_ENV_FILE is not set".into());
    };
    let path = PathBuf::from(path);
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(format!("reading {}: {e}", path.display())),
    };
    if text.lines().any(|l| l == PIPEFAIL_LINE) {
        return Ok(());
    }
    let mut line = String::new();
    if !text.is_empty() && !text.ends_with('\n') {
        line.push('\n');
    }
    line.push_str(PIPEFAIL_LINE);
    line.push('\n');
    use std::io::Write as _;
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .and_then(|mut f| f.write_all(line.as_bytes()))
        .map_err(|e| format!("writing {}: {e}", path.display()))
}

/// D2: offer once to turn hand-written CLAUDE.md lines into rules; report
/// backticked paths that no longer exist.
fn claude_md_notes(ctx: &Ctx, config: &Config) -> Result<Vec<String>> {
    let path = claude_md::path(&ctx.store.root, config);
    let Ok(text) = std::fs::read_to_string(&path) else {
        return Ok(vec![]);
    };
    let mut notes = vec![];
    let state = ctx.state();
    let mut flags = state.flags()?;
    let lines = claude_md::unmanaged_lines(&text);
    if !lines.is_empty() && !flags.claude_md_import_offered {
        notes.push(format!(
            "gate: {} has {} hand-written lines that gate does not manage. When it fits the conversation, \
             propose to the operator which of them are lasting rules; for each one they accept, save it with \
             `{} persist --session {}` with [provenance] source = \"operator\". gate never edits lines outside its block.",
            ctx.store.rel(&path),
            lines.len(),
            ctx.launcher,
            ctx.session()
        ));
        flags.claude_md_import_offered = true;
        state.write_flags(&flags)?;
    }
    let missing = claude_md::missing_paths(&ctx.store.root, &text);
    if !missing.is_empty() {
        notes.push(format!(
            "gate: {} names paths that do not exist; the lines around them may be stale: {}",
            ctx.store.rel(&path),
            missing
                .iter()
                .map(|m| format!("`{m}`"))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    Ok(notes)
}

fn proposal_notes(ctx: &Ctx, rules: &Rules) -> Result<Vec<String>> {
    let proposals = ctx.state().proposals()?;
    let lines: Vec<String> = proposals
        .iter()
        .filter_map(|p| {
            let rule = rules.get(&p.rule)?;
            Some(format!(
                "- {} looks {}: {}. Confirm with `{}`",
                rule_ref(rule),
                p.change,
                p.reason,
                confirm_command(&ctx.launcher, p)
            ))
        })
        .collect();
    Ok(if lines.is_empty() {
        vec![]
    } else {
        vec![format!(
            "gate: status changes waiting for the operator (the rules stay enforced until then; running the \
             command asks the operator):\n{}",
            lines.join("\n")
        )]
    })
}

fn confirm_command(launcher: &str, p: &state::Proposal) -> String {
    match p.change.as_str() {
        "stale" => format!("{launcher} stale {}", p.rule),
        _ => format!(
            "{launcher} end {} --reason \"{}\"",
            p.rule,
            p.reason.replace('"', "'")
        ),
    }
}

// ---------------------------------------------------------------- end conditions

/// Change a rule's status, or for a gated rule record a proposal (D3).
/// Returns the notice, if any.
pub fn change_status(
    store: &Store,
    launcher: &str,
    rule: &Rule,
    status: Status,
    reason: &str,
) -> Result<Option<String>> {
    let word = match status {
        Status::Ended => "ended",
        Status::Stale => "stale",
        Status::Active => "active",
    };
    if matches!(rule.level(), Level::Soft | Level::Hard) {
        let p = state::Proposal {
            rule: rule.id.clone(),
            change: word.into(),
            reason: reason.into(),
            at: state::now(),
        };
        let new = State::new(store).propose(&rule.id, word, reason)?;
        return Ok(new.then(|| {
            format!(
                "gate: rule {} looks {word}: {reason}. It is gated, so it stays enforced until the operator \
                 confirms: `{}`",
                rule_ref(rule),
                confirm_command(launcher, &p)
            )
        }));
    }
    let mut changed = rule.clone();
    changed.status = status;
    changed.status_reason = reason.to_string();
    changed.status_at = Some(state::now());
    store.save_rule(&changed)?;
    Ok(Some(format!(
        "gate: rule {} is now {word}: {reason}.",
        rule_ref(rule)
    )))
}

/// Anchors, path and git_merged ends (SessionStart, Stop).
fn check_ends(ctx: &Ctx, rules: &Rules) -> Result<Vec<String>> {
    let root = &ctx.store.root;
    let mut notices = vec![];
    for rule in active(rules) {
        // End conditions first: a met end wins over staleness. persist fills
        // anchors from the scope paths, so "leave src/legacy alone until it
        // is removed" anchors on the folder its own end condition watches.
        let mut change: Option<(Status, String)> = None;
        for end in &rule.end {
            let hit = match end {
                End::Path { path, event } => {
                    let exists = store::path_exists(root, path)?;
                    match event {
                        PathEvent::Deleted if !exists => {
                            Some(format!("`{path}` no longer exists"))
                        }
                        PathEvent::Created if exists => Some(format!("`{path}` now exists")),
                        _ => None,
                    }
                }
                End::GitMerged { git_merged } => match git_merged_into_head(root, git_merged) {
                    Ok(merged) => merged.then(|| format!("branch `{git_merged}` is merged")),
                    Err(e) => {
                        // The documented fallback: the rule is not ended, loudly.
                        notices.push(format!(
                            "gate: could not check whether `{git_merged}` is merged ({e:#}); rule {} stays active.",
                            rule_ref(rule)
                        ));
                        None
                    }
                },
                End::Tool { .. } | End::Prose { .. } => None,
            };
            if let Some(reason) = hit {
                change = Some((Status::Ended, reason));
                break;
            }
        }
        if change.is_none() {
            for anchor in &rule.scope.anchors {
                if !store::path_exists(root, anchor)? {
                    change = Some((
                        Status::Stale,
                        format!("anchor `{anchor}` matches no file any more"),
                    ));
                    break;
                }
            }
        }
        if let Some((status, reason)) = change
            && let Some(n) = change_status(&ctx.store, &ctx.launcher, rule, status, &reason)?
        {
            notices.push(n);
        }
    }
    Ok(notices)
}

/// How long gate's own git calls may take.
pub const GIT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// The branch exists, HEAD is not on it, and its tip is an ancestor of HEAD.
/// (`persist` refuses a git_merged end that already holds, so a branch just
/// created from HEAD does not end a rule at once.) The branch and HEAD are
/// read from git's files; only the ancestry check runs git, hardened
/// (gitexec). An error (no git, timeout, an unexpected exit) is the
/// caller's to report.
pub fn git_merged_into_head(root: &Path, branch: &str) -> Result<bool> {
    let Some(repo) = crate::git::find(root) else {
        return Ok(false);
    };
    let Some(tip) = crate::git::resolve_ref(&repo, &format!("refs/heads/{branch}")) else {
        return Ok(false);
    };
    if crate::git::branch(&repo).as_deref() == Some(branch) {
        return Ok(false);
    }
    let args = ["merge-base", "--is-ancestor", tip.as_str(), "HEAD"];
    let out = crate::gitexec::run(&repo.toplevel, &args, GIT_TIMEOUT)?;
    match out.status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => crate::gitexec::check(out, &args).map(|_| false),
    }
}

// ---------------------------------------------------------------- UserPromptSubmit

fn user_prompt_submit(ctx: &mut Ctx) -> Result<Answer> {
    let mut ans = Answer::default();
    ctx.store.init()?;
    ans.notices.extend(ctx.prepare()?);
    // A broken config is reported here too, not first at the next tool call.
    let (_config, rules) = load(&ctx.store)?;
    if let Some(n) = broken_notice(&rules) {
        ans.context.push(n.clone());
        ans.notices.push(n);
    }
    let prompt = ctx.payload.raw["prompt"].as_str().unwrap_or("").to_string();
    let session = ctx.session().to_string();
    let state = ctx.state();
    let mut s = state.session(&session)?.unwrap_or_default();
    if !ctx.payload.transcript_path.is_empty() {
        s.transcript_path = ctx.payload.transcript_path.clone();
    }
    s.prompt_id = ctx.payload.prompt_id.clone();
    s.operator_wrote = true;
    s.cue = has_rule_cue(&prompt);
    s.persisted = false;
    state.write_session(&session, &s)?;

    let recalled = state.recalled(&session)?;
    let hits: Vec<&Rule> = active(&rules)
        .filter(|r| {
            !r.scope.triggers.is_empty()
                && !recalled.contains(&r.id)
                && matcher::triggered(r, &prompt)
        })
        .collect();
    state.mark_recalled(
        &session,
        &hits.iter().map(|r| r.id.clone()).collect::<Vec<_>>(),
    )?;
    ans.context.extend(hits.into_iter().map(recall_text));
    Ok(ans)
}

/// D1: does the prompt hold a rule cue? Whole words, case-insensitive, with
/// simple stemming (s, es, ed, ing, and a doubled final consonant).
pub fn has_rule_cue(prompt: &str) -> bool {
    const CUES: [&str; 12] = [
        "always", "never", "until", "because", "instead", "stop", "again", "remember", "rule",
        "don't", "broke", "keep",
    ];
    let text = prompt.to_lowercase().replace(['\u{2019}', '\u{2018}'], "'");
    let words: Vec<String> = text
        .split(|c: char| !(c.is_alphanumeric() || c == '\''))
        .map(|w| w.trim_matches('\'').to_string())
        .filter(|w| !w.is_empty())
        .collect();
    let stems: Vec<String> = words.iter().map(|w| stem(w)).collect();
    let cue_stems: Vec<String> = CUES.iter().map(|c| stem(c)).collect();
    if stems.iter().any(|s| cue_stems.contains(s)) || words.iter().any(|w| w == "dont") {
        return true;
    }
    let pair = |a: &str, b: &str| words.windows(2).any(|w| w[0] == a && w[1] == b);
    let from_now_on = words
        .windows(3)
        .any(|w| w[0] == "from" && w[1] == "now" && w[2] == "on");
    let use_not = words
        .iter()
        .position(|w| w == "use")
        .is_some_and(|i| words[i..].iter().any(|w| w == "not"));
    pair("do", "not") || from_now_on || use_not
}

/// Crude English stemming, enough to match cue words: strips ing/ed/es/s,
/// a doubled final consonant (stopping -> stop) and a final e (ruled, rules
/// and rule all become "rul").
fn stem(word: &str) -> String {
    let mut w = word.to_string();
    let sibilant_es = ["ses", "xes", "zes", "ches", "shes"]
        .iter()
        .any(|s| w.ends_with(s));
    for suffix in ["ing", "ed", "es", "s"] {
        if suffix == "es" && !sibilant_es {
            continue;
        }
        if w.len() >= suffix.len() + 3 && w.ends_with(suffix) {
            w.truncate(w.len() - suffix.len());
            break;
        }
    }
    let b = w.as_bytes();
    if b.len() >= 4 && b[b.len() - 1] == b[b.len() - 2] && !b"aeiouls".contains(&b[b.len() - 1]) {
        w.pop();
    }
    if w.len() >= 4 && w.ends_with('e') {
        w.pop();
    }
    w
}

// ---------------------------------------------------------------- PreToolUse

/// A rule the call breaks, with the hints of the blocks that matched.
struct Hit<'a> {
    rule: &'a Rule,
    hints: Vec<String>,
}

fn add_hit<'a>(hits: &mut Vec<Hit<'a>>, rule: &'a Rule, hint: &str) {
    match hits.iter_mut().find(|h| h.rule.id == rule.id) {
        Some(h) if !h.hints.iter().any(|x| x == hint) => h.hints.push(hint.to_string()),
        Some(_) => {}
        None => hits.push(Hit {
            rule,
            hints: vec![hint.to_string()],
        }),
    }
}

/// A Bash command prefix (binary + subcommand) matches the invocation, with
/// the matcher's handling of global options and aliases.
fn prefix_matches(prefix: &[String], inv: &Invocation) -> bool {
    matcher::command_matches(prefix, inv)
}

fn gated(rule: &Rule) -> bool {
    matches!(rule.level(), Level::Soft | Level::Hard)
}

/// Rules shown once per session when a call's scope matches: recall rules,
/// and gated rules with a path or tool scope. Real claude -p runs showed a
/// gated src/ui rule was otherwise seen only when broken. (A project-wide
/// gated rule is in the CLAUDE.md block instead.)
fn recalled_by_scope(rule: &Rule) -> bool {
    rule.level() == Level::Recall
        || (gated(rule) && !(rule.scope.paths.is_empty() && rule.scope.tools.is_empty()))
}

fn pre_tool_use(ctx: &mut Ctx) -> Result<Answer> {
    let mut ans = Answer::default();
    let (config, rules) = if ctx.store.in_use() {
        if !ctx.store.exists() {
            ctx.store.init()?; // removed outside gate: the shadow restores it
        }
        ans.notices.extend(ctx.prepare()?);
        let (config, rules) = load(&ctx.store)?;
        if !rules.broken.is_empty() {
            bail!(
                "rule files cannot be loaded, so gate cannot check this call:\n{}\nFix them or ask the operator \
                 to run `gate doctor`.",
                rules.broken_report()
            );
        }
        (config, rules)
    } else {
        (Config::default(), Rules::default())
    };
    let tool = ctx.payload.raw["tool_name"]
        .as_str()
        .unwrap_or("")
        .to_string();
    let input = ctx.payload.raw["tool_input"].clone();
    let mut hits: Vec<Hit> = vec![];
    // Rules whose domain this call touched without breaking them: their
    // pending soft deny is cleared (the agent corrected itself).
    let mut compliant: Vec<&Rule> = vec![];
    let mut recall: Vec<&Rule> = vec![];
    let fingerprint: String;

    if tool == "Bash" {
        let command = input["command"]
            .as_str()
            .ok_or_else(|| anyhow!("Bash call without a command"))?
            .to_string();
        if command.contains("disableAllHooks") {
            ans.decide(Decision::Deny, "gate: this command mentions disableAllHooks; turning off hooks turns off the project's rules. Ask the operator.".into());
        }
        if command.contains("enabledPlugins") {
            ans.decide(
                Decision::Ask,
                "gate: this command mentions enabledPlugins, which can turn gate off; the operator decides.".into(),
            );
        }
        let env: Env = std::env::vars().collect();
        let parsed = shell::parse_with(&command, &env, &ctx.cwd, &crate::substitute::FromGitFiles);
        let (invs, redirects) = match parsed {
            Ok(p) => p,
            Err(e) => return unparsable(ctx, &config, &rules, &command, &e, ans),
        };
        // Always: `git -c alias.p=push p` needs no repo alias to expand.
        // Aliases are read from the config files, never by running git.
        let aliases = if invs.iter().any(|i| i.binary == "git") {
            crate::git::aliases(crate::git::find(&ctx.cwd).as_ref())
        } else {
            HashMap::new()
        };
        let invs = shell::expand_git_aliases(invs, &aliases);

        // gate's own commands.
        let calls = guard::gate_calls(&invs);
        for call in &calls {
            let gated_target = || {
                call.args
                    .iter()
                    .find(|a| !a.starts_with('-'))
                    .is_none_or(|id| rules.find(id).map_or(true, gated))
            };
            if OPERATOR_COMMANDS.contains(&call.subcommand.as_str())
                || (call.subcommand == "end" && gated_target())
            {
                ans.decide(
                    Decision::Ask,
                    format!(
                        "gate: `gate {}` is an operator command; the operator confirms it.",
                        call.subcommand
                    ),
                );
            }
        }
        // `allow` skips the operator's prompt, so only for exactly one agent
        // command through the launcher and nothing bash could expand into another.
        if ans.decision.is_none()
            && invs.len() == 1
            && redirects.is_empty()
            && calls.len() == 1
            && AGENT_COMMANDS.contains(&calls[0].subcommand.as_str())
            && guard::is_plain_launcher_call(&command, &ctx.launcher)
        {
            ans.decide(Decision::Allow, "gate: gate's own agent command".into());
            return Ok(ans);
        }

        if ctx.store.exists() {
            for why in guard::store_violations(&invs, &redirects, &ctx.cwd, &ctx.store.dir) {
                ans.decide(
                    Decision::Deny,
                    format!("gate: {why}. The store changes only through gate's commands; the operator can edit it by hand."),
                );
            }
            // Text that names the store where gate cannot see what it does
            // (an interpreter's code, an unquoted heredoc).
            if guard::names_store(&command) && !guard::all_read_only(&invs) {
                ans.decide(
                    Decision::Deny,
                    "gate: this command names .claude/gate in a way gate cannot check (code for an interpreter, \
                     an unquoted heredoc, a substitution). The store changes only through gate's commands."
                        .into(),
                );
            }
        }

        for rule in active(&rules).filter(|r| gated(r)) {
            let mut broke = false;
            let mut touched = false;
            for v in rule.violation.iter().filter(|v| v.tool == "Bash") {
                for inv in &invs {
                    if matcher::bash_violates(v, inv) {
                        add_hit(&mut hits, rule, &v.hint);
                        broke = true;
                    } else if matcher::bash_uncertain(v, inv) {
                        let msg = format!(
                            "rule {} (hint: {}): gate could not tell what an argument of `{}` will be (a substitution \
                             or unset variable); write it literally.",
                            rule_ref(rule),
                            v.hint,
                            inv.binary
                        );
                        uncertain(&config, &mut ans, msg);
                        broke = true;
                    } else if prefix_matches(&v.command, inv) {
                        touched = true;
                    }
                }
            }
            if touched && !broke {
                compliant.push(rule);
            }
        }

        // Bash writes into files a content rule checks (triage 11).
        for target in guard::write_targets(&invs, &redirects, &ctx.cwd) {
            let abs = guard::real_path(&target);
            let Ok(rel) = abs.strip_prefix(&ctx.store.root) else {
                continue;
            };
            for rule in active(&rules).filter(|r| {
                gated(r)
                    && r.violation
                        .iter()
                        .any(|v| WRITING_TOOLS.contains(&v.tool.as_str()))
            }) {
                if matcher::in_scope(rule, "Edit", Some(rel)) {
                    ans.decide(
                        Decision::Deny,
                        format!(
                            "gate: `{}` is checked by rule {}. Write it with the Edit or Write tool so gate can check the new content.",
                            rel.display(),
                            rule_ref(rule)
                        ),
                    );
                }
            }
        }

        for rule in active(&rules).filter(|r| recalled_by_scope(r)) {
            let by_command = !rule.scope.commands.is_empty()
                && rule
                    .scope
                    .commands
                    .iter()
                    .any(|c| invs.iter().any(|inv| prefix_matches(c, inv)));
            let by_tool = rule.scope.commands.is_empty()
                && rule.scope.paths.is_empty()
                && !rule.scope.tools.is_empty()
                && matcher::in_scope(rule, "Bash", None);
            if by_command || by_tool {
                recall.push(rule);
            }
        }
        fingerprint = if hits.is_empty() {
            String::new()
        } else {
            bash_fingerprint(&ctx.store, &command)?
        };
    } else {
        let file = ["file_path", "notebook_path", "path"]
            .iter()
            .find_map(|k| input[*k].as_str())
            .map(|f| {
                let p = Path::new(f);
                guard::real_path(&if p.is_absolute() {
                    p.to_path_buf()
                } else {
                    ctx.cwd.join(p)
                })
            });
        let writing = WRITING_TOOLS.contains(&tool.as_str());
        let content = new_content(&tool, &input);
        if writing && let Some(file) = &file {
            if ctx.store.exists()
                && guard::fold_case(file.clone()).starts_with(guard::real(&ctx.store.dir))
            {
                ans.decide(
                    Decision::Deny,
                    "gate: this file is in gate's store, which changes only through gate's commands; the operator can edit it by hand.".into(),
                );
            }
            if guard::is_settings_file(file) && content.contains("disableAllHooks") {
                ans.decide(
                    Decision::Deny,
                    "gate: disableAllHooks would turn off the project's rules. Ask the operator."
                        .into(),
                );
            }
            if guard::is_settings_file(file) && content.contains("enabledPlugins") {
                ans.decide(
                    Decision::Ask,
                    "gate: enabledPlugins can turn gate off; the operator decides.".into(),
                );
            }
        }
        let rel = file
            .as_deref()
            .and_then(|f| f.strip_prefix(&ctx.store.root).ok());
        if writing {
            for rule in active(&rules).filter(|r| gated(r)) {
                if !matcher::in_scope(rule, &tool, rel) {
                    continue;
                }
                let blocks: Vec<&Violation> = rule
                    .violation
                    .iter()
                    .filter(|v| WRITING_TOOLS.contains(&v.tool.as_str()))
                    .collect();
                let mut broke = false;
                for v in &blocks {
                    if matcher::content_violates(v, &content) {
                        add_hit(&mut hits, rule, &v.hint);
                        broke = true;
                    }
                }
                if !broke && !blocks.is_empty() {
                    compliant.push(rule);
                }
            }
        }
        for rule in active(&rules).filter(|r| recalled_by_scope(r)) {
            let scoped = !(rule.scope.paths.is_empty() && rule.scope.tools.is_empty());
            if scoped
                && (rule.scope.paths.is_empty() || rel.is_some())
                && matcher::in_scope(rule, &tool, rel)
            {
                recall.push(rule);
            }
        }
        fingerprint = if hits.is_empty() {
            String::new()
        } else {
            // Triage 6: path + content after redaction, salted.
            let redactor = ctx.store.redactor()?;
            let path = rel
                .map(|r| r.to_string_lossy().into_owned())
                .unwrap_or_default();
            let path = redactor.redact(&path).text;
            let content = redactor.redact(&content).text;
            ctx.store.fingerprint(&[&tool, &path, &content])?
        };
    }

    let session = ctx.session().to_string();
    if ctx.store.exists() {
        let state = ctx.state();
        for rule in &compliant {
            state.clear_pending(&rule.id, Some(&session))?;
        }
        let recalled = state.recalled(&session)?;
        let fresh: Vec<&Rule> = recall
            .into_iter()
            .filter(|r| !recalled.contains(&r.id))
            .collect();
        state.mark_recalled(
            &session,
            &fresh.iter().map(|r| r.id.clone()).collect::<Vec<_>>(),
        )?;
        ans.context.extend(fresh.into_iter().map(recall_text));
    }
    if !hits.is_empty() {
        enforce(ctx, &config, hits, &fingerprint, &mut ans)?;
    }
    Ok(ans)
}

/// A call gate cannot fully check: denied (fail_mode = closed) or let
/// through (open), loud to the agent and to the operator either way.
fn uncertain(config: &Config, ans: &mut Answer, msg: String) {
    match config.fail_mode {
        FailMode::Closed => ans.decide(
            Decision::Deny,
            format!("{msg} (denied: fail_mode = closed)"),
        ),
        FailMode::Open => {
            ans.context
                .push(format!("{msg} (let through: fail_mode = open)"));
            ans.notices.push(format!(
                "gate (fail open): {msg}; allowed because fail_mode = open"
            ));
        }
    }
}

/// The text a writing tool puts into the file.
fn new_content(tool: &str, input: &Value) -> String {
    match tool {
        "Write" => input["content"].as_str().unwrap_or("").to_string(),
        "MultiEdit" => input["edits"]
            .as_array()
            .map(|edits| {
                edits
                    .iter()
                    .filter_map(|e| e["new_string"].as_str())
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default(),
        "NotebookEdit" => input["new_source"].as_str().unwrap_or("").to_string(),
        _ => input["new_string"].as_str().unwrap_or("").to_string(),
    }
}

/// The pending-deny fingerprint of a Bash command: the command is redacted
/// before it is normalized and hashed with the store's salt, so neither a
/// secret nor a guessable hash of one reaches the store.
fn bash_fingerprint(store: &Store, command: &str) -> Result<String> {
    let redacted = store.redactor()?.redact(command).text;
    match shell::fingerprint_command(&redacted) {
        Ok(normalized) => store.fingerprint(&["Bash", &normalized]),
        // The redaction marker can make a command unparsable; the redacted
        // text itself is then the fingerprint input.
        Err(_) => store.fingerprint(&["Bash-text", &redacted]),
    }
}

/// A Bash command gate could not parse. Fail closed (or open, per config):
/// on a syntax error when a binary that has rules may be in it; when gate
/// cannot tell which program runs (an unresolvable command name or the
/// parser's size limit), whenever any Bash rule exists. Ask when it may call
/// gate itself.
fn unparsable(
    ctx: &Ctx,
    config: &Config,
    rules: &Rules,
    command: &str,
    parse_error: &shell::ParseError,
    mut ans: Answer,
) -> Result<Answer> {
    let error = format!("{parse_error:?}");
    let binaries: Vec<String> = shell::binaries_best_effort(command)
        .into_iter()
        .map(|b| b.rsplit('/').next().unwrap_or(&b).to_string())
        .collect();
    let bash_rules: Vec<String> = active(rules)
        .filter(|r| gated(r) && r.violation.iter().any(|v| v.tool == "Bash"))
        .map(rule_ref)
        .collect();
    if !matches!(parse_error, shell::ParseError::Syntax(_)) && !bash_rules.is_empty() {
        let msg = format!(
            "gate could not tell which program this runs ({error}), and this project has Bash rules: {}. \
             Write the command name out literally so gate can check it.",
            bash_rules.join("; ")
        );
        uncertain(config, &mut ans, msg);
    }
    if binaries.iter().any(|b| b == "gate") {
        ans.decide(Decision::Ask, format!("gate could not parse this command ({error}) and it may run gate itself; the operator decides."));
    }
    if ctx.store.exists() && command.contains(".claude") {
        ans.decide(
            Decision::Deny,
            format!("gate could not parse this command ({error}) and it names .claude, where gate keeps its store. Write it in a simpler form."),
        );
    }
    let ruled: Vec<String> = active(rules)
        .filter(|r| gated(r))
        .filter(|r| {
            r.violation.iter().any(|v| {
                v.tool == "Bash" && v.command.first().is_some_and(|b| binaries.contains(b))
            })
        })
        .map(rule_ref)
        .collect();
    if !ruled.is_empty() {
        let msg = format!(
            "gate could not parse this command ({error}), and it may run a binary that has rules: {}. \
             Write it in a simpler form so gate can check it.",
            ruled.join("; ")
        );
        uncertain(config, &mut ans, msg);
    }
    Ok(ans)
}

/// Soft: deny once, let the identical retry through and count it. Hard: deny.
/// A bypass from the operator lets one call through either.
fn enforce(
    ctx: &Ctx,
    config: &Config,
    hits: Vec<Hit>,
    fingerprint: &str,
    ans: &mut Answer,
) -> Result<()> {
    let session = ctx.session().to_string();
    let state = ctx.state();
    let mut denied = vec![];
    let mut new_soft = vec![];
    let mut retried = vec![];
    let mut bypassed = vec![];
    for hit in &hits {
        let rule = hit.rule;
        if state.has_bypass(&rule.id, &session)? {
            bypassed.push(hit);
        } else if rule.level() == Level::Hard {
            denied.push(hit);
        } else if state
            .find_pending(&rule.id, &session)?
            .is_some_and(|p| p.fingerprint == fingerprint)
        {
            retried.push(hit);
        } else {
            new_soft.push(hit);
            denied.push(hit);
        }
    }
    if !denied.is_empty() || ans.decision == Some(Decision::Deny) {
        for hit in &new_soft {
            state.set_pending(&hit.rule.id, &session, fingerprint)?;
        }
        let mut text = String::from("gate: this call breaks project rules.");
        for hit in &denied {
            let r = hit.rule;
            text.push_str(&format!(
                "\n\n{}\n  why: {}\n  hint: {}",
                rule_ref(r),
                r.why,
                hit.hints.join("; ")
            ));
            if r.level() == Level::Hard {
                text.push_str(&format!(
                    "\n  This rule is hard: every call that breaks it is denied. Only the operator can let one through \
                     (`gate bypass {}`).",
                    r.id
                ));
            } else {
                text.push_str(&format!(
                    "\n  This rule is soft: follow the hint. If the operator asked for exactly this call, run it again \
                     unchanged; gate lets the identical retry through and counts it as a violation (after {} the rule \
                     becomes hard).",
                    config.promote_after
                ));
            }
        }
        ans.decide(Decision::Deny, text);
        return Ok(());
    }
    for hit in bypassed {
        state.use_bypass(&hit.rule.id, &session)?;
        let n = format!(
            "gate: the operator's bypass let this call through rule {} once.",
            rule_ref(hit.rule)
        );
        ans.context.push(n.clone());
        ans.notices.push(n);
    }
    for hit in retried {
        let rule = hit.rule;
        state.clear_pending(&rule.id, Some(&session))?;
        let count = state.count_violation(&rule.id)?;
        if count >= config.promote_after {
            let mut promoted = rule.clone();
            promoted.promotion = Some(Promotion {
                level: PromotedLevel::Hard,
                at: state::now(),
                violations: count,
            });
            ctx.store.save_rule(&promoted)?;
            let n = format!(
                "gate: rule {} was broken {count} times and is now hard: every call that breaks it will be denied. \
                 The operator can undo this with `gate demote {}`.",
                rule_ref(rule),
                rule.id
            );
            ans.context.push(n.clone());
            ans.notices.push(n);
        } else {
            ans.context.push(format!(
                "gate: this retry broke rule {} and was counted ({count} of {}); at {} the rule becomes hard.",
                rule_ref(rule),
                config.promote_after,
                config.promote_after
            ));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- PostToolUse

fn post_tool_use(ctx: &mut Ctx) -> Result<Answer> {
    let mut ans = Answer::default();
    if !ctx.store.in_use() {
        return Ok(ans);
    }
    ctx.store.init()?;
    ans.notices.extend(ctx.prepare()?);
    let rules = ctx.store.load_rules()?;
    if let Some(n) = broken_notice(&rules) {
        ans.notices.push(n);
    }
    let raw = &ctx.payload.raw;
    if raw["tool_name"] != "Bash" || raw["tool_response"]["interrupted"] == true {
        return Ok(ans);
    }
    let command = raw["tool_input"]["command"].as_str().unwrap_or("");
    let env: Env = std::env::vars().collect();
    let Ok(invs) = shell::parse(command, &env) else {
        return Ok(ans);
    };
    for rule in active(&rules) {
        let done = rule.end.iter().find_map(|e| match e {
            End::Tool {
                command: prefix, ..
            } if invs.iter().any(|inv| prefix_matches(prefix, inv)) => {
                Some(format!("`{}` succeeded", prefix.join(" ")))
            }
            _ => None,
        });
        if let Some(reason) = done
            && let Some(n) = change_status(&ctx.store, &ctx.launcher, rule, Status::Ended, &reason)?
        {
            ans.context.push(n.clone());
            ans.notices.push(n);
        }
    }
    Ok(ans)
}

fn post_tool_use_failure(ctx: &mut Ctx) -> Result<Answer> {
    let mut ans = Answer::default();
    ctx.store.init()?;
    ans.notices.extend(ctx.prepare()?);
    let raw = &ctx.payload.raw;
    if raw["is_interrupt"] == true {
        return Ok(ans);
    }
    let tool = raw["tool_name"].as_str().unwrap_or("").to_string();
    let input = &raw["tool_input"];
    // Under pipefail (see PIPEFAIL_LINE) two exits are normal, not failures:
    // 141, a reader such as head closed the pipe early; and 1 from a command
    // that is one pipeline with a grep-family stage (or a lone grep), which
    // is grep finding no match. With pipefail
    // gate cannot tell which stage returned the 1, so a real exit 1 of
    // another stage in such a pipeline is not recorded either (accepted).
    let first_line = raw["error"].as_str().and_then(|e| e.lines().next());
    // Operator decision (exploration probes): tests and read-only probes
    // with stderr discarded (`cat CLAUDE.md 2>/dev/null`) failing only say
    // "not there"; any exit code.
    if tool == "Bash"
        && let Some(command) = input["command"].as_str()
        && shell::only_quiet_probes(command)
    {
        return Ok(ans);
    }
    if tool == "Bash" && first_line == Some("Exit code 141") {
        return Ok(ans);
    }
    if tool == "Bash"
        && first_line == Some("Exit code 1")
        && let Some(command) = input["command"].as_str()
        && has_grep_stage(command)
    {
        return Ok(ans);
    }
    // gate's own commands (through this plugin's launcher, not any binary
    // named gate) report their errors themselves, with the fix; they teach
    // nothing about the project.
    if tool == "Bash"
        && let Some(command) = input["command"].as_str()
        && guard::starts_with_launcher(command, &ctx.launcher)
        && let Ok(invs) = shell::parse(command, &std::env::vars().collect())
        && !invs.is_empty()
        && guard::gate_calls(&invs).len() == invs.len()
    {
        return Ok(ans);
    }
    let call = input["command"]
        .as_str()
        .or(input["file_path"].as_str())
        .map(String::from)
        .unwrap_or_else(|| input.to_string());
    let error = raw["error"]
        .as_str()
        .unwrap_or("")
        .lines()
        .take(5)
        .collect::<Vec<_>>()
        .join("\n");
    let failure = Failure {
        session: ctx.session().to_string(),
        tool,
        call: trim(&call, 300),
        error: trim(&error, 500),
        at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
    };
    ctx.state().add_failure(failure)?;
    Ok(ans)
}

/// A pipeline stage runs grep, egrep, fgrep, rg or `git grep` (from the
/// tree-sitter parse, not the text). A command gate cannot parse has none.
/// A lone grep (`grep x f`) counts too: its exit 1 is "no match" as well.
fn has_grep_stage(command: &str) -> bool {
    let env: Env = std::env::vars().collect();
    let is_grep = |inv: &Invocation| {
        let name = inv.binary.rsplit('/').next().unwrap_or(&inv.binary);
        matches!(name, "grep" | "egrep" | "fgrep" | "rg")
            || (name == "git" && inv.args.iter().find(|a| !a.starts_with('-')).map(String::as_str) == Some("grep"))
    };
    if let Ok(invs) = shell::parse(command, &env)
        && invs.len() == 1
        && is_grep(&invs[0])
    {
        return true;
    }
    // Only a command that is one pipeline: in `make build && ls | grep x`
    // the exit 1 may be make's.
    matches!(
        shell::single_pipeline_stages(command, &env),
        Ok(Some(stages)) if stages.iter().flatten().any(is_grep)
    )
}

fn trim(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max).collect();
    out.push_str(" …");
    out
}

// ---------------------------------------------------------------- Stop

fn stop(ctx: &mut Ctx) -> Result<Answer> {
    let mut ans = Answer::default();
    if !ctx.store.in_use() {
        return Ok(ans);
    }
    ctx.store.init()?;
    ans.notices.extend(ctx.prepare()?);
    let (config, rules) = load(&ctx.store)?;
    if let Some(n) = broken_notice(&rules) {
        ans.notices.push(n);
    }
    ans.notices.extend(check_ends(ctx, &rules)?);
    let rules = ctx.store.load_rules()?;
    claude_md::sync(&ctx.store, &config, &rules.rules)?;

    let session = ctx.session().to_string();
    let state = ctx.state();
    let failures = state.take_failures(&session)?;
    let mut s: Session = state.session(&session)?.unwrap_or_default();
    let ask_persist = s.operator_wrote && s.cue && !s.persisted;
    if s.operator_wrote {
        s.operator_wrote = false;
        state.write_session(&session, &s)?;
    }
    if ctx.payload.raw["stop_hook_active"] == true {
        return Ok(ans);
    }
    let l = &ctx.launcher;
    if !failures.is_empty() {
        let list: Vec<String> = failures
            .iter()
            .map(|f| {
                format!(
                    "- {}: `{}`\n  {}",
                    f.tool,
                    f.call,
                    f.error.replace('\n', "\n  ")
                )
            })
            .collect();
        ans.reasons.push(format!(
            "gate: What does this failure teach us? These calls failed this turn:\n{}\n\
             If one shows something a future session in this project should know (a command that does not work \
             here, a flag it needs, a path that moved), save it as a rule with source = \"failure\": \
             `{l} persist --session {session} <<'EOF'` with rule = \"...\", why = \"...\" and \
             [provenance] source = \"failure\", then `EOF`. If it teaches nothing lasting, just stop.",
            list.join("\n")
        ));
    }
    if ask_persist {
        ans.reasons.push(format!(
            "gate: before you stop: Did the operator set a rule or make a decision this turn that should hold \
             beyond it? If so, save it: `{l} persist --session {session} <<'EOF'` with rule = \"...\" and \
             why = \"...\" (add [scope] or [[violation]] when it applies only to some files or commands), then `EOF`. \
             {FORBID} \
             Before saving, read the whole CLAUDE.md and the rules gate has shown you: if the new rule replaces or \
             contradicts one, list that rule's id in supersedes = [\"...\"]. {HAND_WRITTEN} If the operator corrected a breach of an \
             existing rule, report it as a gate violation instead: `{l} violation <id> --session {session}`. \
             If there is nothing to keep, run `{l} persist --none --session {session}`."
        ));
    }
    ans.block_stop = !ans.reasons.is_empty();
    Ok(ans)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;

    /// Plain git for test setup only.
    fn git(dir: &Path, args: &[&str]) {
        let ok = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .unwrap();
        assert!(
            ok.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&ok.stderr)
        );
    }

    /// A repo whose `redesign` branch is merged into main by a fast-forward.
    fn merged_repo() -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        let p = d.path();
        git(p, &["init", "-q", "-b", "main"]);
        git(
            p,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@x.invalid",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "a",
            ],
        );
        git(p, &["checkout", "-q", "-b", "redesign"]);
        git(
            p,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@x.invalid",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "b",
            ],
        );
        git(p, &["checkout", "-q", "main"]);
        git(p, &["merge", "-q", "redesign"]);
        d
    }

    #[test]
    fn git_merged_does_not_run_the_repos_fsmonitor() {
        let d = merged_repo();
        let marker = d.path().join("fsmonitor-ran");
        let script = d.path().join("monitor.sh");
        std::fs::write(
            &script,
            format!("#!/bin/sh\ntouch '{}'\n", marker.display()),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        git(
            d.path(),
            &["config", "core.fsmonitor", script.to_str().unwrap()],
        );
        let _ = Command::new("git")
            .arg("-C")
            .arg(d.path())
            .args(["status", "--porcelain"])
            .output();
        assert!(marker.exists(), "test setup: plain git runs the fsmonitor");
        std::fs::remove_file(&marker).unwrap();
        assert!(git_merged_into_head(d.path(), "redesign").unwrap());
        assert!(!marker.exists(), "git_merged ran the repo's core.fsmonitor");
    }

    #[test]
    fn git_merged_ignores_an_inherited_git_dir() {
        let project = merged_repo();
        let other = tempfile::tempdir().unwrap();
        git(other.path(), &["init", "-q"]);
        crate::gitexec::tests::rerun_with_env(
            "hooks::tests::child_checks_merged_in_the_project",
            &[
                ("GIT_DIR", &other.path().join(".git")),
                ("GIT_WORK_TREE", other.path()),
                ("GATE_TEST_PROJECT", project.path()),
            ],
        );
    }

    #[test]
    #[ignore = "run by git_merged_ignores_an_inherited_git_dir with GIT_DIR set"]
    fn child_checks_merged_in_the_project() {
        assert!(
            std::env::var_os("GIT_DIR").is_some(),
            "run me through the parent test"
        );
        let project = std::env::var("GATE_TEST_PROJECT").unwrap();
        // In the other repo the commit is unknown, so following GIT_DIR would fail.
        assert!(git_merged_into_head(Path::new(&project), "redesign").unwrap());
    }

    #[test]
    fn git_merged_says_no_for_an_unmerged_branch() {
        let d = merged_repo();
        git(d.path(), &["checkout", "-q", "-b", "later"]);
        git(
            d.path(),
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@x.invalid",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "c",
            ],
        );
        git(d.path(), &["checkout", "-q", "main"]);
        assert!(
            !git_merged_into_head(d.path(), "later").unwrap(),
            "exit 1 is no"
        );
        assert!(!git_merged_into_head(d.path(), "missing").unwrap());
    }

    #[test]
    fn stemming() {
        assert_eq!(stem("stopping"), "stop");
        assert_eq!(stem("stops"), "stop");
        assert_eq!(stem("always"), stem("always"));
        assert_eq!(stem("rules"), stem("ruled"));
        assert_eq!(stem("rule"), stem("ruling"));
        assert_eq!(stem("pushes"), "push");
    }

    #[test]
    fn cues() {
        assert!(has_rule_cue("Never force-push"));
        assert!(has_rule_cue("use pnpm, not npm"));
        assert!(has_rule_cue("From now on, squash"));
        assert!(!has_rule_cue("what does this function do?"));
        assert!(!has_rule_cue("use this token"));
    }
}
