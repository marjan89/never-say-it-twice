//! gate: project rules for Claude Code, kept as TOML and enforced from hooks.

pub mod claude_md;
pub mod commands;
pub mod git;
pub mod gitexec;
pub mod guard;
pub mod hooks;
pub mod matcher;
pub mod redact;
pub mod schema;
pub mod shell;
pub mod state;
pub mod store;
pub mod substitute;
pub mod transcript;
