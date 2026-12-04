//! Test harness: a temporary git project and a way to run gate's hooks on it
//! with the payloads captured from a real Claude Code session.
#![allow(dead_code)]

use serde_json::Value;
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use tempfile::TempDir;

pub const SESSION: &str = "11111111-2222-4333-8444-555555555555";
pub const PROMPT_ID: &str = "4c4bddc5-8f4c-4513-9bb5-56370d917d06";
/// uuid of the user record in fixtures/transcript.jsonl
pub const ORIGIN_MESSAGE: &str = "4886ce8c-d48f-4e5c-b6b2-19d15132afa9";

pub const R1: &str = "0193a2f4-0000-7000-8000-000000000001";
pub const R2: &str = "0193a2f4-0000-7000-8000-000000000002";
pub const R3: &str = "0193a2f4-0000-7000-8000-000000000003";

pub struct Project {
    dir: TempDir,
    pub session: String,
}

pub struct Out {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

impl Out {
    /// Every read of a hook answer first requires that gate ran cleanly, so a
    /// crashed or missing gate never reads as "allowed" or "nothing to say".
    pub fn json(&self) -> Value {
        assert_eq!(self.code, 0, "gate exited {}: {}", self.code, self.stderr);
        if self.stdout.trim().is_empty() {
            return Value::Null;
        }
        serde_json::from_str(self.stdout.trim())
            .unwrap_or_else(|e| panic!("gate printed non-JSON ({e}): {}", self.stdout))
    }
    /// PreToolUse permissionDecision, or "none" when gate stayed silent.
    pub fn decision(&self) -> String {
        self.json()["hookSpecificOutput"]["permissionDecision"]
            .as_str()
            .unwrap_or("none")
            .to_string()
    }
    pub fn reason(&self) -> String {
        let j = self.json();
        j["hookSpecificOutput"]["permissionDecisionReason"]
            .as_str()
            .or(j["reason"].as_str())
            .unwrap_or("")
            .to_string()
    }
    pub fn context(&self) -> String {
        self.json()["hookSpecificOutput"]["additionalContext"]
            .as_str()
            .unwrap_or("")
            .to_string()
    }
    /// Stop hook: did gate block the stop?
    pub fn blocked_stop(&self) -> bool {
        self.json()["decision"].as_str() == Some("block")
    }
}

pub fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

impl Project {
    pub fn new() -> Project {
        let dir = tempfile::tempdir().unwrap();
        let p = Project { dir, session: SESSION.to_string() };
        p.git(&["init", "-q", "-b", "main"]);
        p.git(&["config", "user.name", "Test Operator"]);
        p.git(&["config", "user.email", "operator@example.invalid"]);
        p.write("README.md", "test project\n");
        p.git(&["add", "."]);
        p.git(&["commit", "-qm", "init"]);
        let transcript = fs::read_to_string(fixtures().join("transcript.jsonl")).unwrap();
        p.write("transcript.jsonl", &p.fill(&transcript));
        p
    }

    pub fn root(&self) -> &Path {
        self.dir.path()
    }

    pub fn path(&self, rel: &str) -> PathBuf {
        self.root().join(rel)
    }

    pub fn write(&self, rel: &str, content: &str) {
        let p = self.path(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, content).unwrap();
    }

    pub fn read(&self, rel: &str) -> String {
        fs::read_to_string(self.path(rel)).unwrap_or_default()
    }

    pub fn exists(&self, rel: &str) -> bool {
        self.path(rel).exists()
    }

    pub fn mode(&self, rel: &str) -> u32 {
        fs::metadata(self.path(rel)).unwrap().permissions().mode() & 0o777
    }

    pub fn git(&self, args: &[&str]) {
        let ok = Command::new("git").args(args).current_dir(self.root()).output().unwrap();
        assert!(ok.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&ok.stderr));
    }

    pub fn rule_path(&self, id: &str) -> String {
        format!(".claude/gate/rules/{id}.toml")
    }

    /// Write a rule file directly: required fields + `body` (scope, violation, end…).
    pub fn rule(&self, id: &str, text: &str, body: &str) {
        self.write(&self.rule_path(id), &rule_toml(id, text, body));
    }

    pub fn rule_file(&self, id: &str) -> String {
        self.read(&self.rule_path(id))
    }

    fn fill(&self, s: &str) -> String {
        s.replace("{{PROJECT}}", self.root().to_str().unwrap())
            .replace("{{TRANSCRIPT}}", self.path("transcript.jsonl").to_str().unwrap())
            .replace("{{SESSION}}", &self.session)
            .replace("{{PROMPT_ID}}", PROMPT_ID)
    }

    /// Run `gate hook <event>` with a fixture payload, `patch` merged on top.
    pub fn hook(&self, event: &str, fixture: &str, patch: Value) -> Out {
        let raw = fs::read_to_string(fixtures().join("hooks").join(format!("{fixture}.json"))).unwrap();
        let mut payload: Value = serde_json::from_str(&self.fill(&raw)).unwrap();
        merge(&mut payload, patch);
        self.gate(&["hook", event], &payload.to_string(), &[])
    }

    pub fn bash(&self, command: &str) -> Out {
        self.hook("pre-tool-use", "pre_tool_use_bash", serde_json::json!({"tool_input": {"command": command}}))
    }

    pub fn edit(&self, rel: &str, new_string: &str) -> Out {
        let file = self.path(rel);
        self.hook(
            "pre-tool-use",
            "pre_tool_use_edit",
            serde_json::json!({"tool_input": {"file_path": file, "new_string": new_string}}),
        )
    }

    pub fn gate(&self, args: &[&str], stdin: &str, env: &[(&str, &str)]) -> Out {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_gate"));
        cmd.args(args)
            .current_dir(self.root())
            .env("CLAUDE_PROJECT_DIR", self.root())
            .env("GATE_SESSION", &self.session)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (k, v) in env {
            cmd.env(k, v);
        }
        let mut child = cmd.spawn().unwrap();
        child.stdin.take().unwrap().write_all(stdin.as_bytes()).unwrap();
        let out = child.wait_with_output().unwrap();
        Out {
            code: out.status.code().unwrap_or(-1),
            stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        }
    }

    /// SessionStart + UserPromptSubmit, the way every real turn begins.
    pub fn start_turn(&self, prompt: &str) {
        let s = self.hook("session-start", "session_start", serde_json::json!({}));
        assert_eq!(s.code, 0, "session-start failed: {}", s.stderr);
        let u = self.hook("user-prompt-submit", "user_prompt_submit", serde_json::json!({"prompt": prompt}));
        assert_eq!(u.code, 0, "user-prompt-submit failed: {}", u.stderr);
    }
}

/// `body` comes before `[provenance]` so its top-level keys (status,
/// supersedes) stay top-level; its own tables follow, then provenance.
pub fn rule_toml(id: &str, text: &str, body: &str) -> String {
    format!(
        r#"schema = 1
id = "{id}"
rule = "{text}"
why = "test reason"
{body}

[provenance]
who = "Test Operator"
when = 2026-12-04T16:47:53Z
session = "{SESSION}"
message = "{ORIGIN_MESSAGE}"
source = "operator"
"#
    )
}

pub const FORCE_PUSH: &str = r#"
[[violation]]
tool = "Bash"
command = ["git", "push"]
args_any = ["--force", "-f"]
hint = "Push to a branch and open a PR instead"
"#;

fn merge(base: &mut Value, patch: Value) {
    match (base, patch) {
        (Value::Object(b), Value::Object(p)) => {
            for (k, v) in p {
                merge(b.entry(k).or_insert(Value::Null), v);
            }
        }
        (b, p) => *b = p,
    }
}
