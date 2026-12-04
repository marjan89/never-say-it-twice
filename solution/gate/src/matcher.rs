//! Deterministic matching of rules against tool calls.

use crate::schema::{Rule, Violation};
use crate::shell::Invocation;
use std::path::Path;

/// Does this Bash invocation break the violation block?
/// `command` is a prefix of binary + args; `args_any`/`args_all` are exact
/// tokens, with bundled short flags expanded (`-uf` holds `-f`).
pub fn bash_violates(v: &Violation, inv: &Invocation) -> bool {
    let _ = (v, inv);
    todo!("bash violation match")
}

/// The command prefix matches but no literal argument decides, and the
/// invocation has dynamic arguments: the caller fails closed (or open).
pub fn bash_uncertain(v: &Violation, inv: &Invocation) -> bool {
    let _ = (v, inv);
    todo!("uncertain match")
}

/// Does new file content break the violation block's `content` regex?
pub fn content_violates(v: &Violation, content: &str) -> bool {
    let _ = (v, content);
    todo!("content violation match")
}

/// Is the rule in scope for this tool and path? `path` is relative to the
/// project root; `None` for tools without a path (Bash).
pub fn in_scope(rule: &Rule, tool: &str, path: Option<&Path>) -> bool {
    let _ = (rule, tool, path);
    todo!("scope match")
}

/// Does the prompt contain any of the rule's triggers? Lowercased word match.
pub fn triggered(rule: &Rule, prompt: &str) -> bool {
    let _ = (rule, prompt);
    todo!("trigger match")
}
