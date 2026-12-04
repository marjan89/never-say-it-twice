//! The store: `.claude/gate/` under the project root. See solution/docs/schema.md.
//!
//! Every write goes through one path: redaction of each field before it is
//! serialized (redacting serialized text could break its escaping), then a
//! locked atomic write (temp file in the target directory + rename).
//! Rule files are mirrored to a
//! shadow copy outside the project (operator decision D4), so a `git checkout`
//! or `rm` cannot quietly drop a rule or a promotion.

use crate::redact::Redactor;
use crate::schema::Rule;
use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::cell::OnceCell;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub const STORE_DIR: &str = ".claude/gate";
/// The line gate adds to the project's .gitignore.
pub const GITIGNORE_LINE: &str = ".claude/gate/state/";
const LOCK_TIMEOUT: Duration = Duration::from_secs(10);

pub const DEFAULT_CONFIG: &str = r#"# gate configuration. See solution/docs/schema.md in the gate plugin.
schema = 1
fail_mode = "closed"     # closed | open: a call gate cannot parse, to a binary that has rules
promote_after = 2        # violations before a soft rule becomes hard
"#;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FailMode {
    #[default]
    Closed,
    Open,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub schema: u32,
    #[serde(default)]
    pub fail_mode: FailMode,
    #[serde(default = "default_promote_after")]
    pub promote_after: u32,
    /// Where the managed block goes, relative to the project root. Unset:
    /// `./CLAUDE.md` or `./.claude/CLAUDE.md`, whichever the project keeps.
    #[serde(default)]
    pub claude_md: Option<String>,
}

fn default_promote_after() -> u32 {
    2
}

impl Default for Config {
    fn default() -> Config {
        Config {
            schema: 1,
            fail_mode: FailMode::Closed,
            promote_after: 2,
            claude_md: None,
        }
    }
}

/// A rule file that could not be loaded: never skipped silently.
#[derive(Debug, Clone)]
pub struct Broken {
    pub file: PathBuf,
    pub error: String,
}

#[derive(Debug, Default)]
pub struct Rules {
    pub rules: Vec<Rule>,
    pub broken: Vec<Broken>,
}

impl Rules {
    pub fn get(&self, id: &str) -> Option<&Rule> {
        self.rules.iter().find(|r| r.id == id)
    }

    /// The rule a command names: its full id, or a unique suffix of at least
    /// 8 hex digits (the short id CLAUDE.md shows). Fails loud otherwise,
    /// listing the candidates of an ambiguous suffix.
    pub fn find(&self, given: &str) -> Result<&Rule> {
        let given = given.trim().to_lowercase();
        if let Some(rule) = self.get(&given) {
            return Ok(rule);
        }
        let digits = given.chars().filter(|c| c.is_ascii_hexdigit()).count();
        if digits < 8 || !given.chars().all(|c| c.is_ascii_hexdigit() || c == '-') {
            bail!(
                "no rule with id {given} in .claude/gate/rules/ (give the full id or its last 8 or more hex digits)"
            );
        }
        let found: Vec<&Rule> = self
            .rules
            .iter()
            .filter(|r| r.id.ends_with(&given))
            .collect();
        match found.as_slice() {
            [one] => Ok(one),
            [] => bail!("no rule with id {given} in .claude/gate/rules/"),
            many => bail!(
                "{given} matches {} rules; give more of the id: {}",
                many.len(),
                many.iter()
                    .map(|r| r.id.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        }
    }

    /// One line per broken file, for loud messages.
    pub fn broken_report(&self) -> String {
        self.broken
            .iter()
            .map(|b| format!("{}: {}", b.file.display(), b.error))
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// What a dry run would have written or deleted.
#[derive(Debug, Clone)]
pub enum Planned {
    Write { path: PathBuf, text: String },
    Delete { path: PathBuf },
}

pub struct Store {
    pub root: PathBuf,
    pub dir: PathBuf,
    pub dry_run: bool,
    redactor: OnceCell<Redactor>,
    shadow: Option<PathBuf>,
    /// Whose rules the shadow holds: None = this repo's, Some(repo) = another
    /// repo's that once lived at this path (computed once, see shadow_owner).
    foreign: OnceCell<Option<String>>,
    /// The repo's root commit ids (repo_identity), read once.
    identity: OnceCell<Option<Vec<String>>>,
    /// Ask git whose shadow this is even when no restore is due
    /// (SessionStart and doctor set it; other hooks stay fast).
    pub check_identity: bool,
    lock: Option<File>,
    planned: std::cell::RefCell<Vec<Planned>>,
}

/// The project root: CLAUDE_PROJECT_DIR, else the git toplevel of `cwd`.
/// Never the raw cwd: a hook started in a subdirectory must find the same store.
pub fn project_root(cwd: Option<&Path>) -> Result<PathBuf> {
    if let Some(dir) = std::env::var_os("CLAUDE_PROJECT_DIR").filter(|d| !d.is_empty()) {
        let dir = PathBuf::from(dir);
        if !dir.is_dir() {
            bail!("CLAUDE_PROJECT_DIR={} is not a directory", dir.display());
        }
        return Ok(dir);
    }
    let cwd = match cwd {
        Some(c) => c.to_path_buf(),
        None => std::env::current_dir().context("current directory")?,
    };
    // Read from git's files, never by running git (hooks run no programs).
    let repo = crate::git::find(&cwd).ok_or_else(|| {
        anyhow!(
            "cannot find the project: CLAUDE_PROJECT_DIR is not set and {} is not inside a git repository",
            cwd.display()
        )
    })?;
    Ok(repo.toplevel)
}

/// Does `dir` hold a .toml file?
fn has_toml(dir: &Path) -> bool {
    fs::read_dir(dir)
        .map(|entries| {
            entries
                .filter_map(|e| e.ok())
                .any(|e| e.path().extension().is_some_and(|x| x == "toml"))
        })
        .unwrap_or(false)
}

/// The file next to the shadow's rules that names the repo they belong to.
fn shadow_meta(shadow: &Path) -> PathBuf {
    shadow.parent().unwrap_or(shadow).join("repo")
}

/// state/plugin-data: the CLAUDE_PLUGIN_DATA a hook last saw.
const PLUGIN_DATA_FILE: &str = "plugin-data";

/// The plugin data folder a hook recorded for this project, if any.
fn remembered_plugin_data(root: &Path) -> Option<PathBuf> {
    let file = root.join(STORE_DIR).join("state").join(PLUGIN_DATA_FILE);
    let text = fs::read_to_string(file).ok()?;
    let line = text.lines().next()?.trim();
    (!line.is_empty() && Path::new(line).is_absolute()).then(|| PathBuf::from(line))
}

impl Store {
    pub fn open(root: &Path) -> Store {
        let root = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
        let data = std::env::var_os("CLAUDE_PLUGIN_DATA")
            .filter(|d| !d.is_empty())
            .map(PathBuf::from)
            .or_else(|| remembered_plugin_data(&root));
        let shadow = data.map(|data| {
            let digest = hex::encode(Sha256::digest(root.to_string_lossy().as_bytes()));
            data.join("gate").join(digest).join("rules")
        });
        Store {
            dir: root.join(STORE_DIR),
            root,
            dry_run: false,
            redactor: OnceCell::new(),
            shadow,
            foreign: OnceCell::new(),
            identity: OnceCell::new(),
            check_identity: false,
            lock: None,
            planned: Default::default(),
        }
    }

    pub fn exists(&self) -> bool {
        self.dir.is_dir()
    }

    /// Does the shadow copy (D4) hold rules? Then a missing store was
    /// removed outside gate (`git clean -fdx`, `git stash -u`) and must be
    /// restored before anything is let through.
    /// Rules of another repo (see shadow_owner) do not count.
    pub fn shadow_has_rules(&self) -> bool {
        self.live_shadow().is_some_and(|shadow| has_toml(shadow))
    }

    /// The shadow copy, when it holds this repo's rules. A shadow of another
    /// repo is neither restored from nor written to until `gate prune`.
    fn live_shadow(&self) -> Option<&PathBuf> {
        self.shadow
            .as_ref()
            .filter(|_| self.foreign_shadow().is_none())
    }

    /// The shadow is keyed by the project's path, so a different repo at a
    /// reused path would find the old one's rules. Next to the rules gate
    /// keeps `repo`: the root commits of all refs of the repo that wrote them
    /// ("none" before the first commit). The shadow is this repo's when that
    /// set and the current one share a root. Returns the other repo's id
    /// (short) when they share none. A shadow without that file (an older
    /// gate) or written before the first commit counts as this repo's while
    /// the project still has rule files, and as another's when it has none.
    /// When git cannot tell (an error, a timeout) the shadow is trusted, and
    /// SessionStart and doctor say so.
    pub fn foreign_shadow(&self) -> Option<String> {
        self.foreign
            .get_or_init(|| {
                let shadow = self.shadow.as_ref()?;
                if !has_toml(shadow) {
                    return None;
                }
                // Asking git walks every ref: only at SessionStart, in
                // doctor, or when a restore is actually due.
                if !self.check_identity && !self.shadow_needs_restore() {
                    return None;
                }
                let saved: Vec<String> = fs::read_to_string(shadow_meta(shadow))
                    .unwrap_or_default()
                    .trim()
                    .split(',')
                    .filter(|id| !id.is_empty() && *id != "none")
                    .map(String::from)
                    .collect();
                // git could not tell (no git, a timeout): keep trusting the copy.
                let current = self.repo_identity()?;
                if saved.is_empty() {
                    // No commits then and none now: the same repo.
                    if current.is_empty() {
                        return None;
                    }
                    // Written before the first commit, or by an older gate.
                    return (!has_toml(&self.rules_dir())).then(|| "unknown".into());
                }
                if saved.iter().any(|id| current.contains(id)) {
                    return None;
                }
                Some(saved[0].chars().take(8).collect())
            })
            .clone()
    }

    /// The root commits of every ref (`git rev-list --max-parents=0 --all --reflog`),
    /// sorted: two sets that share a root are the same repo, so an orphan
    /// branch or a rewritten root keeps the old roots and stays the same
    /// repo, while an unrelated repo shares none. Empty before the first
    /// commit. None when git could not tell (an error or a timeout).
    pub fn repo_identity(&self) -> Option<Vec<String>> {
        self.identity.get_or_init(|| self.read_repo_identity()).clone()
    }

    /// git was asked for the repo's roots and could not tell.
    pub fn identity_unknown(&self) -> bool {
        matches!(self.identity.get(), Some(None))
    }

    /// Does the shadow hold a rule the project lacks, or a promotion the
    /// project's copy lost? Only then is a restore due.
    fn shadow_needs_restore(&self) -> bool {
        let Some(shadow) = &self.shadow else {
            return false;
        };
        let Ok(entries) = fs::read_dir(shadow) else {
            return false;
        };
        entries.filter_map(|e| e.ok()).map(|e| e.path()).any(|path| {
            if path.extension().is_none_or(|x| x != "toml") {
                return false;
            }
            let Some(saved) = fs::read_to_string(&path).ok().and_then(|t| Rule::from_toml(&t).ok()) else {
                return false;
            };
            match fs::read_to_string(self.rule_path(&saved.id)) {
                Err(_) => true,
                Ok(text) => {
                    saved.promotion.is_some()
                        && Rule::from_toml(&text).is_ok_and(|current| current.promotion.is_none())
                }
            }
        })
    }

    fn read_repo_identity(&self) -> Option<Vec<String>> {
        let args = ["rev-list", "--max-parents=0", "--all", "--reflog"];
        let out = crate::gitexec::run(&self.root, &args, crate::hooks::GIT_TIMEOUT).ok()?;
        if !out.status.success() {
            return None;
        }
        let mut ids: Vec<String> = String::from_utf8_lossy(&out.stdout)
            .lines()
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty())
            .collect();
        ids.sort();
        Some(ids)
    }

    /// Operator (`gate prune`): forget another repo's rules in the shadow.
    /// Returns how many rule copies were removed.
    pub fn clear_foreign_shadow(&self) -> Result<usize> {
        let (Some(shadow), Some(_)) = (&self.shadow, self.foreign_shadow()) else {
            return Ok(0);
        };
        let mut removed = 0;
        for entry in fs::read_dir(shadow).with_context(|| format!("reading {}", shadow.display()))? {
            let path = entry?.path();
            if path.extension().is_some_and(|x| x == "toml") {
                self.remove_file(&path)?;
                removed += 1;
            }
        }
        self.remove_file(&shadow_meta(shadow))?;
        Ok(removed)
    }

    /// The project uses gate: the store exists, or the shadow says it did.
    pub fn in_use(&self) -> bool {
        self.exists() || self.shadow_has_rules()
    }

    pub fn rules_dir(&self) -> PathBuf {
        self.dir.join("rules")
    }

    pub fn state_dir(&self) -> PathBuf {
        self.dir.join("state")
    }

    pub fn rule_path(&self, id: &str) -> PathBuf {
        self.rules_dir().join(format!("{id}.toml"))
    }

    pub fn has_shadow(&self) -> bool {
        self.shadow.is_some()
    }

    pub fn redactor(&self) -> Result<&Redactor> {
        if let Some(r) = self.redactor.get() {
            return Ok(r);
        }
        let r = Redactor::new(&self.root).context("loading the secret redactor")?;
        Ok(self.redactor.get_or_init(|| r))
    }

    /// Writes and deletions a dry run skipped, in order.
    pub fn planned(&self) -> Vec<Planned> {
        self.planned.borrow().clone()
    }

    /// Create what is missing, re-apply modes, gitignore the state. Idempotent.
    pub fn init(&mut self) -> Result<()> {
        if self.dry_run {
            return Ok(());
        }
        refuse_symlink(&self.dir)?;
        for dir in [self.dir.clone(), self.rules_dir(), self.state_dir()] {
            fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
        }
        self.lock()?;
        // gate's own fixed texts: nothing in them comes from outside.
        let config = self.dir.join("config.toml");
        if !config.exists() {
            self.write_file(&config, DEFAULT_CONFIG, Some(0o600))?;
        }
        let state_ignore = self.state_dir().join(".gitignore");
        if fs::read_to_string(&state_ignore).ok().as_deref() != Some("*\n") {
            self.write_file(&state_ignore, "*\n", Some(0o600))?;
        }
        self.gitignore_state()?;
        self.salt()?;
        self.remember_plugin_data()?;
        self.apply_modes()
    }

    /// Claude Code sets CLAUDE_PLUGIN_DATA for hooks but not for the agent's
    /// Bash tool, where `gate persist` and `gate violation` run. A hook keeps
    /// the folder in state/plugin-data so those commands use the same shadow
    /// copy: without it, a rule they delete (supersedes) would be restored
    /// from the shadow at the next hook.
    fn remember_plugin_data(&self) -> Result<()> {
        let Some(data) = std::env::var_os("CLAUDE_PLUGIN_DATA").filter(|d| !d.is_empty()) else {
            return Ok(());
        };
        let path = self.state_dir().join(PLUGIN_DATA_FILE);
        let text = format!("{}\n", PathBuf::from(data).display());
        if fs::read_to_string(&path).ok().as_deref() != Some(text.as_str()) {
            self.write_file(&path, &text, Some(0o600))?;
        }
        Ok(())
    }

    /// A random per-store salt mixed into every fingerprint, so a pending
    /// fingerprint cannot be matched against guessed commands. Created on
    /// first use in state/salt (600); gone with the state, which only resets
    /// pending denies.
    pub fn salt(&self) -> Result<String> {
        let path = self.state_dir().join("salt");
        if let Ok(salt) = fs::read_to_string(&path)
            && salt.trim().len() == 64
        {
            return Ok(salt.trim().to_string());
        }
        let mut bytes = [0u8; 32];
        std::io::Read::read_exact(&mut File::open("/dev/urandom")?, &mut bytes)
            .context("reading /dev/urandom for the fingerprint salt")?;
        let salt = hex::encode(bytes);
        // Not redacted: random hex can look like a key, and the salt is no secret
        // of the project's.
        self.write_file(&path, &format!("{salt}\n"), Some(0o600))?;
        Ok(salt)
    }

    /// sha256 of the salt and `parts`, hex: the only form in which call
    /// content reaches the store. `parts` must already be redacted.
    pub fn fingerprint(&self, parts: &[&str]) -> Result<String> {
        let mut hasher = Sha256::new();
        hasher.update(self.salt()?.as_bytes());
        for part in parts {
            hasher.update([0u8]);
            hasher.update(part.as_bytes());
        }
        Ok(hex::encode(hasher.finalize()))
    }

    fn gitignore_state(&self) -> Result<()> {
        let path = self.root.join(".gitignore");
        let text = fs::read_to_string(&path).unwrap_or_default();
        if text.lines().any(|l| l.trim() == GITIGNORE_LINE) {
            return Ok(());
        }
        let mut new = text;
        if !new.is_empty() && !new.ends_with('\n') {
            new.push('\n');
        }
        new.push_str(GITIGNORE_LINE);
        new.push('\n');
        self.write_project_file(&path, &new)
    }

    /// Take the advisory lock on `.lock` for the rest of this process.
    /// Waits up to 10 s, then fails loud rather than writing unlocked.
    pub fn lock(&mut self) -> Result<()> {
        if self.lock.is_some() || self.dry_run {
            return Ok(());
        }
        let path = self.dir.join(".lock");
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .mode(0o600)
            .open(&path)
            .with_context(|| format!("opening {}", path.display()))?;
        let start = Instant::now();
        loop {
            match fs4::FileExt::try_lock(&file) {
                Ok(()) => break,
                Err(fs4::TryLockError::WouldBlock) if start.elapsed() < LOCK_TIMEOUT => {
                    std::thread::sleep(Duration::from_millis(20))
                }
                Err(fs4::TryLockError::WouldBlock) => bail!(
                    "another gate process has held {} for {}s; nothing was written",
                    path.display(),
                    LOCK_TIMEOUT.as_secs()
                ),
                Err(fs4::TryLockError::Error(e)) => {
                    return Err(e).context(format!("locking {}", path.display()));
                }
            }
        }
        self.lock = Some(file);
        Ok(())
    }

    /// 700 on every directory and 600 on every file of the store (git does not
    /// keep modes). A symlink inside the store is refused: chmod would follow it.
    pub fn apply_modes(&self) -> Result<()> {
        if !self.exists() || self.dry_run {
            return Ok(());
        }
        set_modes(&self.dir)?;
        if let Some(shadow) = &self.shadow
            && let Some(project) = shadow.parent()
            && project.exists()
        {
            set_modes(project)?;
        }
        Ok(())
    }

    pub fn config(&self) -> Result<Config> {
        let path = self.dir.join("config.toml");
        let text = match fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Config::default()),
            Err(e) => return Err(e).context(format!("reading {}", path.display())),
        };
        let config: Config =
            toml::from_str(&text).with_context(|| format!("{} is not valid", path.display()))?;
        if config.schema != crate::schema::SCHEMA_VERSION {
            bail!(
                "{}: schema = {} is not supported",
                path.display(),
                config.schema
            );
        }
        if config.promote_after == 0 {
            bail!("{}: promote_after must be 1 or more", path.display());
        }
        Ok(config)
    }

    /// Every `rules/*.toml`. A file that does not parse, does not validate, or
    /// whose id differs from its file name is reported in `broken`.
    pub fn load_rules(&self) -> Result<Rules> {
        let mut out = Rules::default();
        let dir = self.rules_dir();
        let entries = match fs::read_dir(&dir) {
            Ok(e) => e,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(out),
            Err(e) => return Err(e).context(format!("reading {}", dir.display())),
        };
        let mut paths: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|e| e.path())).collect();
        paths.sort();
        for path in paths {
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            if name.starts_with('.') {
                continue;
            }
            if path.extension().and_then(|e| e.to_str()) != Some("toml") {
                out.broken.push(Broken {
                    file: path,
                    error: "not a .toml rule file".into(),
                });
                continue;
            }
            let text = match fs::read_to_string(&path) {
                Ok(t) => t,
                Err(e) => {
                    out.broken.push(Broken {
                        file: path,
                        error: e.to_string(),
                    });
                    continue;
                }
            };
            match Rule::from_toml(&text) {
                Ok(rule) if path.file_stem().and_then(|s| s.to_str()) == Some(rule.id.as_str()) => {
                    out.rules.push(rule)
                }
                Ok(rule) => out.broken.push(Broken {
                    file: path,
                    error: format!("id {:?} does not match the file name", rule.id),
                }),
                Err(e) => out.broken.push(Broken {
                    file: path,
                    error: e.to_string(),
                }),
            }
        }
        Ok(out)
    }

    /// The rule as TOML with every field redacted, checked to still validate
    /// with the same id. Returns the text and the redaction rules that hit.
    pub fn redacted_rule(&self, rule: &Rule) -> Result<(String, Vec<String>)> {
        rule.validate()
            .map_err(|e| anyhow!("rule {}: {e}", rule.id))?;
        let mut value = to_toml_value(rule).context("serializing the rule")?;
        let hits = self.redact_value(&mut value)?;
        let text = toml::to_string(&value).context("serializing the rule")?;
        let checked = Rule::from_toml(&text).map_err(|e| {
            anyhow!(
                "rule {}: redaction left an invalid rule ({e}); nothing was written",
                rule.id
            )
        })?;
        if checked.id != rule.id {
            bail!(
                "rule {}: redaction changed the rule id; nothing was written",
                rule.id
            );
        }
        Ok((text, hits))
    }

    /// Redact, write the rule and its shadow copy. Returns the redaction
    /// rules that hit.
    pub fn save_rule(&self, rule: &Rule) -> Result<Vec<String>> {
        let (text, hits) = self.redacted_rule(rule)?;
        self.write_file(&self.rule_path(&rule.id), &text, Some(0o600))?;
        if let Some(shadow) = self.live_shadow() {
            self.write_file(
                &shadow.join(format!("{}.toml", rule.id)),
                &text,
                Some(0o600),
            )?;
            self.mark_shadow_ours(shadow)?;
        }
        Ok(hits)
    }

    /// Replace secrets in the free-text strings of `value`, field by field:
    /// redacting serialized text could break its escaping. Table keys and
    /// the fields gate owns (GATE_OWNED) are never redacted: every .env
    /// value is redacted at any length, so a value like `active` or `why`
    /// would otherwise rewrite a status or a key and the store would stop
    /// loading.
    pub fn redact_value(&self, value: &mut toml::Value) -> Result<Vec<String>> {
        let redactor = self.redactor()?;
        let mut hits = vec![];
        redact_toml(redactor, value, None, &mut hits);
        hits.sort();
        hits.dedup();
        Ok(hits)
    }

    /// The redaction rules that hit a store file's text, field by field as a
    /// write would redact it: a .toml file per value, a .jsonl file per
    /// line. Text that does not parse is checked whole.
    pub fn secret_hits(&self, path: &Path, text: &str) -> Result<Vec<String>> {
        let redactor = self.redactor()?;
        let mut hits = vec![];
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
        match ext {
            "toml" => match toml::from_str::<toml::Table>(text) {
                Ok(table) => {
                    redact_toml(redactor, &mut toml::Value::Table(table), None, &mut hits)
                }
                Err(_) => hits = redactor.redact(text).hits,
            },
            "jsonl" => {
                for line in text.lines() {
                    match serde_json::from_str::<serde_json::Value>(line) {
                        Ok(mut v) => hits.extend(json_hits(redactor, &mut v)),
                        Err(_) => hits.extend(redactor.redact(line).hits),
                    }
                }
            }
            _ => hits = redactor.redact(text).hits,
        }
        hits.sort();
        hits.dedup();
        Ok(hits)
    }

    /// Delete a rule file and its shadow copy (a gate-made removal sticks).
    pub fn delete_rule(&self, id: &str) -> Result<()> {
        if let Some(shadow) = self.live_shadow() {
            self.remove_file(&shadow.join(format!("{id}.toml")))?;
        }
        self.remove_file(&self.rule_path(id))
    }

    /// Record this repo as the owner of the shadow's rules (see foreign_shadow).
    fn mark_shadow_ours(&self, shadow: &Path) -> Result<()> {
        let meta = shadow_meta(shadow);
        // Known roots only: asked at SessionStart, in doctor, for a restore,
        // or once for the first copy. Unknown (git failed) keeps the saved set.
        let ids = match self.identity.get() {
            Some(known) => known.clone(),
            None if !meta.exists() => self.repo_identity(),
            None => return Ok(()),
        };
        let Some(ids) = ids else {
            return Ok(());
        };
        let text = if ids.is_empty() {
            "none\n".to_string()
        } else {
            format!("{}\n", ids.join(","))
        };
        if fs::read_to_string(&meta).ok().as_deref() != Some(text.as_str()) {
            self.write_file(&meta, &text, Some(0o600))?;
        }
        Ok(())
    }

    /// D4: restore rules and promotions that disappeared outside gate, and
    /// bring the shadow up to date with every other change. Returns notices.
    /// A shadow of another repo is left alone (SessionStart reports it).
    pub fn sync_shadow(&self) -> Result<Vec<String>> {
        let Some(shadow) = self.live_shadow() else {
            return Ok(vec![]);
        };
        if self.dry_run {
            return Ok(vec![]);
        }
        let mut notices = vec![];
        let shadow_files = match fs::read_dir(shadow) {
            Ok(e) => e
                .filter_map(|e| e.ok().map(|e| e.path()))
                .collect::<Vec<_>>(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => vec![],
            Err(e) => return Err(e).context(format!("reading {}", shadow.display())),
        };
        for path in shadow_files {
            if path.extension().and_then(|e| e.to_str()) != Some("toml") {
                continue;
            }
            let text =
                fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
            let saved = match Rule::from_toml(&text) {
                Ok(r) => r,
                Err(e) => {
                    notices.push(format!(
                        "gate: shadow copy {} is unreadable ({e})",
                        path.display()
                    ));
                    continue;
                }
            };
            let tree = self.rule_path(&saved.id);
            if !tree.exists() {
                self.write_file(&tree, &text, Some(0o600))?;
                notices.push(format!(
                    "gate: restored rule [{}] \"{}\": it was removed outside gate. Only `gate prune` removes rules.",
                    saved.id, saved.rule
                ));
                continue;
            }
            let Ok(current) = fs::read_to_string(&tree) else {
                continue;
            };
            let Ok(mut current_rule) = Rule::from_toml(&current) else {
                continue;
            };
            if saved.promotion.is_some() && current_rule.promotion.is_none() {
                current_rule.promotion = saved.promotion.clone();
                self.save_rule(&current_rule)?;
                notices.push(format!(
                    "gate: restored the hard promotion of rule [{}] \"{}\": it was removed outside gate. \
                     Only `gate demote` removes a promotion.",
                    saved.id, saved.rule
                ));
            }
        }
        for rule in self.load_rules()?.rules {
            let copy = shadow.join(format!("{}.toml", rule.id));
            let saved = fs::read_to_string(&copy)
                .ok()
                .and_then(|t| Rule::from_toml(&t).ok());
            if saved.as_ref() != Some(&rule) {
                // A hand edit may hold a secret: the shadow gets the redacted form.
                let (text, _) = self.redacted_rule(&rule)?;
                self.write_file(&copy, &text, Some(0o600))?;
            }
        }
        if has_toml(shadow) {
            self.mark_shadow_ours(shadow)?;
        }
        Ok(notices)
    }

    /// Write a value as TOML (600), each field redacted before serializing.
    pub fn write_toml<T: Serialize>(&self, path: &Path, value: &T) -> Result<Vec<String>> {
        let mut value = to_toml_value(value).context("serializing state")?;
        let hits = self.redact_value(&mut value)?;
        let text = toml::to_string(&value).context("serializing state")?;
        self.write_file(path, &text, Some(0o600))?;
        Ok(hits)
    }

    /// Write values as JSON lines (600), each field redacted before serializing.
    pub fn write_json_lines<T: Serialize>(&self, path: &Path, items: &[T]) -> Result<()> {
        let redactor = self.redactor()?;
        let mut text = String::new();
        for item in items {
            let mut value = serde_json::to_value(item).context("serializing state")?;
            redact_json(redactor, &mut value);
            text.push_str(&serde_json::to_string(&value)?);
            text.push('\n');
        }
        self.write_file(path, &text, Some(0o600))
    }

    /// Write plain lines (600), each line redacted.
    pub fn write_lines(&self, path: &Path, lines: &[String]) -> Result<()> {
        let redactor = self.redactor()?;
        let text: String = lines
            .iter()
            .map(|l| format!("{}\n", redactor.redact(l).text))
            .collect();
        self.write_file(path, &text, Some(0o600))
    }

    /// Write a project file such as CLAUDE.md or .gitignore, keeping its mode
    /// (644 when new). The caller has redacted what gate adds; the rest of the
    /// file is the operator's own text and is not changed.
    pub fn write_project_file(&self, path: &Path, text: &str) -> Result<()> {
        // CLAUDE.md -> AGENTS.md is common: write the target, if it is ours.
        let is_link = fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink());
        if is_link {
            let target = fs::canonicalize(path)
                .with_context(|| format!("{} is a symlink gate cannot follow", path.display()))?;
            if !target.starts_with(&self.root) || target.starts_with(&self.dir) {
                bail!(
                    "{} is a symlink to {}, outside the project; gate does not write there",
                    path.display(),
                    target.display()
                );
            }
            return self.write_file(&target, text, None);
        }
        self.write_file(path, text, None)
    }

    /// Atomic write: a temp file in the target directory, then rename.
    /// `text` must already be redacted.
    fn write_file(&self, path: &Path, text: &str, mode: Option<u32>) -> Result<()> {
        if self.dry_run {
            self.planned.borrow_mut().push(Planned::Write {
                path: path.to_path_buf(),
                text: text.to_string(),
            });
            return Ok(());
        }
        let dir = path
            .parent()
            .ok_or_else(|| anyhow!("{} has no parent directory", path.display()))?;
        let private = dir.starts_with(&self.dir)
            || self
                .shadow
                .as_ref()
                .is_some_and(|s| dir.starts_with(s.parent().unwrap_or(s)));
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        if private {
            builder.mode(0o700);
        }
        builder
            .create(dir)
            .with_context(|| format!("creating {}", dir.display()))?;
        refuse_symlink(path)?;
        let mode = match mode {
            Some(m) => m,
            None => fs::metadata(path)
                .map(|m| m.permissions().mode() & 0o777)
                .unwrap_or(0o644),
        };
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let tmp = dir.join(format!(".{name}.gate-tmp-{}", std::process::id()));
        let result = (|| -> Result<()> {
            let mut file = OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(mode)
                .open(&tmp)
                .with_context(|| format!("creating {}", tmp.display()))?;
            file.write_all(text.as_bytes())?;
            file.sync_all()?;
            fs::set_permissions(&tmp, fs::Permissions::from_mode(mode))?;
            fs::rename(&tmp, path).with_context(|| format!("replacing {}", path.display()))?;
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        result
    }

    pub fn remove_file(&self, path: &Path) -> Result<()> {
        if self.dry_run {
            if path.exists() {
                self.planned.borrow_mut().push(Planned::Delete {
                    path: path.to_path_buf(),
                });
            }
            return Ok(());
        }
        match fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e).context(format!("deleting {}", path.display())),
        }
    }

    /// Path relative to the project root, for messages.
    pub fn rel<'a>(&self, path: &'a Path) -> std::borrow::Cow<'a, str> {
        path.strip_prefix(&self.root)
            .unwrap_or(path)
            .to_string_lossy()
    }
}

/// Fields whose values gate writes itself or checks against a fixed set
/// (ids, status words, levels, dates, session ids, tool names, enum values,
/// paths gate reads back): never redacted. Every other string is free text
/// and is redacted, so a new free-text field is safe by default. `who` and
/// `supersedes` can come from the agent unchecked, so they are free text.
const GATE_OWNED: [&str; 20] = [
    "schema",
    "id",
    "status",
    "status_at",
    "level",
    "at",
    "when",
    "last",
    "violations",
    "session",
    "message",
    "source",
    "tool",
    "tools",
    "event",
    "on",
    "transcript_path",
    "prompt_id",
    "fingerprint",
    "change",
];

fn gate_owned(key: Option<&str>) -> bool {
    key.is_some_and(|k| GATE_OWNED.contains(&k))
}

/// `key`: the table key the value sits under (an array passes its own down).
fn redact_toml(
    redactor: &Redactor,
    value: &mut toml::Value,
    key: Option<&str>,
    hits: &mut Vec<String>,
) {
    match value {
        toml::Value::String(s) if !gate_owned(key) => {
            let r = redactor.redact(s);
            hits.extend(r.hits);
            *s = r.text;
        }
        toml::Value::Array(items) => items
            .iter_mut()
            .for_each(|v| redact_toml(redactor, v, key, hits)),
        toml::Value::Table(table) => {
            for (k, v) in table.iter_mut() {
                redact_toml(redactor, v, Some(k), hits);
            }
        }
        _ => {}
    }
}

/// A value as a TOML table. `toml::Value::try_from` keeps serde's private
/// wrapper for dates (a `$__toml_private_datetime` table), so the value goes
/// through TOML text, where a date is a plain datetime again.
fn to_toml_value<T: Serialize>(value: &T) -> Result<toml::Value> {
    let text = toml::to_string(value)?;
    Ok(toml::Value::Table(toml::from_str::<toml::Table>(&text)?))
}

fn redact_json(redactor: &Redactor, value: &mut serde_json::Value) {
    json_hits(redactor, value);
}

/// As redact_toml: object keys and gate-owned fields stay as they are.
/// Returns the redaction rules that hit.
fn json_hits(redactor: &Redactor, value: &mut serde_json::Value) -> Vec<String> {
    fn walk(r: &Redactor, value: &mut serde_json::Value, key: Option<&str>, hits: &mut Vec<String>) {
        match value {
            serde_json::Value::String(s) if !gate_owned(key) => {
                let out = r.redact(s);
                hits.extend(out.hits);
                *s = out.text;
            }
            serde_json::Value::Array(items) => items.iter_mut().for_each(|v| walk(r, v, key, hits)),
            serde_json::Value::Object(map) => map
                .iter_mut()
                .for_each(|(k, v)| walk(r, v, Some(k), hits)),
            _ => {}
        }
    }
    let mut hits = vec![];
    walk(redactor, value, None, &mut hits);
    hits
}

fn refuse_symlink(path: &Path) -> Result<()> {
    if let Ok(meta) = fs::symlink_metadata(path)
        && meta.file_type().is_symlink()
    {
        bail!(
            "{} is a symlink; gate does not write through it",
            path.display()
        );
    }
    Ok(())
}

fn set_modes(dir: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(dir).with_context(|| format!("reading {}", dir.display()))?;
    if meta.file_type().is_symlink() {
        bail!("{} is a symlink; gate refuses to follow it", dir.display());
    }
    if meta.is_dir() {
        if meta.permissions().mode() & 0o777 != 0o700 {
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
        }
        for entry in fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))? {
            set_modes(&entry?.path())?;
        }
    } else if meta.permissions().mode() & 0o777 != 0o600 {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

/// Most entries `path_exists` looks at under one glob's literal prefix
/// before it gives up loudly.
const WALK_LIMIT: usize = 200_000;

/// Does anything in the project match a project-relative glob (or plain
/// path)? Decided from the filesystem, so a gitignored `.env` or `build/`
/// counts as present. A glob is matched against every file and directory
/// under its literal prefix (`src/legacy/**` walks src/legacy only); `.git`
/// is skipped and symlinks are not followed. Fails loud rather than guess.
pub fn path_exists(root: &Path, glob: &str) -> Result<bool> {
    if !glob.contains(['*', '?', '[', '{']) {
        return Ok(fs::symlink_metadata(root.join(glob)).is_ok());
    }
    let prefix: PathBuf = glob
        .split('/')
        .take_while(|part| !part.contains(['*', '?', '[', '{']))
        .collect();
    let base = root.join(&prefix);
    if !base.is_dir() {
        return Ok(false);
    }
    let matcher = globset::GlobBuilder::new(glob)
        .literal_separator(true)
        .build()
        .with_context(|| format!("glob {glob:?}"))?
        .compile_matcher();
    let mut stack = vec![base];
    let mut seen = 0usize;
    while let Some(dir) = stack.pop() {
        let entries = fs::read_dir(&dir)
            .with_context(|| format!("reading {} for {glob:?}", dir.display()))?;
        for entry in entries {
            let entry = entry?;
            seen += 1;
            if seen > WALK_LIMIT {
                bail!(
                    "more than {WALK_LIMIT} entries under {} to check {glob:?}; use a narrower glob",
                    prefix.display()
                );
            }
            let path = entry.path();
            let rel = path.strip_prefix(root).unwrap_or(&path);
            if matcher.is_match(rel) {
                return Ok(true);
            }
            let kind = entry.file_type()?;
            if kind.is_dir() && entry.file_name() != ".git" {
                stack.push(path);
            }
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ignored_files_exist_and_globs_walk_their_prefix() {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join(".gitignore"), ".env\n").unwrap();
        fs::write(d.path().join(".env"), "A=b\n").unwrap();
        fs::create_dir_all(d.path().join("src/ui")).unwrap();
        fs::write(d.path().join("src/ui/a.rs"), "").unwrap();
        assert!(path_exists(d.path(), ".env").unwrap());
        assert!(path_exists(d.path(), "src/ui/**").unwrap());
        assert!(path_exists(d.path(), "src/*/a.rs").unwrap());
        assert!(!path_exists(d.path(), "src/legacy/**").unwrap());
        assert!(!path_exists(d.path(), "*.yml").unwrap());
    }
}
