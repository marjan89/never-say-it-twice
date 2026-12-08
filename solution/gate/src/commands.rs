//! gate's commands. Agent: persist, violation, end, doctor. Operator (asked
//! for in PreToolUse): demote, stale, prune, bypass.

use crate::claude_md;
use crate::hooks::launcher;
use crate::redact::Redactor;
use crate::schema::{End, Level, PathEvent, PromotedLevel, Promotion, Rule, Status};
use crate::state::{self, State};
use crate::store::{self, Planned, Store};
use crate::transcript;
use anyhow::{Context, Result, anyhow, bail};
use std::fmt::Write as _;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

/// What a command prints, redacted by the caller before it is shown.
#[derive(Debug, Default)]
pub struct Outcome {
    pub stdout: String,
    pub stderr: String,
    pub code: u8,
}

impl Outcome {
    fn out(&mut self, line: impl AsRef<str>) {
        self.stdout.push_str(line.as_ref());
        self.stdout.push('\n');
    }
    fn err(&mut self, line: impl AsRef<str>) {
        self.stderr.push_str(line.as_ref());
        self.stderr.push('\n');
    }
}

/// Open the store for a command: project root, lock, modes, shadow.
fn open(dry_run: bool, out: &mut Outcome) -> Result<Store> {
    let root = store::project_root(None)?;
    let mut store = Store::open(&root);
    store.dry_run = dry_run;
    store.init()?;
    for notice in store.sync_shadow()? {
        out.err(notice);
    }
    Ok(store)
}

fn require_session(session: Option<&str>, store: &Store) -> Result<(String, state::Session)> {
    let session = session.filter(|s| !s.is_empty()).ok_or_else(|| {
        anyhow!(
            "no session given: run this with `--session <id>`, exactly as gate's Stop or SessionStart message \
             shows it (gate never guesses the session)"
        )
    })?;
    state::check_session_id(session)?;
    let found = State::new(store).session(session)?.ok_or_else(|| {
        anyhow!(
            "session {session} has no turn recorded in this project; use the session id from gate's own \
             message in this conversation"
        )
    })?;
    Ok((session.to_string(), found))
}

fn rule_or_fail<'a>(rules: &'a store::Rules, id: &str) -> Result<&'a Rule> {
    rules.find(id)
}

fn report_planned(store: &Store, out: &mut Outcome) {
    for p in store.planned() {
        match p {
            Planned::Write { path, text } => {
                out.out(format!("--- would write {}", store.rel(&path)));
                out.out(text.trim_end());
            }
            Planned::Delete { path } => out.out(format!("--- would delete {}", store.rel(&path))),
        }
    }
}

fn sync_claude_md(store: &Store) -> Result<()> {
    let config = store.config()?;
    let rules = store.load_rules()?;
    claude_md::sync(store, &config, &rules.rules)?;
    Ok(())
}

/// The operator's name: `git config user.name` (hardened, gitexec), else
/// `$USER`. A git that cannot run is reported, then `$USER` is used.
fn operator_name(root: &Path, out: &mut Outcome) -> Option<String> {
    let git = match crate::gitexec::run(root, &["config", "user.name"], crate::hooks::GIT_TIMEOUT) {
        Ok(o) => Some(o),
        Err(e) => {
            out.err(format!(
                "gate: could not read git's user.name ({e:#}); using $USER"
            ));
            None
        }
    };
    git.filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|n| !n.is_empty())
        .or_else(|| std::env::var("USER").ok().filter(|u| !u.trim().is_empty()))
}

// ---------------------------------------------------------------- persist

/// Operator ruling 2026-12-04 (key list): a rule matcher (scope paths,
/// triggers, commands, anchors; violation command, args, content; end path
/// and command) that holds a .env secret would be stored redacted and never
/// match again. persist refuses, naming the .env keys, never the value.
fn refuse_secret_matchers(store: &Store, rule: &Rule) -> Result<()> {
    let redactor = store.redactor()?;
    let mut matchers: Vec<&str> = vec![];
    let s = &rule.scope;
    matchers.extend(s.paths.iter().chain(&s.triggers).chain(&s.anchors).map(String::as_str));
    matchers.extend(s.commands.iter().flatten().map(String::as_str));
    for v in &rule.violation {
        matchers.extend(v.command.iter().chain(&v.args_any).chain(&v.args_all).map(String::as_str));
        matchers.extend(v.content.as_deref());
    }
    for end in &rule.end {
        match end {
            End::Path { path, .. } => matchers.push(path),
            End::Tool { command, .. } => matchers.extend(command.iter().map(String::as_str)),
            End::GitMerged { git_merged } => matchers.push(git_merged),
            End::Prose { .. } => {}
        }
    }
    let mut keys: Vec<String> = vec![];
    for m in matchers {
        for key in redactor.dotenv_keys_in(m) {
            if !keys.contains(&key) {
                keys.push(key);
            }
        }
    }
    if !keys.is_empty() {
        bail!(
            "the rule's patterns hold the value of {} from the project's .env files, a secret; gate would store it \
             redacted and the pattern would never match. Nothing was saved. Write the rule without the secret \
             (match the command or flag, not the value).",
            keys.join(", ")
        );
    }
    Ok(())
}

/// Operator ruling 2026-12-08: a scope path is fitted to the real tree.
/// Folders below it that the operator named in this turn's message (every
/// folder on the way named) narrow it to the narrowest such folder, so
/// "integration tests" over tests/** becomes tests/integration/**, not
/// tests/unit. A path that matches nothing is dropped, never widened; one
/// the operator wrote out themselves stays even before it exists.
fn fit_scope_paths(root: &Path, paths: &[String], message: &str, out: &mut Outcome) -> Result<Vec<String>> {
    let words: Vec<String> = message
        .split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '-'))
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect();
    let mut fitted = vec![];
    for path in paths {
        let base: Vec<&str> = path.split('/').take_while(|part| !part.contains(['*', '?', '[', '{'])).collect();
        let base = base.join("/");
        let narrowest = named_folders(root, &base, &words)?;
        if !narrowest.is_empty() {
            for dir in narrowest {
                let rest = &path[base.len()..];
                let narrowed = if base.is_empty() { format!("{dir}/{rest}") } else { format!("{dir}{rest}") };
                out.out(format!("gate: scope {path} narrowed to {narrowed}, the folder you named."));
                fitted.push(narrowed);
            }
        } else if store::path_exists(root, path)? || (!base.is_empty() && message.contains(&base)) {
            fitted.push(path.clone());
        } else {
            out.out(format!(
                "gate: scope {path} matches nothing in the project, so the rule is not scoped by it (no wider path is guessed)."
            ));
        }
    }
    Ok(fitted)
}

/// The deepest folders below `base` reached through named folders only.
fn named_folders(root: &Path, base: &str, words: &[String]) -> Result<Vec<String>> {
    let named = |name: &str| {
        let name = name.to_lowercase();
        words.iter().any(|w| *w == name || format!("{w}s") == name || format!("{name}s") == *w)
    };
    let mut found = vec![];
    let mut stack = vec![base.to_string()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(root.join(&dir)) else { continue };
        let mut deeper = false;
        for entry in entries {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if entry.file_type()?.is_dir() && name != ".git" && named(&name) {
                deeper = true;
                stack.push(if dir.is_empty() { name } else { format!("{dir}/{name}") });
            }
        }
        if !deeper && dir != base {
            found.push(dir);
        }
    }
    found.sort();
    Ok(found)
}

/// Fields gate sets itself; ignored when the agent sends them (triage 14).
const GATE_FIELDS: [&str; 6] = [
    "schema",
    "id",
    "status",
    "status_reason",
    "status_at",
    "promotion",
];

pub fn persist(session: Option<&str>, none: bool, stdin: &str, dry_run: bool) -> Result<Outcome> {
    let mut out = Outcome::default();
    let store = open(dry_run, &mut out)?;
    let (session, mut turn) = require_session(session, &store)?;
    let state = State::new(&store);
    if none {
        turn.persisted = true;
        state.write_session(&session, &turn)?;
        out.out("gate: noted, nothing to save this turn.");
        report_planned(&store, &mut out);
        return Ok(out);
    }

    let mut table: toml::Table =
        toml::from_str(stdin).context("the rule on stdin is not valid TOML")?;
    let ignored: Vec<&str> = GATE_FIELDS
        .iter()
        .copied()
        .filter(|k| table.remove(*k).is_some())
        .collect();
    if !ignored.is_empty() {
        out.err(format!(
            "gate: ignored {} from stdin; gate sets these itself.",
            ignored.join(", ")
        ));
    }
    let mut given = match table.remove("provenance") {
        Some(toml::Value::Table(t)) => t,
        Some(_) => bail!("provenance must be a table"),
        None => toml::Table::new(),
    };
    let who = match given.remove("who") {
        Some(toml::Value::String(w)) if !w.trim().is_empty() => w,
        Some(_) => bail!("provenance.who must be a non-empty string"),
        None => operator_name(&store.root, &mut out).ok_or_else(|| {
            anyhow!("who: no git user.name and no $USER; name who decided with [provenance] who = \"...\"")
        })?,
    };
    let source = match given.remove("source") {
        Some(toml::Value::String(s)) => s,
        Some(_) => bail!("provenance.source must be a string"),
        None => "stop".into(),
    };
    if !given.is_empty() {
        let keys: Vec<&String> = given.keys().collect();
        out.err(format!(
            "gate: ignored provenance {keys:?} from stdin; gate fills them from the session."
        ));
    }
    let message = if turn.prompt_id.is_empty() || turn.transcript_path.is_empty() {
        None
    } else {
        transcript::origin_message(Path::new(&turn.transcript_path), &turn.prompt_id)
            .unwrap_or_else(|e| {
                out.err(format!("gate: {e:#}"));
                None
            })
    };
    if message.is_none() {
        out.err("gate: the operator's message of this turn was not found in the transcript; provenance.message stays empty.");
    }
    // Read only to fit scope paths (below); never stored.
    let operator_text = if message.is_some() {
        transcript::origin_text(Path::new(&turn.transcript_path), &turn.prompt_id).unwrap_or_else(|e| {
            out.err(format!("gate: {e:#}; scope paths are kept as given."));
            None
        })
    } else {
        None
    };

    let id = uuid::Uuid::now_v7().to_string();
    table.insert(
        "schema".into(),
        toml::Value::Integer(crate::schema::SCHEMA_VERSION.into()),
    );
    table.insert("id".into(), toml::Value::String(id.clone()));
    let mut provenance = toml::Table::new();
    provenance.insert("who".into(), toml::Value::String(who));
    provenance.insert("when".into(), toml::Value::Datetime(state::now()));
    provenance.insert("session".into(), toml::Value::String(session.clone()));
    provenance.insert(
        "message".into(),
        toml::Value::String(message.unwrap_or_default()),
    );
    provenance.insert("source".into(), toml::Value::String(source));
    table.insert("provenance".into(), toml::Value::Table(provenance));
    // supersedes may name rules by the short id CLAUDE.md shows.
    let rules = store.load_rules()?;
    if let Some(toml::Value::Array(old)) = table.get_mut("supersedes") {
        for entry in old.iter_mut() {
            let toml::Value::String(given) = entry else {
                bail!("supersedes holds rule ids as strings");
            };
            *given = rules.find(given)?.id.clone();
        }
    }
    let mut rule = Rule::from_toml(&toml::to_string(&table)?).map_err(|e| anyhow!("{e}"))?;
    refuse_secret_matchers(&store, &rule)?;

    // End conditions and anchors are checked against the project as it is now (triage 22).
    for end in &rule.end {
        if let End::Path { path, event } = end {
            let exists = store::path_exists(&store.root, path)?;
            match event {
                PathEvent::Created if exists => {
                    bail!(
                        "end path {path:?} with event = \"created\" already matches a file, so the rule would end at once"
                    )
                }
                PathEvent::Deleted if !exists => {
                    bail!(
                        "end path {path:?} with event = \"deleted\" matches no file, so the rule would end at once"
                    )
                }
                _ => {}
            }
        }
        if let End::GitMerged { git_merged } = end
            && crate::hooks::git_merged_into_head(&store.root, git_merged)?
        {
            bail!(
                "end git_merged = {git_merged:?} is already merged into HEAD, so the rule would end at once"
            );
        }
    }
    if let Some(text) = &operator_text {
        rule.scope.paths = fit_scope_paths(&store.root, &rule.scope.paths, text, &mut out)?;
    }
    for anchor in &rule.scope.anchors {
        if !store::path_exists(&store.root, anchor)? {
            bail!("anchor {anchor:?} matches no file; an anchor must exist when the rule is saved");
        }
    }
    for path in rule.scope.paths.clone() {
        if !rule.scope.anchors.contains(&path) && store::path_exists(&store.root, &path)? {
            rule.scope.anchors.push(path);
        }
    }

    let mut replaced = vec![];
    for old in &rule.supersedes {
        let old_rule = rule_or_fail(&rules, old)?;
        if matches!(old_rule.level(), Level::Soft | Level::Hard) {
            let reason = format!("superseded by rule {id}");
            state.propose(old, "superseded", &reason)?;
            out.out(format!(
                "gate: rule {old} is gated, so it stays enforced until the operator confirms the change: \
                 `{} end {old} --reason \"{reason}\"` (running it asks the operator).",
                launcher().display()
            ));
        } else {
            replaced.push(old.clone());
        }
    }

    let hits = store.save_rule(&rule)?;
    if !hits.is_empty() {
        out.err(format!(
            "gate: redacted {} secret(s) ({}) before writing; the rule file holds [REDACTED:...] instead.",
            hits.len(),
            hits.join(", ")
        ));
    }
    for old in &replaced {
        store.delete_rule(old)?;
        state.forget_rule(old)?;
    }
    turn.persisted = true;
    state.write_session(&session, &turn)?;
    sync_claude_md(&store)?;
    if dry_run {
        report_planned(&store, &mut out);
    } else {
        let level = format!("{:?}", rule.level()).to_lowercase();
        out.out(format!(
            "gate: saved rule {id} ({level}) in {}",
            store.rel(&store.rule_path(&id))
        ));
        for old in &replaced {
            out.out(format!("gate: rule {old} was replaced and deleted."));
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------- violation

pub fn violation(id: &str, session: Option<&str>, dry_run: bool) -> Result<Outcome> {
    let mut out = Outcome::default();
    let store = open(dry_run, &mut out)?;
    let config = store.config()?;
    let rules = store.load_rules()?;
    let rule = rule_or_fail(&rules, id)?;
    // From here on the full id: people type the short one from CLAUDE.md.
    let id = rule.id.as_str();
    let (session, mut turn) = require_session(session, &store)?;
    let state = State::new(&store);
    match rule.level() {
        Level::General | Level::Recall => out.out(format!(
            "gate: rule {id} has no violation pattern, so gate cannot catch this breach by itself. If the breach \
             shows a pattern (a Bash command and its flags, or text written into files), save the rule again with \
             a [[violation]] block (tool, command + args_any, or content, and hint) and supersedes = [\"{id}\"]."
        )),
        Level::Soft | Level::Hard => {
            let count = state.count_violation(id)?;
            if rule.promotion.is_none() && count >= config.promote_after {
                let mut promoted = rule.clone();
                promoted.promotion = Some(Promotion { level: PromotedLevel::Hard, at: state::now(), violations: count });
                store.save_rule(&promoted)?;
                out.out(format!("gate: violation {count} of rule {id}; the rule is now hard and every breach will be denied."));
            } else {
                out.out(format!("gate: violation {count} of rule {id} recorded (hard at {}).", config.promote_after));
            }
        }
    }
    turn.persisted = true;
    state.write_session(&session, &turn)?;
    report_planned(&store, &mut out);
    Ok(out)
}

// ---------------------------------------------------------------- operator commands

pub fn demote(id: &str, dry_run: bool) -> Result<Outcome> {
    let mut out = Outcome::default();
    let store = open(dry_run, &mut out)?;
    let rules = store.load_rules()?;
    let mut rule = rule_or_fail(&rules, id)?.clone();
    let id = rule.id.clone();
    let id = id.as_str();
    let state = State::new(&store);
    if rule.promotion.take().is_some() {
        store.save_rule(&rule)?;
    }
    state.clear_counter(id)?;
    state.clear_pending(id, None)?;
    out.out(format!(
        "gate: rule {id} is soft again; its violation count is reset."
    ));
    report_planned(&store, &mut out);
    Ok(out)
}

pub fn stale(id: &str, dry_run: bool) -> Result<Outcome> {
    set_status(id, Status::Stale, "marked stale by the operator", dry_run)
}

/// `gate end <id>`: the agent ends a rule; for a gated rule PreToolUse has
/// already asked the operator (D3).
pub fn end(id: &str, reason: Option<&str>, dry_run: bool) -> Result<Outcome> {
    set_status(
        id,
        Status::Ended,
        reason
            .filter(|r| !r.trim().is_empty())
            .unwrap_or("ended with gate end"),
        dry_run,
    )
}

fn set_status(id: &str, status: Status, reason: &str, dry_run: bool) -> Result<Outcome> {
    let mut out = Outcome::default();
    let store = open(dry_run, &mut out)?;
    let rules = store.load_rules()?;
    let mut rule = rule_or_fail(&rules, id)?.clone();
    let id = rule.id.clone();
    let id = id.as_str();
    rule.status = status;
    rule.status_reason = reason.to_string();
    rule.status_at = Some(state::now());
    store.save_rule(&rule)?;
    State::new(&store).clear_proposals(id)?;
    sync_claude_md(&store)?;
    out.out(format!(
        "gate: rule {id} is now {}: {reason}",
        format!("{status:?}").to_lowercase()
    ));
    report_planned(&store, &mut out);
    Ok(out)
}

pub fn prune(dry_run: bool) -> Result<Outcome> {
    let mut out = Outcome::default();
    let store = open(dry_run, &mut out)?;
    let rules = store.load_rules()?;
    let state = State::new(&store);
    let gone: Vec<&Rule> = rules
        .rules
        .iter()
        .filter(|r| r.status != Status::Active)
        .collect();
    for rule in &gone {
        store.delete_rule(&rule.id)?;
        state.forget_rule(&rule.id)?;
    }
    let verb = if dry_run { "would prune" } else { "pruned" };
    if let Some(other) = store.foreign_shadow() {
        let n = store.clear_foreign_shadow()?;
        out.out(format!(
            "gate: {verb} {n} rule copies of another project (repo {other}) from the shadow copy"
        ));
    }
    out.out(format!("gate: {verb} {} ended or stale rules", gone.len()));
    for rule in &gone {
        out.out(format!("- [{}] {}", rule.id, rule.rule));
    }
    if !dry_run {
        sync_claude_md(&store)?;
    }
    report_planned(&store, &mut out);
    Ok(out)
}

pub fn bypass(id: &str, session: Option<&str>, dry_run: bool) -> Result<Outcome> {
    let mut out = Outcome::default();
    let store = open(dry_run, &mut out)?;
    let rules = store.load_rules()?;
    let rule = rule_or_fail(&rules, id)?;
    let id = rule.id.as_str();
    if !matches!(rule.level(), Level::Soft | Level::Hard) {
        bail!("rule {id} has no violation pattern; there is nothing to bypass");
    }
    if let Some(s) = session {
        state::check_session_id(s)?;
    }
    State::new(&store).add_bypass(id, session.unwrap_or(""))?;
    let whom = session
        .map(|s| format!("session {s}"))
        .unwrap_or_else(|| "the next session that needs it".into());
    out.out(format!(
        "gate: the next call that breaks rule {id} goes through once ({whom})."
    ));
    report_planned(&store, &mut out);
    Ok(out)
}

// ---------------------------------------------------------------- doctor

/// Checks that gate works in this project. Read-only: it reports loose modes
/// rather than fixing them. Exit 1 when any check fails.
pub fn doctor() -> Result<Outcome> {
    let mut out = Outcome::default();
    let mut failed = 0;
    let mut check = |out: &mut Outcome, ok: bool, line: String| {
        if !ok {
            failed += 1;
        }
        out.out(format!("{} {line}", if ok { "ok  " } else { "FAIL" }));
    };
    let root = store::project_root(None)?;
    let mut store = Store::open(&root);
    store.check_identity = true;
    check(&mut out, true, format!("project root {}", root.display()));

    match Redactor::new(&root) {
        Ok(r) => {
            match r.check_all() {
                Ok(()) => check(
                    &mut out,
                    true,
                    format!("gitleaks: {} secret rules compiled", r.rule_count()),
                ),
                Err(e) => check(
                    &mut out,
                    false,
                    format!("gitleaks: rules that do not compile: {e:#}"),
                ),
            }
            // Not a failure of gate, but redaction by value is incomplete: loud.
            for warning in r.warnings() {
                out.out(format!("WARN secret-file search incomplete: {warning}"));
            }
        }
        Err(e) => check(
            &mut out,
            false,
            format!("gitleaks: the redactor did not load: {e:#}"),
        ),
    }
    let data = std::env::var_os("CLAUDE_PLUGIN_DATA").filter(|d| !d.is_empty());
    check(
        &mut out,
        data.is_some(),
        "CLAUDE_PLUGIN_DATA is set (shadow copy of rules and promotions)".to_string(),
    );
    match store.repo_identity() {
        Some(roots) => check(
            &mut out,
            true,
            format!("repo identity: {} root commit(s), for the shadow copy", roots.len()),
        ),
        None => out.out(
            "WARN could not tell which repo this is (`git rev-list --max-parents=0 --all --reflog` failed or timed out); \
             the shadow copy is trusted as this project's",
        ),
    }
    if let Some(other) = store.foreign_shadow() {
        out.out(format!(
            "WARN the shadow copy holds rules from another project at this path (repo {other}); `gate prune` clears them"
        ));
    }

    if !store.exists() {
        check(
            &mut out,
            true,
            "no store yet: .claude/gate/ is created on the next SessionStart".into(),
        );
    } else {
        match store.config() {
            Ok(c) => check(
                &mut out,
                true,
                format!(
                    "config.toml: fail_mode {:?}, promote_after {}",
                    c.fail_mode, c.promote_after
                ),
            ),
            Err(e) => check(&mut out, false, format!("config.toml: {e:#}")),
        }
        let rules = store.load_rules()?;
        check(&mut out, true, format!("{} rules load", rules.rules.len()));
        for b in &rules.broken {
            check(
                &mut out,
                false,
                format!("{}: {}", store.rel(&b.file), b.error),
            );
        }
        let mut loose = vec![];
        modes(&store.dir, &mut loose)?;
        check(
            &mut out,
            loose.is_empty(),
            format!("modes 700/600 under .claude/gate{}", list(&loose, &store)),
        );
        if Redactor::new(&root).is_ok() {
            let mut found = vec![];
            secrets(&store, &store.dir, &rules, &mut found)?;
            for f in &found {
                check(&mut out, false, f.clone());
            }
            if found.is_empty() {
                check(&mut out, true, "no secret found in the store".into());
            }
        }
    }
    out.code = if failed > 0 { 1 } else { 0 };
    Ok(out)
}

fn list(paths: &[String], _store: &Store) -> String {
    if paths.is_empty() {
        String::new()
    } else {
        format!(": loose on {}", paths.join(", "))
    }
}

fn modes(path: &Path, loose: &mut Vec<String>) -> Result<()> {
    let meta = std::fs::symlink_metadata(path)?;
    let mode = meta.permissions().mode() & 0o777;
    if meta.file_type().is_symlink() {
        loose.push(format!("{} (symlink)", path.display()));
    } else if meta.is_dir() {
        if mode != 0o700 {
            loose.push(format!("{} ({mode:o})", path.display()));
        }
        for e in std::fs::read_dir(path)? {
            modes(&e?.path(), loose)?;
        }
    } else if mode != 0o600 {
        loose.push(format!("{} ({mode:o})", path.display()));
    }
    Ok(())
}

/// Files in the store that hold a secret, by rule id where there is one.
/// The secret itself is never printed.
fn secrets(
    store: &Store,
    dir: &Path,
    rules: &store::Rules,
    found: &mut Vec<String>,
) -> Result<()> {
    for e in std::fs::read_dir(dir)? {
        let path = e?.path();
        if path.is_dir() {
            secrets(store, &path, rules, found)?;
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        // Field by field, as gate's writes redact: a short .env value equal
        // to a key or a status word is not a secret in the store.
        let hits = store.secret_hits(&path, &text)?;
        if hits.is_empty() {
            continue;
        }
        let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
        let what = match rules.get(stem) {
            Some(r) => format!("rule {}", r.id),
            None => store.rel(&path).into_owned(),
        };
        let mut line = String::new();
        let _ = write!(
            line,
            "{what}: a secret was found ({}); remove it from {}",
            hits.join(", "),
            store.rel(&path)
        );
        found.push(line);
    }
    Ok(())
}
