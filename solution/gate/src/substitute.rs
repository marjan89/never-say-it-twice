//! Resolving the few read-only `$(…)` substitutions gate may evaluate
//! (`shell::SUBSTITUTABLE`), so `git push origin "$(git branch --show-current)"`
//! is checked like the literal it becomes. Answers come from reading git's
//! files (git.rs); nothing is ever run. Anything unexpected gives None and the
//! word stays dynamic, as before.

use crate::git;
use std::path::Path;

/// The Substituter PreToolUse passes to `shell::parse_with`.
pub struct FromGitFiles;

impl crate::shell::Substituter for FromGitFiles {
    fn run(&self, dir: &Path, argv: &[&str]) -> Option<String> {
        run(dir, argv)
    }
}

/// The output the argv would print in `dir`, without its trailing newline.
/// `dir` may hold `..` (the shell follows literal cd); the filesystem
/// resolves it, as the shell would.
pub fn run(dir: &Path, argv: &[&str]) -> Option<String> {
    let dir = std::fs::canonicalize(dir).ok()?;
    let dir = dir.as_path();
    if !dir.is_dir() {
        return None;
    }
    let repo = || git::find(dir);
    match argv {
        ["pwd"] => Some(std::fs::canonicalize(dir).ok()?.to_str()?.to_string()),
        ["git", "rev-parse", "--show-toplevel"] => Some(repo()?.toplevel.to_str()?.to_string()),
        ["git", "rev-parse", "HEAD"] => git::head_sha(&repo()?),
        // Detached: git prints nothing, which would push nothing meaningful.
        ["git", "branch", "--show-current"] => git::branch(&repo()?),
        ["git", "rev-parse", "--abbrev-ref", "HEAD"] => {
            let repo = repo()?;
            match git::head(&repo)? {
                git::Head::Detached(_) => Some("HEAD".into()),
                git::Head::Ref(_) => git::branch(&repo),
            }
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn repo(head: &str) -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        fs::create_dir_all(d.path().join(".git/refs/heads")).unwrap();
        fs::write(d.path().join(".git/HEAD"), head).unwrap();
        d
    }

    #[test]
    fn branch_and_toplevel() {
        let d = repo("ref: refs/heads/main\n");
        fs::create_dir_all(d.path().join("src")).unwrap();
        let src = d.path().join("src");
        assert_eq!(
            run(&src, &["git", "branch", "--show-current"]).as_deref(),
            Some("main")
        );
        assert_eq!(
            run(&src, &["git", "rev-parse", "--abbrev-ref", "HEAD"]).as_deref(),
            Some("main")
        );
        let top = fs::canonicalize(d.path()).unwrap();
        assert_eq!(
            run(&src, &["git", "rev-parse", "--show-toplevel"]).as_deref(),
            top.to_str()
        );
        assert_eq!(
            run(&src, &["pwd"]).as_deref(),
            fs::canonicalize(&src).unwrap().to_str()
        );
    }

    #[test]
    fn detached_head() {
        let d = repo("0123456789abcdef0123456789abcdef01234567\n");
        assert_eq!(run(d.path(), &["git", "branch", "--show-current"]), None);
        assert_eq!(
            run(d.path(), &["git", "rev-parse", "--abbrev-ref", "HEAD"]).as_deref(),
            Some("HEAD")
        );
    }

    #[test]
    fn anything_else_gives_none() {
        let d = repo("ref: refs/heads/main\n");
        assert_eq!(
            run(d.path(), &["git", "rev-parse", "HEAD"]),
            None,
            "unborn branch"
        );
        assert_eq!(run(d.path(), &["echo", "hi"]), None);
        assert_eq!(run(&d.path().join("missing"), &["pwd"]), None);
    }
}
