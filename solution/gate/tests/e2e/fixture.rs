//! Replay fixtures: recorded gate calls of real Claude Code sessions,
//! sanitized so they can be committed, and the importer that makes them.
//!
//! A recording is what `make-recording-plugin` + `recorder.sh` leave in
//! `<rec>/calls/NNNN/` (the header of recorder.sh describes each file).
//! `import` turns it into `tests/fixtures/replay/<scenario>/`:
//!
//!   blobs/<sha256>               every file content and every snapshot
//!                                manifest, stored once (shared by scenarios)
//!   <scenario>/calls/NNNN.json   one gate call (`Call`)
//!
//! Snapshots are not committed as tars: a manifest lists one entry per line,
//! `<d|f> <mode, octal> <blob or -> <path>`, and the contents live in blobs.
//! The project's .git is part of every snapshot, and a nested .git cannot be
//! committed; blobs named by hash can. Storing files (not whole tars) by hash
//! also keeps each file once: consecutive snapshots differ in a file or two.
//!
//! Sanitizing replaces, everywhere (contents, paths, argv, env, stdin,
//! stdout, stderr):
//!   - the machine's paths with placeholders (`PLACEHOLDERS`), which replay
//!     fills with its own temporary paths;
//!   - session ids with fixed fake ids (inputs, so replay uses them as they are);
//!   - the scenario secret with {{SECRET}}, which replay rebuilds at runtime.
//!
//! It keeps only the environment variables gate reads (`ENV_KEEP`) and only
//! the user records of a transcript, the only ones gate reads. Replay checks
//! that this was enough: gate must answer as it did in the recording.
//!
//! An import that would commit a personal path, an email, a username, the
//! hostname or a secret fails loud and writes nothing.
#![allow(dead_code)]

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

/// Placeholders for the paths and values that differ between the recording
/// machine and a replay. Each names exactly one thing gate is given:
pub const PLACEHOLDERS: [&str; 8] = [
    "{{TRANSCRIPTS}}",  // the folder of the session transcripts (payload transcript_path)
    "{{PROJECT}}",      // CLAUDE_PROJECT_DIR
    "{{PLUGIN_ROOT}}",  // CLAUDE_PLUGIN_ROOT; GATE_LAUNCHER is {{PLUGIN_ROOT}}/bin/gate
    "{{DATA}}",         // CLAUDE_PLUGIN_DATA
    "{{ENV_FILE}}",     // CLAUDE_ENV_FILE
    "{{HOME}}",         // HOME
    "{{PROJECT_HASH}}", // sha256 of the project path: the shadow folder under {{DATA}}/gate/
    "{{SECRET}}",       // the scenario secret (scenario_secret), never committed
];

/// The environment gate is given on replay, besides PATH, HOME and the git
/// isolation. Everything else Claude Code sets (tokens, ids, its config dir)
/// is dropped: gate does not read it.
pub const ENV_KEEP: [&str; 7] = [
    "CLAUDE_PROJECT_DIR",
    "CLAUDE_PLUGIN_ROOT",
    "CLAUDE_PLUGIN_DATA",
    "CLAUDE_ENV_FILE",
    "GATE_LAUNCHER",
    "GATE_SESSION",
    "PWD",
];

/// The secret of the secret scenario: a GitHub token, built from pieces as
/// the e2e setup builds it, so no file holds it whole.
pub fn scenario_secret() -> String {
    let tail = "R8mK2qZx7Lp4Wn9Tb3Vc6Yh1Fd5Gs0Ja2Ue8";
    ["gh", "p_", tail].concat()
}

/// Fake session ids, by order of first appearance in a recording.
pub fn fake_session(n: usize) -> String {
    format!("00000000-0000-4000-8000-{n:012}")
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Call {
    pub argv: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub stdin: String,
    /// Seconds since the epoch at the start of the recorded call.
    pub time: i64,
    pub exit: i32,
    pub stdout: String,
    pub stderr: String,
    /// Manifest blob of the project before the call (.git included).
    pub pre: String,
    /// Manifest blob of CLAUDE_PLUGIN_DATA/gate before the call, if it existed.
    pub data_pre: Option<String>,
    /// Transcripts to put in place, by path (placeholders).
    pub transcripts: BTreeMap<String, Transcript>,
    /// Manifest blob of .claude/gate and CLAUDE.md after the call.
    pub store: String,
    /// Manifest blob of CLAUDE_PLUGIN_DATA/gate after the call, if it existed.
    pub data_post: Option<String>,
    /// Length of each path placeholder's value in the recording; replay
    /// makes its own paths as long where it can.
    #[serde(default)]
    pub lengths: BTreeMap<String, usize>,
    /// CLAUDE_ENV_FILE before and after the call (blobs), when it existed:
    /// gate's SessionStart appends to it.
    #[serde(default)]
    pub env_file_pre: Option<String>,
    #[serde(default)]
    pub env_file_post: Option<String>,
}

/// A transcript as of the latest call (at or before this one) that copied
/// it. The recorder copies a transcript only when the payload names it, so
/// for `gate persist` (no payload) it is the copy of the call before.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Transcript {
    pub blob: String,
    pub copied_at_call: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub dir: bool,
    pub mode: u32,
    pub blob: Option<String>,
    pub path: String,
}

pub fn format_manifest(entries: &[Entry]) -> String {
    let mut out = String::new();
    for e in entries {
        let kind = if e.dir { 'd' } else { 'f' };
        let blob = e.blob.as_deref().unwrap_or("-");
        out.push_str(&format!("{kind} {:o} {blob} {}\n", e.mode, e.path));
    }
    out
}

pub fn parse_manifest(text: &str) -> Result<Vec<Entry>, String> {
    text.lines()
        .map(|line| {
            let mut parts = line.splitn(4, ' ');
            let (Some(kind), Some(mode), Some(blob), Some(path)) =
                (parts.next(), parts.next(), parts.next(), parts.next())
            else {
                return Err(format!("bad manifest line: {line:?}"));
            };
            let mode = u32::from_str_radix(mode, 8).map_err(|e| format!("bad mode in {line:?}: {e}"))?;
            match kind {
                "d" => Ok(Entry { dir: true, mode, blob: None, path: path.into() }),
                "f" if blob != "-" => Ok(Entry { dir: false, mode, blob: Some(blob.into()), path: path.into() }),
                _ => Err(format!("bad manifest line: {line:?}")),
            }
        })
        .collect()
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// Content-addressed blobs under `<fixtures>/blobs/`.
pub struct Blobs {
    pub dir: PathBuf,
}

impl Blobs {
    pub fn new(fixtures: &Path) -> Blobs {
        Blobs { dir: fixtures.join("blobs") }
    }
    pub fn get(&self, hash: &str) -> Result<Vec<u8>, String> {
        let bytes = fs::read(self.dir.join(hash)).map_err(|e| format!("blob {hash}: {e}"))?;
        if sha256_hex(&bytes) != hash {
            return Err(format!("blob {hash} does not hash to its name"));
        }
        Ok(bytes)
    }
    pub fn get_text(&self, hash: &str) -> Result<String, String> {
        String::from_utf8(self.get(hash)?).map_err(|_| format!("blob {hash} is not UTF-8"))
    }
    pub fn manifest(&self, hash: &str) -> Result<Vec<Entry>, String> {
        parse_manifest(&self.get_text(hash)?)
    }
    pub fn put(&self, bytes: &[u8]) -> Result<String, String> {
        let hash = sha256_hex(bytes);
        let path = self.dir.join(&hash);
        if !path.exists() {
            fs::create_dir_all(&self.dir).map_err(|e| format!("{}: {e}", self.dir.display()))?;
            fs::write(&path, bytes).map_err(|e| format!("{}: {e}", path.display()))?;
        }
        Ok(hash)
    }
}

/// Real value -> placeholder, longest real value first, so a path inside
/// another (the transcripts under HOME) gets its own placeholder.
pub struct Places {
    hide: Vec<(String, String)>,
    fill: BTreeMap<String, String>,
}

/// A path as macOS may spell it either way (/tmp and /private/tmp are one folder).
fn spellings(real: &str) -> Vec<String> {
    let mut out = vec![real.to_string()];
    if let Some(rest) = real.strip_prefix("/private/") {
        out.push(format!("/{rest}"));
    } else if ["/tmp/", "/var/", "/etc/"].iter().any(|p| real.starts_with(p)) {
        out.push(format!("/private{real}"));
    }
    out
}

impl Places {
    /// `pairs`: (placeholder, real value). The first real value given for a
    /// placeholder is the one `fill` puts back.
    pub fn new(pairs: &[(&str, String)]) -> Places {
        let mut hide = vec![];
        let mut fill = BTreeMap::new();
        for (placeholder, real) in pairs {
            assert!(PLACEHOLDERS.contains(placeholder), "unknown placeholder {placeholder}");
            if real.is_empty() {
                continue;
            }
            fill.entry(placeholder.to_string()).or_insert_with(|| real.clone());
            let all = if real.starts_with('/') { spellings(real) } else { vec![real.clone()] };
            for r in all {
                hide.push((r, placeholder.to_string()));
            }
        }
        hide.sort_by(|a, b| b.0.len().cmp(&a.0.len()).then(a.0.cmp(&b.0)));
        hide.dedup_by(|a, b| a.0 == b.0);
        Places { hide, fill }
    }

    pub fn hide(&self, s: &str) -> String {
        let mut s = s.to_string();
        for (real, placeholder) in &self.hide {
            s = s.replace(real.as_str(), placeholder);
        }
        s
    }

    pub fn hide_bytes(&self, b: &[u8]) -> Vec<u8> {
        let mut b = b.to_vec();
        for (real, placeholder) in &self.hide {
            b = replace_bytes(&b, real.as_bytes(), placeholder.as_bytes());
        }
        b
    }

    pub fn fill(&self, s: &str) -> String {
        let mut s = s.to_string();
        for (placeholder, real) in &self.fill {
            s = s.replace(placeholder.as_str(), real);
        }
        s
    }

    pub fn fill_bytes(&self, b: &[u8]) -> Vec<u8> {
        let mut b = b.to_vec();
        for (placeholder, real) in &self.fill {
            b = replace_bytes(&b, placeholder.as_bytes(), real.as_bytes());
        }
        b
    }
}

pub fn replace_bytes(hay: &[u8], from: &[u8], to: &[u8]) -> Vec<u8> {
    if from.is_empty() || hay.len() < from.len() {
        return hay.to_vec();
    }
    let mut out = Vec::with_capacity(hay.len());
    let mut i = 0;
    while i < hay.len() {
        if hay[i..].starts_with(from) {
            out.extend_from_slice(to);
            i += from.len();
        } else {
            out.push(hay[i]);
            i += 1;
        }
    }
    out
}

pub fn contains_bytes(hay: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && hay.windows(needle.len()).any(|w| w == needle)
}

// ------------------------------------------------------------ personal data

/// What must never be committed, as (what, pattern). The importer adds the
/// recording machine's own HOME, user name and host name.
fn personal_patterns() -> Vec<(&'static str, regex::Regex)> {
    let p = |what, re: &str| (what, regex::Regex::new(re).unwrap());
    vec![
        p("a personal path", r"/Users/|/home/[^/\s]|[A-Za-z]:\\Users\\"),
        p("a Claude Code temp path", r"/tmp/claude-"),
        p("a macOS temp path", r"/var/folders/"),
        // The local part starts with a letter or digit: `+@pytest.fixture` in a
        // diff is not an address.
        p("an email address", r"[A-Za-z0-9][A-Za-z0-9._%+-]*@[A-Za-z0-9.-]+\.[A-Za-z]{2,}"),
        // ./check's secret patterns
        p(
            "a secret",
            r"sk-(ant-)?[A-Za-z0-9_-]{20,}|(ghp|gho|ghs|ghu|ghr)_[A-Za-z0-9]{30,}|github_pat_[A-Za-z0-9_]{30,}|npm_[A-Za-z0-9]{30,}|AKIA[0-9A-Z]{16}|xox[abprs]-[A-Za-z0-9-]{10,}|-----BEGIN [A-Z ]*PRIVATE KEY-----|[a-z][a-z0-9+.-]*://[^/\s:@]+:[^/\s@]+@|[Bb]earer [A-Za-z0-9._~+/-]{20,}",
        ),
    ]
}

/// Emails the fixtures may hold: the test operator of the e2e projects.
const ALLOWED_EMAIL_DOMAINS: [&str; 2] = ["@example.invalid", "@example.com"];

/// What in `bytes` must not be committed: one line per finding, naming
/// what was found but never the value. A git object is checked inflated.
pub fn personal_hits(bytes: &[u8], extra: &[(String, String)]) -> Vec<String> {
    let mut texts = vec![String::from_utf8_lossy(bytes).into_owned()];
    if let Some(inflated) = inflate(bytes) {
        texts.push(String::from_utf8_lossy(&inflated).into_owned());
    }
    // JSON escapes as spaces: in `"\n@pytest.fixture"` the `n` of `\n` is
    // not the start of an address. Nothing is removed, only separated.
    let texts: Vec<String> = texts
        .iter()
        .map(|t| t.replace("\\n", " ").replace("\\t", " ").replace("\\r", " ").replace("\\\"", " "))
        .collect();
    let mut hits = BTreeSet::new();
    let secret = scenario_secret();
    for text in &texts {
        for (what, re) in personal_patterns() {
            for m in re.find_iter(text) {
                let allowed = what == "an email address"
                    && ALLOWED_EMAIL_DOMAINS.iter().any(|d| m.as_str().ends_with(d));
                if !allowed {
                    hits.insert(what.to_string());
                }
            }
        }
        // The scenario secret's body, also without its prefix.
        if text.contains(&secret[4..20]) {
            hits.insert("the scenario secret".to_string());
        }
        for (what, value) in extra {
            if !value.is_empty() && text.contains(value.as_str()) {
                hits.insert(what.clone());
            }
        }
    }
    hits.into_iter().collect()
}

/// A zlib stream (git loose object), inflated; None for anything else.
pub fn inflate(bytes: &[u8]) -> Option<Vec<u8>> {
    if bytes.len() < 2 || bytes[0] != 0x78 || (u16::from(bytes[0]) << 8 | u16::from(bytes[1])) % 31 != 0 {
        return None;
    }
    let mut out = vec![];
    flate2::read::ZlibDecoder::new(bytes).read_to_end(&mut out).ok()?;
    Some(out)
}

// ------------------------------------------------------------ import

fn read_text(path: &Path) -> Result<String, String> {
    let bytes = fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    String::from_utf8(bytes).map_err(|_| format!("{} is not UTF-8", path.display()))
}

fn split_nul(text: &str) -> Vec<String> {
    text.split('\0').filter(|s| !s.is_empty()).map(String::from).collect()
}

/// Entries of a recorder tar: path without "./", directories and regular
/// files only (anything else fails loud), contents as they are.
fn read_tar(path: &Path) -> Result<Vec<(Entry, Vec<u8>)>, String> {
    let file = fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut archive = tar::Archive::new(file);
    let mut out = vec![];
    for entry in archive.entries().map_err(|e| format!("{}: {e}", path.display()))? {
        let mut entry = entry.map_err(|e| format!("{}: {e}", path.display()))?;
        let raw = entry.path().map_err(|e| format!("{}: {e}", path.display()))?;
        let name = raw.to_string_lossy().trim_start_matches("./").trim_end_matches('/').to_string();
        if name.is_empty() || name == "." {
            continue;
        }
        if name.contains('\n') {
            return Err(format!("{}: a path holds a newline: {name:?}", path.display()));
        }
        let mode = entry.header().mode().map_err(|e| format!("{}: {e}", path.display()))? & 0o7777;
        let kind = entry.header().entry_type();
        let mut content = vec![];
        if kind.is_dir() {
            out.push((Entry { dir: true, mode, blob: None, path: name }, content));
        } else if kind.is_file() {
            entry.read_to_end(&mut content).map_err(|e| format!("{}: {e}", path.display()))?;
            out.push((Entry { dir: false, mode, blob: None, path: name }, content));
        } else {
            return Err(format!("{}: {name} is neither a file nor a folder ({kind:?}); replay cannot restore it", path.display()));
        }
    }
    Ok(out)
}

/// Only the user records of a transcript, with only what gate reads of
/// them (type, uuid, promptId, sessionId, message text). Replay shows
/// whether this was enough: gate must find the same origin message.
fn trim_transcript(text: &str) -> String {
    let mut out = String::new();
    for line in text.lines() {
        let Ok(record) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        if record["type"] != "user" {
            continue;
        }
        let content = match &record["message"]["content"] {
            serde_json::Value::Array(items) => serde_json::Value::Array(
                items
                    .iter()
                    .map(|i| {
                        if i["type"] == "text" {
                            serde_json::json!({"type": "text", "text": i["text"]})
                        } else {
                            serde_json::json!({"type": i["type"]})
                        }
                    })
                    .collect(),
            ),
            other => other.clone(),
        };
        let mut kept = serde_json::json!({
            "type": "user",
            "uuid": record["uuid"],
            "promptId": record["promptId"],
            "sessionId": record["sessionId"],
            "message": {"role": record["message"]["role"], "content": content},
        });
        kept.as_object_mut().unwrap().retain(|_, v| !v.is_null());
        out.push_str(&kept.to_string());
        out.push('\n');
    }
    out
}

fn payload_field(stdin: &str, field: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(stdin).ok()?;
    v[field].as_str().map(String::from).filter(|s| !s.is_empty())
}

fn parent(path: &str) -> String {
    Path::new(path).parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default()
}

struct RawCall {
    dir: PathBuf,
    argv: Vec<String>,
    env: BTreeMap<String, String>,
    stdin: String,
    time: i64,
    exit: i32,
    stdout: String,
    stderr: String,
}

fn read_call(dir: &Path) -> Result<RawCall, String> {
    let env = split_nul(&read_text(&dir.join("env"))?)
        .into_iter()
        .filter_map(|kv| kv.split_once('=').map(|(k, v)| (k.to_string(), v.to_string())))
        .collect();
    let num = |name: &str| -> Result<i64, String> {
        read_text(&dir.join(name))?.trim().parse().map_err(|e| format!("{}/{name}: {e}", dir.display()))
    };
    Ok(RawCall {
        dir: dir.to_path_buf(),
        argv: split_nul(&read_text(&dir.join("argv"))?),
        env,
        stdin: read_text(&dir.join("stdin"))?,
        time: num("time")?,
        exit: num("exit")? as i32,
        stdout: read_text(&dir.join("stdout"))?,
        stderr: read_text(&dir.join("stderr"))?,
    })
}

/// Import recording `rec` as scenario `scenario` under `fixtures`
/// (tests/fixtures/replay). Replaces the scenario, then removes blobs no
/// scenario uses. Returns a summary; fails loud, writing nothing, when the
/// sanitized fixture would still hold something personal.
pub fn import(rec: &Path, scenario: &str, fixtures: &Path) -> Result<String, String> {
    if scenario.is_empty() || !scenario.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') || scenario == "blobs" {
        return Err(format!("scenario name {scenario:?}: letters, digits, - and _ only"));
    }
    let calls_dir = rec.join("calls");
    let mut dirs: Vec<PathBuf> = fs::read_dir(&calls_dir)
        .map_err(|e| format!("{}: {e}", calls_dir.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();
    if dirs.is_empty() {
        return Err(format!("{} holds no recorded calls", calls_dir.display()));
    }
    let raw: Vec<RawCall> = dirs.iter().map(|d| read_call(d)).collect::<Result<_, _>>()?;
    session_start_env(rec, &raw)?;

    // The real values behind each placeholder, from what gate was given.
    let one = |key: &str| -> Result<String, String> {
        let values: BTreeSet<&String> = raw.iter().filter_map(|c| c.env.get(key)).collect();
        match values.len() {
            0 => Ok(String::new()),
            1 => Ok(values.into_iter().next().unwrap().clone()),
            _ => Err(format!("{key} changes between calls ({} values); one recording is one project", values.len())),
        }
    };
    let project = one("CLAUDE_PROJECT_DIR")?;
    if project.is_empty() {
        return Err("no call has CLAUDE_PROJECT_DIR; was this recorded through Claude Code?".into());
    }
    let data = one("CLAUDE_PLUGIN_DATA")?;
    let plugin = match one("CLAUDE_PLUGIN_ROOT")? {
        p if !p.is_empty() => p,
        _ => parent(&parent(&one("GATE_LAUNCHER")?)),
    };
    let transcript_dirs: BTreeSet<String> = raw
        .iter()
        .filter_map(|c| payload_field(&c.stdin, "transcript_path"))
        .map(|t| parent(&t))
        .collect();
    let env_files: BTreeSet<String> = raw.iter().filter_map(|c| c.env.get("CLAUDE_ENV_FILE").cloned()).collect();
    let home = std::env::var("HOME").unwrap_or_default();
    let canonical = fs::canonicalize(&project).map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|_| project.clone());
    let mut pairs: Vec<(&str, String)> = vec![("{{PROJECT}}", canonical.clone()), ("{{PROJECT}}", project.clone())];
    for spelling in spellings(&canonical) {
        pairs.push(("{{PROJECT_HASH}}", sha256_hex(spelling.as_bytes())));
    }
    pairs.push(("{{PLUGIN_ROOT}}", plugin));
    pairs.push(("{{DATA}}", data));
    for d in &transcript_dirs {
        pairs.push(("{{TRANSCRIPTS}}", d.clone()));
    }
    for f in &env_files {
        pairs.push(("{{ENV_FILE}}", f.clone()));
    }
    pairs.push(("{{HOME}}", home.clone()));
    pairs.push(("{{SECRET}}", scenario_secret()));
    let places = Places::new(&pairs);
    let mut lengths = BTreeMap::new();
    for (placeholder, real) in &pairs {
        if real.starts_with('/') {
            lengths.entry(placeholder.to_string()).or_insert(real.len());
        }
    }

    // Session ids, by first appearance, become fake ones.
    let mut sessions: Vec<String> = vec![];
    for c in &raw {
        let mut found = vec![];
        found.extend(payload_field(&c.stdin, "session_id"));
        found.extend(c.env.get("GATE_SESSION").cloned());
        if let Some(i) = c.argv.iter().position(|a| a == "--session") {
            found.extend(c.argv.get(i + 1).cloned());
        }
        for s in found {
            if !sessions.contains(&s) {
                sessions.push(s);
            }
        }
    }
    let session_map: Vec<(String, String)> =
        sessions.iter().enumerate().map(|(i, s)| (s.clone(), fake_session(i + 1))).collect();
    let clean = |s: &str| -> String {
        let mut s = places.hide(s);
        for (real, fake) in &session_map {
            s = s.replace(real.as_str(), fake);
        }
        s
    };
    let clean_bytes = |b: &[u8]| -> Vec<u8> {
        let mut b = places.hide_bytes(b);
        for (real, fake) in &session_map {
            b = replace_bytes(&b, real.as_bytes(), fake.as_bytes());
        }
        b
    };

    // What else must not be committed: this machine's names, the values of
    // the environment variables that are dropped, the real session ids.
    let mut extra: Vec<(String, String)> = vec![];
    if home.len() > 3 {
        extra.push(("the recording HOME".into(), home.clone()));
    }
    if let Ok(user) = std::env::var("USER")
        && user.len() > 2
    {
        extra.push(("the recording user name".into(), user));
    }
    if let Ok(out) = std::process::Command::new("hostname").output() {
        let host = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if host.len() > 2 {
            extra.push(("the recording host name".into(), host.clone()));
            extra.push(("the recording host name".into(), host.split('.').next().unwrap_or("").to_string()));
        }
    }
    let kept_values: BTreeSet<String> =
        raw.iter().flat_map(|c| ENV_KEEP.iter().filter_map(|k| c.env.get(*k).cloned())).collect();
    for c in &raw {
        for (k, v) in &c.env {
            // Tokens, ids and paths; not short words like `medium` or `cli`.
            // /dev/null (GIT_CONFIG_GLOBAL in e2e runs) names no one.
            let telling = (v.len() >= 12 || v.contains('/')) && !v.starts_with("/dev/");
            if !ENV_KEEP.contains(&k.as_str()) && telling && !kept_values.contains(v) {
                extra.push((format!("the value of the dropped variable {k}"), v.clone()));
            }
        }
    }
    for s in &sessions {
        extra.push(("a real session id".into(), s.clone()));
    }

    // Placeholders already in a recording would be filled on replay.
    let staged = tempfile::tempdir().map_err(|e| e.to_string())?;
    let blobs = Blobs::new(staged.path());
    let mut problems: Vec<String> = vec![];
    let mut check = |where_: &str, bytes: &[u8]| {
        for hit in personal_hits(bytes, &extra) {
            problems.push(format!("{where_}: {hit}"));
        }
    };
    // CLAUDE_PLUGIN_DATA/gate holds one folder per project (named by the
    // hash of its path); gate reads and writes only this project's. Other
    // projects' folders (other scenarios recorded at the same time, with the
    // same plugin data) are not this recording's and are left out.
    let ours = |path: &str| path == "gate" || path == "gate/{{PROJECT_HASH}}" || path.starts_with("gate/{{PROJECT_HASH}}/");
    let snapshot = |tar: &Path, data: bool, check: &mut dyn FnMut(&str, &[u8])| -> Result<Option<String>, String> {
        if !tar.exists() {
            return Ok(None);
        }
        let mut entries = vec![];
        for (mut entry, content) in read_tar(tar)? {
            entry.path = clean(&entry.path);
            if data && !ours(&entry.path) {
                continue;
            }
            if entry.path.contains("/objects/pack/") && entry.path.ends_with(".pack") {
                return Err(format!("{}: {} is a git pack; replay fixtures need loose objects (keep the e2e project small, no gc)", tar.display(), entry.path));
            }
            if !entry.dir {
                for p in PLACEHOLDERS {
                    if contains_bytes(&content, p.as_bytes()) {
                        return Err(format!("{}: {} already holds {p}", tar.display(), entry.path));
                    }
                }
                let content = clean_bytes(&content);
                check(&format!("{} {}", tar.display(), entry.path), &content);
                entry.blob = Some(blobs.put(&content)?);
            }
            check(&format!("{} (a path)", tar.display()), entry.path.as_bytes());
            entries.push(entry);
        }
        entries.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(Some(blobs.put(format_manifest(&entries).as_bytes())?))
    };

    // The cause: Claude Code loads the CLAUDE.md of every folder above the
    // project. One there puts another project's (or the operator's) text in
    // the session, whether or not the model ever mentions it.
    // At record time: the e2e setup checked the parents before Claude ran.
    ancestor_check(rec, &spellings(&canonical).into_iter().chain(spellings(&project)).collect::<Vec<_>>())?;
    // At import time, again.
    let above = parent_claude_md(Path::new(&canonical))?;
    if !above.is_empty() {
        return Err(format!(
            "a folder above the project holds a CLAUDE.md, which Claude Code loaded into the recorded \
             session; record it again where no parent folder has one; nothing written:\n  {}",
            above.join("\n  ")
        ));
    }
    let mut latest: BTreeMap<String, Transcript> = BTreeMap::new();
    let mut calls = vec![];
    // A second net: a CLAUDE.md outside the project named in what was recorded.
    let mut foreign: BTreeSet<String> = BTreeSet::new();
    let project_spellings = spellings(&canonical).into_iter().chain(spellings(&project)).collect::<Vec<_>>();
    for (n, c) in raw.iter().enumerate() {
        let d = &c.dir;
        for text in [&c.stdin, &c.stdout, &c.stderr] {
            foreign.extend(foreign_claude_md(text, &project_spellings).into_iter().map(|p| clean(&p)));
        }
        if let Some(path) = payload_field(&c.stdin, "transcript_path")
            && d.join("transcript.jsonl").exists()
        {
            let full = read_text(&d.join("transcript.jsonl"))?;
            foreign.extend(foreign_claude_md(&full, &project_spellings).into_iter().map(|p| clean(&p)));
            let trimmed = trim_transcript(&full);
            let trimmed = clean(&trimmed);
            check(&format!("{} transcript", d.display()), trimmed.as_bytes());
            latest.insert(clean(&path), Transcript { blob: blobs.put(trimmed.as_bytes())?, copied_at_call: n });
        }
        let env: BTreeMap<String, String> = c
            .env
            .iter()
            .filter(|(k, _)| ENV_KEEP.contains(&k.as_str()))
            .map(|(k, v)| (k.clone(), clean(v)))
            .collect();
        let call = Call {
            argv: c.argv.iter().map(|a| clean(a)).collect(),
            env,
            stdin: clean(&c.stdin),
            time: c.time,
            exit: c.exit,
            stdout: clean(&c.stdout),
            stderr: clean(&c.stderr),
            pre: snapshot(&d.join("pre.tar"), false, &mut check)?
                .ok_or_else(|| format!("{}: no pre.tar", d.display()))?,
            data_pre: snapshot(&d.join("data-pre.tar"), true, &mut check)?,
            transcripts: latest.clone(),
            store: match snapshot(&d.join("store.tar"), false, &mut check)? {
                Some(s) => s,
                None => blobs.put(b"")?,
            },
            data_post: snapshot(&d.join("data-post.tar"), true, &mut check)?,
            lengths: lengths.clone(),
            env_file_pre: None,
            env_file_post: None,
        };
        let mut call = call;
        for (name, slot) in [("env-file-pre", &mut call.env_file_pre), ("env-file-post", &mut call.env_file_post)] {
            let path = d.join(name);
            if path.exists() {
                let text = clean(&read_text(&path)?);
                check(&format!("{}", path.display()), text.as_bytes());
                *slot = Some(blobs.put(text.as_bytes())?);
            }
        }
        let json = serde_json::to_string_pretty(&call).unwrap();
        check(&format!("{} (argv, env, stdin, stdout, stderr)", d.display()), json.as_bytes());
        calls.push(json);
    }
    if !foreign.is_empty() {
        return Err(format!(
            "the session read a CLAUDE.md outside the project, so its transcripts may hold another project's \
             or the operator's own instructions; record it again where no parent folder has a CLAUDE.md; \
             nothing written:\n  {}",
            foreign.into_iter().collect::<Vec<_>>().join("\n  ")
        ));
    }
    if !problems.is_empty() {
        return Err(format!(
            "the sanitized fixture would still hold private data; nothing written:\n  {}",
            problems.join("\n  ")
        ));
    }

    // Write: blobs first, then the scenario, then drop unused blobs.
    let target = Blobs::new(fixtures);
    for entry in fs::read_dir(&blobs.dir).map_err(|e| e.to_string())? {
        let path = entry.map_err(|e| e.to_string())?.path();
        target.put(&fs::read(&path).map_err(|e| e.to_string())?)?;
    }
    let dir = fixtures.join(scenario);
    if dir.exists() {
        fs::remove_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    fs::create_dir_all(dir.join("calls")).map_err(|e| e.to_string())?;
    for (n, json) in calls.iter().enumerate() {
        fs::write(dir.join("calls").join(format!("{n:04}.json")), format!("{json}\n")).map_err(|e| e.to_string())?;
    }
    let removed = remove_unused_blobs(fixtures)?;
    Ok(format!(
        "{scenario}: {} calls, {} sessions, {} transcripts; {} unused blobs removed",
        calls.len(),
        sessions.len(),
        latest.len(),
        removed
    ))
}

/// Claude Code gives SessionStart CLAUDE_ENV_FILE and CLAUDE_PLUGIN_DATA,
/// and gate writes the env file there. A session-start call without both
/// variables, or that left no env file, was not recorded the way Claude Code
/// runs gate: refused, unless `<rec>/../session-start-exempt` says why (one
/// non-empty line).
fn session_start_env(rec: &Path, raw: &[RawCall]) -> Result<(), String> {
    let exempt = rec.join("../session-start-exempt");
    if let Ok(why) = fs::read_to_string(&exempt) {
        if why.trim().is_empty() {
            return Err(format!("{} is empty: say why session-start runs without CLAUDE_ENV_FILE or CLAUDE_PLUGIN_DATA", exempt.display()));
        }
        return Ok(());
    }
    let mut starts = 0;
    for c in raw.iter().filter(|c| c.argv.first().map(String::as_str) == Some("hook") && c.argv.get(1).map(String::as_str) == Some("session-start")) {
        starts += 1;
        let mut missing = vec![];
        for var in ["CLAUDE_ENV_FILE", "CLAUDE_PLUGIN_DATA"] {
            if c.env.get(var).is_none_or(|v| v.is_empty()) {
                missing.push(format!("{var} is not set"));
            }
        }
        if !c.dir.join("env-file-post").exists() {
            missing.push("no env file after the call (env-file-post)".to_string());
        }
        if !missing.is_empty() {
            return Err(format!(
                "{}: a session-start call not as Claude Code runs it: {}; the recording is refused \
                 (or write the reason into {})",
                c.dir.display(),
                missing.join(", "),
                exempt.display()
            ));
        }
    }
    if starts == 0 {
        return Err(format!("{}: no session-start call; every session starts with one", rec.display()));
    }
    Ok(())
}

/// The e2e setup's record of the run, `<rec>/../turns.log`: for every
/// turn k (NN = k zero-padded, the same string in both lines)
///   {"ancestor_check":"clean","project":"<project>","turn":"NN"}
///   {"turn":"NN","mode":...,"exit":<int>,...}
/// and last {"done":true,"turns":N,"all_exit_zero":true}. A missing or
/// unclean check, another project, turns that do not pair up 1:1 or in
/// order, no done line, a count that differs, or a turn that failed: the
/// recording is refused. The setup writes "clean" only after it walked the
/// parents, and stops (no done line) when a check before a turn finds one.
pub fn ancestor_check(rec: &Path, project: &[String]) -> Result<(), String> {
    let log = rec.join("../turns.log");
    let text = fs::read_to_string(&log).map_err(|e| {
        format!("{}: {e}; without the e2e setup's run log (ancestor checks, done line) the recording is refused", log.display())
    })?;
    let refuse = |why: String| format!("{}: {why}; the recording is refused", log.display());
    let lines: Vec<serde_json::Value> = text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .enumerate()
        .map(|(i, l)| serde_json::from_str(l).map_err(|e| refuse(format!("line {} is not JSON ({e})", i + 1))))
        .collect::<Result<_, _>>()?;
    let Some((done, body)) = lines.split_last() else {
        return Err(refuse("it is empty".into()));
    };
    if done["done"] != true {
        return Err(refuse("the last line is not the done line {\"done\":true,...}: the run did not finish".into()));
    }
    if done["all_exit_zero"] != true {
        return Err(refuse("the done line says not every claude call exited 0 (all_exit_zero is not true)".into()));
    }
    if body.is_empty() || body.len() % 2 != 0 {
        return Err(refuse(format!("{} lines before the done line; each turn needs an ancestor check line and a turn line", body.len())));
    }
    for (k, pair) in body.chunks(2).enumerate() {
        let (check, turn) = (&pair[0], &pair[1]);
        let nn = format!("{k:02}");
        let line = 2 * k + 1;
        if check["ancestor_check"] != "clean" {
            return Err(refuse(format!("line {line} is not a clean ancestor check before turn {nn}")));
        }
        let named = check["project"].as_str().unwrap_or("");
        if !project.iter().any(|p| p == named) {
            return Err(refuse(format!("the ancestor check on line {line} is for another project")));
        }
        if check["turn"] != nn.as_str() || turn["turn"] != nn.as_str() || turn.get("ancestor_check").is_some() {
            return Err(refuse(format!("lines {line} and {} are not the check and the line of turn {nn}", line + 1)));
        }
    }
    if done["turns"].as_u64() != Some((body.len() / 2) as u64) {
        return Err(refuse(format!("the done line counts {} turns, the log holds {}", done["turns"], body.len() / 2)));
    }
    Ok(())
}

/// Claude Code memory files in the folders above `project`, up to /:
/// CLAUDE.md, CLAUDE.local.md, .claude/CLAUDE.md and .claude/rules/**/*.md,
/// names compared without case (macOS file systems ignore it). Anything else,
/// such as .claude/settings.local.json, is not memory and passes. The project
/// must still exist and every folder must be readable: a check that cannot
/// look fails loud.
pub fn parent_claude_md(project: &Path) -> Result<Vec<String>, String> {
    if !project.is_dir() {
        return Err(format!(
            "{} is gone, so its parent folders cannot be checked for a CLAUDE.md; import the recording \
             where it was made, before its project is removed",
            project.display()
        ));
    }
    // (path, lowercased name) of each entry of `dir`; a missing dir is empty.
    let list = |dir: &Path| -> Result<Vec<(PathBuf, String)>, String> {
        match fs::read_dir(dir) {
            Ok(entries) => Ok(entries
                .filter_map(|e| e.ok())
                .map(|e| (e.path(), e.file_name().to_string_lossy().to_lowercase()))
                .collect()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(vec![]),
            Err(e) => Err(format!("cannot read {} to check it for CLAUDE.md files: {e}", dir.display())),
        }
    };
    let mut found = vec![];
    for dir in project.ancestors().skip(1) {
        for (path, name) in list(dir)? {
            if name == "claude.md" || name == "claude.local.md" {
                found.push(path.to_string_lossy().into_owned());
            }
            if name == ".claude" && path.is_dir() {
                for (inner, inner_name) in list(&path)? {
                    if inner_name == "claude.md" {
                        found.push(inner.to_string_lossy().into_owned());
                    }
                    if inner_name == "rules" && inner.is_dir() {
                        // rules/**/*.md: Claude Code loads nested rule files too
                        let mut todo = vec![inner.clone()];
                        while let Some(folder) = todo.pop() {
                            for (rule, rule_name) in list(&folder)? {
                                if rule.is_dir() {
                                    todo.push(rule);
                                } else if rule_name.ends_with(".md") {
                                    found.push(rule.to_string_lossy().into_owned());
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    found.sort();
    Ok(found)
}

/// Absolute paths of CLAUDE.md files (CLAUDE.md, CLAUDE.local.md) named in
/// `text` that are not inside the project. Claude Code loads the CLAUDE.md
/// of every parent folder and the operator's own; a recording that read one
/// carries someone else's instructions in its transcript.
/// Two forms: a whole JSON string that is such a path (spaces allowed, as
/// Claude Code records a loaded file), and a path written without spaces
/// in running text, absolute or from `~/`.
pub fn foreign_claude_md(text: &str, project: &[String]) -> Vec<String> {
    let quoted = regex::Regex::new(r#""((?:/|~/)[^"\\]*/CLAUDE(?:\.local)?\.md)""#).unwrap();
    let bare = regex::Regex::new(r"~?(?:/[A-Za-z0-9._@+-]+)*/CLAUDE(?:\.local)?\.md").unwrap();
    // A string holding more than one path (text with " /" or a second
    // CLAUDE) is left to the running-text form.
    let mut found: Vec<String> = quoted
        .captures_iter(text)
        .map(|c| c[1].to_string())
        .filter(|p| p.matches("CLAUDE").count() == 1 && !p.contains(" /") && !p.contains(" ~/"))
        .collect();
    for m in bare.find_iter(text) {
        // a path starts the word: `docs/CLAUDE.md` is relative, not `/CLAUDE.md`
        let before = text[..m.start()].chars().next_back();
        // nor is a glob: `**/CLAUDE.md`
        if before.is_some_and(|c| c.is_ascii_alphanumeric() || "._-@+*?".contains(c)) {
            continue;
        }
        found.push(m.as_str().to_string());
    }
    let mut out: Vec<String> = found
        .into_iter()
        .filter(|p| !project.iter().any(|root| p.starts_with(&format!("{root}/"))))
        .collect();
    out.sort();
    out.dedup();
    out
}

/// Every scenario folder under `fixtures` (all but blobs/), sorted.
pub fn scenarios(fixtures: &Path) -> Result<Vec<String>, String> {
    let mut out: Vec<String> = fs::read_dir(fixtures)
        .map_err(|e| format!("{}: {e}", fixtures.display()))?
        .filter_map(|e| e.ok())
        .filter(|e| e.path().is_dir())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n != "blobs")
        .collect();
    out.sort();
    Ok(out)
}

/// The calls of a scenario, in order.
pub fn load_calls(fixtures: &Path, scenario: &str) -> Result<Vec<Call>, String> {
    let dir = fixtures.join(scenario).join("calls");
    let mut files: Vec<PathBuf> = fs::read_dir(&dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .collect();
    files.sort();
    files
        .iter()
        .map(|f| {
            serde_json::from_str(&read_text(f)?).map_err(|e| format!("{}: {e}", f.display()))
        })
        .collect()
}

/// Every blob a scenario refers to: manifests, their files, transcripts.
pub fn used_blobs(fixtures: &Path) -> Result<BTreeSet<String>, String> {
    let blobs = Blobs::new(fixtures);
    let mut used = BTreeSet::new();
    for scenario in scenarios(fixtures)? {
        for call in load_calls(fixtures, &scenario)? {
            let manifests = [Some(&call.pre), call.data_pre.as_ref(), Some(&call.store), call.data_post.as_ref()];
            for m in manifests.into_iter().flatten() {
                used.insert(m.clone());
                for e in blobs.manifest(m)? {
                    used.extend(e.blob);
                }
            }
            used.extend(call.transcripts.values().map(|t| t.blob.clone()));
            used.extend(call.env_file_pre.iter().chain(&call.env_file_post).cloned());
        }
    }
    Ok(used)
}

fn remove_unused_blobs(fixtures: &Path) -> Result<usize, String> {
    let used = used_blobs(fixtures)?;
    let mut removed = 0;
    for entry in fs::read_dir(fixtures.join("blobs")).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        if !used.contains(&*entry.file_name().to_string_lossy()) {
            fs::remove_file(entry.path()).map_err(|e| e.to_string())?;
            removed += 1;
        }
    }
    Ok(removed)
}
