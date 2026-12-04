//! Reading a git repository from its files only. PreToolUse never runs a
//! program (operator steer): running git could have side effects, and a
//! hostile .git/config can make git run code. Anything unexpected — a
//! missing or unreadable file, a symlink loop, a file over the size cap —
//! gives None, never a guess.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

/// HEAD, refs and the `.git` file are tiny; anything bigger is not git's.
const SMALL: u64 = 4 * 1024;
/// Config files may be longer.
const CONFIG_MAX: u64 = 1024 * 1024;

/// Where a work tree's git data lives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Repo {
    /// The directory holding `.git` (what `git rev-parse --show-toplevel` prints).
    pub toplevel: PathBuf,
    /// The git dir: `.git`, or the target of a `.git` file (worktree, submodule).
    pub git_dir: PathBuf,
    /// Where shared refs, packed-refs and config live: `commondir` of a
    /// worktree's git dir, else the git dir itself.
    pub common_dir: PathBuf,
}

fn read_small(path: &Path, max: u64) -> Option<String> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > max {
        return None;
    }
    fs::read_to_string(path).ok()
}

/// Find the repository containing `dir`, walking up. A `.git` directory, or
/// a `.git` file `gitdir: <path>` (relative paths resolved against it).
pub fn find(dir: &Path) -> Option<Repo> {
    let start = fs::canonicalize(dir).ok()?;
    for candidate in start.ancestors() {
        let dot_git = candidate.join(".git");
        let Ok(meta) = fs::metadata(&dot_git) else {
            continue;
        };
        let git_dir = if meta.is_dir() {
            dot_git
        } else {
            let text = read_small(&dot_git, SMALL)?;
            let target = text.trim().strip_prefix("gitdir:")?.trim();
            let path = candidate.join(target);
            fs::canonicalize(path).ok()?
        };
        if !git_dir.join("HEAD").is_file() {
            return None;
        }
        let common_dir = match read_small(&git_dir.join("commondir"), SMALL) {
            Some(rel) => fs::canonicalize(git_dir.join(rel.trim())).ok()?,
            None => git_dir.clone(),
        };
        return Some(Repo {
            toplevel: candidate.to_path_buf(),
            git_dir,
            common_dir,
        });
    }
    None
}

/// What HEAD points at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Head {
    /// `ref: refs/heads/<branch>` (or another ref).
    Ref(String),
    /// A detached HEAD: the commit sha.
    Detached(String),
}

pub fn head(repo: &Repo) -> Option<Head> {
    let text = read_small(&repo.git_dir.join("HEAD"), SMALL)?;
    let text = text.trim();
    if let Some(r) = text.strip_prefix("ref:") {
        return Some(Head::Ref(r.trim().to_string()));
    }
    is_sha(text).then(|| Head::Detached(text.to_string()))
}

fn is_sha(s: &str) -> bool {
    matches!(s.len(), 40 | 64) && s.chars().all(|c| c.is_ascii_hexdigit())
}

/// The current branch name, None when HEAD is detached or not a branch.
pub fn branch(repo: &Repo) -> Option<String> {
    match head(repo)? {
        Head::Ref(r) => r.strip_prefix("refs/heads/").map(String::from),
        Head::Detached(_) => None,
    }
}

/// The sha a ref names: a loose ref file in the git dir or the common dir,
/// else a line of packed-refs. Follows symbolic refs a few levels deep.
pub fn resolve_ref(repo: &Repo, name: &str) -> Option<String> {
    let mut name = name.to_string();
    for _ in 0..5 {
        if name.contains("..") || name.starts_with('/') {
            return None;
        }
        let loose = [repo.git_dir.join(&name), repo.common_dir.join(&name)]
            .into_iter()
            .find_map(|p| read_small(&p, SMALL));
        match loose {
            Some(text) => {
                let text = text.trim();
                if let Some(next) = text.strip_prefix("ref:") {
                    name = next.trim().to_string();
                    continue;
                }
                return is_sha(text).then(|| text.to_string());
            }
            None => {
                let packed = read_small(&repo.common_dir.join("packed-refs"), CONFIG_MAX)?;
                return packed.lines().find_map(|line| {
                    let (sha, r) = line.split_once(' ')?;
                    (r == name && is_sha(sha)).then(|| sha.to_string())
                });
            }
        }
    }
    None
}

/// The commit HEAD points at.
pub fn head_sha(repo: &Repo) -> Option<String> {
    match head(repo)? {
        Head::Ref(r) => resolve_ref(repo, &r),
        Head::Detached(sha) => Some(sha),
    }
}

/// `[alias]` entries of the repository's config and the global config
/// (GIT_CONFIG_GLOBAL, else ~/.gitconfig and $XDG_CONFIG_HOME/git/config);
/// the repository's win. Values split into words, as `git config` prints them.
pub fn aliases(repo: Option<&Repo>) -> HashMap<String, Vec<String>> {
    let mut files = vec![];
    match std::env::var_os("GIT_CONFIG_GLOBAL") {
        Some(g) => files.push(PathBuf::from(g)),
        None => {
            if let Some(home) = std::env::var_os("HOME") {
                let home = PathBuf::from(home);
                let xdg = std::env::var_os("XDG_CONFIG_HOME")
                    .map(PathBuf::from)
                    .unwrap_or(home.join(".config"));
                files.push(xdg.join("git/config"));
                files.push(home.join(".gitconfig"));
            }
        }
    }
    if let Some(repo) = repo {
        files.push(repo.common_dir.join("config"));
    }
    let mut out = HashMap::new();
    for file in files {
        if let Some(text) = read_small(&file, CONFIG_MAX) {
            for (name, value) in alias_section(&text) {
                out.insert(name, value.split_whitespace().map(String::from).collect());
            }
        }
    }
    out
}

/// `name = value` pairs of `[alias]` sections, with `\`-continued lines
/// joined and surrounding quotes removed. Comments (# ;) are dropped.
fn alias_section(text: &str) -> Vec<(String, String)> {
    let mut joined = vec![];
    let mut current = String::new();
    for line in text.lines() {
        if let Some(head) = line.strip_suffix('\\') {
            current.push_str(head);
            continue;
        }
        current.push_str(line);
        joined.push(std::mem::take(&mut current));
    }
    let mut in_alias = false;
    let mut out = vec![];
    for line in joined {
        let line = line.trim();
        if line.starts_with('[') {
            in_alias = line
                .trim_start_matches('[')
                .trim_end_matches(']')
                .trim()
                .eq_ignore_ascii_case("alias");
            continue;
        }
        if !in_alias || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some((name, value)) = line.split_once('=') {
            let value = value.trim();
            let value = value
                .strip_prefix('"')
                .and_then(|v| v.strip_suffix('"'))
                .unwrap_or(value);
            out.push((name.trim().to_lowercase(), value.to_string()));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHA: &str = "0123456789abcdef0123456789abcdef01234567";

    fn repo_at(dir: &Path, head: &str) -> PathBuf {
        let git = dir.join(".git");
        fs::create_dir_all(git.join("refs/heads")).unwrap();
        fs::write(git.join("HEAD"), head).unwrap();
        git
    }

    #[test]
    fn normal_repo_branch_toplevel_and_sha() {
        let d = tempfile::tempdir().unwrap();
        let git = repo_at(d.path(), "ref: refs/heads/main\n");
        fs::write(git.join("refs/heads/main"), format!("{SHA}\n")).unwrap();
        fs::create_dir_all(d.path().join("src/deep")).unwrap();
        let repo = find(&d.path().join("src/deep")).unwrap();
        assert_eq!(repo.toplevel, fs::canonicalize(d.path()).unwrap());
        assert_eq!(branch(&repo).as_deref(), Some("main"));
        assert_eq!(head_sha(&repo).as_deref(), Some(SHA));
    }

    #[test]
    fn detached_head() {
        let d = tempfile::tempdir().unwrap();
        repo_at(d.path(), &format!("{SHA}\n"));
        let repo = find(d.path()).unwrap();
        assert_eq!(branch(&repo), None);
        assert_eq!(head(&repo), Some(Head::Detached(SHA.into())));
        assert_eq!(head_sha(&repo).as_deref(), Some(SHA));
    }

    #[test]
    fn packed_refs() {
        let d = tempfile::tempdir().unwrap();
        let git = repo_at(d.path(), "ref: refs/heads/feature\n");
        fs::write(
            git.join("packed-refs"),
            format!("# pack-refs with: peeled\n{SHA} refs/heads/feature\n"),
        )
        .unwrap();
        assert_eq!(head_sha(&find(d.path()).unwrap()).as_deref(), Some(SHA));
    }

    #[test]
    fn worktree_through_a_git_file() {
        let d = tempfile::tempdir().unwrap();
        let main = d.path().join("main");
        let git = repo_at(&main, "ref: refs/heads/main\n");
        fs::write(git.join("refs/heads/topic"), format!("{SHA}\n")).unwrap();
        let wt_git = git.join("worktrees/wt");
        fs::create_dir_all(&wt_git).unwrap();
        fs::write(wt_git.join("HEAD"), "ref: refs/heads/topic\n").unwrap();
        fs::write(wt_git.join("commondir"), "../..\n").unwrap();
        let wt = d.path().join("wt");
        fs::create_dir_all(&wt).unwrap();
        fs::write(wt.join(".git"), "gitdir: ../main/.git/worktrees/wt\n").unwrap();
        let repo = find(&wt).unwrap();
        assert_eq!(repo.toplevel, fs::canonicalize(&wt).unwrap());
        assert_eq!(branch(&repo).as_deref(), Some("topic"));
        assert_eq!(head_sha(&repo).as_deref(), Some(SHA));
    }

    #[test]
    fn oversized_or_garbage_gives_none() {
        let d = tempfile::tempdir().unwrap();
        repo_at(d.path(), &"x".repeat(5000));
        let repo = find(d.path()).unwrap();
        assert_eq!(head(&repo), None);
        assert_eq!(head_sha(&repo), None);
    }

    #[test]
    fn a_git_file_pointing_nowhere_gives_none() {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join(".git"), "gitdir: ../missing\n").unwrap();
        assert_eq!(find(d.path()), None);
    }

    #[test]
    fn alias_sections() {
        let text = "[core]\n\tbare = false\n[alias]\n\tp = push\n\tco = \"checkout -b\"\n; c = commit\n[Alias]\n\tlg = log \\\n --oneline\n";
        let pairs = alias_section(text);
        assert!(pairs.contains(&("p".into(), "push".into())));
        assert!(pairs.contains(&("co".into(), "checkout -b".into())));
        assert!(pairs.contains(&("lg".into(), "log  --oneline".into())));
        assert!(!pairs.iter().any(|(n, _)| n == "c"));
    }
}
