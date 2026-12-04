//! The rule file: one TOML per rule under `.claude/gate/rules/<id>.toml`.
//! See `solution/docs/schema.md`.

use serde::{Deserialize, Serialize};
use toml::value::Datetime;

pub const SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    pub schema: u32,
    pub id: String,
    pub rule: String,
    pub why: String,
    #[serde(default)]
    pub status: Status,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub status_reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_at: Option<Datetime>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub supersedes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub promotion: Option<Promotion>,
    pub provenance: Provenance,
    #[serde(default)]
    pub scope: Scope,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub violation: Vec<Violation>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub end: Vec<End>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    #[default]
    Active,
    Ended,
    Stale,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Promotion {
    pub level: PromotedLevel,
    pub at: Datetime,
    pub violations: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PromotedLevel {
    Hard,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Provenance {
    pub who: String,
    pub when: Datetime,
    #[serde(default)]
    pub session: String,
    #[serde(default)]
    pub message: String,
    pub source: Source,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    Stop,
    Correction,
    Failure,
    Operator,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scope {
    #[serde(default)]
    pub tools: Vec<String>,
    #[serde(default)]
    pub paths: Vec<String>,
    #[serde(default)]
    pub triggers: Vec<String>,
    #[serde(default)]
    pub anchors: Vec<String>,
}

/// A call breaks the rule when any `[[violation]]` block matches it.
/// Bash blocks use `command` + args; Edit/Write blocks use `content`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Violation {
    pub tool: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub command: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args_any: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args_all: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    pub hint: String,
}

/// An `[[end]]` block: any satisfied block ends the rule.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum End {
    Path { path: String, event: PathEvent },
    Tool { tool: String, command: Vec<String>, on: ToolOutcome },
    GitMerged { git_merged: String },
    Prose { prose: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PathEvent {
    Created,
    Modified,
    Deleted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ToolOutcome {
    Success,
}

/// Derived from the rule, never stored. See the level table in schema.md.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    General,
    Recall,
    Soft,
    Hard,
}

#[derive(Debug, PartialEq)]
pub enum SchemaError {
    Toml(String),
    Version(u32),
    Empty(&'static str),
    BadId(String),
    BadGlob(String),
    BadRegex(String),
    /// A violation block that cannot match anything: Bash without `command`,
    /// Edit/Write without `content`, or a tool gate does not inspect.
    BadViolation(String),
    BadEnd(String),
}

impl std::fmt::Display for SchemaError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for SchemaError {}

impl Rule {
    /// Parse and validate. A rule that fails validation is never loaded.
    pub fn from_toml(text: &str) -> Result<Rule, SchemaError> {
        let rule: Rule = toml::from_str(text).map_err(|e| SchemaError::Toml(e.to_string()))?;
        rule.validate()?;
        Ok(rule)
    }

    pub fn to_toml(&self) -> String {
        toml::to_string(self).expect("rule serializes")
    }

    pub fn validate(&self) -> Result<(), SchemaError> {
        todo!("schema validation")
    }

    pub fn level(&self) -> Level {
        todo!("level derivation")
    }
}
