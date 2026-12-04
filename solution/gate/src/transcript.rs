//! Reading the Claude Code transcript (JSONL) to find where a rule came from.

use anyhow::{Context, Result};
use serde_json::Value;
use std::path::Path;

/// The uuid of the operator's message of the prompt `prompt_id`: the first
/// `user` record with that `promptId` whose content is the operator's text,
/// not a tool result. None when the transcript has no such record.
pub fn origin_message(transcript: &Path, prompt_id: &str) -> Result<Option<String>> {
    let text = std::fs::read_to_string(transcript)
        .with_context(|| format!("reading the transcript {}", transcript.display()))?;
    for line in text.lines() {
        let Ok(record) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if record["type"] != "user" || record["promptId"] != prompt_id {
            continue;
        }
        if is_operator_text(&record["message"]["content"])
            && let Some(uuid) = record["uuid"].as_str()
        {
            return Ok(Some(uuid.to_string()));
        }
    }
    Ok(None)
}

fn is_operator_text(content: &Value) -> bool {
    match content {
        Value::String(s) => !s.trim().is_empty(),
        Value::Array(items) => items.iter().any(|i| i["type"] == "text"),
        _ => false,
    }
}
