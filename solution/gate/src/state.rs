//! Ephemeral state under `.claude/gate/state/` (gitignored): counters,
//! pending soft denies, recalled rules, sessions, failures, bypasses,
//! status-change proposals and flags. Every write goes through the store.

use crate::store::Store;
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use toml::value::Datetime;

/// Now, as a TOML datetime in UTC, whole seconds.
pub fn now() -> Datetime {
    chrono::Utc::now()
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
        .parse()
        .expect("RFC 3339 is a TOML datetime")
}

/// Session ids become file names, so only plain characters are accepted.
pub fn check_session_id(id: &str) -> Result<()> {
    let ok = !id.is_empty()
        && id.len() <= 128
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if !ok {
        bail!("session id {id:?} is not a plain id (letters, digits, - and _ only)");
    }
    Ok(())
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Counter {
    pub violations: u32,
    pub last: Option<Datetime>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pending {
    pub rule: String,
    pub fingerprint: String,
    pub session: String,
    pub at: Datetime,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct PendingFile {
    #[serde(default)]
    pending: Vec<Pending>,
}

/// One call through a gated rule, granted by the operator.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Bypass {
    pub rule: String,
    /// Only this session may use it; empty: the next session that needs it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub session: String,
    pub at: Datetime,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct BypassFile {
    #[serde(default)]
    bypass: Vec<Bypass>,
}

/// A status change gate will not make on a gated rule by itself (D3).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Proposal {
    pub rule: String,
    /// "ended", "stale" or "superseded"
    pub change: String,
    pub reason: String,
    pub at: Datetime,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct ProposalFile {
    #[serde(default)]
    proposal: Vec<Proposal>,
}

/// What gate knows about one Claude Code session.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Session {
    #[serde(default)]
    pub transcript_path: String,
    /// The prompt of the current turn; persist looks up its origin message.
    #[serde(default)]
    pub prompt_id: String,
    /// The operator wrote a prompt this turn.
    #[serde(default)]
    pub operator_wrote: bool,
    /// The prompt held a rule cue (D1), so Stop asks whether to persist.
    #[serde(default)]
    pub cue: bool,
    /// persist, persist --none or violation ran this turn.
    #[serde(default)]
    pub persisted: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Flags {
    /// D2: gate asked once to turn CLAUDE.md lines into rules.
    #[serde(default)]
    pub claude_md_import_offered: bool,
}

/// A failed tool call this turn, kept short and redacted.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Failure {
    pub session: String,
    pub tool: String,
    pub call: String,
    pub error: String,
    pub at: String,
}

pub struct State<'a> {
    store: &'a Store,
}

impl<'a> State<'a> {
    pub fn new(store: &'a Store) -> State<'a> {
        State { store }
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.store.state_dir().join(rel)
    }

    fn read_toml<T: DeserializeOwned + Default>(&self, rel: &str) -> Result<T> {
        let path = self.path(rel);
        match fs::read_to_string(&path) {
            Ok(text) => {
                toml::from_str(&text).with_context(|| format!("{} is not valid", path.display()))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
            Err(e) => Err(e).context(format!("reading {}", path.display())),
        }
    }

    fn write_toml<T: Serialize>(&self, rel: &str, value: &T) -> Result<()> {
        self.store.write_toml(&self.path(rel), value)?;
        Ok(())
    }

    // ---- counters ----

    pub fn counters(&self) -> Result<BTreeMap<String, Counter>> {
        self.read_toml("counters.toml")
    }

    /// Add one violation; returns the new count.
    pub fn count_violation(&self, rule: &str) -> Result<u32> {
        let mut all = self.counters()?;
        let c = all.entry(rule.to_string()).or_default();
        c.violations += 1;
        c.last = Some(now());
        let n = c.violations;
        self.write_toml("counters.toml", &all)?;
        Ok(n)
    }

    pub fn clear_counter(&self, rule: &str) -> Result<()> {
        let mut all = self.counters()?;
        if all.remove(rule).is_some() {
            self.write_toml("counters.toml", &all)?;
        }
        Ok(())
    }

    // ---- pending soft denies ----

    pub fn pending(&self) -> Result<Vec<Pending>> {
        Ok(self.read_toml::<PendingFile>("pending.toml")?.pending)
    }

    fn write_pending(&self, pending: Vec<Pending>) -> Result<()> {
        self.write_toml("pending.toml", &PendingFile { pending })
    }

    pub fn find_pending(&self, rule: &str, session: &str) -> Result<Option<Pending>> {
        Ok(self
            .pending()?
            .into_iter()
            .find(|p| p.rule == rule && p.session == session))
    }

    /// One pending deny per rule and session: a new deny replaces the old one.
    pub fn set_pending(&self, rule: &str, session: &str, fingerprint: &str) -> Result<()> {
        let mut all = self.pending()?;
        all.retain(|p| !(p.rule == rule && p.session == session));
        all.push(Pending {
            rule: rule.into(),
            fingerprint: fingerprint.into(),
            session: session.into(),
            at: now(),
        });
        self.write_pending(all)
    }

    /// Clear pending denies of `rule`, in `session` only or (None) in all sessions.
    pub fn clear_pending(&self, rule: &str, session: Option<&str>) -> Result<()> {
        let mut all = self.pending()?;
        let before = all.len();
        all.retain(|p| !(p.rule == rule && session.is_none_or(|s| p.session == s)));
        if all.len() != before {
            self.write_pending(all)?;
        }
        Ok(())
    }

    // ---- recall: once per session per rule ----

    fn recalled_path(&self, session: &str) -> Result<PathBuf> {
        check_session_id(session)?;
        Ok(self.path(&format!("recalled/{session}")))
    }

    pub fn recalled(&self, session: &str) -> Result<Vec<String>> {
        let path = self.recalled_path(session)?;
        match fs::read_to_string(&path) {
            Ok(t) => Ok(t.lines().map(String::from).collect()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(vec![]),
            Err(e) => Err(e).context(format!("reading {}", path.display())),
        }
    }

    pub fn mark_recalled(&self, session: &str, ids: &[String]) -> Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        let mut all = self.recalled(session)?;
        all.extend(ids.iter().cloned());
        self.store.write_lines(&self.recalled_path(session)?, &all)
    }

    pub fn clear_recalled(&self, session: &str) -> Result<()> {
        self.store.remove_file(&self.recalled_path(session)?)
    }

    // ---- sessions ----

    fn session_path(&self, session: &str) -> Result<PathBuf> {
        check_session_id(session)?;
        Ok(self.path(&format!("sessions/{session}.toml")))
    }

    pub fn session(&self, session: &str) -> Result<Option<Session>> {
        let path = self.session_path(session)?;
        match fs::read_to_string(&path) {
            Ok(t) => {
                Ok(Some(toml::from_str(&t).with_context(|| {
                    format!("{} is not valid", path.display())
                })?))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e).context(format!("reading {}", path.display())),
        }
    }

    pub fn write_session(&self, session: &str, value: &Session) -> Result<()> {
        self.store.write_toml(&self.session_path(session)?, value)?;
        Ok(())
    }

    // ---- failures ----

    pub fn failures(&self) -> Result<Vec<Failure>> {
        let path = self.path("failures.jsonl");
        let text = match fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
            Err(e) => return Err(e).context(format!("reading {}", path.display())),
        };
        text.lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| {
                serde_json::from_str(l)
                    .with_context(|| format!("{} has a bad line", path.display()))
            })
            .collect()
    }

    fn write_failures(&self, all: &[Failure]) -> Result<()> {
        self.store
            .write_json_lines(&self.path("failures.jsonl"), all)
    }

    pub fn add_failure(&self, failure: Failure) -> Result<()> {
        let mut all = self.failures()?;
        all.push(failure);
        self.write_failures(&all)
    }

    /// Remove and return this session's failures.
    /// Other sessions' failures go too once they are a day old (a session
    /// that ended without Stop leaves them behind).
    pub fn take_failures(&self, session: &str) -> Result<Vec<Failure>> {
        let all = self.failures()?;
        let before = all.len();
        let day_ago = chrono::Utc::now() - chrono::Duration::days(1);
        let fresh = |f: &Failure| {
            chrono::DateTime::parse_from_rfc3339(&f.at).is_ok_and(|t| t > day_ago)
        };
        let (mine, others): (Vec<_>, Vec<_>) = all.into_iter().partition(|f| f.session == session);
        let others: Vec<Failure> = others.into_iter().filter(fresh).collect();
        if mine.len() + others.len() != before || !mine.is_empty() {
            self.write_failures(&others)?;
        }
        Ok(mine)
    }

    // ---- bypass ----

    pub fn add_bypass(&self, rule: &str, session: &str) -> Result<()> {
        let mut file: BypassFile = self.read_toml("bypass.toml")?;
        file.bypass.push(Bypass {
            rule: rule.into(),
            session: session.into(),
            at: now(),
        });
        self.write_toml("bypass.toml", &file)
    }

    /// Is there a bypass this session may use for `rule`?
    pub fn has_bypass(&self, rule: &str, session: &str) -> Result<bool> {
        let file: BypassFile = self.read_toml("bypass.toml")?;
        Ok(file
            .bypass
            .iter()
            .any(|b| b.rule == rule && (b.session.is_empty() || b.session == session)))
    }

    /// Use up one bypass, preferring one granted to this session.
    pub fn use_bypass(&self, rule: &str, session: &str) -> Result<()> {
        let mut file: BypassFile = self.read_toml("bypass.toml")?;
        let pos = file
            .bypass
            .iter()
            .position(|b| b.rule == rule && b.session == session)
            .or_else(|| {
                file.bypass
                    .iter()
                    .position(|b| b.rule == rule && b.session.is_empty())
            });
        if let Some(i) = pos {
            file.bypass.remove(i);
            self.write_toml("bypass.toml", &file)?;
        }
        Ok(())
    }

    // ---- proposals (D3) ----

    pub fn proposals(&self) -> Result<Vec<Proposal>> {
        Ok(self.read_toml::<ProposalFile>("proposals.toml")?.proposal)
    }

    /// Record a proposal unless the same change is already proposed. Returns
    /// true when it is new.
    pub fn propose(&self, rule: &str, change: &str, reason: &str) -> Result<bool> {
        let mut all = self.proposals()?;
        if all.iter().any(|p| p.rule == rule && p.change == change) {
            return Ok(false);
        }
        all.push(Proposal {
            rule: rule.into(),
            change: change.into(),
            reason: reason.into(),
            at: now(),
        });
        self.write_toml("proposals.toml", &ProposalFile { proposal: all })?;
        Ok(true)
    }

    pub fn clear_proposals(&self, rule: &str) -> Result<()> {
        let mut all = self.proposals()?;
        let before = all.len();
        all.retain(|p| p.rule != rule);
        if all.len() != before {
            self.write_toml("proposals.toml", &ProposalFile { proposal: all })?;
        }
        Ok(())
    }

    // ---- flags ----

    pub fn flags(&self) -> Result<Flags> {
        self.read_toml("flags.toml")
    }

    pub fn write_flags(&self, flags: &Flags) -> Result<()> {
        self.write_toml("flags.toml", flags)
    }

    /// Forget everything about a rule (prune, demote).
    pub fn forget_rule(&self, rule: &str) -> Result<()> {
        self.clear_counter(rule)?;
        self.clear_pending(rule, None)?;
        self.clear_proposals(rule)
    }
}
