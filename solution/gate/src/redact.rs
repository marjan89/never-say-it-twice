//! Secret redaction before anything is written to the store.
//!
//! Rules: gitleaks' default config (rules/gitleaks.toml, MIT), compiled in,
//! plus the literal values of the project's `.env*` files.

use std::path::Path;

pub const GITLEAKS_TOML: &str = include_str!("../rules/gitleaks.toml");

#[derive(Debug)]
pub struct Redactor {
    _private: (),
}

#[derive(Debug, PartialEq, Eq)]
pub struct Redacted {
    pub text: String,
    /// Ids of the rules that matched, e.g. "github-pat" or "dotenv".
    pub hits: Vec<String>,
}

impl Redactor {
    /// Load gitleaks rules and the project's `.env*` values. Fails loud if a
    /// rule does not compile, so a rule is never skipped silently.
    pub fn new(project_root: &Path) -> anyhow::Result<Redactor> {
        Redactor::with_env(project_root, std::env::vars())
    }

    /// As `new`, with the environment given explicitly: values of
    /// secret-named variables (PASS, SECRET, TOKEN, KEY, AUTH, DSN, CREDENTIAL)
    /// are redacted wherever they appear.
    pub fn with_env(project_root: &Path, env: impl IntoIterator<Item = (String, String)>) -> anyhow::Result<Redactor> {
        let _ = (project_root, env.into_iter());
        todo!("load gitleaks + dotenv + env")
    }

    /// Replace each secret with `[REDACTED:<rule-id>]`.
    pub fn redact(&self, text: &str) -> Redacted {
        let _ = text;
        todo!("redact")
    }

    /// Number of gitleaks rules loaded, for `gate doctor`.
    pub fn rule_count(&self) -> usize {
        todo!("rule count")
    }
}
