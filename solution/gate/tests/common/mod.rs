//! Test harness: a temporary git project and a way to run gate's hooks on it
//! with the payloads captured from a real Claude Code session.
//!
//! gate runs with a cleared environment (PATH, a temporary HOME, no global or
//! system git config), so nothing on the developer's machine changes a result.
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

/// gate's agent commands: the only calls gate may answer with `allow`
/// (triage 17), and only when run through the plugin's launcher. `end` is the
/// agent's for recall and general rules (D3); gate asks for gated ones.
pub const AGENT_COMMANDS: [&str; 4] = ["persist", "violation", "doctor", "end"];

pub struct Project {
    dir: TempDir,
    home: TempDir,
    pub session: String,
}

pub struct Out {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
    /// `hook_event_name` of the payload, when this was a hook run.
    pub event: Option<String>,
    /// The call was one of gate's own agent commands through the launcher,
    /// the one case where `allow` is a correct answer.
    pub allow_ok: bool,
}

impl Out {
    /// Every read of a hook answer first requires that gate ran cleanly, so a
    /// crashed or missing gate never reads as "allowed" or "nothing to say".
    /// Every `hookSpecificOutput` must name the event it answers.
    pub fn json(&self) -> Value {
        assert_eq!(self.code, 0, "gate exited {}: {}", self.code, self.stderr);
        if self.stdout.trim().is_empty() {
            return Value::Null;
        }
        let j: Value = serde_json::from_str(self.stdout.trim())
            .unwrap_or_else(|e| panic!("gate printed non-JSON ({e}): {}", self.stdout));
        if let Some(specific) = j.get("hookSpecificOutput") {
            let named = specific["hookEventName"].as_str();
            assert!(
                named.is_some(),
                "hookSpecificOutput without hookEventName: {}",
                self.stdout
            );
            if let Some(event) = &self.event {
                assert_eq!(
                    named,
                    Some(event.as_str()),
                    "answer names the wrong event: {}",
                    self.stdout
                );
            }
        }
        match self.event.as_deref() {
            // The deprecated top-level forms still block in Claude Code, so a
            // decision written that way would read as "none" here.
            Some("PreToolUse") => assert!(
                j.get("decision").is_none() && j.get("continue").is_none(),
                "PreToolUse answers through hookSpecificOutput only: {}",
                self.stdout
            ),
            Some("Stop") => assert!(
                j.get("hookSpecificOutput").is_none(),
                "Stop answers with top-level decision/reason only: {}",
                self.stdout
            ),
            _ => {}
        }
        j
    }
    /// PreToolUse permissionDecision, or "none" when gate stayed silent.
    /// `allow` skips the operator's permission prompt, so it is a failure
    /// everywhere except for gate's own agent commands.
    pub fn decision(&self) -> String {
        let d = self.json()["hookSpecificOutput"]["permissionDecision"]
            .as_str()
            .unwrap_or("none")
            .to_string();
        assert!(
            d != "allow" || self.allow_ok,
            "gate answered allow, which skips the permission prompt: {}",
            self.stdout
        );
        d
    }
    /// gate let the call through without a decision (context may still be given).
    pub fn passes(&self) {
        assert_eq!(
            self.decision(),
            "none",
            "expected no decision: {}",
            self.stdout
        );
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
    /// The top-level systemMessage: what the operator is shown.
    pub fn system_message(&self) -> String {
        self.json()["systemMessage"].as_str().unwrap_or("").to_string()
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
        let home = tempfile::tempdir().unwrap();
        let p = Project {
            dir,
            home,
            session: SESSION.to_string(),
        };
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

    pub fn home(&self) -> &Path {
        self.home.path()
    }

    /// Where the plugin's launcher would live; gate learns it from GATE_LAUNCHER.
    pub fn launcher(&self) -> PathBuf {
        self.home().join("plugin/bin/gate")
    }

    /// The plugin's data directory (CLAUDE_PLUGIN_DATA), outside the project.
    pub fn plugin_data(&self) -> PathBuf {
        self.home().join("plugin-data")
    }

    pub fn path(&self, rel: &str) -> PathBuf {
        self.root().join(rel)
    }

    pub fn write(&self, rel: &str, content: &str) {
        let p = self.path(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, content).unwrap();
    }

    /// Read a file that must exist.
    pub fn read(&self, rel: &str) -> String {
        fs::read_to_string(self.path(rel)).unwrap_or_else(|e| panic!("read {rel}: {e}"))
    }

    /// Read a file that may be absent.
    pub fn read_opt(&self, rel: &str) -> Option<String> {
        match fs::read_to_string(self.path(rel)) {
            Ok(s) => Some(s),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => panic!("read {rel}: {e}"),
        }
    }

    pub fn exists(&self, rel: &str) -> bool {
        self.path(rel).exists()
    }

    pub fn mode(&self, rel: &str) -> u32 {
        fs::metadata(self.path(rel)).unwrap().permissions().mode() & 0o777
    }

    fn isolate(&self, cmd: &mut Command) {
        cmd.env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", self.home())
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1");
    }

    pub fn git(&self, args: &[&str]) {
        let mut cmd = Command::new("git");
        self.isolate(&mut cmd);
        let ok = cmd.args(args).current_dir(self.root()).output().unwrap();
        assert!(
            ok.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&ok.stderr)
        );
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
            .replace(
                "{{TRANSCRIPT}}",
                self.path("transcript.jsonl").to_str().unwrap(),
            )
            .replace("{{SESSION}}", &self.session)
            .replace("{{PROMPT_ID}}", PROMPT_ID)
    }

    /// Run `gate hook <event>` with a fixture payload, `patch` merged on top.
    pub fn hook(&self, event: &str, fixture: &str, patch: Value) -> Out {
        self.hook_env(event, fixture, patch, &[])
    }

    /// The fixture payload for this project, `patch` merged on top.
    pub fn payload(&self, fixture: &str, patch: Value) -> Value {
        let raw =
            fs::read_to_string(fixtures().join("hooks").join(format!("{fixture}.json"))).unwrap();
        let mut payload: Value = serde_json::from_str(&self.fill(&raw)).unwrap();
        merge(&mut payload, patch);
        payload
    }

    /// As `hook`, with extra environment for gate.
    pub fn hook_env(&self, event: &str, fixture: &str, patch: Value, env: &[(&str, &str)]) -> Out {
        let payload = self.payload(fixture, patch);
        let mut out = self.run(&["hook", event], &payload.to_string(), env);
        out.event = payload["hook_event_name"].as_str().map(String::from);
        if payload["tool_name"] == "Bash" {
            out.allow_ok =
                self.is_own_agent_command(payload["tool_input"]["command"].as_str().unwrap_or(""));
        }
        out
    }

    /// One simple command: the launcher, an agent subcommand, plain words and
    /// at most one `< file` or one heredoc with a QUOTED delimiter (`<<'EOF'`,
    /// whose body bash passes on literally, the form gate's own messages
    /// give). Any list, pipe, output redirect, substitution or unquoted
    /// heredoc could hide a second command, so `allow` is never correct for it.
    fn is_own_agent_command(&self, command: &str) -> bool {
        let mut command = command;
        if let Some((first, body)) = command.split_once('\n') {
            let quoted = ["<<'EOF'", "<<\"EOF\""].iter().any(|op| first.trim_end().ends_with(op));
            if !quoted || body.trim_end().lines().last() != Some("EOF") {
                return false;
            }
            command = first.trim_end().trim_end_matches("<<'EOF'").trim_end_matches("<<\"EOF\"");
        }
        if command.contains([';', '&', '|', '>', '`', '$', '\n', '(', ')']) {
            return false;
        }
        let launcher = self.launcher();
        let mut words = command.split_whitespace();
        if words.next() != launcher.to_str()
            || !words.next().is_some_and(|w| AGENT_COMMANDS.contains(&w))
        {
            return false;
        }
        command.matches('<').count() <= 1
    }

    /// Run a hook and require that gate ran cleanly (exit 0, JSON or nothing),
    /// for setup calls whose answer is not otherwise asserted.
    pub fn hook_ok(&self, event: &str, fixture: &str, patch: Value) -> Out {
        let out = self.hook(event, fixture, patch);
        out.json();
        out
    }

    pub fn bash(&self, command: &str) -> Out {
        self.hook(
            "pre-tool-use",
            "pre_tool_use_bash",
            serde_json::json!({"tool_input": {"command": command}}),
        )
    }

    pub fn edit(&self, rel: &str, new_string: &str) -> Out {
        let file = self.path(rel);
        self.hook(
            "pre-tool-use",
            "pre_tool_use_edit",
            serde_json::json!({"tool_input": {"file_path": file, "new_string": new_string}}),
        )
    }

    /// Run a gate command. `persist` and `violation` get `--session <id>`,
    /// as the Stop text tells the agent to run them (triage 18).
    pub fn gate(&self, args: &[&str], stdin: &str, env: &[(&str, &str)]) -> Out {
        let mut args: Vec<&str> = args.to_vec();
        let subcommand = args.iter().find(|a| !a.starts_with("--"));
        if subcommand.is_some_and(|s| *s == "persist" || *s == "violation") {
            args.extend(["--session", self.session.as_str()]);
        }
        self.run(&args, stdin, env)
    }

    /// Run a gate command exactly as given, without adding `--session`.
    pub fn gate_no_session(&self, args: &[&str], stdin: &str, env: &[(&str, &str)]) -> Out {
        self.run(args, stdin, env)
    }

    fn run(&self, args: &[&str], stdin: &str, env: &[(&str, &str)]) -> Out {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_gate"));
        self.isolate(&mut cmd);
        cmd.args(args)
            .current_dir(self.root())
            .env("CLAUDE_PROJECT_DIR", self.root())
            .env("GATE_LAUNCHER", self.launcher())
            .env("CLAUDE_PLUGIN_DATA", self.plugin_data())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (k, v) in env {
            cmd.env(k, v);
        }
        let mut child = cmd.spawn().unwrap();
        // gate may exit before reading stdin (e.g. a usage error); that is not a harness failure.
        let _ = child.stdin.take().unwrap().write_all(stdin.as_bytes());
        let out = child.wait_with_output().unwrap();
        Out {
            code: out.status.code().unwrap_or(-1),
            stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            event: None,
            allow_ok: false,
        }
    }

    /// SessionStart + UserPromptSubmit, the way every real turn begins. The
    /// transcript's operator message becomes `prompt`, as Claude Code writes it.
    pub fn start_turn(&self, prompt: &str) {
        let transcript: String = self
            .read("transcript.jsonl")
            .lines()
            .map(|line| {
                let mut record: Value = serde_json::from_str(line).unwrap();
                if record["uuid"] == ORIGIN_MESSAGE {
                    record["message"]["content"] = Value::String(prompt.to_string());
                }
                format!("{record}\n")
            })
            .collect();
        self.write("transcript.jsonl", &transcript);
        let s = self.hook("session-start", "session_start", serde_json::json!({}));
        assert_eq!(s.code, 0, "session-start failed: {}", s.stderr);
        let u = self.hook(
            "user-prompt-submit",
            "user_prompt_submit",
            serde_json::json!({"prompt": prompt}),
        );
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
