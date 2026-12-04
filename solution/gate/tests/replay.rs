//! Replay: every gate call recorded through tests/e2e/recorder.sh runs again
//! against this build of gate, and must give the same answer and leave the
//! same store. Scenarios: `SCENARIOS`. synthetic-hooks is not a Claude Code
//! session: it feeds tests/fixtures/hooks payloads through the real recorder
//! and launcher; the others are recordings of real Claude Code sessions.
//!
//! Each call is replayed on its own: the project as it was before the call
//! (.git included), the plugin data, the transcript, CLAUDE_ENV_FILE, then
//! gate with the recorded argv, stdin and environment (paths filled in), in
//! a cleared environment like tests/common. Compared: exit status, stdout
//! (JSON pretty-printed), stderr, .claude/gate, CLAUDE.md and .gitignore
//! after the call, CLAUDE_PLUGIN_DATA/gate after the call, with file modes,
//! and CLAUDE_ENV_FILE after the call: what the recorder keeps. Not
//! compared, because the recorder does not keep it: .claude/CLAUDE.md, a
//! CLAUDE.md symlink's target.
//!
//! The scenario secret ({{SECRET}}) must not be in the store or the plugin
//! data, recorded or replayed: that check stands on its own, whatever the
//! recording says. In stdout and stderr it is only compared with the recording.
//!
//! What may differ between the recording and a replay, and nothing else:
//!   - paths: compared as placeholders (fixture.rs, PLACEHOLDERS);
//!   - rule ids gate makes during the call (uuid v7 not in the call's
//!     inputs): numbered by first appearance, {{NEW_ID_n}}, and their short
//!     form (last 8 hex) {{NEW_ID_n_SHORT}}. A new id in one place and a
//!     different new id in another still differ;
//!   - timestamps gate writes during the call: a recorded timestamp matches
//!     a replayed one only at the same place, only when the recorded one lies
//!     in the recorded call's time window, its whole line is not a line of
//!     the call's inputs (a carried-over line keeps its timestamp), and the
//!     replayed one is in the replay's window and not in the call's inputs.
//!     Left open: a line gate rewrites with a fresh timestamp that happens to
//!     equal, to the second, the same line in the inputs fails falsely (loud);
//!   - the date of a new rule (CLAUDE.md shows `(who, date)`): only on a
//!     line that holds a {{NEW_ID_..}}, and only the day of the call. A date
//!     the operator wrote that equals the recording day, on such a line,
//!     would fail falsely on a later day (loud);
//!   - the fingerprint salt, only when this call created state/salt.
//!
//! gate has no clock override, so time cannot be fixed instead.
//!
//! Import a recording with tests/e2e/import-recording.

#[path = "e2e/fixture.rs"]
mod fixture;

use fixture::{Blobs, Call, Entry, Places};
use std::collections::BTreeSet;
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The scenarios the fixtures must hold, with their number of calls. One
/// missing, one extra, or a call count that differs fails the test: absence
/// must never read as "all replayed".
const SCENARIOS: [(&str, usize); 9] = [
    ("block", 27),
    ("clean", 28),
    ("end-stale", 32),
    ("learn", 28),
    ("pipefail", 14),
    ("remember", 27),
    ("scope", 36),
    ("secret", 18),
    ("synthetic-hooks", 15),
];

/// Committed fixtures stay small.
const MAX_FIXTURE_BYTES: u64 = 2 * 1024 * 1024;

/// A recorded call lasts at most this long (hook timeouts are 30 and 60 s).
const RECORDED_CALL_SECONDS: i64 = 120;

fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/replay")
}

fn uuid_v7() -> regex::Regex {
    regex::Regex::new(r"[0-9a-f]{8}-[0-9a-f]{4}-7[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}").unwrap()
}

fn timestamp() -> regex::Regex {
    regex::Regex::new(r"\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?(?:Z|[+-]\d{2}:\d{2})").unwrap()
}

fn epoch(ts: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(ts).ok().map(|t| t.timestamp())
}

fn day(epoch: i64) -> String {
    chrono::DateTime::from_timestamp(epoch, 0).unwrap().format("%Y-%m-%d").to_string()
}

/// One side of a comparison: what a call printed and left behind.
struct Side {
    text: String,
    /// When the call ran: [from, to] in seconds since the epoch.
    window: (i64, i64),
}

/// A file or folder of the store or the plugin data after a call.
struct Item {
    entry: Entry,
    content: Vec<u8>,
}

fn render_tree(title: &str, items: &mut [Item]) -> String {
    items.sort_by(|a, b| a.entry.path.cmp(&b.entry.path));
    let mut out = format!("--- {title}\n");
    for i in items.iter() {
        if i.entry.dir {
            out.push_str(&format!("== {} (folder {:o})\n", i.entry.path, i.entry.mode));
            continue;
        }
        out.push_str(&format!("== {} ({:o})\n", i.entry.path, i.entry.mode));
        match std::str::from_utf8(&i.content) {
            Ok(text) => {
                out.push_str(text);
                if !text.is_empty() && !text.ends_with('\n') {
                    out.push_str("\n(no newline at end)\n");
                }
            }
            Err(_) => out.push_str(&format!("<binary, {} bytes, sha256 {}>\n", i.content.len(), fixture::sha256_hex(&i.content))),
        }
    }
    out
}

fn render_output(exit: i32, stdout: &str, stderr: &str) -> String {
    let stdout = match serde_json::from_str::<serde_json::Value>(stdout.trim()) {
        Ok(json) if !stdout.trim().is_empty() => format!("{}\n", serde_json::to_string_pretty(&json).unwrap()),
        _ => stdout.to_string(),
    };
    format!("exit: {exit}\n--- stdout\n{stdout}--- stderr\n{stderr}")
}

/// CLAUDE_ENV_FILE after the call, when the call had one.
fn render_env_file(content: Option<&str>) -> String {
    match content {
        Some(text) => format!("--- env file\n{text}"),
        None => "--- env file: none\n".to_string(),
    }
}

/// What the recording says the call did, as text, and the files it left.
fn expected_side(blobs: &Blobs, call: &Call) -> Result<(String, Vec<Item>), String> {
    let mut text = render_output(call.exit, &call.stdout, &call.stderr);
    let items = |manifest: &str| -> Result<Vec<Item>, String> {
        blobs
            .manifest(manifest)?
            .into_iter()
            .map(|entry| {
                let content = match &entry.blob {
                    Some(b) => blobs.get(b)?,
                    None => vec![],
                };
                Ok(Item { entry, content })
            })
            .collect()
    };
    let mut store = items(&call.store)?;
    text.push_str(&render_tree("store", &mut store));
    if let Some(m) = &call.data_post {
        let mut data = items(m)?;
        text.push_str(&render_tree("plugin data", &mut data));
        store.extend(data);
    }
    let env_file = match &call.env_file_post {
        Some(b) => Some(blobs.get_text(b)?),
        None => None,
    };
    text.push_str(&render_env_file(env_file.as_deref()));
    Ok((text, store))
}

/// Err naming every file of the store or plugin data that holds the
/// scenario secret (as {{SECRET}}: contents are compared with placeholders).
fn persisted_secret<'a>(side: &str, items: impl IntoIterator<Item = &'a Item>) -> Result<(), String> {
    let found: Vec<&str> = items
        .into_iter()
        .filter(|i| fixture::contains_bytes(&i.content, b"{{SECRET}}"))
        .map(|i| i.entry.path.as_str())
        .collect();
    if found.is_empty() {
        return Ok(());
    }
    Err(format!("the scenario secret is persisted ({side}): {}", found.join(", ")))
}

/// `rel` under `base` and everything below it, as the recorder's tar has it.
fn walk(base: &Path, rel: &str, places: &Places, out: &mut Vec<Item>) -> Result<(), String> {
    let path = base.join(rel);
    let meta = fs::symlink_metadata(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mode = meta.permissions().mode() & 0o7777;
    let shown = places.hide(rel);
    if meta.is_dir() {
        out.push(Item { entry: Entry { dir: true, mode, blob: None, path: shown }, content: vec![] });
        let mut names: Vec<String> = fs::read_dir(&path)
            .map_err(|e| format!("{}: {e}", path.display()))?
            .map(|e| e.map(|e| e.file_name().to_string_lossy().into_owned()).map_err(|e| e.to_string()))
            .collect::<Result<_, _>>()?;
        names.sort();
        for name in names {
            walk(base, &format!("{rel}/{name}"), places, out)?;
        }
    } else if meta.is_file() {
        let content = places.hide_bytes(&fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?);
        out.push(Item { entry: Entry { dir: false, mode, blob: None, path: shown }, content });
    } else {
        return Err(format!("{} is neither a file nor a folder", path.display()));
    }
    Ok(())
}

/// Put a snapshot in place under `base`, placeholders filled in. Folder
/// modes are set last, deepest first, so a 500 folder can still be filled.
fn restore(blobs: &Blobs, manifest: &str, base: &Path, places: &Places) -> Result<(), String> {
    let entries = blobs.manifest(manifest)?;
    fs::create_dir_all(base).map_err(|e| e.to_string())?;
    for e in &entries {
        let path = base.join(places.fill(&e.path));
        if e.dir {
            fs::create_dir_all(&path).map_err(|err| format!("{}: {err}", path.display()))?;
        } else {
            fs::create_dir_all(path.parent().unwrap()).map_err(|err| err.to_string())?;
            let content = places.fill_bytes(&blobs.get(e.blob.as_deref().unwrap())?);
            fs::write(&path, content).map_err(|err| format!("{}: {err}", path.display()))?;
            fs::set_permissions(&path, fs::Permissions::from_mode(e.mode)).map_err(|err| err.to_string())?;
        }
    }
    let mut dirs: Vec<&Entry> = entries.iter().filter(|e| e.dir).collect();
    dirs.sort_by_key(|e| std::cmp::Reverse(e.path.matches('/').count()));
    for e in dirs {
        let path = base.join(places.fill(&e.path));
        fs::set_permissions(&path, fs::Permissions::from_mode(e.mode)).map_err(|err| err.to_string())?;
    }
    Ok(())
}

/// Rule ids gate made during the call: v7 uuids not among the inputs,
/// numbered by first appearance; their short form too. Two rules made in
/// the same millisecond may sort the other way on replay and fail falsely
/// (loud); one gate call saves at most one rule. The date of the
/// call, on a line that holds such an id: {{TODAY}}.
fn number_new_ids(text: &str, known: &BTreeSet<String>, window: (i64, i64)) -> String {
    let mut new: Vec<String> = vec![];
    for m in uuid_v7().find_iter(text) {
        let id = m.as_str().to_string();
        if !known.contains(&id) && !new.contains(&id) {
            new.push(id);
        }
    }
    let mut text = text.to_string();
    for (i, id) in new.iter().enumerate() {
        text = text.replace(id.as_str(), &format!("{{{{NEW_ID_{}}}}}", i + 1));
        text = text.replace(&id[id.len() - 8..], &format!("{{{{NEW_ID_{}_SHORT}}}}", i + 1));
    }
    let days: BTreeSet<String> = [day(window.0), day(window.1)].into();
    let date = regex::Regex::new(r"\b(\d{4}-\d{2}-\d{2})\b").unwrap();
    let mut out = String::new();
    for line in text.split_inclusive('\n') {
        if !line.contains("{{NEW_ID_") {
            out.push_str(line);
            continue;
        }
        let replaced = date.replace_all(line, |c: &regex::Captures| {
            let is_timestamp = line[c.get(1).unwrap().end()..].starts_with('T');
            if !is_timestamp && days.contains(&c[1]) { "{{TODAY}}".to_string() } else { c[1].to_string() }
        });
        out.push_str(&replaced);
    }
    out
}

/// A timestamp gate wrote during the call on this side.
fn fresh(ts: &str, window: (i64, i64), known: &BTreeSet<String>) -> bool {
    !known.contains(ts) && epoch(ts).is_some_and(|t| t >= window.0 && t <= window.1)
}

/// Compare the two sides. Ok, or the two texts to show in a diff.
fn compare(expected: &Side, actual: &Side, known_ts: &BTreeSet<String>, known_lines: &BTreeSet<String>) -> Result<(), (String, String)> {
    let re = timestamp();
    let split = |s: &str| -> (Vec<String>, Vec<String>) {
        let parts = re.split(s).map(String::from).collect();
        let stamps = re.find_iter(s).map(|m| m.as_str().to_string()).collect();
        (parts, stamps)
    };
    let (e_parts, e_ts) = split(&expected.text);
    let (a_parts, a_ts) = split(&actual.text);
    // Recorded: the window of the recorded call. A timestamp from the inputs
    // may sit in it too (same second), so its line decides: a line of the
    // inputs, unchanged, was carried over and keeps its timestamp.
    let recorded_fresh = |ts: &str| epoch(ts).is_some_and(|t| t >= expected.window.0 && t <= expected.window.1);
    let e_lines: Vec<&str> = re
        .find_iter(&expected.text)
        .map(|m| {
            let text = &expected.text;
            let from = text[..m.start()].rfind('\n').map_or(0, |i| i + 1);
            let to = text[m.end()..].find('\n').map_or(text.len(), |i| m.end() + i);
            text[from..to].trim()
        })
        .collect();
    if e_parts == a_parts {
        let all = e_ts.iter().zip(&a_ts).zip(&e_lines).all(|((e, a), line)| {
            e == a || (fresh(a, actual.window, known_ts) && recorded_fresh(e) && !known_lines.contains(*line))
        });
        if all {
            return Ok(());
        }
    }
    let show = |side: &Side, stamps_fresh: &dyn Fn(&str) -> bool| {
        re.replace_all(&side.text, |c: &regex::Captures| {
            if stamps_fresh(&c[0]) { "{{NOW}}".to_string() } else { c[0].to_string() }
        })
        .into_owned()
    };
    Err((
        show(expected, &|ts| !known_ts.contains(ts) && recorded_fresh(ts)),
        show(actual, &|ts| fresh(ts, actual.window, known_ts)),
    ))
}

/// Line diff (longest common subsequence), changed lines with 2 lines of context.
fn diff(expected: &str, actual: &str) -> String {
    let e: Vec<&str> = expected.lines().collect();
    let a: Vec<&str> = actual.lines().collect();
    let mut lcs = vec![vec![0u32; a.len() + 1]; e.len() + 1];
    for i in (0..e.len()).rev() {
        for j in (0..a.len()).rev() {
            lcs[i][j] = if e[i] == a[j] { lcs[i + 1][j + 1] + 1 } else { lcs[i + 1][j].max(lcs[i][j + 1]) };
        }
    }
    let mut lines: Vec<(char, &str)> = vec![];
    let (mut i, mut j) = (0, 0);
    while i < e.len() || j < a.len() {
        if i < e.len() && j < a.len() && e[i] == a[j] {
            lines.push((' ', e[i]));
            i += 1;
            j += 1;
        } else if j < a.len() && (i == e.len() || lcs[i][j + 1] >= lcs[i + 1][j]) {
            lines.push(('+', a[j]));
            j += 1;
        } else {
            lines.push(('-', e[i]));
            i += 1;
        }
    }
    let near = |k: usize| lines[k.saturating_sub(2)..(k + 3).min(lines.len())].iter().any(|l| l.0 != ' ');
    let mut out = String::from("(- recorded, + replayed)\n");
    let mut skipped = false;
    for (k, (mark, line)) in lines.iter().enumerate() {
        if near(k) {
            out.push_str(&format!("  {mark} {line}\n"));
            skipped = false;
        } else if !skipped {
            out.push_str("  ...\n");
            skipped = true;
        }
    }
    out
}

/// Everything the call was given, for the ids and timestamps it may carry over.
fn inputs(blobs: &Blobs, call: &Call) -> Result<String, String> {
    let mut all = format!("{:?}\n{:?}\n{}\n", call.argv, call.env, call.stdin);
    for m in [Some(&call.pre), call.data_pre.as_ref()].into_iter().flatten() {
        all.push_str(&blobs.get_text(m)?);
        for e in blobs.manifest(m)? {
            if let Some(b) = e.blob {
                all.push_str(&String::from_utf8_lossy(&blobs.get(&b)?));
            }
        }
    }
    for t in call.transcripts.values() {
        all.push_str(&blobs.get_text(&t.blob)?);
    }
    if let Some(b) = &call.env_file_pre {
        all.push_str(&blobs.get_text(b)?);
    }
    Ok(all)
}

/// Replay one recorded call. Err: a report naming the scenario, the call,
/// its argv, and a diff.
fn replay_call(fixtures: &Path, scenario: &str, n: usize, call: &Call, gate: &Path) -> Result<(), String> {
    let blobs = Blobs::new(fixtures);
    let what = format!("{scenario} call {n:04} (gate {})", call.argv.join(" "));
    let fail = |msg: String| format!("{what}: {msg}");

    let tmp = tempfile::tempdir().map_err(|e| fail(e.to_string()))?;
    let root = fs::canonicalize(tmp.path()).map_err(|e| fail(e.to_string()))?;
    // Each path as long as it was in the recording, when the temporary
    // folder allows: gate shortens long texts (a failed call to 300
    // characters), so where the cut falls depends on the paths' length.
    let path = |placeholder: &str, name: &str, file: &str| {
        let mut dir = root.join(name).to_string_lossy().into_owned();
        if let Some(&want) = call.lengths.get(placeholder) {
            while dir.len() + file.len() < want {
                dir.push('_');
            }
        }
        format!("{dir}{file}")
    };
    let project = path("{{PROJECT}}", "project", "");
    let plugin = path("{{PLUGIN_ROOT}}", "plugin", "");
    let data_dir = path("{{DATA}}", "data", "");
    let home = path("{{HOME}}", "home", "");
    let env_file = path("{{ENV_FILE}}", "env", "/hook.sh");
    let transcripts = path("{{TRANSCRIPTS}}", "transcripts", "");
    let places = Places::new(&[
        ("{{TRANSCRIPTS}}", transcripts.clone()),
        ("{{PROJECT}}", project.clone()),
        ("{{PROJECT_HASH}}", fixture::sha256_hex(project.as_bytes())),
        ("{{PLUGIN_ROOT}}", plugin.clone()),
        ("{{DATA}}", data_dir.clone()),
        ("{{ENV_FILE}}", env_file.clone()),
        ("{{HOME}}", home.clone()),
        ("{{SECRET}}", fixture::scenario_secret()),
    ]);
    let data_dir = PathBuf::from(data_dir);
    for dir in [format!("{plugin}/bin"), data_dir.to_string_lossy().into_owned(), parent_of(&env_file), home.clone(), transcripts] {
        fs::create_dir_all(&dir).map_err(|e| fail(format!("{dir}: {e}")))?;
    }
    restore(&blobs, &call.pre, Path::new(&project), &places).map_err(fail)?;
    if let Some(m) = &call.data_pre {
        restore(&blobs, m, &data_dir, &places).map_err(fail)?;
    }
    if let Some(b) = &call.env_file_pre {
        fs::write(&env_file, places.fill(&blobs.get_text(b).map_err(fail)?)).map_err(|e| fail(e.to_string()))?;
    }
    for (p, t) in &call.transcripts {
        let p = PathBuf::from(places.fill(p));
        fs::create_dir_all(p.parent().unwrap()).map_err(|e| fail(e.to_string()))?;
        fs::write(&p, places.fill(&blobs.get_text(&t.blob).map_err(fail)?)).map_err(|e| fail(e.to_string()))?;
    }

    let mut cmd = Command::new(gate);
    cmd.env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", &home)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1");
    for (k, v) in &call.env {
        cmd.env(k, places.fill(v));
    }
    let cwd = call.env.get("PWD").map(|p| places.fill(p)).filter(|p| Path::new(p).is_dir()).unwrap_or(project.clone());
    cmd.args(call.argv.iter().map(|a| places.fill(a)))
        .current_dir(&cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let start = chrono::Utc::now().timestamp();
    let mut child = cmd.spawn().map_err(|e| fail(format!("cannot run gate: {e}")))?;
    // gate may exit before reading stdin; the answer is what counts.
    let _ = child.stdin.take().unwrap().write_all(places.fill(&call.stdin).as_bytes());
    let out = child.wait_with_output().map_err(|e| fail(e.to_string()))?;
    let end = chrono::Utc::now().timestamp() + 1;

    let mut store = vec![];
    if project_has(&project, ".claude/gate") {
        walk(Path::new(&project), ".claude/gate", &places, &mut store).map_err(fail)?;
    }
    for file in ["CLAUDE.md", ".gitignore"] {
        if Path::new(&project).join(file).is_file() {
            walk(Path::new(&project), file, &places, &mut store).map_err(fail)?;
        }
    }
    let mut actual = render_output(
        out.status.code().unwrap_or(-1),
        &places.hide(&String::from_utf8_lossy(&out.stdout)),
        &places.hide(&String::from_utf8_lossy(&out.stderr)),
    );
    actual.push_str(&render_tree("store", &mut store));
    let mut data = vec![];
    if data_dir.join("gate").is_dir() {
        walk(&data_dir, "gate", &places, &mut data).map_err(fail)?;
        actual.push_str(&render_tree("plugin data", &mut data));
    }
    // Only when gate was given CLAUDE_ENV_FILE, as the recorder keeps it.
    let given_env_file = call.env.contains_key("CLAUDE_ENV_FILE");
    let env_now = match fs::read_to_string(&env_file) {
        Ok(text) if given_env_file => Some(places.hide(&text)),
        _ => None,
    };
    actual.push_str(&render_env_file(env_now.as_deref()));
    let (expected, recorded_items) = expected_side(&blobs, call).map_err(fail)?;
    // A persisted secret is never right, whatever the recording says.
    persisted_secret("recorded", &recorded_items).map_err(fail)?;
    persisted_secret("replayed", store.iter().chain(&data)).map_err(fail)?;

    let given = inputs(&blobs, call).map_err(fail)?;
    let known_ids: BTreeSet<String> = uuid_v7().find_iter(&given).map(|m| m.as_str().to_string()).collect();
    let known_ts: BTreeSet<String> = timestamp().find_iter(&given).map(|m| m.as_str().to_string()).collect();
    let known_lines: BTreeSet<String> = given.lines().map(|l| l.trim().to_string()).collect();
    let salt = salt_rule(&blobs, call).map_err(fail)?;
    let e_window = (call.time, call.time + RECORDED_CALL_SECONDS);
    let expected = Side { text: salt(&number_new_ids(&expected, &known_ids, e_window)), window: e_window };
    let actual = Side { text: salt(&number_new_ids(&actual, &known_ids, (start, end))), window: (start, end) };
    // REPLAY_SHOW=<scenario>/<call number> prints both sides as compared.
    if std::env::var("REPLAY_SHOW").is_ok_and(|v| v == format!("{scenario}/{n}")) {
        println!("=== {what}: recorded\n{}\n=== replayed\n{}", expected.text, actual.text);
    }
    compare(&expected, &actual, &known_ts, &known_lines).map_err(|(e, a)| fail(format!("replay differs from the recording\n{}", diff(&e, &a))))
}

fn parent_of(path: &str) -> String {
    Path::new(path).parent().unwrap().to_string_lossy().into_owned()
}

fn project_has(project: &str, rel: &str) -> bool {
    Path::new(project).join(rel).is_dir()
}

/// state/salt is 32 random bytes made on first use. Only when the call
/// created it (not in the project before) is its value {{NEW_SALT}}.
fn salt_rule(blobs: &Blobs, call: &Call) -> Result<impl Fn(&str) -> String, String> {
    const SALT: &str = ".claude/gate/state/salt";
    let existed = blobs.manifest(&call.pre)?.iter().any(|e| e.path == SALT);
    let re = regex::Regex::new(&format!(r"(?m)^(== {} \(600\)\n)[0-9a-f]{{64}}$", regex::escape(SALT))).unwrap();
    Ok(move |text: &str| if existed { text.to_string() } else { re.replace(text, "${1}{{NEW_SALT}}").into_owned() })
}

/// Replay every call of every scenario; Err lists each call that differs.
fn replay_all(fixtures: &Path, expected_scenarios: &[(&str, usize)], gate: &Path) -> Result<String, String> {
    let found = fixture::scenarios(fixtures)?;
    let want: Vec<String> = expected_scenarios.iter().map(|s| s.0.to_string()).collect();
    let missing: Vec<&String> = want.iter().filter(|s| !found.contains(s)).collect();
    let extra: Vec<&String> = found.iter().filter(|s| !want.contains(s)).collect();
    if !missing.is_empty() || !extra.is_empty() {
        return Err(format!(
            "fixtures/replay holds {} of {} expected scenarios; missing {missing:?}, not in SCENARIOS {extra:?}",
            want.len() - missing.len(),
            want.len()
        ));
    }
    let mut failures = vec![];
    let mut total = 0;
    let mut same = 0;
    for scenario in &found {
        let calls = fixture::load_calls(fixtures, scenario)?;
        let want = expected_scenarios.iter().find(|s| s.0 == scenario).unwrap().1;
        if calls.is_empty() {
            failures.push(format!("{scenario}: no recorded calls"));
        }
        if calls.len() != want {
            failures.push(format!("{scenario}: {} recorded calls, SCENARIOS expects {want}", calls.len()));
        }
        for (n, call) in calls.iter().enumerate() {
            total += 1;
            match replay_call(fixtures, scenario, n, call, gate) {
                Ok(()) => same += 1,
                Err(e) => failures.push(e),
            }
        }
    }
    let summary = format!("{same} of {total} recorded calls replayed the same, in {} scenarios", found.len());
    if failures.is_empty() { Ok(summary) } else { Err(format!("{summary}\n\n{}", failures.join("\n\n"))) }
}

/// This build of gate, the binary every test replays against.
fn this_gate() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_gate"))
}

#[test]
fn recorded_sessions_replay_the_same() {
    match replay_all(&fixtures(), &SCENARIOS, &this_gate()) {
        Ok(summary) => println!("{summary}"),
        Err(report) => panic!("{report}"),
    }
}

/// A local check only: REPLAY_GATE=<binary> replays the fixtures against
/// another build (e.g. the one a recording was made with). It never passes:
/// it fails with its result, naming the binary, so a green run can never
/// stand for another build than this one. Ignored by default, so CI counts
/// it as ignored, not as a pass; run with --ignored, REPLAY_GATE set.
#[test]
#[ignore = "local only: set REPLAY_GATE and run with --ignored"]
fn recorded_sessions_replay_with_another_gate() {
    let gate = std::env::var_os("REPLAY_GATE").expect("REPLAY_GATE=<gate binary> is not set");
    let gate = PathBuf::from(gate);
    let result = match replay_all(&fixtures(), &SCENARIOS, &gate) {
        Ok(summary) => summary,
        Err(report) => report,
    };
    panic!(
        "REPLAY_GATE is set: replayed against {}, NOT this build. This test fails on purpose so \
         the run cannot pass as a test of this build.\n{result}",
        gate.display()
    );
}

/// The pipefail scenario holds what it is for: SessionStart writes the
/// pipefail line into CLAUDE_ENV_FILE, and a piped test run that failed
/// (`... 2>&1 | tail -20`) reaches gate as a failure, exit code 1.
#[test]
fn pipefail_scenario_holds_the_failed_pipeline() {
    let calls = fixture::load_calls(&fixtures(), "pipefail").unwrap();
    let blobs = Blobs::new(&fixtures());
    let env = blobs.get_text(calls[0].env_file_post.as_ref().expect("session-start left an env file")).unwrap();
    assert_eq!(calls[0].argv, ["hook", "session-start"]);
    assert!(env.contains("set -o pipefail"), "{env}");
    let failed = &calls[3];
    assert_eq!(failed.argv, ["hook", "post-tool-use-failure"]);
    let payload: serde_json::Value = serde_json::from_str(&failed.stdin).unwrap();
    assert_eq!(payload["tool_input"]["command"], "python3 -m unittest discover -s tests -t . 2>&1 | tail -20");
    assert!(payload["error"].as_str().unwrap().starts_with("Exit code 1"), "{}", payload["error"]);
}

/// Replay covers redaction only if the secret reaches gate's write paths.
/// In synthetic-hooks it does: a failed call whose command and error hold
/// it, and a persist whose why holds it. The recorded store holds the
/// redaction markers there, and the inputs hold {{SECRET}}; with redaction
/// off, the replayed store would hold the secret and replay fails
/// ("the scenario secret is persisted (replayed)").
#[test]
fn synthetic_hooks_puts_the_secret_on_gates_write_paths() {
    let calls = fixture::load_calls(&fixtures(), "synthetic-hooks").unwrap();
    let blobs = Blobs::new(&fixtures());
    let store_text = |call: &Call, path: &str| -> String {
        let entries = blobs.manifest(&call.store).unwrap();
        let e = entries.iter().find(|e| e.path == path).unwrap_or_else(|| panic!("no {path}"));
        blobs.get_text(e.blob.as_ref().unwrap()).unwrap()
    };
    let failure = calls
        .iter()
        .position(|c| c.argv == ["hook", "post-tool-use-failure"] && c.stdin.contains("{{SECRET}}"))
        .expect("a failed call with the secret in its payload");
    let failures = store_text(&calls[failure], ".claude/gate/state/failures.jsonl");
    assert!(failures.contains("[REDACTED:github-pat]"), "{failures}");
    let persist = calls
        .iter()
        .position(|c| c.argv.first().map(String::as_str) == Some("persist") && c.stdin.contains("{{SECRET}}"))
        .expect("a persist with the secret in its rule");
    let rules: Vec<String> = blobs
        .manifest(&calls[persist].store)
        .unwrap()
        .iter()
        .filter(|e| e.path.starts_with(".claude/gate/rules/") && !e.dir)
        .map(|e| blobs.get_text(e.blob.as_ref().unwrap()).unwrap())
        .collect();
    assert!(rules.iter().any(|r| r.contains("[REDACTED:")), "{rules:?}");
    assert!(calls[persist].stderr.contains("redacted 1 secret"), "{}", calls[persist].stderr);
}

/// The learn scenario (gate 104e717) holds what it is for: the opening
/// probe (`ls; ...; cat CLAUDE.md 2>/dev/null`) failed but is no lesson, the
/// real test failure is, and Stop asks about that one failure only.
#[test]
fn learn_scenario_keeps_the_real_failure_and_drops_the_probe() {
    let calls = fixture::load_calls(&fixtures(), "learn").unwrap();
    let blobs = Blobs::new(&fixtures());
    let failures = |n: usize| -> String {
        let entries = blobs.manifest(&calls[n].store).unwrap();
        match entries.iter().find(|e| e.path == ".claude/gate/state/failures.jsonl") {
            Some(e) => blobs.get_text(e.blob.as_ref().unwrap()).unwrap(),
            None => String::new(),
        }
    };
    let payload = |n: usize| -> serde_json::Value { serde_json::from_str(&calls[n].stdin).unwrap() };
    assert_eq!(calls[3].argv, ["hook", "post-tool-use-failure"]);
    assert!(payload(3)["tool_input"]["command"].as_str().unwrap().starts_with("ls; "), "{}", payload(3));
    assert!(failures(3).trim().is_empty(), "the probe was recorded as a failure: {}", failures(3));
    assert_eq!(calls[7].argv, ["hook", "post-tool-use-failure"]);
    assert_eq!(failures(7).lines().count(), 1, "{}", failures(7));
    assert_eq!(calls[15].argv, ["hook", "stop"]);
    let stop: serde_json::Value = serde_json::from_str(&calls[15].stdout).unwrap();
    let reason = stop["reason"].as_str().unwrap();
    assert_eq!(stop["decision"], "block");
    assert_eq!(reason.matches("\n- Bash: ").count(), 1, "{reason}");
    assert!(!reason.contains("cat CLAUDE.md"), "{reason}");
}

#[test]
fn fixtures_hold_nothing_personal() {
    let mut hits = vec![];
    let mut files = 0;
    let mut stack = vec![fixtures()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            files += 1;
            for hit in fixture::personal_hits(&fs::read(&path).unwrap(), &[]) {
                hits.push(format!("{}: {hit}", path.strip_prefix(fixtures()).unwrap().display()));
            }
        }
    }
    assert!(files > 0, "no fixture files under {}", fixtures().display());
    assert!(hits.is_empty(), "{} of {files} fixture files hold private data:\n{}", hits.len(), hits.join("\n"));
}

#[test]
fn fixtures_are_small_and_every_blob_is_used() {
    let blobs_dir = fixtures().join("blobs");
    let used = fixture::used_blobs(&fixtures()).unwrap();
    let blobs = Blobs::new(&fixtures());
    let mut stored = BTreeSet::new();
    for entry in fs::read_dir(&blobs_dir).unwrap() {
        let name = entry.unwrap().file_name().to_string_lossy().into_owned();
        blobs.get(&name).unwrap(); // hashes to its name
        stored.insert(name);
    }
    let missing: Vec<_> = used.difference(&stored).collect();
    let unused: Vec<_> = stored.difference(&used).collect();
    assert!(missing.is_empty(), "{} of {} used blobs are missing: {missing:?}", missing.len(), used.len());
    assert!(unused.is_empty(), "{} of {} stored blobs are used by no call: {unused:?}", unused.len(), stored.len());
    let mut size = 0;
    let mut stack = vec![fixtures()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).unwrap() {
            let entry = entry.unwrap();
            if entry.path().is_dir() {
                stack.push(entry.path());
            } else {
                size += entry.metadata().unwrap().len();
            }
        }
    }
    assert!(size <= MAX_FIXTURE_BYTES, "fixtures/replay is {size} bytes, over {MAX_FIXTURE_BYTES}");
}

// ---------------------------------------------------------------- mutations
// The replay must notice a recording that differs from what gate does. Each
// test changes one thing in a copy of a fixture and requires a failure that
// names the scenario and the call.

const MUTANT: &str = "synthetic-hooks";

fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.path().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), &target).unwrap();
        }
    }
}

struct Mutant {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    calls: Vec<Call>,
}

fn mutant() -> Mutant {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("replay");
    copy_dir(&fixtures(), &root);
    let calls = fixture::load_calls(&root, MUTANT).unwrap();
    Mutant { _tmp: tmp, root, calls }
}

impl Mutant {
    /// The first call whose argv starts with `argv`.
    fn find(&self, argv: &[&str]) -> usize {
        self.calls
            .iter()
            .position(|c| c.argv.iter().zip(argv).filter(|(a, b)| a == *b).count() == argv.len())
            .unwrap_or_else(|| panic!("{MUTANT} has no call `gate {}`", argv.join(" ")))
    }
    fn replays(&self, n: usize) -> Result<(), String> {
        replay_call(&self.root, MUTANT, n, &self.calls[n], &this_gate())
    }
    /// Change `from` to `to` in the store file `path` the call left behind.
    fn edit_store(&mut self, n: usize, path: &str, edit: impl Fn(&str) -> String) {
        let blobs = Blobs::new(&self.root);
        let mut entries = blobs.manifest(&self.calls[n].store).unwrap();
        let e = entries.iter_mut().find(|e| e.path == path || (path.ends_with('/') && e.path.starts_with(path))).unwrap_or_else(|| panic!("no {path} in the store of call {n}"));
        let text = blobs.get_text(e.blob.as_ref().unwrap()).unwrap();
        let changed = edit(&text);
        assert_ne!(changed, text, "the edit changed nothing in {path}");
        e.blob = Some(blobs.put(changed.as_bytes()).unwrap());
        self.calls[n].store = blobs.put(fixture::format_manifest(&entries).as_bytes()).unwrap();
    }
}

fn assert_caught(result: Result<(), String>, n: usize, needle: &str) {
    let report = result.expect_err("replay accepted a recording that differs from what gate does");
    let call = format!("{MUTANT} call {n:04} (gate ");
    assert!(report.contains(&call), "the report does not name the call: {report}");
    assert!(report.contains(needle), "the report does not show {needle:?}: {report}");
}

#[test]
fn unchanged_mutant_replays() {
    let m = mutant();
    for n in 0..m.calls.len() {
        m.replays(n).unwrap();
    }
}

#[test]
fn replay_catches_a_different_answer() {
    let mut m = mutant();
    let n = m.find(&["hook", "pre-tool-use"]);
    let stdout = m.calls[n].stdout.replace("\"deny\"", "\"ask\"");
    assert_ne!(stdout, m.calls[n].stdout, "call {n} has no deny to change");
    m.calls[n].stdout = stdout;
    assert_caught(m.replays(n), n, "\"ask\"");
}

#[test]
fn replay_catches_a_different_exit() {
    let mut m = mutant();
    let n = m.find(&["persist"]);
    m.calls[n].exit = 1;
    assert_caught(m.replays(n), n, "- exit: 1");
}

#[test]
fn replay_catches_a_different_store() {
    let mut m = mutant();
    let n = m.find(&["persist"]);
    m.edit_store(n, ".claude/gate/rules/", |t| t.replace("Never force-push", "Never push"));
    assert_caught(m.replays(n), n, "Never push");
}

#[test]
fn replay_catches_a_missing_store_file() {
    let mut m = mutant();
    let n = m.find(&["persist"]);
    let blobs = Blobs::new(&m.root);
    let mut entries = blobs.manifest(&m.calls[n].store).unwrap();
    let before = entries.len();
    entries.retain(|e| !e.path.starts_with(".claude/gate/rules/"));
    assert!(entries.len() < before, "call {n} saved no rule");
    m.calls[n].store = blobs.put(fixture::format_manifest(&entries).as_bytes()).unwrap();
    assert_caught(m.replays(n), n, "+ == .claude/gate/rules/");
}

/// gate adds its state folder to the project's .gitignore on the first call.
#[test]
fn replay_catches_a_different_gitignore() {
    let mut m = mutant();
    let n = 0;
    m.edit_store(n, ".gitignore", |t| t.replace(".claude/gate/state/", ""));
    assert_caught(m.replays(n), n, "+ .claude/gate/state/");
}

/// CLAUDE_ENV_FILE is restored before the call and compared after it. gate
/// appends to it at SessionStart, so a recording that shows a line twice
/// (gate writing it twice) or no file at all differs.
#[test]
fn replay_catches_a_different_env_file() {
    let m = mutant();
    let n = m.find(&["hook", "session-start"]);
    m.replays(n).unwrap();
    let post = match &m.calls[n].env_file_post {
        Some(b) => Blobs::new(&m.root).get_text(b).unwrap(),
        None => String::new(),
    };
    // Each case on a fresh copy, its blobs written into that copy.
    let with = |pre: Option<String>, post: Option<String>| {
        let mut m = mutant();
        let blobs = Blobs::new(&m.root);
        m.calls[n].env_file_pre = pre.map(|t| blobs.put(t.as_bytes()).unwrap());
        m.calls[n].env_file_post = post.map(|t| blobs.put(t.as_bytes()).unwrap());
        m.replays(n)
    };
    // restored: what was in the file before stays, gate's lines follow
    let kept = "export KEPT_FROM_BEFORE=1\n";
    with(Some(kept.into()), Some(format!("{kept}{post}"))).unwrap();
    // a line twice
    let line = post.lines().next().unwrap_or("export KEPT_FROM_BEFORE=1").to_string();
    let pre = if post.is_empty() { Some(kept.to_string()) } else { None };
    let base = if post.is_empty() { kept.to_string() } else { post.clone() };
    assert_caught(with(pre, Some(format!("{base}{line}\n"))), n, &format!("- {line}"));
    // no file where gate leaves one, or a file where it leaves none
    let flipped = if m.calls[n].env_file_post.is_some() { None } else { Some("export X=1\n".to_string()) };
    assert_caught(with(None, flipped), n, "--- env file");
}

/// A recording whose store or plugin data holds the secret fails on its
/// own, even though gate would replay it the same way.
#[test]
fn replay_catches_a_persisted_secret() {
    let mut m = mutant();
    let n = m.find(&["persist"]);
    m.edit_store(n, ".claude/gate/rules/", |t| t.replace("Never force-push to main", "Never force-push to main with {{SECRET}}"));
    assert_caught(m.replays(n), n, "the scenario secret is persisted (recorded): .claude/gate/rules/");
    let mut m = mutant();
    let blobs = Blobs::new(&m.root);
    let data = m.calls[n].data_post.clone().expect("persist left plugin data");
    let mut entries = blobs.manifest(&data).unwrap();
    let e = entries.iter_mut().find(|e| e.path.contains("/rules/") && !e.dir).expect("a shadow rule");
    let text = blobs.get_text(e.blob.as_ref().unwrap()).unwrap();
    e.blob = Some(blobs.put(format!("{text}# {{{{SECRET}}}}\n").as_bytes()).unwrap());
    m.calls[n].data_post = Some(blobs.put(fixture::format_manifest(&entries).as_bytes()).unwrap());
    assert_caught(m.replays(n), n, "the scenario secret is persisted (recorded): gate/{{PROJECT_HASH}}/rules/");
}

#[test]
fn persisted_secret_names_the_file() {
    let item = |path: &str, content: &str| Item {
        entry: Entry { dir: false, mode: 0o600, blob: None, path: path.into() },
        content: content.as_bytes().to_vec(),
    };
    let items = [item("a", "x"), item("gate/b", "token {{SECRET}} here")];
    let err = persisted_secret("replayed", &items).unwrap_err();
    assert_eq!(err, "the scenario secret is persisted (replayed): gate/b");
    assert!(persisted_secret("replayed", &items[..1]).is_ok());
}

/// A timestamp the call carries over from its inputs must stay as it was,
/// even when the changed value lies in the call's own time window.
#[test]
fn replay_catches_a_changed_old_timestamp() {
    let mut m = mutant();
    let n = m.find(&["hook", "stop"]);
    // the last stop: the rule file was written by an earlier call
    let n = (n..m.calls.len()).rev().find(|&k| m.calls[k].argv == ["hook", "stop"]).unwrap();
    let call_time = m.calls[n].time;
    let old = std::cell::RefCell::new(String::new());
    m.edit_store(n, ".claude/gate/rules/", |t| {
        let found = timestamp().find(t).expect("the rule has a timestamp").as_str().to_string();
        assert!(epoch(&found).unwrap() <= call_time, "the rule's timestamp is not older than the call");
        let shifted = chrono::DateTime::from_timestamp(call_time + 1, 0).unwrap().format("%Y-%m-%dT%H:%M:%SZ").to_string();
        *old.borrow_mut() = found.clone();
        t.replacen(&found, &shifted, 1)
    });
    // replayed: the old timestamp, as it was
    let old = old.into_inner();
    assert_caught(m.replays(n), n, &format!("+ when = {old}"));
}

/// Two places that name the same new rule must still name the same rule.
#[test]
fn replay_catches_mismatched_new_ids() {
    let mut m = mutant();
    let n = m.find(&["persist"]);
    let id = uuid_v7().find(&m.calls[n].stdout).expect("persist printed the new id").as_str().to_string();
    let other = format!("{}{}", &id[..id.len() - 1], if id.ends_with('0') { '1' } else { '0' });
    m.calls[n].stdout = m.calls[n].stdout.replace(&id, &other);
    assert_caught(m.replays(n), n, "NEW_ID_2");
}

#[test]
fn replay_fails_on_a_missing_or_empty_scenario() {
    let m = mutant();
    for (scenario, _) in SCENARIOS.iter().filter(|s| s.0 != MUTANT) {
        fs::remove_dir_all(m.root.join(scenario)).unwrap();
    }
    let report = replay_all(&m.root, &[(MUTANT, 13), ("not-recorded", 1)], &this_gate()).unwrap_err();
    assert!(report.contains("missing [\"not-recorded\"]"), "{report}");
    let report = replay_all(&m.root, &[], &this_gate()).unwrap_err();
    assert!(report.contains("not in SCENARIOS [\"synthetic-hooks\"]"), "{report}");
    // one call fewer than expected
    let calls = m.root.join(MUTANT).join("calls");
    fs::remove_file(calls.join(format!("{:04}.json", m.calls.len() - 1))).unwrap();
    let report = replay_all(&m.root, &[(MUTANT, m.calls.len())], &this_gate()).unwrap_err();
    let want = format!("synthetic-hooks: {} recorded calls, SCENARIOS expects {}", m.calls.len() - 1, m.calls.len());
    assert!(report.contains(&want), "{report}");
    for f in fs::read_dir(&calls).unwrap() {
        fs::remove_file(f.unwrap().path()).unwrap();
    }
    let report = replay_all(&m.root, &[(MUTANT, m.calls.len())], &this_gate()).unwrap_err();
    assert!(report.contains("synthetic-hooks: no recorded calls"), "{report}");
    assert!(report.contains("0 of 0 recorded calls"), "{report}");
}

#[test]
fn personal_data_is_found() {
    let secret = fixture::scenario_secret();
    let home = ["/Us", "ers/someone/x"].concat();
    let email = ["someone", "@", "mail.test.org"].concat();
    let tmp = ["/private/tmp/cl", "aude-501/x"].concat();
    let cases: [(&str, &str); 5] = [
        (&home, "a personal path"),
        (&tmp, "a Claude Code temp path"),
        (&email, "an email address"),
        (&secret, "a secret"),
        (&secret[4..], "the scenario secret"),
    ];
    for (text, what) in cases {
        let hits = fixture::personal_hits(text.as_bytes(), &[]);
        assert!(hits.iter().any(|h| h == what), "{what} not found: {hits:?}");
    }
    assert!(fixture::personal_hits(b"operator@example.invalid {{PROJECT}}/x", &[]).is_empty());
    // a Python decorator in JSON or in a diff is not an address; one after an escape is
    assert!(fixture::personal_hits(br#""db\n\n@pytest.fixture(autouse=True)","+@pytest.fixture""#, &[]).is_empty());
    let escaped = format!(r#""note\n{email}""#);
    assert!(fixture::personal_hits(escaped.as_bytes(), &[]).iter().any(|h| h == "an email address"));
    // inside a git object
    let mut z = flate2::write::ZlibEncoder::new(vec![], flate2::Compression::default());
    z.write_all(format!("blob 20\0{home}").as_bytes()).unwrap();
    let hits = fixture::personal_hits(&z.finish().unwrap(), &[]);
    assert!(hits.iter().any(|h| h == "a personal path"), "not found in a git object: {hits:?}");
}

#[test]
fn foreign_claude_md_is_found() {
    let project = vec!["/r/project".to_string()];
    let text = r#"{"x":"/r/project/CLAUDE.md","y":"/r/CLAUDE.md","z":"/h/.claude/CLAUDE.md /r/project/sub/CLAUDE.local.md /r/projectx/CLAUDE.md"}"#;
    assert_eq!(fixture::foreign_claude_md(text, &project), ["/h/.claude/CLAUDE.md", "/r/CLAUDE.md", "/r/projectx/CLAUDE.md"]);
    // spaces inside a JSON string, ~/ in text; relative paths and the project are fine
    let text = r#"{"path":"/Volumes/My Disk/CLAUDE.md","inside":"/r/project/my dir/CLAUDE.md","t":"see ~/.claude/CLAUDE.md and docs/CLAUDE.md","glob":"**/CLAUDE.md"}"#;
    assert_eq!(fixture::foreign_claude_md(text, &project), ["/Volumes/My Disk/CLAUDE.md", "~/.claude/CLAUDE.md"]);
}

/// A minimal recording as recorder.sh leaves it: one call.
fn fake_recording(dir: &Path, transcript: &str) {
    let call = dir.join("rec/calls/0000");
    let project = dir.join("project");
    fs::create_dir_all(&call).unwrap();
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("README.md"), "x\n").unwrap();
    let project = project.to_string_lossy().into_owned();
    let tr = dir.join("t/s.jsonl").to_string_lossy().into_owned();
    fs::write(call.join("argv"), "hook\0session-start\0").unwrap();
    let data = dir.join("plugin data").to_string_lossy().into_owned();
    fs::write(call.join("env"), format!("CLAUDE_PROJECT_DIR={project}\0PWD={project}\0CLAUDE_PLUGIN_DATA={data}\0")).unwrap();
    let stdin = serde_json::json!({"session_id": "s1", "transcript_path": tr, "cwd": project, "hook_event_name": "SessionStart"});
    fs::write(call.join("stdin"), stdin.to_string()).unwrap();
    for (name, text) in [("stdout", ""), ("stderr", ""), ("exit", "0\n"), ("time", "1796400000\n")] {
        fs::write(call.join(name), text).unwrap();
    }
    fs::write(call.join("transcript.jsonl"), transcript).unwrap();
    let env_file = dir.join("session-env/hook.sh").to_string_lossy().into_owned();
    fs::create_dir_all(dir.join("session-env")).unwrap();
    fs::write(call.join("env"), format!("{}CLAUDE_ENV_FILE={env_file}\0", fs::read_to_string(call.join("env")).unwrap())).unwrap();
    fs::write(call.join("env-file-post"), "set -o pipefail\n").unwrap();
    // two turns, each after its ancestor check, then the done line (builder-live's run-scenario)
    let mut log = String::new();
    for nn in ["00", "01"] {
        log.push_str(&format!("{}\n", serde_json::json!({"ancestor_check": "clean", "project": project, "turn": nn})));
        log.push_str(&format!("{}\n", serde_json::json!({"turn": nn, "mode": "new", "exit": 0})));
    }
    log.push_str("{\"done\":true,\"turns\":2,\"all_exit_zero\":true}\n");
    fs::write(dir.join("turns.log"), log).unwrap();
    let mut tar = tar::Builder::new(fs::File::create(call.join("pre.tar")).unwrap());
    tar.append_dir_all(".", &project).unwrap();
    tar.finish().unwrap();
    // gate's state/plugin-data names CLAUDE_PLUGIN_DATA, a path under HOME
    let state = dir.join("store/.claude/gate/state");
    fs::create_dir_all(&state).unwrap();
    fs::write(state.join("plugin-data"), format!("{data}\n")).unwrap();
    let mut tar = tar::Builder::new(fs::File::create(call.join("store.tar")).unwrap());
    tar.append_dir_all(".claude/gate", dir.join("store/.claude/gate")).unwrap();
    tar.finish().unwrap();
}

#[test]
fn import_refuses_a_session_that_read_a_foreign_claude_md() {
    let tmp = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(tmp.path()).unwrap();
    let outside = root.join("CLAUDE.md").to_string_lossy().into_owned();
    let line = serde_json::json!({"type": "attachment", "path": outside}).to_string();
    fake_recording(&root, &format!("{line}\n"));
    let fixtures = root.join("fixtures");
    let err = fixture::import(&root.join("rec"), "fake", &fixtures).unwrap_err();
    assert!(err.contains("read a CLAUDE.md outside the project"), "{err}");
    assert!(!fixtures.join("fake").exists(), "a refused import wrote the scenario");
}

/// The cause, not the symptom: a CLAUDE.md above the project is refused
/// even when nothing recorded mentions it.
#[test]
fn import_refuses_a_project_below_a_claude_md() {
    let tmp = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(tmp.path()).unwrap();
    fake_recording(&root, "");
    fs::write(root.join("CLAUDE.md"), "another project's instructions\n").unwrap();
    let fixtures = root.join("fixtures");
    let err = fixture::import(&root.join("rec"), "fake", &fixtures).unwrap_err();
    assert!(err.contains("a folder above the project holds a CLAUDE.md"), "{err}");
    assert!(err.contains(&root.join("CLAUDE.md").to_string_lossy().into_owned()), "{err}");
    assert!(!fixtures.join("fake").exists(), "a refused import wrote the scenario");
}

/// Every memory file form above the project is refused, whatever its case;
/// a .claude folder holding only settings is not memory and passes.
#[test]
fn parent_memory_files_are_found_and_settings_pass() {
    let tmp = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(tmp.path()).unwrap();
    let project = root.join("a/b/project");
    fs::create_dir_all(&project).unwrap();
    fs::create_dir_all(root.join("a/.claude")).unwrap();
    fs::write(root.join("a/.claude/settings.local.json"), "{}").unwrap();
    assert_eq!(fixture::parent_claude_md(&project).unwrap(), Vec::<String>::new(), "settings alone are not memory");
    let forms = ["a/b/claude.md", "a/Claude.Local.MD", "a/.claude/CLAUDE.md", "a/.claude/rules/style.md", "a/.claude/rules/x/y/deep.md", "a/.Claude/Rules/X.MD"];
    for form in forms {
        let path = root.join(form);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "x\n").unwrap();
        let found = fixture::parent_claude_md(&project).unwrap();
        assert!(!found.is_empty(), "{form} not found");
        fs::remove_file(&path).unwrap();
        if form.contains("/.Claude/") {
            fs::remove_dir_all(root.join("a/.Claude")).unwrap();
        }
    }
    // a non-memory file in rules/ is not memory either
    fs::create_dir_all(root.join("a/.claude/rules")).unwrap();
    fs::write(root.join("a/.claude/rules/notes.txt"), "x").unwrap();
    assert_eq!(fixture::parent_claude_md(&project).unwrap(), Vec::<String>::new());
}

/// The e2e setup's run log must show a clean ancestor check before every
/// turn, for this project, and a done line saying every turn exited 0.
#[test]
fn import_refuses_a_recording_without_a_complete_run_log() {
    let tmp = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(tmp.path()).unwrap();
    fake_recording(&root, "");
    let log = root.join("turns.log");
    let good = fs::read_to_string(&log).unwrap();
    let lines: Vec<&str> = good.lines().collect();
    assert_eq!(lines.len(), 5, "two turns and the done line: {good}");
    let join = |l: &[&str]| l.join("\n") + "\n";
    let cases = [
        ("missing done", join(&lines[..4]), "the run did not finish"),
        ("all_exit_zero false", good.replace("\"all_exit_zero\":true", "\"all_exit_zero\":false"), "all_exit_zero is not true"),
        ("missing per-turn check", join(&[lines[0], lines[1], lines[3], lines[4]]), "each turn needs an ancestor check"),
        ("check not clean", good.replacen("\"clean\"", "\"skipped\"", 1), "not a clean ancestor check before turn 00"),
        ("other project", good.replacen("/project\"", "/elsewhere\"", 1), "for another project"),
        ("turns do not pair", join(&[lines[0], lines[3], lines[2], lines[1], lines[4]]), "are not the check and the line of turn 00"),
        ("count differs", good.replace("\"turns\":2", "\"turns\":3"), "the done line counts 3 turns, the log holds 2"),
        ("not JSON", good.replacen('{', "x{", 1), "line 1 is not JSON"),
    ];
    for (what, text, needle) in cases {
        fs::write(&log, text).unwrap();
        let err = fixture::import(&root.join("rec"), "fake", &root.join("fixtures")).unwrap_err();
        assert!(err.contains(needle), "{what}: {err}");
    }
    fs::remove_file(&log).unwrap();
    let err = fixture::import(&root.join("rec"), "fake", &root.join("fixtures")).unwrap_err();
    assert!(err.contains("without the e2e setup's run log"), "{err}");
    assert!(!root.join("fixtures/fake").exists(), "a refused import wrote the scenario");
    fs::write(&log, good).unwrap();
    fixture::import(&root.join("rec"), "fake", &root.join("fixtures")).unwrap();
}

/// session-start runs with CLAUDE_ENV_FILE and CLAUDE_PLUGIN_DATA and leaves
/// an env file, as under Claude Code; otherwise refused unless declared.
#[test]
fn import_refuses_a_session_start_without_env_file_or_plugin_data() {
    type BreakIt = fn(&Path);
    let cases: [(&str, BreakIt); 3] = [
        ("CLAUDE_ENV_FILE is not set", |call| {
            let env = fs::read_to_string(call.join("env")).unwrap();
            let kept: Vec<&str> = env.split('\0').filter(|kv| !kv.starts_with("CLAUDE_ENV_FILE=")).collect();
            fs::write(call.join("env"), kept.join("\0")).unwrap();
        }),
        ("CLAUDE_PLUGIN_DATA is not set", |call| {
            let env = fs::read_to_string(call.join("env")).unwrap();
            let kept: Vec<&str> = env.split('\0').filter(|kv| !kv.starts_with("CLAUDE_PLUGIN_DATA=")).collect();
            fs::write(call.join("env"), kept.join("\0")).unwrap();
            // and no state/plugin-data naming it (gate writes it only when given the variable)
            fs::remove_file(call.join("store.tar")).unwrap();
        }),
        ("no env file after the call", |call| fs::remove_file(call.join("env-file-post")).unwrap()),
    ];
    for (needle, break_it) in cases {
        let tmp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(tmp.path()).unwrap();
        fake_recording(&root, "");
        break_it(&root.join("rec/calls/0000"));
        let err = fixture::import(&root.join("rec"), "fake", &root.join("fixtures")).unwrap_err();
        assert!(err.contains(needle), "{needle}: {err}");
        assert!(!root.join("fixtures/fake").exists(), "a refused import wrote the scenario");
        // declared, with a reason: accepted; an empty declaration is refused
        fs::write(root.join("session-start-exempt"), "\n").unwrap();
        let err = fixture::import(&root.join("rec"), "fake", &root.join("fixtures")).unwrap_err();
        assert!(err.contains("is empty"), "{err}");
        fs::write(root.join("session-start-exempt"), "a test of the declaration\n").unwrap();
        fixture::import(&root.join("rec"), "fake", &root.join("fixtures")).unwrap();
    }
}

#[test]
fn import_refuses_when_the_project_is_gone() {
    let tmp = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(tmp.path()).unwrap();
    fake_recording(&root, "");
    fs::remove_dir_all(root.join("project")).unwrap();
    let err = fixture::import(&root.join("rec"), "fake", &root.join("fixtures")).unwrap_err();
    assert!(err.contains("parent folders cannot be checked"), "{err}");
}

#[test]
fn import_accepts_a_clean_recording() {
    let tmp = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(tmp.path()).unwrap();
    let inside = root.join("project/CLAUDE.md").to_string_lossy().into_owned();
    let line = serde_json::json!({"type": "attachment", "path": inside}).to_string();
    fake_recording(&root, &format!("{line}\n"));
    let fixtures = root.join("fixtures");
    fixture::import(&root.join("rec"), "fake", &fixtures).unwrap();
    let calls = fixture::load_calls(&fixtures, "fake").unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].env["CLAUDE_PROJECT_DIR"], "{{PROJECT}}");
    assert_eq!(calls[0].argv, ["hook", "session-start"]);
    assert_eq!(calls[0].env["CLAUDE_PLUGIN_DATA"], "{{DATA}}");
    let blobs = Blobs::new(&fixtures);
    let store = blobs.manifest(&calls[0].store).unwrap();
    let e = store.iter().find(|e| e.path == ".claude/gate/state/plugin-data").expect("state/plugin-data imported");
    assert_eq!(blobs.get_text(e.blob.as_ref().unwrap()).unwrap(), "{{DATA}}\n");
}

/// tests/e2e/import-recording runs this with the scenario and recording.
#[test]
#[ignore = "run by tests/e2e/import-recording"]
fn import_recording() {
    let scenario = std::env::var("REPLAY_IMPORT_SCENARIO").expect("REPLAY_IMPORT_SCENARIO: run tests/e2e/import-recording");
    let rec = std::env::var("REPLAY_IMPORT_RECORDING").expect("REPLAY_IMPORT_RECORDING: run tests/e2e/import-recording");
    match fixture::import(Path::new(&rec), &scenario, &fixtures()) {
        Ok(summary) => println!("imported {summary}"),
        Err(e) => panic!("import of {rec} failed: {e}"),
    }
}
