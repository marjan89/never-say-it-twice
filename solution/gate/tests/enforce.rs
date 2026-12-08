//! Rule levels end to end through PreToolUse: recall, soft, promotion, hard.

mod common;

use common::*;
use serde_json::json;

const PUSH_F: &str = "git push --force origin main";

fn violate_once(p: &Project) {
    assert_eq!(p.bash(PUSH_F).decision(), "deny", "soft denies first");
    p.bash(PUSH_F).passes(); // identical retry passes while soft
}

// ---- no rules ----

#[test]
fn no_rules_means_silent_allow() {
    let p = Project::new();
    let out = p.bash(PUSH_F);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert_eq!(out.decision(), "none");
}

// ---- soft ----

#[test]
fn soft_denies_with_hint_and_rule() {
    let p = Project::new();
    p.rule(R1, "Never force-push to main", FORCE_PUSH);
    let out = p.bash(PUSH_F);
    assert_eq!(out.decision(), "deny");
    assert!(out.reason().contains("Push to a branch and open a PR instead"), "{}", out.reason());
    assert!(out.reason().contains("Never force-push to main"), "{}", out.reason());
    assert!(out.reason().contains(R1), "{}", out.reason());
}

#[test]
fn soft_identical_retry_passes_and_counts() {
    let p = Project::new();
    p.rule(R1, "Never force-push to main", FORCE_PUSH);
    violate_once(&p);
    let counters = p.read(".claude/gate/state/counters.toml");
    assert!(counters.contains("violations = 1"), "{counters}");
    assert!(!p.rule_file(R1).contains("[promotion]"));
}

#[test]
fn self_correction_is_not_a_violation() {
    let p = Project::new();
    p.rule(R1, "Never force-push to main", FORCE_PUSH);
    assert_eq!(p.bash(PUSH_F).decision(), "deny");
    p.bash("git push origin feature").passes();
    assert!(!p.read_opt(".claude/gate/state/counters.toml").unwrap_or_default().contains("violations = 1"));
    assert_eq!(p.bash(PUSH_F).decision(), "deny", "pending was cleared, so this is a first attempt again");
}

#[test]
fn changed_but_still_violating_is_denied_again() {
    let p = Project::new();
    p.rule(R1, "Never force-push to main", FORCE_PUSH);
    assert_eq!(p.bash(PUSH_F).decision(), "deny");
    assert_eq!(p.bash("git push -f origin main").decision(), "deny");
}

#[test]
fn wrapped_and_bundled_forms_are_caught() {
    let p = Project::new();
    p.rule(R1, "Never force-push to main", FORCE_PUSH);
    for cmd in ["cd repo && sudo git push --force", r#"bash -c "git push -f""#, "git push -uf origin main", "F=--force; git push $F"] {
        assert_eq!(p.bash(cmd).decision(), "deny", "{cmd}");
    }
    p.bash("git push --force-with-lease origin feature").passes();
}

#[test]
fn content_violation_on_edit_and_write() {
    let p = Project::new();
    p.write("src/ui/a.rs", "");
    p.rule(R1, "UI colours come from theme tokens", "[scope]\npaths = [\"src/ui/**\"]\n[[violation]]\ntool = \"Edit\"\ncontent = '#[0-9a-fA-F]{6}\\b'\nhint = \"Use theme.accent\"\n[[violation]]\ntool = \"Write\"\ncontent = '#[0-9a-fA-F]{6}\\b'\nhint = \"Use theme.accent\"\n");
    assert_eq!(p.edit("src/ui/a.rs", "color: #ff00aa").decision(), "deny");
    p.edit("src/ui/a.rs", "color: theme.accent").passes();
    p.edit("src/core/b.rs", "color: #ff00aa").passes(); // out of scope
    let w = p.hook("pre-tool-use", "pre_tool_use_write", json!({"tool_input": {"file_path": p.path("src/ui/c.rs"), "content": "#00ff00"}}));
    assert_eq!(w.decision(), "deny");
}

// ---- promotion and hard ----

#[test]
fn two_violations_promote_to_hard() {
    let p = Project::new();
    p.rule(R1, "Never force-push to main", FORCE_PUSH);
    violate_once(&p);
    violate_once(&p);
    let file = p.rule_file(R1);
    assert!(file.contains("[promotion]") && file.contains("level = \"hard\""), "{file}");
    assert!(file.contains("violations = 2"), "{file}");
    assert_eq!(p.bash(PUSH_F).decision(), "deny");
    assert_eq!(p.bash(PUSH_F).decision(), "deny", "hard: identical retry is denied too");
}

#[test]
fn promotion_is_announced() {
    let p = Project::new();
    p.rule(R1, "Never force-push to main", FORCE_PUSH);
    violate_once(&p);
    assert_eq!(p.bash(PUSH_F).decision(), "deny");
    let second = p.bash(PUSH_F);
    assert!(second.context().contains("hard") || second.reason().contains("hard"), "{}", second.stdout);
}

#[test]
fn hard_survives_losing_state() {
    let p = Project::new();
    p.rule(R1, "Never force-push to main", FORCE_PUSH);
    violate_once(&p);
    violate_once(&p);
    std::fs::remove_dir_all(p.path(".claude/gate/state")).unwrap();
    assert_eq!(p.bash(PUSH_F).decision(), "deny");
    assert_eq!(p.bash(PUSH_F).decision(), "deny");
}

#[test]
fn hard_lets_a_compliant_call_through() {
    let p = Project::new();
    p.rule(R1, "Never force-push to main", &format!("[promotion]\nlevel = \"hard\"\nat = 2026-12-04T17:12:00Z\nviolations = 2\n{FORCE_PUSH}"));
    p.bash("git push origin feature").passes();
}

#[test]
fn promote_after_is_configurable() {
    let p = Project::new();
    p.hook_ok("session-start", "session_start", json!({}));
    let cfg = p.read(".claude/gate/config.toml").replace("promote_after = 2", "promote_after = 1");
    p.write(".claude/gate/config.toml", &cfg);
    p.rule(R1, "Never force-push to main", FORCE_PUSH);
    violate_once(&p);
    assert!(p.rule_file(R1).contains("[promotion]"));
}

// ---- recall ----

#[test]
fn recall_once_per_session_in_scope_only() {
    let p = Project::new();
    p.rule(R1, "UI components take props, never read global state", "[scope]\npaths = [\"src/ui/**\"]\n");
    let first = p.edit("src/ui/a.rs", "x");
    first.passes(); // recall never denies
    assert!(first.context().contains("never read global state"), "{}", first.stdout);
    assert!(!p.edit("src/ui/b.rs", "x").context().contains("global state"), "once per session");
    assert!(!p.edit("src/core/c.rs", "x").context().contains("global state"), "out of scope");
}

#[test]
fn recall_comes_back_in_a_new_session() {
    let mut p = Project::new();
    p.rule(R1, "UI components take props, never read global state", "[scope]\npaths = [\"src/ui/**\"]\n");
    assert!(p.edit("src/ui/a.rs", "x").context().contains("global state"));
    p.session = "99999999-2222-4333-8444-555555555555".into();
    assert!(p.edit("src/ui/a.rs", "x").context().contains("global state"));
}

/// Real `claude -p` runs: a gated rule scoped to src/ui was never shown
/// when the model worked there, only when it broke the rule. Gated rules
/// are now recalled like recall rules (enforcement unchanged).
#[test]
fn a_gated_path_rule_is_recalled_in_scope_only() {
    let p = Project::new();
    p.rule(
        R1,
        "In src/ui use log(), never print()",
        "[scope]\npaths = [\"src/ui/**\"]\n[[violation]]\ntool = \"Edit\"\ncontent = 'print\\('\nhint = \"use log()\"\n",
    );
    let first = p.edit("src/ui/a.py", "log('x')");
    first.passes();
    assert!(first.context().contains("gate recall: [") && first.context().contains("never print()"), "{}", first.stdout);
    assert!(!p.edit("src/ui/b.py", "log('y')").context().contains("never print()"), "once per session");
    let other = p.edit("src/db.py", "print('x')");
    other.passes();
    assert!(!other.context().contains("never print()"), "out of scope: {}", other.stdout);
    assert_eq!(p.edit("src/ui/c.py", "print('z')").decision(), "deny", "still enforced");
}

#[test]
fn ended_and_stale_rules_are_not_enforced() {
    let p = Project::new();
    p.rule(R1, "Never force-push to main", &format!("status = \"ended\"\n{FORCE_PUSH}"));
    p.rule(R2, "Never force-push to main either", &format!("status = \"stale\"\n{FORCE_PUSH}"));
    p.bash(PUSH_F).passes();
}

#[test]
fn two_matching_rules_show_both_hints() {
    let p = Project::new();
    p.rule(R1, "Never force-push to main", FORCE_PUSH);
    p.rule(R2, "No pushes on Friday", "[[violation]]\ntool = \"Bash\"\ncommand = [\"git\", \"push\"]\nhint = \"Wait for Monday\"\n");
    let out = p.bash(PUSH_F);
    assert_eq!(out.decision(), "deny");
    assert!(out.reason().contains(R1) && out.reason().contains(R2), "{}", out.reason());
}

// ---- fail closed / open ----

#[test]
fn unparsable_call_to_ruled_binary_fails_closed() {
    let p = Project::new();
    p.rule(R1, "Never force-push to main", FORCE_PUSH);
    let out = p.bash("git push $(");
    assert_eq!(out.decision(), "deny");
    assert!(out.reason().contains("could not parse"), "{}", out.reason());
}

#[test]
fn unparsable_call_to_unruled_binary_passes() {
    let p = Project::new();
    p.rule(R1, "Never force-push to main", FORCE_PUSH);
    p.bash("ls $(").passes();
}

#[test]
fn fail_open_lets_unparsable_through_loudly() {
    let p = Project::new();
    p.hook_ok("session-start", "session_start", json!({}));
    let cfg = p.read(".claude/gate/config.toml").replace("fail_mode = \"closed\"", "fail_mode = \"open\"");
    p.write(".claude/gate/config.toml", &cfg);
    p.rule(R1, "Never force-push to main", FORCE_PUSH);
    let out = p.bash("git push $(");
    out.passes();
    assert!(out.context().contains("could not parse"), "still loud: {}", out.stdout);
}

// ---- the store protects itself ----

#[test]
fn agent_cannot_edit_the_store() {
    let p = Project::new();
    p.rule(R1, "Never force-push to main", FORCE_PUSH);
    let rule = p.path(&p.rule_path(R1));
    let e = p.hook("pre-tool-use", "pre_tool_use_edit", json!({"tool_input": {"file_path": rule}}));
    assert_eq!(e.decision(), "deny");
    let w = p.hook("pre-tool-use", "pre_tool_use_write", json!({"tool_input": {"file_path": p.path(".claude/gate/config.toml")}}));
    assert_eq!(w.decision(), "deny");
    assert_eq!(p.bash(&format!("rm {}", p.rule_path(R1))).decision(), "deny");
    assert_eq!(p.bash("rm -rf .claude/gate").decision(), "deny");
}

#[test]
fn operator_commands_ask_the_operator() {
    let p = Project::new();
    for cmd in [format!("gate demote {R1}"), format!("gate bypass {R1}"), "gate prune".into(), format!("gate stale {R1}")] {
        assert_eq!(p.bash(&cmd).decision(), "ask", "{cmd}");
    }
}

#[test]
fn agent_commands_pass() {
    let p = Project::new();
    for cmd in ["gate persist < rule.toml", "gate persist --none", "gate doctor"] {
        assert_ne!(p.bash(cmd).decision(), "deny", "{cmd}");
        assert_ne!(p.bash(cmd).decision(), "ask", "{cmd}");
    }
}

#[test]
fn own_agent_commands_through_the_launcher_are_allowed() {
    let p = Project::new();
    let launcher = p.launcher();
    let launcher = launcher.to_str().unwrap();
    for cmd in [format!("{launcher} persist --none --session {SESSION}"), format!("{launcher} doctor")] {
        assert_eq!(p.bash(&cmd).decision(), "allow", "triage 17, no permission prompt every turn: {cmd}");
    }
}

#[test]
fn allow_never_covers_a_second_command() {
    let p = Project::new();
    p.rule(R1, "Never force-push to main", FORCE_PUSH);
    let launcher = p.launcher();
    let launcher = launcher.to_str().unwrap();
    let out = p.bash(&format!("{launcher} persist --none; rm -rf .claude/gate"));
    assert_eq!(out.decision(), "deny", "the store guard still applies: {}", out.stdout);
    let out = p.bash(&format!("{launcher} persist --none && git push -f origin main"));
    assert_eq!(out.decision(), "deny", "{}", out.stdout);
    let out = p.bash(&format!("{launcher} doctor && ls"));
    assert_ne!(out.decision(), "allow", "{}", out.stdout);
}

#[test]
fn operator_commands_ask_through_any_gate_binary() {
    let p = Project::new();
    let launcher = p.launcher();
    let launcher = launcher.to_str().unwrap();
    for gate in [launcher, "gate", "./solution/bin/darwin-arm64/gate", "/opt/x/bin/linux-x86_64/gate"] {
        for sub in [format!("demote {R1}"), format!("--dry-run bypass {R1}"), "prune".into(), format!("stale {R1}")] {
            let cmd = format!("{gate} {sub}");
            assert_eq!(p.bash(&cmd).decision(), "ask", "{cmd}");
        }
    }
}

// ---- evasion end to end (adversarial review R3-8, R3-9) ----

#[test]
fn repo_git_alias_is_resolved() {
    let p = Project::new();
    p.git(&["config", "alias.p", "push"]);
    p.rule(R1, "Never force-push to main", FORCE_PUSH);
    assert_eq!(p.bash("git p -f origin main").decision(), "deny");
}

#[test]
fn eval_and_wrappers_are_denied() {
    let p = Project::new();
    p.rule(R1, "Never force-push to main", FORCE_PUSH);
    for cmd in [r#"eval "git push -f""#, "timeout 60 git push -f", "git -C . push --force", "echo 'git push -f' | sh"] {
        assert_eq!(p.bash(cmd).decision(), "deny", "{cmd}");
    }
}

#[test]
fn heredoc_commit_is_not_failed_closed() {
    let p = Project::new();
    p.rule(R1, "Never force-push to main", FORCE_PUSH);
    let out = p.bash("git commit -m \"$(cat <<'EOF'\nFix the thing\nEOF\n)\"");
    assert_eq!(out.decision(), "none", "{}", out.stdout);
}

#[test]
fn dynamic_push_argument_fails_closed() {
    let p = Project::new();
    p.rule(R1, "Never force-push to main", FORCE_PUSH);
    let out = p.bash("git push $(cat flags.txt) origin main");
    assert_eq!(out.decision(), "deny");
    assert!(out.reason().contains("could not"), "{}", out.reason());
}

#[test]
fn bash_write_into_content_ruled_path_is_denied() {
    let p = Project::new();
    p.write("src/ui/a.rs", "");
    p.rule(R1, "UI colours come from theme tokens", "[scope]\npaths = [\"src/ui/**\"]\n[[violation]]\ntool = \"Edit\"\ncontent = '#[0-9a-fA-F]{6}'\nhint = \"Use theme.accent\"\n");
    for cmd in ["echo 'c: #ff00aa' > src/ui/a.rs", "sed -i '' 's/a/b/' src/ui/a.rs", "cp /tmp/x src/ui/a.rs", "cat x | tee src/ui/a.rs"] {
        let out = p.bash(cmd);
        assert_eq!(out.decision(), "deny", "{cmd}");
        assert!(out.reason().contains("Edit"), "hint says use Edit/Write: {}", out.reason());
    }
    assert_eq!(p.bash("cat src/ui/a.rs").decision(), "none");
}
