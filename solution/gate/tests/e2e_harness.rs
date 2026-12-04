//! The end-to-end harness (tests/e2e/run-scenario) guards its own runs:
//! these tests force its refusal branches. They never start Claude Code.

use std::path::Path;
use std::process::Command;

fn run_scenario(projects: &Path, out: &Path) -> std::process::Output {
    Command::new(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/e2e/run-scenario"))
        .args(["remember", out.to_str().unwrap()])
        .env("GATE_BIN", env!("CARGO_BIN_EXE_gate"))
        .env("E2E_PROJECTS", projects)
        .output()
        .unwrap()
}

/// A stray CLAUDE.md in a parent folder (once /tmp/CLAUDE.md) is loaded by
/// Claude Code with the project and contaminates the run: run-scenario
/// must stop before recording anything.
#[test]
fn a_claude_md_in_a_parent_folder_stops_the_run() {
    for stray in ["CLAUDE.md", "CLAUDE.local.md", ".claude"] {
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().join("parent");
        std::fs::create_dir_all(&parent).unwrap();
        let path = parent.join(stray);
        if stray == ".claude" {
            std::fs::create_dir(&path).unwrap();
        } else {
            std::fs::write(&path, "# someone else's instructions\n").unwrap();
        }
        let out = dir.path().join("out");
        let run = run_scenario(&parent.join("projects"), &out);
        let stderr = String::from_utf8_lossy(&run.stderr);
        assert_eq!(run.status.code(), Some(3), "{stray}: {stderr}");
        assert!(stderr.contains("REFUSED") && stderr.contains(stray), "{stray}: {stderr}");
        assert!(!out.exists(), "{stray}: nothing may be recorded");
        assert!(!parent.join("projects/remember").exists(), "{stray}: the project is removed");
    }
}
