//! The managed block in the project's CLAUDE.md: general rules (no scope, no
//! violation) and project-wide gated rules (a violation, no path or tool
//! scope; marked "(enforced)") rendered one per line. gate rewrites only
//! its own block.

use crate::schema::{Level, Rule, Status};
use crate::store::{Config, Store};
use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

pub const BLOCK_START: &str =
    "## Managed rules section start. Managed by `gate`, do not edit by hand >>";
pub const BLOCK_END: &str = "<< Managed rules section end";

/// Where the block lives: the configured file, else `./CLAUDE.md` or
/// `./.claude/CLAUDE.md`, whichever the project keeps (never both, triage 23).
pub fn path(root: &Path, config: &Config) -> PathBuf {
    if let Some(p) = &config.claude_md {
        return root.join(p);
    }
    let top = root.join("CLAUDE.md");
    let nested = root.join(".claude/CLAUDE.md");
    if !top.exists() && nested.exists() {
        nested
    } else {
        top
    }
}

/// `- [short id] rule — why (who, date)`; newlines folded so one rule is one line.
pub fn line(rule: &Rule) -> String {
    let flat = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    let date = rule
        .provenance
        .when
        .date
        .map(|d| d.to_string())
        .unwrap_or_default();
    let enforced = if matches!(rule.level(), Level::Soft | Level::Hard) {
        "(enforced) "
    } else {
        ""
    };
    format!(
        "- [{}] {}{} — {} ({}, {})",
        rule.short_id(),
        enforced,
        flat(&rule.rule),
        flat(&rule.why),
        flat(&rule.provenance.who),
        date
    )
}

/// The rules the managed block lists: general ones, and gated ones that
/// apply project-wide. Real claude -p runs showed a project-wide gated rule
/// ("never run make deploy") was otherwise seen only when broken.
pub fn general_rules(rules: &[Rule]) -> Vec<&Rule> {
    rules
        .iter()
        .filter(|r| r.status == Status::Active)
        .filter(|r| match r.level() {
            Level::General => true,
            Level::Soft | Level::Hard => r.scope.paths.is_empty() && r.scope.tools.is_empty(),
            Level::Recall => false,
        })
        .collect()
}

/// The text with its managed block replaced (or appended, or removed when
/// there are no general rules). Everything outside the block is kept.
pub fn render(text: &str, lines: &[String]) -> String {
    let (before, after) = split(text);
    if lines.is_empty() {
        let mut out = before.trim_end_matches('\n').to_string();
        let rest = after.trim_start_matches('\n');
        if !rest.is_empty() {
            out.push_str("\n\n");
            out.push_str(rest);
        }
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        return out;
    }
    let mut block = String::from(BLOCK_START);
    block.push('\n');
    for l in lines {
        block.push_str(l);
        block.push('\n');
    }
    block.push_str(BLOCK_END);
    block.push('\n');
    let mut out = before.to_string();
    if !out.is_empty() {
        if !out.ends_with('\n') {
            out.push('\n');
        }
        if !out.ends_with("\n\n") {
            out.push('\n');
        }
    }
    out.push_str(&block);
    let rest = after.trim_start_matches('\n');
    if !rest.is_empty() {
        out.push('\n');
        out.push_str(rest);
    }
    out
}

/// (text before the block, text after it); the whole text when there is no block.
fn split(text: &str) -> (&str, &str) {
    let Some(start) = text.find(BLOCK_START) else {
        return (text, "");
    };
    let after_start = &text[start..];
    let end = match after_start.find(BLOCK_END) {
        Some(e) => {
            let end = start + e + BLOCK_END.len();
            text[end..]
                .find('\n')
                .map(|n| end + n + 1)
                .unwrap_or(text.len())
        }
        // A block without its end marker: treat the rest as the block.
        None => text.len(),
    };
    (&text[..start], &text[end..])
}

/// Lines outside the managed block that carry text (not blank, not headings).
pub fn unmanaged_lines(text: &str) -> Vec<&str> {
    let (before, after) = split(text);
    before
        .lines()
        .chain(after.lines())
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .collect()
}

/// Backticked words outside the block that look like project paths and do
/// not exist (D2): possibly stale lines.
pub fn missing_paths(root: &Path, text: &str) -> Vec<String> {
    let (before, after) = split(text);
    let mut missing = vec![];
    for part in [before, after] {
        for (i, chunk) in part.split('`').enumerate() {
            if i % 2 == 1
                && looks_like_path(chunk)
                && !root.join(chunk).exists()
                && !missing.contains(&chunk.to_string())
            {
                missing.push(chunk.to_string());
            }
        }
    }
    missing
}

fn looks_like_path(s: &str) -> bool {
    if s.is_empty() || s.len() > 200 || s.contains(char::is_whitespace) || s.contains("://") {
        return false;
    }
    if s.starts_with('-') || s.starts_with('/') || s.starts_with('~') || s.starts_with('$') {
        return false;
    }
    if s.contains(['*', '?', '[', '{', '<', '>', '|', '=', '(', '"', '\''])
        || s.split('/').any(|p| p == "..")
    {
        return false;
    }
    let has_ext = s.rsplit_once('.').is_some_and(|(stem, ext)| {
        !stem.is_empty()
            && (1..=5).contains(&ext.len())
            && ext.chars().all(|c| c.is_ascii_alphanumeric())
    });
    (s.contains('/') && s.chars().any(|c| c.is_ascii_alphabetic())) || has_ext && !s.contains("::")
}

/// Re-render the block from the store's rules. Leaves a missing file alone
/// when there is nothing to write. Returns true when the file changed.
pub fn sync(store: &Store, config: &Config, rules: &[Rule]) -> Result<bool> {
    let path = path(&store.root, config);
    let general = general_rules(rules);
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if general.is_empty() {
                return Ok(false);
            }
            String::new()
        }
        Err(e) => return Err(e).context(format!("reading {}", path.display())),
    };
    // Each line gate adds is redacted (a hand-edited rule file may hold a
    // secret); the operator's own lines outside the block are left as they are.
    let redactor = store.redactor()?;
    let lines: Vec<String> = general
        .iter()
        .map(|r| redactor.redact(&line(r)).text)
        .collect();
    let new = render(&text, &lines);
    if new == text {
        return Ok(false);
    }
    store.write_project_file(&path, &new)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_keeps_hand_written_text_and_replaces_only_the_block() {
        let text = format!("# P\n\nmine\n\n{BLOCK_START}\n- old\n{BLOCK_END}\n\nafter\n");
        let out = render(&text, &[]);
        assert_eq!(out, "# P\n\nmine\n\nafter\n");
    }

    #[test]
    fn paths_that_look_like_files() {
        assert!(looks_like_path("src/main.rs"));
        assert!(looks_like_path("Cargo.toml"));
        assert!(!looks_like_path("npm test"));
        assert!(!looks_like_path("std::fs"));
        assert!(!looks_like_path("https://x.y/z"));
        assert!(!looks_like_path("--force"));
    }
}
