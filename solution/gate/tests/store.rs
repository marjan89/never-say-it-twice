//! The store's integrity: redaction of every write, forged fields, the
//! shadow copy (D4), concurrency, sessions, and loud failure per event.

mod common;

use common::*;
use gate::schema::{Rule, Status};
use serde_json::json;
use std::path::Path;

/// A GitHub token, built at runtime so no literal secret is in the source.
fn token() -> String {
    format!("{}_{}", "ghp", "aB3dE5gH7jK9mN1pQ2rS4tU6vW8xY0zC1234")
}

fn saved_ids(p: &Project) -> Vec<String> {
    let mut ids: Vec<String> = std::fs::read_dir(p.path(".claude/gate/rules"))
        .map(|d| d.filter_map(|e| e.ok()?.path().file_stem()?.to_str().map(String::from)).collect())
        .unwrap_or_default();
    ids.sort();
    ids
}

/// Every file under `dir`, recursively, as text.
fn all_text(dir: &Path, out: &mut Vec<(String, String)>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        let path = e.path();
        if path.is_dir() {
            all_text(&path, out);
        } else if let Ok(t) = std::fs::read_to_string(&path) {
            out.push((path.display().to_string(), t));
        }
    }
}

fn assert_nowhere(p: &Project, secret: &str, outputs: &[&Out]) {
    let mut files = vec![];
    all_text(&p.path(".claude"), &mut files);
    all_text(&p.plugin_data(), &mut files);
    for rel in ["CLAUDE.md", ".gitignore"] {
        if let Some(t) = p.read_opt(rel) {
            files.push((rel.into(), t));
        }
    }
    assert!(!files.is_empty());
    for (path, text) in files {
        assert!(!text.contains(secret), "secret written to {path}:\n{text}");
    }
    for out in outputs {
        assert!(!out.stdout.contains(secret) && !out.stderr.contains(secret), "secret printed: {}{}", out.stdout, out.stderr);
    }
}

// ---- redaction (triage 5, 27) ----

#[test]
fn no_secret_anywhere_after_a_turn_full_of_tokens() {
    let p = Project::new();
    let t = token();
    p.rule(R1, "Never force-push to main", FORCE_PUSH);
    p.write("CLAUDE.md", "# Project\n");
    let mut outs = vec![];
    outs.push(p.hook("session-start", "session_start", json!({})));
    outs.push(p.hook("user-prompt-submit", "user_prompt_submit", json!({"prompt": format!("never push, the token is {t}")})));
    outs.push(p.bash(&format!(concat!("git push --force https://x:{t}", "@github.com/o/r main"), t = t)));
    outs.push(p.hook(
        "post-tool-use-failure",
        "post_tool_use_failure_bash",
        json!({"tool_input": {"command": format!("curl -H 'Authorization: {t}' x")}, "error": format!("bad token {t}")}),
    ));
    let stdin = format!(
        "rule = \"Use {t} for CI\"\nwhy = \"the token is {t}\"\n[scope]\ntriggers = [\"{t}\"]\n\
         [[violation]]\ntool = \"Bash\"\ncommand = [\"curl\"]\nhint = \"not {t}\"\n[[end]]\nprose = \"until {t} rotates\"\n\
         [provenance]\nwho = \"{t}\"\n"
    );
    outs.push(p.gate(&["persist"], &stdin, &[]));
    let general = format!("rule = \"Deploy key {t}\"\nwhy = \"w\"\n");
    outs.push(p.gate(&["persist"], &general, &[]));
    outs.push(p.hook("stop", "stop", json!({})));
    for o in &outs {
        assert!(o.code == 0, "{}{}", o.stdout, o.stderr);
    }
    assert_nowhere(&p, &t, &outs.iter().collect::<Vec<_>>());
    assert!(p.read("CLAUDE.md").contains("[REDACTED:"), "{}", p.read("CLAUDE.md"));
}

#[test]
fn redacted_rule_still_parses_with_the_exact_marker() {
    let p = Project::new();
    p.start_turn("x");
    let out = p.gate(&["persist"], &format!("rule = \"r\"\nwhy = \"the token is {}\"\n", token()), &[]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    let rule = Rule::from_toml(&p.rule_file(&saved_ids(&p)[0])).expect("redacted file parses");
    assert_eq!(rule.why, "the token is [REDACTED:github-pat]");
}

#[test]
fn secret_with_quote_and_backslash_is_redacted_field_by_field() {
    let p = Project::new();
    let secret = format!("{}\"{}\\{}", "pa", "ss", "wqrd42");
    p.write(".env", &format!("DB_PASSWORD={secret}\n"));
    p.start_turn("x");
    let escaped = secret.replace('\\', "\\\\").replace('"', "\\\"");
    let out = p.gate(&["persist"], &format!("rule = \"r\"\nwhy = \"pw {escaped}\"\n"), &[]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    let file = p.rule_file(&saved_ids(&p)[0]);
    Rule::from_toml(&file).expect("still valid TOML");
    assert!(!file.contains(&escaped) && !file.contains("wqrd42"), "{file}");
    let f = p.hook("post-tool-use-failure", "post_tool_use_failure_bash", json!({"error": format!("login {secret} failed")}));
    assert_eq!(f.code, 0, "{}", f.stderr);
    let lines = p.read(".claude/gate/state/failures.jsonl");
    for line in lines.lines() {
        serde_json::from_str::<serde_json::Value>(line).expect("each failure line is JSON");
    }
    assert!(!lines.contains("wqrd42"), "{lines}");
}

/// Coordinator (reviewer-shell): fingerprints never hash secrets.
#[test]
fn pending_fingerprint_holds_no_secret_and_no_plain_hash() {
    use sha2::{Digest, Sha256};
    let p = Project::new();
    p.rule(R1, "No mysql from the agent", "[[violation]]\ntool = \"Bash\"\ncommand = [\"mysql\"]\nhint = \"Ask the operator\"\n");
    let password = format!("{}{}", "Passw0rd", "X1");
    let command = format!("mysql -p{password} db");
    assert_eq!(p.bash(&command).decision(), "deny");
    let pending = p.read(".claude/gate/state/pending.toml");
    assert!(!pending.contains(&password), "{pending}");
    let plain = hex::encode(Sha256::digest(command.as_bytes()));
    assert!(!pending.contains(&plain), "{pending}");
    if let Ok(unsalted) = gate::shell::fingerprint_command(&command) {
        assert!(!pending.contains(&unsalted), "{pending}");
    }
    assert_eq!(p.mode(".claude/gate/state/salt"), 0o600);
}

#[test]
fn persist_cannot_forge_id_status_or_promotion() {
    let p = Project::new();
    p.start_turn("x");
    let stdin = format!(
        "id = \"{R1}\"\nstatus = \"ended\"\nstatus_reason = \"x\"\nrule = \"r\"\nwhy = \"w\"\n\
         [promotion]\nlevel = \"hard\"\nat = 2026-12-04T17:12:00Z\nviolations = 9\n{FORCE_PUSH}"
    );
    let out = p.gate(&["persist"], &stdin, &[]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert!(out.stderr.contains("ignored"), "{}", out.stderr);
    let ids = saved_ids(&p);
    assert_eq!(ids.len(), 1);
    assert_ne!(ids[0], R1);
    let rule = Rule::from_toml(&p.rule_file(&ids[0])).unwrap();
    assert_eq!(rule.status, Status::Active);
    assert!(rule.promotion.is_none());
}

/// Found running the release binary: dates were written as serde's private
/// wrapper table (`[provenance.when]` holding `"$__toml_private_datetime"`)
/// instead of the plain `when = <datetime>` schema.md shows.
#[test]
fn dates_are_written_as_plain_toml_datetimes() {
    let p = Project::new();
    p.start_turn("x");
    let out = p.gate(&["persist"], "rule = \"r\"\nwhy = \"w\"\n", &[]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    let ids = saved_ids(&p);
    assert_eq!(ids.len(), 1);
    let text = p.rule_file(&ids[0]);
    assert!(!text.contains("$__toml_private_datetime"), "rule file:\n{text}");
    let when = text.lines().find(|l| l.starts_with("when = ")).unwrap_or_else(|| panic!("no plain when line:\n{text}"));
    assert!(when["when = ".len()..].starts_with("20") && when.ends_with('Z'), "{when}");
    let rule = Rule::from_toml(&text).unwrap();
    assert_eq!(rule.id, ids[0], "round-trips");

    p.rule(R1, "Never force-push to main", FORCE_PUSH);
    assert_eq!(p.bash("git push -f origin main").decision(), "deny");
    p.bash("git push -f origin main").passes();
    let counters = p.read(".claude/gate/state/counters.toml");
    assert!(!counters.contains("$__toml_private_datetime"), "counters.toml:\n{counters}");
    assert!(counters.lines().any(|l| l.starts_with("last = 20")), "counters.toml:\n{counters}");
    assert!(p.read(".claude/gate/state/counters.toml").contains("violations = 1"));
}

// ---- sessions, transcript, concurrency ----

#[test]
fn hooks_from_a_subdirectory_use_the_project_store() {
    let p = Project::new();
    p.write("src/lib.rs", "");
    let payload = p.payload("session_start", json!({"cwd": p.path("src")}));
    let out = p.gate_no_session(&["hook", "session-start"], &payload.to_string(), &[("CLAUDE_PROJECT_DIR", "")]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert!(p.exists(".claude/gate/config.toml"));
    assert!(!p.exists("src/.claude"), "never the raw cwd");
}

#[test]
fn soft_pending_is_per_session() {
    let mut p = Project::new();
    p.rule(R1, "Never force-push to main", FORCE_PUSH);
    assert_eq!(p.bash("git push -f origin main").decision(), "deny");
    p.session = "99999999-2222-4333-8444-555555555555".into();
    assert_eq!(p.bash("git push -f origin main").decision(), "deny", "another session's deny is no retry");
}

#[test]
fn bypass_for_one_session_only() {
    let mut p = Project::new();
    p.rule(R1, "Never force-push to main", &format!("[promotion]\nlevel = \"hard\"\nat = 2026-12-04T17:12:00Z\nviolations = 2\n{FORCE_PUSH}"));
    assert_eq!(p.gate(&["bypass", R1, "--session", SESSION], "", &[]).code, 0);
    let mine = p.session.clone();
    p.session = "99999999-2222-4333-8444-555555555555".into();
    assert_eq!(p.bash("git push -f origin main").decision(), "deny", "other session");
    p.session = mine;
    p.bash("git push -f origin main").passes();
    assert_eq!(p.bash("git push -f origin main").decision(), "deny", "used up");
}

#[test]
fn transcript_with_two_prompts_gives_the_current_one() {
    let p = Project::new();
    let second_prompt = "7d4e2b1a-0000-4000-8000-00000000000b";
    let second_msg = "9a8b7c6d-0000-4000-8000-00000000000c";
    let mut t = p.read("transcript.jsonl");
    t.push_str(&format!(
        "{{\"type\":\"user\",\"uuid\":\"{second_msg}\",\"promptId\":\"{second_prompt}\",\"sessionId\":\"{SESSION}\",\"message\":{{\"role\":\"user\",\"content\":\"never rebase\"}}}}\n"
    ));
    p.write("transcript.jsonl", &t);
    p.hook_ok("session-start", "session_start", json!({}));
    p.hook_ok("user-prompt-submit", "user_prompt_submit", json!({"prompt": "never rebase", "prompt_id": second_prompt}));
    assert_eq!(p.gate(&["persist"], "rule = \"Never rebase\"\nwhy = \"w\"\n", &[]).code, 0);
    let file = p.rule_file(&saved_ids(&p)[0]);
    assert!(file.contains(&format!("message = \"{second_msg}\"")), "{file}");
}

#[test]
fn eight_parallel_hooks_keep_counters_consistent() {
    let p = Project::new();
    p.start_turn("you broke it again");
    let cfg = p.read(".claude/gate/config.toml").replace("promote_after = 2", "promote_after = 100");
    p.write(".claude/gate/config.toml", &cfg);
    p.rule(R1, "Never force-push to main", FORCE_PUSH);
    std::thread::scope(|s| {
        for _ in 0..8 {
            s.spawn(|| assert_eq!(p.gate(&["violation", R1], "", &[]).code, 0));
        }
    });
    let counters = p.read(".claude/gate/state/counters.toml");
    assert!(counters.contains("violations = 8"), "{counters}");
}

#[test]
fn a_held_lock_fails_loud_instead_of_writing() {
    use fs4::FileExt;
    let p = Project::new();
    p.hook_ok("session-start", "session_start", json!({}));
    p.rule(R1, "Never force-push to main", FORCE_PUSH);
    let lock = std::fs::File::open(p.path(".claude/gate/.lock")).unwrap();
    FileExt::lock(&lock).unwrap();
    let out = p.bash("git push -f origin main");
    assert_eq!(out.code, 2, "{}", out.stderr);
    assert!(out.stderr.contains(".lock"), "{}", out.stderr);
    FileExt::unlock(&lock).unwrap();
}

// ---- levels and ends (triage 27) ----

#[test]
fn demote_clears_the_counter() {
    let p = Project::new();
    p.rule(R1, "Never force-push to main", FORCE_PUSH);
    assert_eq!(p.bash("git push -f origin main").decision(), "deny");
    p.bash("git push -f origin main").passes();
    assert!(p.read(".claude/gate/state/counters.toml").contains("violations = 1"));
    assert_eq!(p.gate(&["demote", R1], "", &[]).code, 0);
    assert!(!p.read(".claude/gate/state/counters.toml").contains(R1));
}

#[test]
fn edit_soft_retry_passes_and_counts() {
    let p = Project::new();
    p.write("src/ui/a.rs", "");
    p.rule(R1, "UI colours come from theme tokens", "[scope]\npaths = [\"src/ui/**\"]\n[[violation]]\ntool = \"Edit\"\ncontent = '#[0-9a-fA-F]{6}'\nhint = \"Use theme.accent\"\n");
    assert_eq!(p.edit("src/ui/a.rs", "c: #ff00aa").decision(), "deny");
    p.edit("src/ui/a.rs", "c: #ff00aa").passes();
    assert!(p.read(".claude/gate/state/counters.toml").contains("violations = 1"));
    assert_eq!(p.edit("src/ui/a.rs", "c: #00ff00").decision(), "deny", "different content is a new attempt");
}

#[test]
fn an_edit_content_rule_covers_write_too() {
    let p = Project::new();
    p.rule(R1, "UI colours come from theme tokens", "[scope]\npaths = [\"src/ui/**\"]\n[[violation]]\ntool = \"Edit\"\ncontent = '#[0-9a-fA-F]{6}'\nhint = \"Use theme.accent\"\n");
    let w = p.hook("pre-tool-use", "pre_tool_use_write", json!({"tool_input": {"file_path": p.path("src/ui/c.rs"), "content": "#00ff00"}}));
    assert_eq!(w.decision(), "deny");
}

#[test]
fn failed_clippy_does_not_end_the_rule() {
    let p = Project::new();
    p.rule(R1, "Fix clippy warnings first", "[scope]\ntriggers = [\"feature\"]\n[[end]]\ntool = \"Bash\"\ncommand = [\"cargo\", \"clippy\"]\non = \"success\"\n");
    let out = p.hook("post-tool-use-failure", "post_tool_use_failure_bash", json!({"tool_input": {"command": "cargo clippy"}}));
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert!(!p.rule_file(R1).contains("status = \"ended\""));
}

#[test]
fn end_path_that_existed_then_vanished() {
    let p = Project::new();
    p.write("src/legacy/a.rs", "");
    p.start_turn("leave legacy alone until it is removed");
    let stdin = "rule = \"Leave legacy alone\"\nwhy = \"w\"\n[scope]\ntriggers = [\"legacy\"]\n[[end]]\npath = \"src/legacy/**\"\nevent = \"deleted\"\n";
    assert_eq!(p.gate(&["persist"], stdin, &[]).code, 0);
    let id = saved_ids(&p)[0].clone();
    p.hook_ok("session-start", "session_start", json!({}));
    assert!(!p.rule_file(&id).contains("status = \"ended\""));
    std::fs::remove_dir_all(p.path("src/legacy")).unwrap();
    p.hook_ok("session-start", "session_start", json!({}));
    assert!(p.rule_file(&id).contains("status = \"ended\""), "{}", p.rule_file(&id));
}

#[test]
fn persist_rejects_ends_that_already_hold() {
    let p = Project::new();
    p.write(".github/workflows/ci.yml", "on: push\n");
    p.start_turn("x");
    let created = "rule = \"r\"\nwhy = \"w\"\n[[end]]\npath = \".github/workflows/*.yml\"\nevent = \"created\"\n";
    let out = p.gate(&["persist"], created, &[]);
    assert_ne!(out.code, 0);
    assert!(out.stderr.contains("already"), "{}", out.stderr);
    let deleted = "rule = \"r\"\nwhy = \"w\"\n[[end]]\npath = \"src/nothing/**\"\nevent = \"deleted\"\n";
    assert_ne!(p.gate(&["persist"], deleted, &[]).code, 0);
    assert!(saved_ids(&p).is_empty());
}

// ---- D4: shadow copy ----

#[test]
fn shadow_restores_rule_removed_by_git_reset() {
    let p = Project::new();
    p.rule(R1, "Never force-push to main", FORCE_PUSH);
    p.git(&["add", &p.rule_path(R1)]);
    p.git(&["commit", "-qm", "rule"]);
    p.hook_ok("session-start", "session_start", json!({}));
    p.git(&["reset", "-q", "--hard", "HEAD~1"]);
    assert!(!p.exists(&p.rule_path(R1)));
    let out = p.hook("session-start", "session_start", json!({}));
    assert!(p.exists(&p.rule_path(R1)), "restored");
    assert!(out.context().contains("restored") || out.stdout.contains("restored"), "loud: {}", out.stdout);
    assert_eq!(p.bash("git push -f origin main").decision(), "deny");
}

/// Found in a real `claude -p` run: Claude Code sets CLAUDE_PLUGIN_DATA for
/// hooks but not for the agent's Bash tool, so `gate persist` with
/// supersedes deleted the old rule without its shadow copy, and the next
/// SessionStart "restored" the replaced rule.
#[test]
fn a_superseded_rule_stays_gone_when_persist_runs_without_plugin_data() {
    let p = Project::new();
    p.start_turn("never run make deploy");
    let no_data = [("CLAUDE_PLUGIN_DATA", "")];
    let out = p.gate(&["persist"], "rule = \"Never run make deploy\"\nwhy = \"all laptops\"\n", &no_data);
    assert_eq!(out.code, 0, "{}", out.stderr);
    let old = saved_ids(&p).pop().unwrap();
    p.hook_ok("session-start", "session_start", json!({})); // the shadow copy now holds it
    p.start_turn("make it a pattern");
    let stdin = format!(
        "rule = \"Never run make deploy\"\nwhy = \"all laptops\"\nsupersedes = [\"{old}\"]\n\
         [[violation]]\ntool = \"Bash\"\ncommand = [\"make\", \"deploy\"]\nhint = \"use make stage\"\n"
    );
    let out = p.gate(&["persist"], &stdin, &no_data);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert!(out.stdout.contains("replaced and deleted"), "{}", out.stdout);
    let out = p.hook("session-start", "session_start", json!({}));
    assert!(!out.stdout.contains("restored"), "the replaced rule came back: {}", out.stdout);
    let ids = saved_ids(&p);
    assert_eq!(ids.len(), 1, "{ids:?}");
    assert_ne!(ids[0], old);
}

/// The shadow is keyed by the project's path. A different repo at a reused
/// path (a fresh clone of something else) must not get the old rules.
#[test]
fn rules_of_another_repo_at_the_same_path_are_not_restored() {
    let p = Project::new();
    p.rule(R1, "Never force-push to main", FORCE_PUSH);
    p.hook_ok("session-start", "session_start", json!({}));
    std::fs::remove_dir_all(p.path(".git")).unwrap();
    std::fs::remove_dir_all(p.path(".claude")).unwrap();
    p.git(&["init", "-q", "-b", "main"]);
    p.git(&["config", "user.name", "Test Operator"]);
    p.git(&["config", "user.email", "operator@example.invalid"]);
    p.write("README.md", "a different project\n");
    p.git(&["add", "README.md"]);
    p.git(&["commit", "-qm", "other init"]);
    let out = p.hook("session-start", "session_start", json!({}));
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert!(!p.exists(&p.rule_path(R1)), "restored into another repo: {}", out.stdout);
    assert!(out.system_message().contains("found rules from another project at this path"), "loud: {}", out.stdout);
    assert!(out.context().contains("found rules from another project at this path"), "agent told: {}", out.stdout);
    assert!(out.system_message().contains("gate prune"), "{}", out.stdout);
    let prune = p.gate(&["prune"], "", &[]);
    assert_eq!(prune.code, 0, "{}", prune.stderr);
    assert!(prune.stdout.contains("of another project"), "{}", prune.stdout);
    let out = p.hook("session-start", "session_start", json!({}));
    assert!(!out.stdout.contains("another project"), "cleared: {}", out.stdout);
    assert!(!p.exists(&p.rule_path(R1)));
}

/// A shadow written by an older gate has no `repo` file: with the store
/// gone gate cannot tell whose rules they are, so it restores nothing, loudly;
/// with the store present a missing rule is restored as before.
#[test]
fn a_shadow_without_repo_file_is_trusted_only_while_the_store_has_rules() {
    let p = Project::new();
    p.rule(R1, "Never force-push to main", FORCE_PUSH);
    p.rule(R2, "Legacy needs care", "[scope]\ntriggers = [\"legacy\"]\n");
    p.hook_ok("session-start", "session_start", json!({}));
    let projects: Vec<_> = std::fs::read_dir(p.plugin_data().join("gate")).unwrap().flatten().collect();
    assert_eq!(projects.len(), 1);
    let meta = projects[0].path().join("repo");
    assert!(meta.exists(), "gate writes the repo file");
    std::fs::remove_file(&meta).unwrap();
    std::fs::remove_file(p.path(&p.rule_path(R2))).unwrap();
    let out = p.hook("session-start", "session_start", json!({}));
    assert!(p.exists(&p.rule_path(R2)), "store present: restored: {}", out.stdout);
    std::fs::remove_file(&meta).unwrap();
    std::fs::remove_dir_all(p.path(".claude")).unwrap();
    let out = p.hook("session-start", "session_start", json!({}));
    assert!(!p.exists(&p.rule_path(R1)), "store gone, owner unknown: {}", out.stdout);
    assert!(out.system_message().contains("found rules from another project at this path (repo unknown)"), "{}", out.stdout);
}

/// reviewer-live's probe: the identity followed HEAD, so an orphan branch
/// in the same repo looked like another project and the shadow was dropped.
#[test]
fn an_orphan_branch_in_the_same_repo_keeps_the_shadow() {
    let p = Project::new();
    p.rule(R1, "Never force-push to main", &format!("[promotion]\nlevel = \"hard\"\nat = 2026-12-04T17:12:00Z\nviolations = 2\n{FORCE_PUSH}"));
    p.hook_ok("session-start", "session_start", json!({}));
    p.git(&["checkout", "-q", "--orphan", "squashed"]);
    p.git(&["commit", "-qm", "squash"]);
    let out = p.hook("session-start", "session_start", json!({}));
    assert!(!out.stdout.contains("another project"), "same repo: {}", out.stdout);
    std::fs::remove_dir_all(p.path(".claude")).unwrap();
    let out = p.hook("session-start", "session_start", json!({}));
    assert!(p.exists(&p.rule_path(R1)), "restored on the orphan branch: {}", out.stdout);
    assert_eq!(p.bash("git push --force origin main").decision(), "deny", "still hard");
}

/// reviewer-live: a repo with no commits saved "none", and "none" now is
/// the same repo, not another project (a fresh `git init` demo project).
#[test]
fn a_repo_without_commits_still_gets_its_rules_back() {
    let p = Project::new();
    std::fs::remove_dir_all(p.path(".git")).unwrap();
    p.git(&["init", "-q", "-b", "main"]);
    p.rule(R1, "Never force-push to main", FORCE_PUSH);
    p.hook_ok("session-start", "session_start", json!({}));
    std::fs::remove_dir_all(p.path(".claude")).unwrap();
    let out = p.hook("session-start", "session_start", json!({}));
    assert!(p.exists(&p.rule_path(R1)), "restored: {}", out.stdout);
    assert!(!out.stdout.contains("another project"), "{}", out.stdout);
}

/// reviewer-live: an orphan branch whose old branch was then deleted keeps
/// the old root in the reflog; it is still the same repo.
#[test]
fn an_orphan_branch_after_the_old_branch_is_deleted_keeps_the_shadow() {
    let p = Project::new();
    p.rule(R1, "Never force-push to main", FORCE_PUSH);
    p.hook_ok("session-start", "session_start", json!({}));
    p.git(&["checkout", "-q", "--orphan", "squashed"]);
    p.git(&["commit", "-qm", "squash"]);
    p.git(&["branch", "-D", "main"]);
    std::fs::remove_dir_all(p.path(".claude")).unwrap();
    let out = p.hook("session-start", "session_start", json!({}));
    assert!(p.exists(&p.rule_path(R1)), "restored: {}", out.stdout);
    assert!(!out.stdout.contains("another project"), "{}", out.stdout);
}

/// A git that cannot answer (here: not on PATH) must not drop the shadow:
/// it is trusted, and SessionStart says so.
#[test]
fn an_unknown_repo_identity_trusts_the_shadow_loudly() {
    let p = Project::new();
    p.rule(R1, "Never force-push to main", FORCE_PUSH);
    p.hook_ok("session-start", "session_start", json!({}));
    std::fs::remove_dir_all(p.path(".claude")).unwrap();
    let no_git = tempfile::tempdir().unwrap();
    let out = p.hook_env("session-start", "session_start", json!({}), &[("PATH", no_git.path().to_str().unwrap())]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert!(p.exists(&p.rule_path(R1)), "trusted: {}", out.stdout);
    assert!(out.system_message().contains("could not tell which repo this is"), "{}", out.stdout);
    assert!(out.context().contains("could not tell which repo this is"), "{}", out.stdout);
}

/// Asking git for the roots walks every ref: a PreToolUse with the store in
/// place must not do it.
#[test]
fn pre_tool_use_with_the_store_in_place_does_not_ask_git_for_roots() {
    use std::os::unix::fs::PermissionsExt;
    let p = Project::new();
    p.rule(R1, "Never force-push to main", FORCE_PUSH);
    p.hook_ok("session-start", "session_start", json!({}));
    let bin = tempfile::tempdir().unwrap();
    let log = bin.path().join("calls.log");
    let real = String::from_utf8(std::process::Command::new("sh").args(["-c", "command -v git"]).output().unwrap().stdout).unwrap();
    let wrapper = bin.path().join("git");
    std::fs::write(&wrapper, format!("#!/bin/sh\necho \"$*\" >> '{}'\nexec '{}' \"$@\"\n", log.display(), real.trim())).unwrap();
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!("{}:{}", bin.path().display(), std::env::var("PATH").unwrap());
    let payload = json!({"tool_name": "Bash", "tool_input": {"command": "ls"}});
    let out = p.hook_env("pre-tool-use", "pre_tool_use_bash", payload, &[("PATH", &path)]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    let calls = std::fs::read_to_string(&log).unwrap_or_default();
    assert!(!calls.contains("rev-list"), "git calls: {calls}");
    let out = p.hook_env("session-start", "session_start", json!({}), &[("PATH", &path)]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert!(std::fs::read_to_string(&log).unwrap_or_default().contains("rev-list --max-parents=0 --all --reflog"), "SessionStart asks");
}

/// The same repo with its store deleted (git clean -fdx) still gets it back.
#[test]
fn rules_of_the_same_repo_are_restored_after_the_store_is_deleted() {
    let p = Project::new();
    p.rule(R1, "Never force-push to main", FORCE_PUSH);
    p.hook_ok("session-start", "session_start", json!({}));
    std::fs::remove_dir_all(p.path(".claude")).unwrap();
    let out = p.hook("session-start", "session_start", json!({}));
    assert!(p.exists(&p.rule_path(R1)), "{}", out.stdout);
    assert!(out.system_message().contains("restored rule"), "{}", out.stdout);
    assert!(!out.stdout.contains("another project"), "{}", out.stdout);
}

#[test]
fn shadow_restores_promotion_reverted_by_git_restore() {
    let p = Project::new();
    p.rule(R1, "Never force-push to main", FORCE_PUSH);
    p.git(&["add", &p.rule_path(R1)]);
    p.git(&["commit", "-qm", "rule"]);
    for _ in 0..2 {
        assert_eq!(p.bash("git push -f origin main").decision(), "deny");
        p.bash("git push -f origin main").passes();
    }
    assert!(p.rule_file(R1).contains("[promotion]"));
    p.git(&["restore", &p.rule_path(R1)]);
    assert!(!p.rule_file(R1).contains("[promotion]"));
    assert_eq!(p.bash("git push -f origin main").decision(), "deny");
    assert_eq!(p.bash("git push -f origin main").decision(), "deny", "still hard");
    assert!(p.rule_file(R1).contains("[promotion]"), "{}", p.rule_file(R1));
}

#[test]
fn prune_through_gate_is_not_restored() {
    let p = Project::new();
    p.rule(R1, "Old", &format!("status = \"ended\"\n{FORCE_PUSH}"));
    p.hook_ok("session-start", "session_start", json!({}));
    assert_eq!(p.gate(&["prune"], "", &[]).code, 0);
    p.hook_ok("session-start", "session_start", json!({}));
    assert!(!p.exists(&p.rule_path(R1)));
}

#[test]
fn demote_through_gate_is_not_restored() {
    let p = Project::new();
    p.rule(R1, "Never force-push to main", &format!("[promotion]\nlevel = \"hard\"\nat = 2026-12-04T17:12:00Z\nviolations = 2\n{FORCE_PUSH}"));
    p.hook_ok("session-start", "session_start", json!({}));
    assert_eq!(p.gate(&["demote", R1], "", &[]).code, 0);
    p.hook_ok("session-start", "session_start", json!({}));
    assert!(!p.rule_file(R1).contains("[promotion]"));
}

#[test]
fn without_plugin_data_gate_warns_and_doctor_fails() {
    let p = Project::new();
    let out = p.hook_env("session-start", "session_start", json!({}), &[("CLAUDE_PLUGIN_DATA", "")]);
    assert!(out.context().contains("CLAUDE_PLUGIN_DATA"), "{}", out.stdout);
    let doctor = p.gate(&["doctor"], "", &[("CLAUDE_PLUGIN_DATA", "")]);
    assert_eq!(doctor.code, 1, "{}", doctor.stdout);
}

// ---- loud failure per event (triage 1) ----

fn break_config(p: &Project) {
    p.hook_ok("session-start", "session_start", json!({}));
    p.write(".claude/gate/config.toml", "schema = 1\nfail_mode = \"sideways\"\n");
}

#[test]
fn broken_config_blocks_pre_tool_use_when_rules_exist() {
    let p = Project::new();
    break_config(&p);
    p.rule(R1, "Never force-push to main", FORCE_PUSH);
    let out = p.bash("ls");
    assert_eq!(out.code, 2);
    assert!(out.stderr.contains("config.toml"), "{}", out.stderr);
}

#[test]
fn broken_config_without_rules_lets_the_call_through_loudly() {
    let p = Project::new();
    break_config(&p);
    let out = p.bash("ls");
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert!(out.stdout.contains("gate failed"), "{}", out.stdout);
}

#[test]
fn broken_config_keeps_the_prompt_and_tells_the_model() {
    let p = Project::new();
    break_config(&p);
    let out = p.hook("user-prompt-submit", "user_prompt_submit", json!({}));
    assert_eq!(out.code, 0, "exit 2 would erase the prompt");
    assert!(out.context().contains("gate failed"), "{}", out.stdout);
    let start = p.hook("session-start", "session_start", json!({}));
    assert_eq!(start.code, 0);
    assert!(start.context().contains("gate failed"), "{}", start.stdout);
}

#[test]
fn broken_config_on_stop_never_loops() {
    let p = Project::new();
    break_config(&p);
    let first = p.hook("stop", "stop", json!({}));
    assert!(first.blocked_stop() && first.reason().contains("gate failed"), "{}", first.stdout);
    let again = p.hook("stop", "stop", json!({"stop_hook_active": true}));
    assert!(!again.blocked_stop(), "{}", again.stdout);
    assert!(again.stdout.contains("gate failed"), "the operator still sees it: {}", again.stdout);
}

// ---- review of the engine chunk (reviewer-engine B2, B3, S1, S2, L2) ----

#[test]
fn a_vanished_store_is_restored_before_enforcing() {
    let p = Project::new();
    p.rule(R1, "Never force-push to main", FORCE_PUSH);
    p.hook_ok("session-start", "session_start", json!({}));
    std::fs::remove_dir_all(p.path(".claude/gate")).unwrap();
    let out = p.bash("git push --force origin main");
    assert_eq!(out.decision(), "deny", "{}", out.stdout);
    assert!(out.system_message().contains("restored"), "{}", out.stdout);
}

#[test]
fn short_ids_reach_the_right_state() {
    let p = Project::new();
    p.start_turn("you broke it again");
    p.rule(R1, "Never force-push to main", FORCE_PUSH);
    let short = &R1[R1.len() - 8..];
    assert_eq!(p.gate(&["violation", short], "", &[]).code, 0);
    assert!(p.read(".claude/gate/state/counters.toml").contains(R1));
    assert_eq!(p.gate(&["demote", short], "", &[]).code, 0);
    assert!(!p.read(".claude/gate/state/counters.toml").contains(R1), "the real counter was cleared");
}

#[test]
fn bypass_by_short_id_lets_one_call_through() {
    let p = Project::new();
    p.rule(R2, "No force pushes", &format!("[promotion]\nlevel = \"hard\"\nat = 2026-12-04T17:12:00Z\nviolations = 2\n{FORCE_PUSH}"));
    assert_eq!(p.gate(&["bypass", &R2[R2.len() - 8..]], "", &[]).code, 0);
    p.bash("git push -f origin main").passes();
    assert_eq!(p.bash("git push -f origin main").decision(), "deny");
}

#[test]
fn a_symlinked_claude_md_is_written_through() {
    let p = Project::new();
    p.write("AGENTS.md", "# Agents\n");
    std::os::unix::fs::symlink("AGENTS.md", p.path("CLAUDE.md")).unwrap();
    p.start_turn("x");
    let out = p.gate(&["persist"], "rule = \"Use pnpm\"\nwhy = \"lockfile\"\n", &[]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert!(p.read("AGENTS.md").contains("Use pnpm"));
    assert!(std::fs::symlink_metadata(p.path("CLAUDE.md")).unwrap().file_type().is_symlink(), "the link stays");
}

#[test]
fn a_claude_md_link_out_of_the_project_fails_loud() {
    let p = Project::new();
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("x.md"), "").unwrap();
    std::os::unix::fs::symlink(outside.path().join("x.md"), p.path("CLAUDE.md")).unwrap();
    p.start_turn("x");
    let out = p.gate(&["persist"], "rule = \"Use pnpm\"\nwhy = \"lockfile\"\n", &[]);
    assert_ne!(out.code, 0);
    assert!(out.stderr.contains("outside the project"), "{}", out.stderr);
    assert_eq!(std::fs::read_to_string(outside.path().join("x.md")).unwrap(), "");
}

#[test]
fn ignored_files_count_as_present() {
    let p = Project::new();
    p.write(".gitignore", ".env\nbuild/\n");
    p.write(".env", "PORT=1\n");
    p.write("build/out.js", "");
    p.rule(R1, "Keep .env out of git", "[scope]\ntriggers = [\"env\"]\nanchors = [\"build/**\"]\n[[end]]\npath = \".env\"\nevent = \"deleted\"\n");
    p.hook_ok("session-start", "session_start", json!({}));
    let file = p.rule_file(R1);
    assert!(!file.contains("status = \"ended\"") && !file.contains("status = \"stale\""), "{file}");
}

#[test]
fn old_failures_of_other_sessions_are_cleared() {
    let p = Project::new();
    p.hook_ok("session-start", "session_start", json!({}));
    let old = json!({"session": "other", "tool": "Bash", "call": "x", "error": "e", "at": "2020-01-01T00:00:00Z"});
    let fresh = json!({"session": "other2", "tool": "Bash", "call": "y", "error": "e", "at": chrono::Utc::now().to_rfc3339()});
    p.write(".claude/gate/state/failures.jsonl", &format!("{old}\n{fresh}\n"));
    p.hook_ok("stop", "stop", json!({}));
    let left = p.read(".claude/gate/state/failures.jsonl");
    assert!(!left.contains("\"other\"") && left.contains("other2"), "{left}");
}

#[test]
fn incomplete_secret_search_is_loud() {
    let p = Project::new();
    std::fs::remove_dir_all(p.path(".git")).unwrap();
    p.write("a/b/c/d/e/f/g/h/i.txt", "");
    let out = p.hook("session-start", "session_start", json!({}));
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert!(out.context().contains("secret-file search was incomplete"), "{}", out.stdout);
    assert!(out.system_message().contains("incomplete"), "{}", out.stdout);
    let doctor = p.gate(&["doctor"], "", &[]);
    assert!(doctor.stdout.contains("WARN"), "{}", doctor.stdout);
}


/// A database password, built at runtime.
fn db_password() -> String {
    format!("{}{}", "Zq8vRw2Lx", "N4pT7kYb")
}

/// Operator ruling 2026-12-04: every .env value is redacted at any length.
/// Values that equal gate's own keys and fields (status words, key names,
/// a year, the project folder name, the session id) must not reach them:
/// only free text is redacted, so the store keeps loading.
#[test]
fn short_dotenv_values_do_not_touch_gate_owned_fields_or_keys() {
    let p = Project::new();
    let folder = p.root().file_name().unwrap().to_string_lossy().into_owned();
    let year = chrono::Utc::now().format("%Y").to_string();
    // Short words matter once every .env value is redacted at any length;
    // the long key names are redacted even by a length-gated redactor.
    let words = [
        "active", "rule", "why", "status", "level", "schema", "provenance", "who", "when", "id", "Test", "main",
        "status_reason", "transcript_path", "promote_after", "operator_wrote",
    ];
    let mut env: String = words.iter().enumerate().map(|(i, w)| format!("W{i}={w}\n")).collect();
    env.push_str(&format!("YEAR={year}\nFOLDER={folder}\nSESSION={SESSION}\nPW=hunter\nDB_PASSWORD={}\n", db_password()));
    p.write(".env", &env);
    p.start_turn("x");
    let out = p.gate(&["persist"], &format!("rule = \"keep the rule short\"\nwhy = \"the password hunter leaked, and {}\"\n", db_password()), &[]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    let id = saved_ids(&p).into_iter().next().expect("one rule saved");
    let file = p.rule_file(&id);
    let rule = Rule::from_toml(&file).unwrap_or_else(|e| panic!("rule file no longer loads ({e}):\n{file}"));
    assert_eq!(rule.id, id);
    assert_eq!(rule.status, Status::Active, "{file}");
    assert!(file.contains(&format!("when = \"{year}") ) || file.contains(&format!("when = {year}")), "provenance.when lost its year:\n{file}");
    assert!(!file.contains(&db_password()), "free text is still redacted:\n{file}");
    // Hooks that write state, then doctor over everything.
    let f = p.hook("post-tool-use-failure", "post_tool_use_failure_bash", json!({"error": "active rule why failed"}));
    assert_eq!(f.code, 0, "{}", f.stderr);
    for line in p.read(".claude/gate/state/failures.jsonl").lines() {
        let v: serde_json::Value = serde_json::from_str(line).expect("each failure line is JSON");
        assert!(!line.contains("[REDACTED:dotenv]\":"), "a JSON key was redacted: {line}");
        let _ = v;
    }
    p.start_turn("again");
    let d = p.gate(&["doctor"], "", &[]);
    assert_eq!(d.code, 0, "doctor failed:\n{}\n{}", d.stdout, d.stderr);
    let mut texts = vec![];
    all_text(&p.path(".claude/gate"), &mut texts);
    for (path, text) in texts {
        if path.ends_with(".toml") {
            let table: toml::Table = text.parse().unwrap_or_else(|e| panic!("{path} does not parse ({e}):\n{text}"));
            fn keys_clean(t: &toml::Table, path: &str) {
                for (k, v) in t {
                    assert!(!k.contains("REDACTED"), "{path}: key {k:?} was redacted");
                    if let toml::Value::Table(inner) = v {
                        keys_clean(inner, path);
                    }
                }
            }
            keys_clean(&table, &path);
        }
    }
}


/// Operator ruling 2026-12-04 (key list): a rule matcher holding a .env
/// secret would be stored redacted and never match again, so persist
/// refuses loudly, names the .env key, and writes nothing. Plain .env
/// values in a matcher are fine.
#[test]
fn persist_refuses_a_matcher_holding_a_dotenv_secret() {
    let p = Project::new();
    let token = format!("{}{}", "Qm7xT2vL9p", "R4wZk8Yd");
    let short = format!("{}{}", "hunt", "er2");
    p.write(".env", &format!("API_TOKEN={token}\nDB_PASSWORD={short}\nPORT=3000\n"));
    p.start_turn("x");
    let cases = [
        ("API_TOKEN", format!("[[violation]]\ntool = \"Bash\"\ncommand = [\"curl\"]\nargs_any = [\"{token}\"]\nhint = \"h\"\n")),
        ("DB_PASSWORD", format!("[[violation]]\ntool = \"Bash\"\ncommand = [\"mysql\"]\nargs_any = [\"-p{short}\", \"{short}\"]\nhint = \"h\"\n")),
        ("DB_PASSWORD", format!("[scope]\ntriggers = [\"{short}\"]\n")),
        ("API_TOKEN", format!("[scope]\ncommands = [[\"deploy\", \"{token}\"]]\n")),
        ("API_TOKEN", format!("[scope]\npaths = [\"secrets/{token}/**\"]\n")),
    ];
    for (key, body) in cases {
        let out = p.gate(&["persist"], &format!("rule = \"r\"\nwhy = \"w\"\n{body}"), &[]);
        assert_ne!(out.code, 0, "persist must refuse:\n{body}\nstdout {}\nstderr {}", out.stdout, out.stderr);
        let said = format!("{}{}", out.stdout, out.stderr);
        assert!(said.contains(key), "the refusal names {key}: {said}");
        assert!(!said.contains(&token) && !said.contains(&short), "the refusal does not repeat the secret: {said}");
        assert!(saved_ids(&p).is_empty(), "nothing written for:\n{body}");
    }
    // A plain .env value in a matcher is not a secret: persist accepts it.
    let out = p.gate(&["persist"], "rule = \"r\"\nwhy = \"w\"\n[[violation]]\ntool = \"Bash\"\ncommand = [\"npm\"]\nargs_any = [\"3000\"]\nhint = \"h\"\n", &[]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    let file = p.rule_file(&saved_ids(&p)[0]);
    assert!(file.contains("\"3000\""), "{file}");
}
