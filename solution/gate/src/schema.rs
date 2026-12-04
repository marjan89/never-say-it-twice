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
    /// Bash command prefixes, e.g. `[["npm", "test"]]`: a recall rule shows
    /// its hint when a matching command runs (D5). Never a deny.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub commands: Vec<Vec<String>>,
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
    Path {
        path: String,
        event: PathEvent,
    },
    Tool {
        tool: String,
        command: Vec<String>,
        on: ToolOutcome,
    },
    GitMerged {
        git_merged: String,
    },
    Prose {
        prose: String,
    },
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
    /// A scope names a tool Claude Code does not have (e.g. `bash`).
    BadTool(String),
}

impl std::fmt::Display for SchemaError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SchemaError::Toml(e) => write!(f, "not a valid rule file: {e}"),
            SchemaError::Version(v) => {
                write!(
                    f,
                    "schema = {v} is not supported; this gate reads schema = {SCHEMA_VERSION}"
                )
            }
            SchemaError::Empty(field) => write!(f, "`{field}` must not be empty"),
            SchemaError::BadId(e) => write!(f, "bad rule id: {e}"),
            SchemaError::BadGlob(e) => write!(f, "bad glob: {e}"),
            SchemaError::BadRegex(e) => write!(f, "bad regex: {e}"),
            SchemaError::BadViolation(e) => write!(f, "bad [[violation]] block: {e}"),
            SchemaError::BadEnd(e) => write!(f, "bad [[end]] block: {e}"),
            SchemaError::BadTool(e) => write!(f, "bad tool name: {e}"),
        }
    }
}

impl std::error::Error for SchemaError {}

/// Tools whose new file content gate inspects for `content` violations.
pub const WRITING_TOOLS: [&str; 4] = ["Edit", "Write", "MultiEdit", "NotebookEdit"];

/// The shapes an `[[end]]` block may take, for the parse error.
const END_SHAPES: &str = "an [[end]] block is exactly one of: \
{ path = \"glob\", event = \"created\" | \"deleted\" }, \
{ tool = \"Bash\", command = [\"binary\", \"sub\"], on = \"success\" }, \
{ git_merged = \"branch\" }, { prose = \"text\" }";

impl Rule {
    /// Parse and validate. A rule that fails validation is never loaded.
    pub fn from_toml(text: &str) -> Result<Rule, SchemaError> {
        let rule: Rule = toml::from_str(text).map_err(|e| {
            let msg = e.to_string();
            // serde's message for an untagged enum names no field: say what is allowed.
            if msg.contains("untagged enum End") {
                SchemaError::Toml(format!("{msg}\n{END_SHAPES}"))
            } else {
                SchemaError::Toml(msg)
            }
        })?;
        rule.validate()?;
        Ok(rule)
    }

    pub fn to_toml(&self) -> String {
        toml::to_string(self).expect("rule serializes")
    }

    pub fn validate(&self) -> Result<(), SchemaError> {
        if self.schema != SCHEMA_VERSION {
            return Err(SchemaError::Version(self.schema));
        }
        check_uuid(&self.id)?;
        non_empty(&self.rule, "rule")?;
        non_empty(&self.why, "why")?;
        non_empty(&self.provenance.who, "provenance.who")?;
        for id in &self.supersedes {
            check_uuid(id)?;
        }
        for glob in self.scope.paths.iter().chain(&self.scope.anchors) {
            check_glob(glob)?;
        }
        no_empty_entries(&self.scope.triggers, "scope.triggers entry")?;
        no_empty_entries(&self.scope.tools, "scope.tools entry")?;
        for tool in &self.scope.tools {
            check_tool_name(tool)?;
        }
        for prefix in &self.scope.commands {
            if prefix.is_empty() || prefix.iter().any(|w| w.trim().is_empty()) {
                return Err(SchemaError::Empty("scope.commands entry"));
            }
        }
        for v in &self.violation {
            validate_violation(v)?;
        }
        if self.promotion.is_some() && self.violation.is_empty() {
            return Err(SchemaError::BadViolation(
                "[promotion] needs at least one [[violation]] block: a rule with nothing to match cannot be hard"
                    .into(),
            ));
        }
        for end in &self.end {
            validate_end(end)?;
        }
        Ok(())
    }

    pub fn level(&self) -> Level {
        if !self.violation.is_empty() {
            return if self.promotion.is_some() {
                Level::Hard
            } else {
                Level::Soft
            };
        }
        if self.is_scoped() {
            Level::Recall
        } else {
            Level::General
        }
    }

    /// Does the rule say where it applies? Anchors only say when it goes
    /// stale, so a rule with anchors alone is still general.
    pub fn is_scoped(&self) -> bool {
        let s = &self.scope;
        !(s.tools.is_empty()
            && s.paths.is_empty()
            && s.triggers.is_empty()
            && s.commands.is_empty())
    }

    /// The last 8 hex digits of the id, as shown in CLAUDE.md. Not the first
    /// 8: in a uuid v7 those are timestamp bits shared by every rule saved
    /// within about a minute; the last 8 are random.
    pub fn short_id(&self) -> &str {
        &self.id[self.id.len().saturating_sub(8)..]
    }
}

/// Tool names a scope may list. MCP tools (`mcp__server__tool`) are also accepted.
pub const KNOWN_TOOLS: [&str; 16] = [
    "Bash",
    "Edit",
    "Write",
    "MultiEdit",
    "NotebookEdit",
    "NotebookRead",
    "Read",
    "Glob",
    "Grep",
    "LS",
    "WebFetch",
    "WebSearch",
    "Task",
    "Agent",
    "TodoWrite",
    "Skill",
];

/// The id is the file name and `supersedes` deletes by id, so only the one
/// canonical spelling is accepted: lowercase, hyphenated, no braces or urn.
fn check_uuid(id: &str) -> Result<(), SchemaError> {
    let parsed = uuid::Uuid::parse_str(id)
        .map_err(|e| SchemaError::BadId(format!("{id:?} is not a uuid ({e})")))?;
    let canonical = parsed.hyphenated().to_string();
    if id != canonical {
        return Err(SchemaError::BadId(format!(
            "{id:?} must be written as {canonical:?}"
        )));
    }
    Ok(())
}

/// Globs are relative to the project root: an absolute path or `..` never matches.
fn check_glob(glob: &str) -> Result<(), SchemaError> {
    if glob.trim().is_empty() {
        return Err(SchemaError::BadGlob("empty glob".into()));
    }
    if glob.starts_with('/') || glob.split('/').any(|part| part == "..") {
        return Err(SchemaError::BadGlob(format!(
            "{glob:?}: globs are relative to the project root, without a leading / or .."
        )));
    }
    globset::Glob::new(glob)
        .map(|_| ())
        .map_err(|e| SchemaError::BadGlob(format!("{glob:?}: {e}")))
}

fn non_empty(value: &str, field: &'static str) -> Result<(), SchemaError> {
    if value.trim().is_empty() {
        Err(SchemaError::Empty(field))
    } else {
        Ok(())
    }
}

fn no_empty_entries(values: &[String], field: &'static str) -> Result<(), SchemaError> {
    values.iter().try_for_each(|v| non_empty(v, field))
}

fn check_tool_name(tool: &str) -> Result<(), SchemaError> {
    if KNOWN_TOOLS.contains(&tool) || (tool.starts_with("mcp__") && tool.len() > "mcp__".len()) {
        return Ok(());
    }
    let hint = KNOWN_TOOLS
        .iter()
        .find(|known| known.eq_ignore_ascii_case(tool))
        .map(|known| format!(" (did you mean {known:?}?)"))
        .unwrap_or_default();
    Err(SchemaError::BadTool(format!(
        "scope.tools: {tool:?} is not a Claude Code tool{hint}; known: {}, or mcp__server__tool",
        KNOWN_TOOLS.join(", ")
    )))
}

fn validate_violation(v: &Violation) -> Result<(), SchemaError> {
    non_empty(&v.hint, "violation.hint")?;
    if v.tool == "Bash" {
        if v.command.is_empty() || v.command.iter().any(|w| w.trim().is_empty()) {
            return Err(SchemaError::BadViolation(
                "tool = \"Bash\" needs `command`, the binary and subcommand prefix, e.g. [\"git\", \"push\"]".into(),
            ));
        }
        if v.content.is_some() {
            return Err(SchemaError::BadViolation(
                "tool = \"Bash\" matches `command` and args; `content` is for Edit/Write blocks"
                    .into(),
            ));
        }
        no_empty_entries(&v.args_any, "violation.args_any entry")?;
        no_empty_entries(&v.args_all, "violation.args_all entry")?;
        return Ok(());
    }
    if WRITING_TOOLS.contains(&v.tool.as_str()) {
        let Some(content) = &v.content else {
            return Err(SchemaError::BadViolation(format!(
                "tool = {:?} needs `content`, a regex on the new file content",
                v.tool
            )));
        };
        if !(v.command.is_empty() && v.args_any.is_empty() && v.args_all.is_empty()) {
            return Err(SchemaError::BadViolation(format!(
                "tool = {:?} matches `content`; `command` and `args_*` are for Bash blocks",
                v.tool
            )));
        }
        // An empty regex matches every write, so every edit would be denied.
        non_empty(content, "violation.content")?;
        let re = regex::Regex::new(content)
            .map_err(|e| SchemaError::BadRegex(format!("{content:?}: {e}")))?;
        if re.is_match("") {
            return Err(SchemaError::BadRegex(format!(
                "{content:?} matches empty text, so it would match every write"
            )));
        }
        return Ok(());
    }
    Err(SchemaError::BadViolation(format!(
        "gate does not inspect tool {:?}; use Bash, {}",
        v.tool,
        WRITING_TOOLS.join(", ")
    )))
}

fn validate_end(end: &End) -> Result<(), SchemaError> {
    match end {
        End::Path { path, event } => {
            if *event == PathEvent::Modified {
                return Err(SchemaError::BadEnd(format!(
                    "path {path:?}: event = \"modified\" is not supported (gate keeps no baseline); use created or deleted"
                )));
            }
            check_glob(path).map_err(|e| SchemaError::BadEnd(e.to_string()))
        }
        End::Tool { tool, command, .. } => {
            if tool != "Bash" {
                return Err(SchemaError::BadEnd(format!(
                    "tool {tool:?}: only Bash commands can end a rule"
                )));
            }
            if command.is_empty() || command.iter().any(|w| w.trim().is_empty()) {
                return Err(SchemaError::BadEnd(
                    "a tool end needs a non-empty `command`".into(),
                ));
            }
            Ok(())
        }
        End::GitMerged { git_merged } => {
            if git_merged.trim().is_empty() {
                return Err(SchemaError::BadEnd("git_merged needs a branch name".into()));
            }
            Ok(())
        }
        End::Prose { prose } => {
            if prose.trim().is_empty() {
                return Err(SchemaError::BadEnd("prose must not be empty".into()));
            }
            Ok(())
        }
    }
}
