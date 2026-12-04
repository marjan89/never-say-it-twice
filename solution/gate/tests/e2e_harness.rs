//! The end-to-end harness (tests/e2e/run-scenario) guards its own runs:
//! these tests force each branch of its parent check and of turns.log,
//! with a fake `claude` on PATH. They never start Claude Code.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

struct Run {
    dir: tempfile::TempDir,
}

impl Run {
    fn new() -> Run {
        let run = Run { dir: tempfile::tempdir().unwrap() };
        std::fs::create_dir_all(run.parent()).unwrap();
        std::fs::create_dir_all(run.bin()).unwrap();
        std::fs::create_dir_all(run.path("config")).unwrap();
        run
    }
    fn path(&self, rel: &str) -> PathBuf {
        self.dir.path().join(rel)
    }
    /// The folder above the scenario's projects.
    fn parent(&self) -> PathBuf {
        self.path("parent")
    }
    fn bin(&self) -> PathBuf {
        self.path("bin")
    }
    fn out(&self) -> PathBuf {
        self.path("out")
    }
    /// A fake claude: answers a session id, runs `extra`, exits `code`.
    fn fake_claude(&self, extra: &str, code: i32) {
        let script = format!("#!/bin/sh\n{extra}\necho '{{\"session_id\":\"s1\",\"result\":\"ok\"}}'\nexit {code}\n");
        let path = self.bin().join("claude");
        std::fs::write(&path, script).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    fn run(&self) -> std::process::Output {
        let path = format!("{}:{}", self.bin().display(), std::env::var("PATH").unwrap());
        Command::new(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/e2e/run-scenario"))
            .args(["remember", self.out().to_str().unwrap()])
            .env("GATE_BIN", env!("CARGO_BIN_EXE_gate"))
            .env("E2E_PROJECTS", self.parent().join("projects"))
            .env("CLAUDE_CONFIG_DIR", self.path("config"))
            .env("PATH", path)
            .env_remove("E2E_CALLS_LOG")
            .output()
            .unwrap()
    }
    fn turns_log(&self, out: &Path) -> Vec<serde_json::Value> {
        std::fs::read_to_string(out.join("turns.log"))
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }
    fn refused_dirs(&self) -> Vec<PathBuf> {
        std::fs::read_dir(self.dir.path())
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.file_name().unwrap().to_string_lossy().starts_with("out.refused-"))
            .collect()
    }
}

fn plant(dir: &Path, memory: &str) {
    let path = dir.join(memory);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    if memory.ends_with('/') {
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(path.join("style.md"), "# someone else's rules\n").unwrap();
    } else {
        std::fs::write(&path, "# someone else's instructions\n").unwrap();
    }
}

/// A memory file in a parent folder (once /tmp/CLAUDE.md) is loaded by
/// Claude Code with the project: run-scenario stops before recording, and
/// an earlier recording in the out dir is moved aside, never left in place.
#[test]
fn a_memory_file_in_a_parent_folder_stops_the_run() {
    // .claude/rules/ loads nested .md files too: any rules folder refuses.
    for memory in ["CLAUDE.md", "claude.md", "CLAUDE.local.md", ".claude/CLAUDE.md", ".claude/rules/", ".claude/rules/team/web/"] {
        let run = Run::new();
        run.fake_claude("", 0);
        std::fs::create_dir_all(run.out()).unwrap();
        std::fs::write(run.out().join("turns.log"), "{\"old\":true}\n").unwrap();
        plant(&run.parent(), memory);
        let result = run.run();
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert_eq!(result.status.code(), Some(3), "{memory}: {stderr}");
        assert!(stderr.contains("REFUSED"), "{memory}: {stderr}");
        assert!(!run.out().exists(), "{memory}: the old recording is moved away");
        assert_eq!(run.refused_dirs().len(), 1, "{memory}: moved to out.refused-<time>");
        assert!(!run.parent().join("projects/remember").exists(), "{memory}: the project is removed");
    }
}

/// A parent .claude/ holding only settings is not loaded with the project:
/// the run goes on, and the clean lines name the folder.
#[test]
fn a_parent_claude_folder_with_settings_only_passes_and_is_listed() {
    let run = Run::new();
    run.fake_claude("", 0);
    std::fs::create_dir_all(run.parent().join(".claude")).unwrap();
    std::fs::write(run.parent().join(".claude/settings.local.json"), "{}\n").unwrap();
    let result = run.run();
    assert_eq!(result.status.code(), Some(0), "{}", String::from_utf8_lossy(&result.stderr));
    let lines = run.turns_log(&run.out());
    assert_eq!(lines.len(), 5, "check, turn, check, turn, done: {lines:?}");
    for (k, turn) in ["00", "01"].iter().enumerate() {
        let check = &lines[2 * k];
        assert_eq!(check["ancestor_check"], "clean");
        assert_eq!(check["turn"], *turn);
        let dirs = check["claude_dirs"].as_array().unwrap();
        assert!(dirs.iter().any(|d| d.as_str().unwrap().ends_with("parent/.claude")), "{check}");
        assert_eq!(lines[2 * k + 1]["turn"], *turn);
        assert_eq!(lines[2 * k + 1]["exit"], 0);
    }
    assert_eq!(lines[4], serde_json::json!({"done": true, "turns": 2, "all_exit_zero": true}));
}

/// A claude call that fails ends the run with a done line that says so.
#[test]
fn a_failed_claude_call_ends_with_all_exit_zero_false() {
    let run = Run::new();
    run.fake_claude("", 1);
    let result = run.run();
    assert_eq!(result.status.code(), Some(1));
    let lines = run.turns_log(&run.out());
    assert_eq!(lines.len(), 3, "{lines:?}");
    assert_eq!(lines[1]["exit"], 1);
    assert_eq!(lines[2], serde_json::json!({"done": true, "turns": 1, "all_exit_zero": false}));
}

/// A memory file that appears mid-run stops the run before the next turn:
/// no done line, and the recording is moved aside as refused.
#[test]
fn a_memory_file_appearing_mid_run_stops_before_the_next_turn() {
    let run = Run::new();
    run.fake_claude(&format!("touch '{}'", run.parent().join("CLAUDE.md").display()), 0);
    let result = run.run();
    assert_eq!(result.status.code(), Some(3), "{}", String::from_utf8_lossy(&result.stderr));
    assert!(!run.out().exists());
    let refused = run.refused_dirs();
    assert_eq!(refused.len(), 1);
    let lines = run.turns_log(&refused[0]);
    assert_eq!(lines.len(), 2, "turn 00's check and turn, no done: {lines:?}");
    assert!(lines.iter().all(|l| l.get("done").is_none()));
}
