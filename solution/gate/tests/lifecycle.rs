//! Hook contracts: what gate answers on each Claude Code event.

mod common;

use common::*;
use serde_json::json;

// ---- SessionStart: idempotent init ----

#[test]
fn session_start_creates_store_with_private_modes() {
    let p = Project::new();
    let out = p.hook("session-start", "session_start", json!({}));
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert_eq!(p.mode(".claude/gate"), 0o700);
    assert_eq!(p.mode(".claude/gate/rules"), 0o700);
    assert_eq!(p.mode(".claude/gate/state"), 0o700);
    assert_eq!(p.mode(".claude/gate/config.toml"), 0o600);
    let config = p.read(".claude/gate/config.toml");
    assert!(config.contains("fail_mode = \"closed\""), "{config}");
    assert!(config.contains("promote_after = 2"), "{config}");
}

#[test]
fn session_start_is_idempotent_and_gitignores_state_once() {
    let p = Project::new();
    for _ in 0..3 {
        assert_eq!(p.hook("session-start", "session_start", json!({})).code, 0);
    }
    let gi = p.read(".gitignore");
    assert_eq!(gi.matches(".claude/gate/state/").count(), 1, "{gi}");
}

#[test]
fn session_start_reapplies_modes() {
    let p = Project::new();
    p.rule(R1, "Never force-push to main", FORCE_PUSH);
    std::fs::set_permissions(p.path(&p.rule_path(R1)), std::os::unix::fs::PermissionsExt::from_mode(0o644)).unwrap();
    p.hook_ok("session-start", "session_start", json!({}));
    assert_eq!(p.mode(&p.rule_path(R1)), 0o600);
}

#[test]
fn session_start_leaves_claude_md_alone_without_general_rules() {
    let p = Project::new();
    let out = p.hook("session-start", "session_start", json!({}));
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert!(!p.exists("CLAUDE.md"));
}

/// The usage line: the absolute launcher path and this session's id (triage 18, D7).
fn usage_line_in(p: &Project, ctx: &str) -> bool {
    ctx.contains(p.launcher().to_str().unwrap()) && ctx.contains(&format!("--session {SESSION}"))
}

#[test]
fn session_start_injects_usage_not_an_index_of_rules() {
    let p = Project::new();
    p.rule(R1, "Never force-push to main", FORCE_PUSH);
    p.rule(R2, "General rule lives in CLAUDE.md", "");
    p.rule(R3, "Ended rule", "status = \"ended\"\n[scope]\npaths = [\"src/**\"]\n");
    let out = p.hook("session-start", "session_start", json!({}));
    let ctx = out.context();
    assert!(usage_line_in(&p, &ctx), "{ctx}");
    assert!(!ctx.contains("Never force-push to main"), "scoped rules act when in scope, not up front (D7): {ctx}");
    assert!(!ctx.contains(R2), "general rules come from CLAUDE.md: {ctx}");
    assert!(!ctx.contains(R3), "ended rules are not injected: {ctx}");
}

#[test]
fn session_start_after_compact_injects_usage_again() {
    let p = Project::new();
    p.rule(R1, "Never force-push to main", FORCE_PUSH);
    let out = p.hook("session-start", "session_start", json!({"source": "compact"}));
    let ctx = out.context();
    assert!(usage_line_in(&p, &ctx), "{ctx}");
    assert!(!ctx.contains("Never force-push to main"), "{ctx}");
}

// ---- staleness and end conditions ----

#[test]
fn missing_anchor_marks_rule_stale() {
    let p = Project::new();
    p.rule(R1, "Keep old.rs in sync", "[scope]\nanchors = [\"src/old.rs\"]\ntriggers = [\"sync\"]\n");
    let out = p.hook("session-start", "session_start", json!({}));
    let file = p.rule_file(R1);
    assert!(file.contains("status = \"stale\""), "{file}");
    assert!(file.contains("status_reason"), "{file}");
    assert!(out.context().contains("stale"), "operator and agent are told: {}", out.context());
}

#[test]
fn persist_fills_anchors_from_matching_scope_paths() {
    let p = Project::new();
    p.write("src/ui/a.rs", "");
    p.start_turn("UI uses tokens");
    let stdin = "rule = \"UI uses tokens\"\nwhy = \"one palette\"\n[scope]\npaths = [\"src/ui/**\", \"src/legacy/**\"]\n";
    let out = p.gate(&["persist"], stdin, &[]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    let id = std::fs::read_dir(p.path(".claude/gate/rules")).unwrap().next().unwrap().unwrap().path();
    let id = id.file_stem().unwrap().to_str().unwrap().to_string();
    let saved = gate::schema::Rule::from_toml(&p.rule_file(&id)).unwrap();
    assert_eq!(saved.scope.anchors, vec!["src/ui/**".to_string()], "only paths that match at save time");
    std::fs::remove_file(p.path("src/ui/a.rs")).unwrap();
    p.hook_ok("session-start", "session_start", json!({}));
    assert!(p.rule_file(&id).contains("status = \"stale\""), "{}", p.rule_file(&id));
}

#[test]
fn scope_paths_without_anchors_do_not_make_a_rule_stale() {
    let p = Project::new();
    p.rule(R2, "Legacy needs care", "[scope]\npaths = [\"src/legacy/**\"]\n");
    p.hook_ok("session-start", "session_start", json!({}));
    assert!(!p.rule_file(R2).contains("status = \"stale\""), "{}", p.rule_file(R2));
}

#[test]
fn end_path_deleted_ends_rule() {
    let p = Project::new();
    p.rule(R1, "Do not touch legacy until it is removed", "[scope]\ntriggers = [\"legacy\"]\n[[end]]\npath = \"src/legacy/**\"\nevent = \"deleted\"\n");
    p.hook_ok("session-start", "session_start", json!({}));
    assert!(p.rule_file(R1).contains("status = \"ended\""), "{}", p.rule_file(R1));
}

/// Job 2's core case: "leave src/legacy alone until it is removed". persist
/// fills anchors from the scope path, so the anchor and the end condition
/// name the same folder; when it goes, the met end condition wins over
/// staleness.
#[test]
fn a_met_end_wins_over_a_missing_anchor() {
    let p = Project::new();
    p.write("src/legacy/old.rs", "");
    p.start_turn("leave src/legacy alone until it is removed");
    let stdin = "rule = \"Do not edit src/legacy\"\nwhy = \"being removed\"\n[scope]\npaths = [\"src/legacy/**\"]\n\
                 [[end]]\npath = \"src/legacy/**\"\nevent = \"deleted\"\n";
    let out = p.gate(&["persist"], stdin, &[]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    let id = std::fs::read_dir(p.path(".claude/gate/rules")).unwrap().next().unwrap().unwrap().path();
    let id = id.file_stem().unwrap().to_str().unwrap().to_string();
    let saved = gate::schema::Rule::from_toml(&p.rule_file(&id)).unwrap();
    assert_eq!(saved.scope.anchors, vec!["src/legacy/**".to_string()], "test setup: persist filled the anchor");
    std::fs::remove_dir_all(p.path("src/legacy")).unwrap();
    let out = p.hook_ok("session-start", "session_start", json!({}));
    let file = p.rule_file(&id);
    assert!(file.contains("status = \"ended\""), "{file}");
    assert!(file.contains("no longer exists"), "{file}");
    assert!(!file.contains("stale"), "{file}");
    assert!(out.context().contains("ended"), "{}", out.context());
}

#[test]
fn end_path_created_ends_rule() {
    let p = Project::new();
    let body = "[scope]\ntriggers = [\"ci\"]\n[[end]]\npath = \".github/workflows/*.yml\"\nevent = \"created\"\n";
    p.rule(R1, "Run tests by hand until CI exists", body);
    p.hook_ok("session-start", "session_start", json!({}));
    assert!(!p.rule_file(R1).contains("status = \"ended\""), "no workflow yet");
    p.write(".github/workflows/ci.yml", "on: push\n");
    p.hook_ok("session-start", "session_start", json!({}));
    assert!(p.rule_file(R1).contains("status = \"ended\""), "{}", p.rule_file(R1));
}

#[test]
fn end_git_merged_ends_rule() {
    let p = Project::new();
    p.rule(R1, "Leave the checkout page alone until redesign is merged", "[scope]\ntriggers = [\"checkout\"]\n[[end]]\ngit_merged = \"redesign\"\n");
    p.git(&["add", &p.rule_path(R1)]);
    p.git(&["commit", "-qm", "rule"]);
    p.git(&["checkout", "-qb", "redesign"]);
    p.write("page.txt", "new\n");
    p.git(&["add", "."]);
    p.git(&["commit", "-qm", "redesign"]);
    p.git(&["checkout", "-q", "main"]);
    p.hook_ok("session-start", "session_start", json!({}));
    assert!(!p.rule_file(R1).contains("status = \"ended\""), "not merged yet");
    p.git(&["merge", "-q", "redesign"]);
    p.hook_ok("stop", "stop", json!({}));
    assert!(p.rule_file(R1).contains("status = \"ended\""), "checked on Stop too: {}", p.rule_file(R1));
}

#[test]
fn end_tool_success_ends_rule_on_post_tool_use() {
    let p = Project::new();
    p.rule(R1, "Fix clippy warnings before adding features", "[scope]\ntriggers = [\"feature\"]\n[[end]]\ntool = \"Bash\"\ncommand = [\"cargo\", \"clippy\"]\non = \"success\"\n");
    let out = p.hook(
        "post-tool-use",
        "post_tool_use_write",
        json!({"tool_name": "Bash", "tool_input": {"command": "cargo clippy --all-targets"},
               "tool_response": {"stdout": "", "stderr": "", "interrupted": false}}),
    );
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert!(p.rule_file(R1).contains("status = \"ended\""), "{}", p.rule_file(R1));
}

#[test]
fn prose_end_is_never_enforced() {
    let p = Project::new();
    p.rule(R1, "Freeze the API", "[scope]\ntriggers = [\"api\"]\n[[end]]\nprose = \"until the redesign lands\"\n");
    let start = p.hook("session-start", "session_start", json!({}));
    assert!(start.context().contains("until the redesign lands"), "prose is shown to the model: {}", start.stdout);
    assert!(!p.hook("stop", "stop", json!({})).blocked_stop());
    assert!(!p.rule_file(R1).contains("status = \"ended\""));
}

// ---- UserPromptSubmit: triggers ----

#[test]
fn trigger_word_injects_rule() {
    let p = Project::new();
    p.rule(R1, "Bump Cargo.toml and CHANGELOG before a release", "[scope]\ntriggers = [\"release\"]\n");
    let hit = p.hook("user-prompt-submit", "user_prompt_submit", json!({"prompt": "let's cut a release"}));
    assert!(hit.context().contains("Bump Cargo.toml"), "{}", hit.stdout);
    let miss = p.hook("user-prompt-submit", "user_prompt_submit", json!({"prompt": "fix the login bug"}));
    assert!(!miss.stdout.contains("Bump Cargo.toml"), "{}", miss.stdout);
}

// ---- PostToolUseFailure + Stop ----

#[test]
fn failure_then_stop_asks_for_a_lesson() {
    let p = Project::new();
    p.start_turn("run the tests");
    assert_eq!(p.gate(&["persist", "--none"], "", &[]).code, 0); // turn already handled: only the lesson question remains
    let f = p.hook("post-tool-use-failure", "post_tool_use_failure_bash", json!({}));
    assert_eq!(f.code, 0, "{}", f.stderr);
    let stop = p.hook("stop", "stop", json!({}));
    assert!(stop.blocked_stop(), "{}", stop.stdout);
    assert!(stop.reason().contains("What does this failure teach us"), "{}", stop.reason());
    assert!(stop.reason().contains("ls does_not_exist_dir"), "the failed call is shown: {}", stop.reason());
}

/// Found in real `claude -p` runs: a `gate persist` with a TOML mistake
/// failed loudly, the model fixed it at once, and then Stop still asked
/// "What does this failure teach us?" about gate's own command. gate's
/// own errors already say what to fix; they are not lessons about the project.
#[test]
fn a_failed_gate_command_is_not_a_lesson() {
    let p = Project::new();
    p.start_turn("run the tests");
    assert_eq!(p.gate(&["persist", "--none"], "", &[]).code, 0); // only a lesson could block Stop
    let command = format!("{} persist --session x <<'EOF'\nrule = 1\nEOF", p.launcher().display());
    let f = p.hook(
        "post-tool-use-failure",
        "post_tool_use_failure_bash",
        json!({"tool_input": {"command": command}, "error": "Exit code 1\ngate: not a valid rule file"}),
    );
    assert_eq!(f.code, 0, "{}", f.stderr);
    let stop = p.hook("stop", "stop", json!({}));
    assert!(!stop.blocked_stop(), "{}", stop.stdout);
}

/// Real `claude -p` runs: models guessed `[[end]] when = "..."` and
/// `command = "make"`, and saved "never run make deploy" with no
/// [[violation]], so gate could not enforce it. SessionStart shows the
/// shapes and says a forbidding rule needs a violation block.
#[test]
fn session_start_shows_the_block_shapes() {
    let p = Project::new();
    let ctx = p.hook("session-start", "session_start", json!({})).context();
    assert!(ctx.contains("[[violation]] tool = \"Bash\", command = [\"make\", \"deploy\"]"), "{ctx}");
    assert!(ctx.contains("[[end]] one of: git_merged = \"branch\" | path = \"glob\", event = \"deleted\" | prose = \"...\""), "{ctx}");
    assert!(ctx.contains("[scope] paths = [\"src/ui/**\"]"), "{ctx}");
    assert!(ctx.contains("A rule that forbids a command or text needs a [[violation]] block"), "{ctx}");
}

#[test]
fn stop_says_a_forbidding_rule_needs_a_violation_block() {
    let p = Project::new();
    p.start_turn("never run make deploy");
    let stop = p.hook("stop", "stop", json!({}));
    assert!(stop.reason().contains("A rule that forbids a command or text needs a [[violation]] block"), "{}", stop.reason());
}

/// Job 5 (operator decision): gate does not edit hand-written CLAUDE.md
/// lines (D2), so SessionStart and Stop tell the model what to do with one
/// a new rule repeats or contradicts. A real run left the hand-written line
/// changed AND the rule in gate's block: CLAUDE.md said it twice.
const HAND_WRITTEN: &str = "A hand-written CLAUDE.md line that a new rule repeats or contradicts: remove it when the rule \
                            shows in gate's block (general, or '(enforced)'), otherwise change it, so CLAUDE.md says it once.";

#[test]
fn stop_asks_to_change_a_contradicted_hand_written_line() {
    let p = Project::new();
    p.start_turn("from now on tests run with make test, not python3 -m unittest");
    let stop = p.hook("stop", "stop", json!({}));
    assert!(stop.reason().contains(HAND_WRITTEN), "{}", stop.reason());
}

#[test]
fn session_start_says_what_to_do_with_a_repeated_hand_written_line() {
    let p = Project::new();
    let ctx = p.hook("session-start", "session_start", json!({})).context();
    assert!(ctx.contains(HAND_WRITTEN), "{ctx}");
}

/// The model put `source` at the top level after reading `(source = "operator")`.
#[test]
fn the_claude_md_import_offer_puts_source_under_provenance() {
    let p = Project::new();
    p.write("CLAUDE.md", "# x\n\n- Run tests with make test.\n");
    let ctx = p.hook("session-start", "session_start", json!({})).context();
    assert!(ctx.contains("[provenance] source = \"operator\""), "{ctx}");
}

// ---- pipefail (operator decision, revises D6) ----

const PIPEFAIL: &str = "set -o pipefail 2>/dev/null || true # gate: failing pipeline stages fail the call";

#[test]
fn session_start_turns_on_pipefail_once() {
    let p = Project::new();
    let env_file = p.path("claude-env.sh");
    std::fs::write(&env_file, "export A=1\n").unwrap();
    let env = [("CLAUDE_ENV_FILE", env_file.to_str().unwrap())];
    for source in ["startup", "resume", "compact"] {
        let out = p.hook_env("session-start", "session_start", json!({"source": source}), &env);
        assert_eq!(out.code, 0, "{}", out.stderr);
        assert!(!out.stdout.contains("could not turn on pipefail"), "{}", out.stdout);
    }
    let text = std::fs::read_to_string(&env_file).unwrap();
    assert!(text.starts_with("export A=1\n"), "the file's own lines stay: {text}");
    assert_eq!(text.matches(PIPEFAIL).count(), 1, "written once: {text}");
}

#[test]
fn without_an_env_file_pipefail_is_reported_loudly() {
    let p = Project::new();
    let out = p.hook("session-start", "session_start", json!({}));
    let msg = "gate: could not turn on pipefail (CLAUDE_ENV_FILE is not set); a failing command piped into another can look like success.";
    assert!(out.system_message().contains(msg), "{}", out.stdout);
    assert!(out.context().contains(msg), "{}", out.stdout);
}

#[test]
fn an_unwritable_env_file_is_reported_loudly() {
    use std::os::unix::fs::PermissionsExt;
    let p = Project::new();
    let env_file = p.path("claude-env.sh");
    std::fs::write(&env_file, "").unwrap();
    std::fs::set_permissions(&env_file, std::fs::Permissions::from_mode(0o400)).unwrap();
    let out = p.hook_env("session-start", "session_start", json!({}), &[("CLAUDE_ENV_FILE", env_file.to_str().unwrap())]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert!(out.system_message().contains("gate: could not turn on pipefail ("), "{}", out.stdout);
    assert!(out.context().contains("a failing command piped into another can look like success"), "{}", out.stdout);
}

/// Exit code 141: a reader (`head`) closed the pipe early. Under pipefail
/// that is how `cmd | head` ends, not a failure.
#[test]
fn exit_141_is_not_a_failure() {
    let p = Project::new();
    p.start_turn("show the first line");
    assert_eq!(p.gate(&["persist", "--none"], "", &[]).code, 0); // only a lesson could block Stop
    let f = p.hook(
        "post-tool-use-failure",
        "post_tool_use_failure_bash",
        json!({"tool_input": {"command": "yes | head -1"}, "error": "Exit code 141\ny"}),
    );
    assert_eq!(f.code, 0, "{}", f.stderr);
    assert!(!p.read_opt(".claude/gate/state/failures.jsonl").unwrap_or_default().contains("yes | head"));
    let stop = p.hook("stop", "stop", json!({}));
    assert!(!stop.blocked_stop(), "{}", stop.stdout);
}

/// Records one failed Bash call with this command and first error line;
/// true when Stop then asks about it.
fn asks_about(command: &str, first_line: &str) -> bool {
    let p = Project::new();
    p.start_turn("run it");
    assert_eq!(p.gate(&["persist", "--none"], "", &[]).code, 0);
    let f = p.hook(
        "post-tool-use-failure",
        "post_tool_use_failure_bash",
        json!({"tool_input": {"command": command}, "error": format!("{first_line}\nsome output")}),
    );
    assert_eq!(f.code, 0, "{}", f.stderr);
    p.hook("stop", "stop", json!({})).blocked_stop()
}

/// Operator addition: grep finding no match exits 1; under pipefail that
/// fails `grep x f | wc -l`. Not a lesson.
#[test]
fn exit_1_of_a_pipeline_with_grep_is_not_a_failure() {
    for command in ["grep x f | wc -l", "egrep x f | wc -l", "fgrep x f | sort", "rg x | head", "git grep x | wc -l", "cat f | grep x", "grep x f"] {
        assert!(!asks_about(command, "Exit code 1"), "{command}");
    }
}

/// reviewer-live: in `make build && ls | grep app` the exit 1 may come from
/// make; only a command that is one pipeline (or a lone grep) is exempt.
#[test]
fn exit_1_of_a_list_holding_a_grep_pipeline_is_a_failure() {
    assert!(asks_about("make build && ls | grep app", "Exit code 1"));
    assert!(asks_about("ls | grep app; make build", "Exit code 1"));
}

/// Operator decision (exploration probes): real runs asked "What does this
/// failure teach us?" because `cat CLAUDE.md 2>/dev/null` exits 1 on a
/// project without one. (1) test, [ and [[ alone never fail; (2) read-only
/// probes (cat ls head tail wc stat file) whose stderr is discarded, mixed
/// with tests, in lists or pipelines, are no failure on any exit.
#[test]
fn quiet_read_only_probes_and_tests_are_not_failures() {
    for (command, code) in [
        ("test -f CLAUDE.md", "Exit code 1"),
        ("[ -d .claude ]", "Exit code 1"),
        ("[[ -e notes.db ]]", "Exit code 2"),
        ("cat CLAUDE.md 2>/dev/null", "Exit code 1"),
        ("cat CLAUDE.md &>/dev/null", "Exit code 1"),
        ("ls docs 2>/dev/null && cat docs/a.md 2>/dev/null", "Exit code 2"),
        ("test -f x && cat x 2>/dev/null", "Exit code 1"),
        ("cat a 2>/dev/null | head -5 2>/dev/null", "Exit code 1"),
        ("stat x 2>/dev/null; file y 2>/dev/null; wc -l z 2>/dev/null; tail -3 w 2>/dev/null", "Exit code 1"),
        // Operator refinement: in a `;` (or newline) list bash returns only the
        // last command's status, so only the last element decides: an earlier
        // bare `ls`, or even an earlier `make build`, cannot be what failed.
        ("ls; cat package.json 2>/dev/null", "Exit code 1"),
        ("ls; cat package.json 2>/dev/null; ls .claude 2>/dev/null; cat CLAUDE.md 2>/dev/null", "Exit code 1"),
        ("make build; cat x 2>/dev/null", "Exit code 1"),
    ] {
        assert!(!asks_about(command, code), "{command}");
    }
}

#[test]
fn errors_hidden_by_other_commands_or_shown_reads_are_failures() {
    for command in [
        "make test 2>/dev/null",
        "ls x 2>/dev/null && npm run build 2>/dev/null",
        "cat missing.txt",
        "cat x 2>/dev/null | wc -l",
        "cat $(ls) 2>/dev/null",
        "make build && cat x 2>/dev/null",
        "ls x 2>/dev/null; make build",
        "cat x 2>/dev/null || make build",
        "(cat x 2>/dev/null)",
    ] {
        assert!(asks_about(command, "Exit code 1"), "{command}");
    }
}

#[test]
fn exit_1_of_a_pipeline_without_grep_is_a_failure() {
    assert!(asks_about("python3 t.py | tail", "Exit code 1"));
    assert!(asks_about("grep x f | wc -l", "Exit code 2"), "grep's own error is exit 2");
    assert!(asks_about("echo grep | python3 t.py", "Exit code 1"), "the word grep is not a grep stage");
}

#[test]
fn exit_2_is_still_a_failure() {
    let p = Project::new();
    p.start_turn("run it");
    assert_eq!(p.gate(&["persist", "--none"], "", &[]).code, 0);
    let f = p.hook("post-tool-use-failure", "post_tool_use_failure_bash", json!({}));
    assert_eq!(f.code, 0, "{}", f.stderr);
    let stop = p.hook("stop", "stop", json!({}));
    assert!(stop.blocked_stop(), "{}", stop.stdout);
    assert!(stop.reason().contains("Exit code 2"), "{}", stop.reason());
}

/// reviewer-live: a project's own binary named gate is not gate's launcher;
/// its failures are lessons like any other.
#[test]
fn a_failed_project_binary_named_gate_is_a_lesson() {
    let p = Project::new();
    p.start_turn("run the gate script");
    assert_eq!(p.gate(&["persist", "--none"], "", &[]).code, 0);
    let f = p.hook(
        "post-tool-use-failure",
        "post_tool_use_failure_bash",
        json!({"tool_input": {"command": "./bin/gate check"}, "error": "Exit code 2\nbad config"}),
    );
    assert_eq!(f.code, 0, "{}", f.stderr);
    assert!(p.hook("stop", "stop", json!({})).blocked_stop());
}

#[test]
fn stop_clears_failures() {
    let p = Project::new();
    p.start_turn("run the tests");
    assert_eq!(p.gate(&["persist", "--none"], "", &[]).code, 0);
    p.hook_ok("post-tool-use-failure", "post_tool_use_failure_bash", json!({}));
    assert!(p.hook("stop", "stop", json!({})).blocked_stop());
    let again = p.hook("stop", "stop", json!({"stop_hook_active": true}));
    assert!(!again.blocked_stop(), "{}", again.stdout);
    let later = p.hook("stop", "stop", json!({}));
    assert!(!later.blocked_stop(), "failures were cleared: {}", later.stdout);
}

#[test]
fn stop_hook_active_never_blocks() {
    let p = Project::new();
    p.start_turn("never force-push to main");
    p.hook_ok("post-tool-use-failure", "post_tool_use_failure_bash", json!({}));
    let out = p.hook("stop", "stop", json!({"stop_hook_active": true}));
    assert!(!out.blocked_stop(), "{}", out.stdout);
}

#[test]
fn stop_asks_to_persist_after_operator_wrote() {
    let p = Project::new();
    p.start_turn("never force-push to main, it lost commits last week");
    let out = p.hook("stop", "stop", json!({}));
    assert!(out.blocked_stop(), "{}", out.stdout);
    let reason = out.reason();
    assert!(reason.contains("Did the operator set a rule or make a decision"), "{reason}");
    assert!(reason.contains("whole CLAUDE.md"), "job 5 clause: {reason}");
    assert!(reason.contains("gate violation"), "correction clause: {reason}");
}

#[test]
fn stop_does_not_ask_twice_once_persist_ran() {
    let p = Project::new();
    p.start_turn("never force-push to main");
    let stdin = "rule = \"Never force-push to main\"\nwhy = \"lost commits\"\n";
    let saved = p.gate(&["persist"], stdin, &[]);
    assert_eq!(saved.code, 0, "{}", saved.stderr);
    assert!(!p.hook("stop", "stop", json!({})).blocked_stop());
}

#[test]
fn stop_does_not_ask_after_persist_none() {
    let p = Project::new();
    p.start_turn("what does this function do?");
    assert_eq!(p.gate(&["persist", "--none"], "", &[]).code, 0);
    assert!(!p.hook("stop", "stop", json!({})).blocked_stop());
}

/// D1: the persist question is armed only by a prompt with a rule cue.
#[test]
fn stop_does_not_ask_without_a_rule_cue() {
    let p = Project::new();
    p.start_turn("what does this function do?");
    let out = p.hook("stop", "stop", json!({}));
    assert!(!out.blocked_stop(), "{}", out.stdout);
}

#[test]
fn rule_cues_are_whole_words_with_simple_stemming() {
    for prompt in ["Always run the linter", "we DON'T vendor deps", "do not touch it", "use pnpm instead",
                   "from now on, squash", "remember the port", "stop adding comments", "it broke again",
                   "keep it until friday", "because it is slow", "that is the rule", "please stopping it"] {
        let p = Project::new();
        p.start_turn(prompt);
        assert!(p.hook("stop", "stop", json!({})).blocked_stop(), "{prompt}");
    }
    for prompt in ["show the nevertheless clause", "reruleset", "read the stopwatch, nevermind"] {
        let p = Project::new();
        p.start_turn(prompt);
        assert!(!p.hook("stop", "stop", json!({})).blocked_stop(), "{prompt}");
    }
}

#[test]
fn persisted_flag_resets_on_the_next_prompt() {
    let p = Project::new();
    p.start_turn("never force-push to main");
    assert_eq!(p.gate(&["persist", "--none"], "", &[]).code, 0);
    assert!(!p.hook("stop", "stop", json!({})).blocked_stop());
    let u = p.hook("user-prompt-submit", "user_prompt_submit", json!({"prompt": "never rebase shared branches"}));
    assert_eq!(u.code, 0, "{}", u.stderr);
    assert!(p.hook("stop", "stop", json!({})).blocked_stop(), "a new prompt asks again");
}

#[test]
fn stop_without_a_prompt_this_turn_does_not_ask() {
    let p = Project::new();
    p.hook_ok("session-start", "session_start", json!({}));
    assert!(!p.hook("stop", "stop", json!({})).blocked_stop());
}

// ---- loud failures ----

#[test]
fn broken_rule_file_fails_loud_on_pre_tool_use() {
    let p = Project::new();
    p.write(".claude/gate/rules/broken.toml", "this is = not [ toml");
    let out = p.bash("ls");
    assert_eq!(out.code, 2, "exit 2 reaches both agent and operator");
    assert!(out.stderr.contains("broken.toml"), "{}", out.stderr);
}

#[test]
fn malformed_hook_payload_fails_loud() {
    let p = Project::new();
    let out = p.gate(&["hook", "pre-tool-use"], "{not json", &[]);
    assert_eq!(out.code, 2);
    assert!(out.stderr.contains("gate"), "{}", out.stderr);
}

#[test]
fn unknown_hook_event_fails_loud() {
    let p = Project::new();
    let out = p.gate(&["hook", "pre-tool-usee"], "{}", &[]);
    assert_ne!(out.code, 0);
    assert!(out.stderr.contains("pre-tool-usee"), "{}", out.stderr);
}
