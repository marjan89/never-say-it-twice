//! What a Bash command touches: gate's own commands, paths in gate's store,
//! and files it writes. Works on parsed invocations, following `cd` within
//! the command, symlinks and (on macOS) case-insensitive names (triage 13).

use crate::shell::{Invocation, Redirect};
use std::path::{Component, Path, PathBuf};

/// gate's subcommands the agent runs itself (triage 17).
pub const AGENT_COMMANDS: [&str; 4] = ["persist", "violation", "doctor", "end"];
/// gate's subcommands only the operator may run: PreToolUse asks.
pub const OPERATOR_COMMANDS: [&str; 4] = ["demote", "stale", "prune", "bypass"];

/// A call to gate itself, found among the invocations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GateCall {
    pub subcommand: String,
    /// Arguments after the subcommand.
    pub args: Vec<String>,
}

fn basename(binary: &str) -> &str {
    binary.rsplit('/').next().unwrap_or(binary)
}

/// Every invocation whose binary is named `gate` — the launcher, a bare
/// `gate` on PATH or a platform binary — with its subcommand.
pub fn gate_calls(invs: &[Invocation]) -> Vec<GateCall> {
    invs.iter()
        .filter(|inv| basename(&inv.binary) == "gate")
        .map(|inv| {
            let mut words = inv.args.iter().skip_while(|a| a.starts_with('-'));
            let subcommand = words.next().cloned().unwrap_or_default();
            GateCall {
                subcommand,
                args: words.cloned().collect(),
            }
        })
        .collect()
}

/// Does the command text start with the launcher's absolute path (bare or
/// quoted) followed by a space? The parser keeps only the binary's base
/// name, so this is read from the text.
pub fn starts_with_launcher(command: &str, launcher: &str) -> bool {
    let command = command.trim_start();
    [
        launcher.to_string(),
        format!("\"{launcher}\""),
        format!("'{launcher}'"),
    ]
    .iter()
    .any(|prefix| {
        launcher.starts_with('/')
            && command
                .strip_prefix(prefix.as_str())
                .is_some_and(|rest| rest.starts_with(' '))
    })
}

/// Lexically resolve `arg` against `cwd` (`..` and `.` removed).
pub fn resolve(cwd: &Path, arg: &str) -> PathBuf {
    let joined = if arg == "~" || arg.starts_with("~/") {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_default();
        home.join(arg.trim_start_matches('~').trim_start_matches('/'))
    } else {
        cwd.join(arg)
    };
    let mut out = PathBuf::new();
    for c in joined.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other),
        }
    }
    out
}

/// The real path, lowercased on macOS (case-insensitive disk): for
/// comparing against the store.
pub fn real(path: &Path) -> PathBuf {
    fold_case(real_path(path))
}

/// Symlinks in the longest existing prefix resolved, the rest appended.
pub fn real_path(path: &Path) -> PathBuf {
    let mut existing = path.to_path_buf();
    let mut rest = vec![];
    while !existing.exists() {
        match (existing.parent(), existing.file_name()) {
            (Some(parent), Some(name)) => {
                rest.push(name.to_os_string());
                existing = parent.to_path_buf();
            }
            _ => break,
        }
    }
    let mut out = std::fs::canonicalize(&existing).unwrap_or(existing);
    for name in rest.into_iter().rev() {
        out.push(name);
    }
    out
}

#[cfg(target_os = "macos")]
pub fn fold_case(p: PathBuf) -> PathBuf {
    PathBuf::from(p.to_string_lossy().to_lowercase())
}

#[cfg(not(target_os = "macos"))]
pub fn fold_case(p: PathBuf) -> PathBuf {
    p
}

/// Binaries that only read the paths they are given.
const READ_ONLY: [&str; 38] = [
    "cat",
    "head",
    "tail",
    "less",
    "more",
    "grep",
    "egrep",
    "fgrep",
    "rg",
    "ag",
    "ls",
    "tree",
    "wc",
    "diff",
    "cmp",
    "file",
    "stat",
    "du",
    "bat",
    "echo",
    "printf",
    "test",
    "[",
    "realpath",
    "readlink",
    "basename",
    "dirname",
    "jq",
    "sha256sum",
    "shasum",
    "md5",
    "md5sum",
    "xxd",
    "od",
    "hexdump",
    "strings",
    "cd",
    "pushd",
];
/// git subcommands that do not change files in the working tree.
const GIT_READ_ONLY: [&str; 10] = [
    "status", "diff", "log", "show", "add", "commit", "blame", "ls-files", "grep", "check-ignore",
];
/// find actions that change or run things.
const FIND_ACTIONS: [&str; 6] = ["-delete", "-exec", "-execdir", "-ok", "-okdir", "-fprint"];

fn git_subcommand(inv: &Invocation) -> Option<&str> {
    let mut args = inv.args.iter();
    while let Some(a) = args.next() {
        match a.as_str() {
            "-C" | "-c" | "--git-dir" | "--work-tree" | "--namespace" => {
                args.next();
            }
            a if a.starts_with('-') => {}
            a => return Some(a),
        }
    }
    None
}

fn reads_only(inv: &Invocation) -> bool {
    match basename(&inv.binary) {
        "find" => !inv.args.iter().any(|a| FIND_ACTIONS.contains(&a.as_str())),
        "git" => git_subcommand(inv).is_some_and(|s| GIT_READ_ONLY.contains(&s)),
        b => READ_ONLY.contains(&b),
    }
}

/// Binaries that remove or move what they are given, so naming an ancestor
/// of the store (`rm -rf .claude`) takes the store with it.
fn destroys(inv: &Invocation) -> bool {
    match basename(&inv.binary) {
        "rm" | "rmdir" | "mv" | "chmod" | "chown" | "chgrp" | "unlink" | "shred" | "trash"
        | "srm" | "rsync" => true,
        "find" => inv.args.iter().any(|a| FIND_ACTIONS.contains(&a.as_str())),
        "git" => git_subcommand(inv).is_some_and(|s| matches!(s, "clean" | "rm" | "mv")),
        _ => false,
    }
}

/// Walk the invocations, tracking `cd`, and call `f(index, inv, cwd)`.
fn with_cwd(invs: &[Invocation], start: &Path, mut f: impl FnMut(usize, &Invocation, &Path)) {
    let mut cwd = start.to_path_buf();
    for (i, inv) in invs.iter().enumerate() {
        f(i, inv, &cwd);
        if matches!(basename(&inv.binary), "cd" | "pushd")
            && let Some(dir) = inv.args.iter().find(|a| !a.starts_with('-'))
        {
            cwd = resolve(&cwd, dir);
        }
    }
}

/// Does the glob `pattern` (an absolute path with * ? or [) match the store
/// or one of its ancestors?
fn glob_hits(pattern: &Path, store: &Path) -> bool {
    let text = pattern.to_string_lossy();
    if !text.contains(['*', '?', '[']) {
        return false;
    }
    let Ok(glob) = globset::GlobBuilder::new(&text)
        .literal_separator(true)
        .build()
    else {
        return false;
    };
    let matcher = glob.compile_matcher();
    store
        .ancestors()
        .any(|p| p.parent().is_some() && matcher.is_match(p))
}

/// Words of an argument that may be paths: the argument itself and the
/// value of `--flag=value` / `of=value`.
fn path_words(arg: &str) -> Vec<&str> {
    let mut words = vec![arg];
    if let Some((_, value)) = arg.split_once('=') {
        words.push(value);
    }
    words.into_iter().filter(|w| !w.is_empty()).collect()
}

/// Reasons the command would change gate's store, one per offending call.
pub fn store_violations(
    invs: &[Invocation],
    redirects: &[Redirect],
    cwd: &Path,
    store: &Path,
) -> Vec<String> {
    let store = real(store);
    let mut found = vec![];
    let mut cwds = vec![];
    with_cwd(invs, cwd, |_, inv, cwd| {
        cwds.push(cwd.to_path_buf());
        if basename(&inv.binary) == "gate" {
            return;
        }
        // A glob or substitution left out of the args: inside the store,
        // anything not read-only may touch it.
        if inv.dynamic && !reads_only(inv) && real(cwd).starts_with(&store) {
            found.push(format!(
                "`{}` with arguments gate cannot read runs inside gate's store",
                inv.binary
            ));
        }
        for arg in &inv.args {
            for word in path_words(arg) {
                let target = real(&resolve(cwd, word));
                if target.starts_with(&store) && !reads_only(inv) {
                    found.push(format!(
                        "`{} {}` changes gate's store ({})",
                        inv.binary,
                        arg,
                        store.display()
                    ));
                } else if store.starts_with(&target) && target != store && destroys(inv) {
                    found.push(format!(
                        "`{} {}` would remove gate's store with it",
                        inv.binary, arg
                    ));
                } else if destroys(inv) && glob_hits(&target, &store) {
                    // `rm -rf .*` names .claude by a pattern.
                    found.push(format!(
                        "`{} {}` matches gate's store or a folder holding it",
                        inv.binary, arg
                    ));
                }
            }
        }
    });
    for r in redirects {
        let Some(target) = &r.target else { continue };
        let base = cwds.get(r.at).cloned().unwrap_or_else(|| cwd.to_path_buf());
        if real(&resolve(&base, target)).starts_with(&store) {
            found.push(format!("a redirect into {target} writes gate's store"));
        }
    }
    found.dedup();
    found
}

/// Files the command writes, as absolute (lexical) paths: output redirects,
/// `tee` files, the destination of `cp`/`mv`/`install`/`ln`/`rsync`, files
/// edited in place by `sed -i`/`perl -i`, and `dd of=`.
pub fn write_targets(invs: &[Invocation], redirects: &[Redirect], cwd: &Path) -> Vec<PathBuf> {
    let mut out = vec![];
    let mut cwds = vec![];
    with_cwd(invs, cwd, |_, inv, cwd| {
        cwds.push(cwd.to_path_buf());
        let plain: Vec<&String> = inv
            .args
            .iter()
            .filter(|a| !a.starts_with('-') && !a.is_empty())
            .collect();
        match basename(&inv.binary) {
            "tee" => out.extend(plain.iter().map(|a| resolve(cwd, a))),
            "cp" | "mv" | "install" | "ln" | "rsync" => {
                if let Some(dest) = plain.last() {
                    let dest = resolve(cwd, dest);
                    if dest.is_dir() && plain.len() > 1 {
                        for src in &plain[..plain.len() - 1] {
                            if let Some(name) = Path::new(src.as_str()).file_name() {
                                out.push(dest.join(name));
                            }
                        }
                    } else {
                        out.push(dest);
                    }
                }
            }
            "sed" | "gsed" | "perl" => {
                let in_place = inv.args.iter().any(|a| {
                    a == "--in-place"
                        || a.starts_with("--in-place=")
                        || (a.starts_with('-') && !a.starts_with("--") && a.contains('i'))
                });
                if in_place {
                    out.extend(plain.iter().map(|a| resolve(cwd, a)));
                }
            }
            "dd" => out.extend(
                inv.args
                    .iter()
                    .filter_map(|a| a.strip_prefix("of="))
                    .map(|a| resolve(cwd, a)),
            ),
            _ => {}
        }
    });
    for r in redirects {
        if let Some(target) = &r.target {
            let base = cwds.get(r.at).cloned().unwrap_or_else(|| cwd.to_path_buf());
            out.push(resolve(&base, target));
        }
    }
    out
}

/// The command text bash will expand: everything except the bodies of
/// heredocs whose delimiter is quoted (`<<'EOF'`, `<<"EOF"`), which bash
/// passes on literally. The flag tells whether an unquoted heredoc was seen
/// (its body is expanded, so it is part of the text).
pub fn expanded_text(command: &str) -> (String, bool) {
    let mut out = String::new();
    let mut unquoted = false;
    let mut lines = command.lines();
    while let Some(line) = lines.next() {
        out.push_str(line);
        out.push('\n');
        for (delimiter, quoted, strip_tabs) in heredocs(line) {
            unquoted |= !quoted;
            for body in lines.by_ref() {
                let end = if strip_tabs {
                    body.trim_start_matches('\t')
                } else {
                    body
                };
                if end == delimiter {
                    break;
                }
                if !quoted {
                    out.push_str(body);
                    out.push('\n');
                }
            }
        }
    }
    (out, unquoted)
}

/// Heredoc delimiters opened on this line: (delimiter, quoted, `<<-`).
fn heredocs(line: &str) -> Vec<(String, bool, bool)> {
    let mut found = vec![];
    let mut rest = line;
    while let Some(i) = rest.find("<<") {
        rest = &rest[i + 2..];
        if rest.starts_with('<') {
            rest = rest.trim_start_matches('<'); // a here-string
            continue;
        }
        let strip_tabs = rest.starts_with('-');
        let word = rest.trim_start_matches('-').trim_start();
        let (delimiter, quoted) = match word.chars().next() {
            Some(q @ ('\'' | '"')) => match word[1..].find(q) {
                Some(end) => (word[1..1 + end].to_string(), true),
                None => continue,
            },
            _ => {
                let w: String = word
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                // `\EOF` quotes it too.
                if w.is_empty() && word.starts_with('\\') {
                    let w: String = word[1..]
                        .chars()
                        .take_while(|c| c.is_alphanumeric() || *c == '_')
                        .collect();
                    (w, true)
                } else {
                    (w, false)
                }
            }
        };
        if !delimiter.is_empty() {
            found.push((delimiter, quoted, strip_tabs));
        }
    }
    found
}

/// Exactly one gate agent command through the launcher and nothing that
/// bash could expand into a second one: one line (plus the bodies of quoted
/// heredocs), no substitution, variable, list, pipe, redirect or subshell.
pub fn is_plain_launcher_call(command: &str, launcher: &str) -> bool {
    let (text, unquoted_heredoc) = expanded_text(command);
    !unquoted_heredoc
        && text.trim_end().lines().count() == 1
        && !text.contains(['`', '$', ';', '&', '|', '>', '(', ')'])
        && starts_with_launcher(command, launcher)
}

/// Does the text bash expands name gate's store? (Case-folded on macOS.)
pub fn names_store(command: &str) -> bool {
    let (text, _) = expanded_text(command);
    let text = fold_case(PathBuf::from(text))
        .to_string_lossy()
        .into_owned();
    text.contains(
        &fold_case(PathBuf::from(".claude/gate"))
            .to_string_lossy()
            .into_owned(),
    )
}

/// Every invocation only reads (gate's own calls do not count as reading).
pub fn all_read_only(invs: &[Invocation]) -> bool {
    invs.iter().all(reads_only)
}

/// Does an edit to this path disable Claude Code hooks?
pub fn is_settings_file(path: &Path) -> bool {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let in_claude_dir = path
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        == Some(".claude");
    in_claude_dir && name.starts_with("settings") && name.ends_with(".json")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inv(binary: &str, args: &[&str]) -> Invocation {
        Invocation {
            binary: binary.into(),
            args: args.iter().map(|s| s.to_string()).collect(),
            dynamic: false,
        }
    }

    #[test]
    fn cd_into_the_store_then_rm_is_caught() {
        let root = std::env::temp_dir().join("gate-guard-test");
        let store = root.join(".claude/gate");
        let invs = [inv("cd", &[".claude/gate/rules"]), inv("rm", &["x.toml"])];
        assert_eq!(store_violations(&invs, &[], &root, &store).len(), 1);
    }

    #[test]
    fn reading_the_store_is_fine() {
        let root = std::env::temp_dir().join("gate-guard-test");
        let store = root.join(".claude/gate");
        let invs = [
            inv("cat", &[".claude/gate/config.toml"]),
            inv("git", &["add", ".claude/gate"]),
        ];
        assert!(store_violations(&invs, &[], &root, &store).is_empty());
    }

    #[test]
    fn removing_an_ancestor_is_caught() {
        let root = std::env::temp_dir().join("gate-guard-test");
        let store = root.join(".claude/gate");
        assert_eq!(
            store_violations(&[inv("rm", &["-rf", ".claude"])], &[], &root, &store).len(),
            1
        );
        assert!(store_violations(&[inv("ls", &[".claude"])], &[], &root, &store).is_empty());
    }

    #[test]
    fn gate_calls_find_any_gate_binary() {
        let calls = gate_calls(&[
            inv("/p/bin/gate", &["--dry-run", "prune"]),
            inv("gate", &["persist"]),
        ]);
        assert_eq!(calls[0].subcommand, "prune");
        assert_eq!(calls[1].subcommand, "persist");
    }

    #[test]
    fn launcher_prefix() {
        assert!(starts_with_launcher(
            "/p/bin/gate persist --none",
            "/p/bin/gate"
        ));
        assert!(starts_with_launcher("'/p/bin/gate' doctor", "/p/bin/gate"));
        assert!(!starts_with_launcher("/p/bin/gatex persist", "/p/bin/gate"));
        assert!(!starts_with_launcher("gate persist", "gate"));
    }
}
