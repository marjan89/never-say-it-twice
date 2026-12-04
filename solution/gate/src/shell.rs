//! Bash command -> the simple commands it runs, via tree-sitter-bash.
//!
//! Splits lists, pipelines and substitutions; unwraps `env`, `sudo`, `bash -c`,
//! `xargs` and `VAR=x` prefixes; resolves literal assignments and functions
//! defined in the same command, then parses again and matches.

use std::collections::HashMap;

/// One simple command: the binary and its arguments, quotes removed.
/// `dynamic` is set when an argument could not be resolved to a literal
/// (`$(curl …)`, an unset `$VAR`); such arguments are left out of `args`.
/// A heredoc fed to `$(cat <<'EOF' …)` resolves to its literal text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invocation {
    pub binary: String,
    pub args: Vec<String>,
    pub dynamic: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ParseError {
    /// tree-sitter reported an error node.
    Syntax(String),
    /// A word gate cannot resolve to a literal, such as `$(curl …)` as a binary.
    Unresolvable(String),
}

/// Environment used to resolve `$VAR` in binary and argument position.
/// Values are used for matching only and never written anywhere.
pub type Env = HashMap<String, String>;

pub fn parse(command: &str, env: &Env) -> Result<Vec<Invocation>, ParseError> {
    let _ = (command, env);
    todo!("tree-sitter parse + resolve")
}

/// Every binary name the command could run, for the fail-closed decision.
/// Works on a best-effort token scan, so it is usable when `parse` fails.
pub fn binaries_best_effort(command: &str) -> Vec<String> {
    let _ = command;
    todo!("token scan for binaries")
}

/// sha256 over the normalized invocations, hex encoded.
pub fn fingerprint(invocations: &[Invocation]) -> String {
    let _ = invocations;
    todo!("fingerprint")
}
