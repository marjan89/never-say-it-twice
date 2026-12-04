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
        let _ = project_root;
        todo!("load gitleaks + dotenv")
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
