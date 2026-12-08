//! The gate CLI: persist (agent), violation (agent), operator commands, doctor.

mod common;

use common::*;
use serde_json::json;

fn saved_ids(p: &Project) -> Vec<String> {
    let dir = p.path(".claude/gate/rules");
    let mut ids: Vec<String> = std::fs::read_dir(dir)
        .map(|d| d.filter_map(|e| e.ok()?.path().file_stem()?.to_str().map(String::from)).collect())
        .unwrap_or_default();
    ids.sort();
    ids
}

// ---- persist ----

#[test]
fn persist_fills_id_and_provenance_from_the_transcript() {
    let p = Project::new();
    p.start_turn("never force-push to main, it lost commits last week");
    let stdin = format!("rule = \"Never force-push to main\"\nwhy = \"A force-push lost commits\"\n{FORCE_PUSH}");
    let out = p.gate(&["persist"], &stdin, &[]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    let ids = saved_ids(&p);
    assert_eq!(ids.len(), 1, "{ids:?}");
    assert!(uuid::Uuid::parse_str(&ids[0]).unwrap().get_version_num() == 7);
    let file = p.rule_file(&ids[0]);
    assert!(file.contains("who = \"Test Operator\""), "{file}");
    assert!(file.contains(&format!("message = \"{ORIGIN_MESSAGE}\"")), "{file}");
    assert!(file.contains(&format!("session = \"{SESSION}\"")), "{file}");
    assert!(file.contains("source = \"stop\""), "{file}");
    assert_eq!(p.mode(&p.rule_path(&ids[0])), 0o600);
    assert!(out.stdout.contains(&ids[0]), "the id is printed for the agent: {}", out.stdout);
}

#[test]
fn persist_redacts_secrets_before_writing() {
    let p = Project::new();
    p.start_turn("use this token");
    let token = format!("{}_{}", "ghp", "aB3dE5gH7jK9mN1pQ2rS4tU6vW8xY0zC1234");
    let stdin = format!("rule = \"Deploy with the CI token\"\nwhy = \"the token is {token}\"\n");
    let out = p.gate(&["persist"], &stdin, &[]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    let file = p.rule_file(&saved_ids(&p)[0]);
    assert!(!file.contains(&token), "{file}");
    assert!(file.contains("[REDACTED:"), "{file}");
    assert!(out.stderr.contains("redacted"), "the operator is told: {}", out.stderr);
}

#[test]
fn persist_redacts_dotenv_values() {
    let p = Project::new();
    p.write(".env", "DB_PASSWORD=correct-horse-battery\n");
    p.start_turn("db password");
    let out = p.gate(&["persist"], "rule = \"Local db uses correct-horse-battery\"\nwhy = \"setup\"\n", &[]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert!(!p.rule_file(&saved_ids(&p)[0]).contains("correct-horse-battery"));
}

#[test]
fn persist_rejects_invalid_rule_loudly() {
    let p = Project::new();
    p.start_turn("x");
    let out = p.gate(&["persist"], "rule = \"No why given\"\n", &[]);
    assert_ne!(out.code, 0);
    assert!(out.stderr.contains("why"), "{}", out.stderr);
    assert!(saved_ids(&p).is_empty());
}

#[test]
fn persist_dry_run_writes_nothing() {
    let p = Project::new();
    p.start_turn("x");
    let out = p.gate(&["--dry-run", "persist"], "rule = \"r\"\nwhy = \"w\"\n", &[]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert!(saved_ids(&p).is_empty());
    assert!(out.stdout.contains("rule = \"r\""), "shows what it would write: {}", out.stdout);
}

#[test]
fn persist_general_rule_renders_claude_md_block() {
    let p = Project::new();
    p.write("CLAUDE.md", "# Project\n\nHand-written line.\n");
    p.start_turn("x");
    assert_eq!(p.gate(&["persist"], "rule = \"Use pnpm, not npm\"\nwhy = \"lockfile\"\n", &[]).code, 0);
    let md = p.read("CLAUDE.md");
    assert!(md.starts_with("# Project\n\nHand-written line.\n"), "{md}");
    assert!(md.contains("## Managed rules section start. Managed by `gate`, do not edit by hand >>"), "{md}");
    assert!(md.contains("<< Managed rules section end"), "{md}");
    let id = &saved_ids(&p)[0];
    let short = &id[id.len() - 8..];
    assert!(md.contains(&format!("[{short}] Use pnpm, not npm — lockfile")), "{md}");
}

/// Real `claude -p` runs: "never run make deploy" saved with a violation
/// block appeared nowhere until it was broken, so a new session learned of
/// it only by reading .claude/gate. A project-wide gated rule is listed in
/// the managed block, marked "(enforced)".
#[test]
fn a_project_wide_gated_rule_is_listed_as_enforced() {
    let p = Project::new();
    p.start_turn("never run make deploy");
    let stdin = "rule = \"Never run make deploy\"\nwhy = \"all laptops at once\"\n\
                 [[violation]]\ntool = \"Bash\"\ncommand = [\"make\", \"deploy\"]\nhint = \"use make stage\"\n";
    assert_eq!(p.gate(&["persist"], stdin, &[]).code, 0);
    let md = p.read("CLAUDE.md");
    let id = &saved_ids(&p)[0];
    let short = &id[id.len() - 8..];
    assert!(md.contains(&format!("[{short}] (enforced) Never run make deploy — all laptops at once")), "{md}");
    assert_eq!(md.matches("\n- [").count(), 1, "one line: {md}");
}

#[test]
fn a_scoped_gated_rule_stays_out_of_claude_md() {
    let p = Project::new();
    p.start_turn("in src/ui never print");
    let stdin = "rule = \"In src/ui never print\"\nwhy = \"kiosk\"\n[scope]\npaths = [\"src/ui/**\"]\n\
                 [[violation]]\ntool = \"Edit\"\ncontent = 'print\\('\nhint = \"use log()\"\n";
    assert_eq!(p.gate(&["persist"], stdin, &[]).code, 0);
    assert!(!p.read_opt("CLAUDE.md").unwrap_or_default().contains("never print"));
}

/// Operator ruling 2026-12-08 (dogfood on a Rust repo): "integration tests"
/// was saved as tests/**, which also covers tests/unit. A folder the operator
/// names is matched to the real tree and the narrowest one is kept.
#[test]
fn a_named_folder_kind_scopes_to_the_narrowest_real_folder() {
    let p = Project::new();
    p.write("tests/integration/registry.rs", "");
    p.write("tests/unit/parse.rs", "");
    p.start_turn("integration tests need the registry cleanup guard, the lua registry leaks between tests");
    let stdin = "rule = \"Integration tests use the registry cleanup guard\"\nwhy = \"the lua registry leaks between tests\"\n\
                 [scope]\npaths = [\"tests/**\"]\n";
    let out = p.gate(&["persist"], stdin, &[]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    let saved = gate::schema::Rule::from_toml(&p.rule_file(&saved_ids(&p)[0])).unwrap();
    assert_eq!(saved.scope.paths, vec!["tests/integration/**".to_string()]);
    assert!(out.stdout.contains("tests/** narrowed to tests/integration/**"), "loud: {}", out.stdout);
}

/// The narrowing keeps what follows the folder, and never steps into a
/// folder the operator did not name (tests/unit/integration is not theirs).
#[test]
fn narrowing_follows_only_named_folders_and_keeps_the_pattern() {
    let p = Project::new();
    p.write("tests/integration/registry.rs", "");
    p.write("tests/unit/integration/odd.rs", "");
    p.start_turn("integration tests need the registry cleanup guard");
    let stdin = "rule = \"Integration tests use the registry cleanup guard\"\nwhy = \"registry leaks\"\n\
                 [scope]\npaths = [\"tests/**/*.rs\"]\n";
    assert_eq!(p.gate(&["persist"], stdin, &[]).code, 0);
    let saved = gate::schema::Rule::from_toml(&p.rule_file(&saved_ids(&p)[0])).unwrap();
    assert_eq!(saved.scope.paths, vec!["tests/integration/**/*.rs".to_string()]);
}

/// Nothing in the tree matches: the rule is not scoped by that path, and
/// gate does not guess a wider one.
#[test]
fn a_scope_path_matching_nothing_is_dropped_not_widened() {
    let p = Project::new();
    p.write("tests/unit/parse.rs", "");
    p.start_turn("integration tests need the registry cleanup guard");
    let stdin = "rule = \"Integration tests use the registry cleanup guard\"\nwhy = \"registry leaks\"\n\
                 [scope]\npaths = [\"tests/integration/**\"]\n";
    let out = p.gate(&["persist"], stdin, &[]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    let saved = gate::schema::Rule::from_toml(&p.rule_file(&saved_ids(&p)[0])).unwrap();
    assert!(saved.scope.paths.is_empty(), "{:?}", saved.scope.paths);
    assert!(
        out.stdout.contains("tests/integration/** matches nothing in the project, so the rule is not scoped by it"),
        "loud: {}",
        out.stdout
    );
}

#[test]
fn short_ids_are_distinct_and_resolve() {
    let p = Project::new();
    p.start_turn("x");
    for rule in ["Use pnpm", "Use node 22"] {
        assert_eq!(p.gate(&["persist"], &format!("rule = \"{rule}\"\nwhy = \"w\"\n"), &[]).code, 0);
    }
    let ids = saved_ids(&p);
    let shorts: Vec<&str> = ids.iter().map(|id| &id[id.len() - 8..]).collect();
    assert_ne!(shorts[0], shorts[1], "saved within one second: {ids:?}");
    let md = p.read("CLAUDE.md");
    assert!(md.contains(&format!("[{}]", shorts[0])) && md.contains(&format!("[{}]", shorts[1])), "{md}");
    let out = p.gate(&["end", shorts[0], "--reason", "moved to bun"], "", &[]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert!(p.rule_file(&ids[0]).contains("status = \"ended\""));
    assert!(!p.rule_file(&ids[1]).contains("status = \"ended\""));
}

#[test]
fn ambiguous_or_short_id_suffix_fails_loud() {
    let p = Project::new();
    let (a, b) = ("0193a2f4-0000-7000-8000-aaaa22223333", "0193a2f4-0000-7000-8000-bbbb22223333");
    p.rule(a, "a", "");
    p.rule(b, "b", "");
    let out = p.gate(&["stale", "22223333"], "", &[]);
    assert_ne!(out.code, 0);
    assert!(out.stderr.contains(a) && out.stderr.contains(b), "lists the candidates: {}", out.stderr);
    assert!(!p.rule_file(a).contains("stale") && !p.rule_file(b).contains("stale"));
    let out = p.gate(&["stale", "0001"], "", &[]);
    assert_ne!(out.code, 0);
    assert!(out.stderr.contains("8"), "{}", out.stderr);
}

#[test]
fn supersedes_accepts_a_short_id() {
    let p = Project::new();
    p.start_turn("x");
    p.rule(R1, "Use npm", "");
    let short = &R1[R1.len() - 8..];
    let out = p.gate(&["persist"], &format!("rule = \"Use pnpm\"\nwhy = \"w\"\nsupersedes = [\"{short}\"]\n"), &[]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert!(!p.exists(&p.rule_path(R1)));
}

#[test]
fn persist_gated_rule_without_scope_is_listed_as_enforced() {
    let p = Project::new();
    p.start_turn("x");
    let stdin = format!("rule = \"Never force-push to main\"\nwhy = \"w\"\n{FORCE_PUSH}");
    assert_eq!(p.gate(&["persist"], &stdin, &[]).code, 0);
    assert!(p.read_opt("CLAUDE.md").unwrap_or_default().contains("(enforced) Never force-push to main"));
}

#[test]
fn persist_supersedes_replaces_old_rule() {
    let p = Project::new();
    p.start_turn("x");
    p.rule(R1, "Use npm", "");
    let stdin = format!("rule = \"Use pnpm, not npm\"\nwhy = \"lockfile\"\nsupersedes = [\"{R1}\"]\n");
    assert_eq!(p.gate(&["persist"], &stdin, &[]).code, 0);
    assert!(!p.exists(&p.rule_path(R1)), "old file deleted");
    let md = p.read("CLAUDE.md");
    assert!(!md.contains(R1) && md.contains("Use pnpm"), "{md}");
    assert_eq!(md.matches("Managed rules section start").count(), 1);
}

#[test]
fn persist_supersedes_unknown_id_fails_loud() {
    let p = Project::new();
    p.start_turn("x");
    let out = p.gate(&["persist"], &format!("rule = \"r\"\nwhy = \"w\"\nsupersedes = [\"{R3}\"]\n"), &[]);
    assert_ne!(out.code, 0);
    assert!(out.stderr.contains(R3), "{}", out.stderr);
}

#[test]
fn persist_without_session_fails_loud() {
    let p = Project::new();
    let out = p.gate_no_session(&["persist"], "rule = \"r\"\nwhy = \"w\"\n", &[]);
    assert_ne!(out.code, 0);
    assert!(out.stderr.contains("session"), "{}", out.stderr);
}

#[test]
fn persist_without_session_never_falls_back_to_another_session() {
    let p = Project::new();
    p.start_turn("never force-push to main");
    let out = p.gate_no_session(&["persist"], "rule = \"r\"\nwhy = \"w\"\n", &[]);
    assert_ne!(out.code, 0, "a session file exists, but persist must not guess it");
    assert!(out.stderr.contains("session"), "{}", out.stderr);
    assert!(saved_ids(&p).is_empty());
}

#[test]
fn persist_with_an_unknown_session_fails_loud() {
    let p = Project::new();
    p.start_turn("x");
    let other = "99999999-2222-4333-8444-555555555555";
    let out = p.gate_no_session(&["persist", "--session", other], "rule = \"r\"\nwhy = \"w\"\n", &[]);
    assert_ne!(out.code, 0);
    assert!(out.stderr.contains(other), "{}", out.stderr);
}

#[test]
fn who_falls_back_to_user_then_fails_loud() {
    let p = Project::new();
    p.git(&["config", "--unset", "user.name"]);
    p.start_turn("x");
    let out = p.gate(&["persist"], "rule = \"r\"\nwhy = \"w\"\n", &[("USER", "fallback-user")]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert!(p.rule_file(&saved_ids(&p)[0]).contains("who = \"fallback-user\""));
    let out = p.gate(&["persist"], "rule = \"r2\"\nwhy = \"w\"\n", &[]);
    assert_ne!(out.code, 0, "no user.name and no $USER");
    assert!(out.stderr.contains("who"), "{}", out.stderr);
    assert!(!out.stderr.contains("panicked"), "{}", out.stderr);
}

#[test]
fn agent_may_name_who_decided() {
    let p = Project::new();
    p.start_turn("x");
    let stdin = "rule = \"r\"\nwhy = \"w\"\n[provenance]\nwho = \"Alice (team lead)\"\n";
    assert_eq!(p.gate(&["persist"], stdin, &[]).code, 0);
    assert!(p.rule_file(&saved_ids(&p)[0]).contains("who = \"Alice (team lead)\""));
}

// ---- violation (agent, after an operator correction) ----

#[test]
fn reported_violations_promote() {
    let p = Project::new();
    p.start_turn("you force-pushed again");
    p.rule(R1, "Never force-push to main", FORCE_PUSH);
    assert_eq!(p.gate(&["violation", R1], "", &[]).code, 0);
    assert!(!p.rule_file(R1).contains("[promotion]"));
    assert_eq!(p.gate(&["violation", R1], "", &[]).code, 0);
    assert!(p.rule_file(R1).contains("[promotion]"), "{}", p.rule_file(R1));
}

#[test]
fn reported_violation_on_recall_rule_asks_for_a_pattern() {
    let p = Project::new();
    p.start_turn("you did it again");
    p.rule(R1, "UI takes props", "[scope]\npaths = [\"src/ui/**\"]\n");
    let out = p.gate(&["violation", R1], "", &[]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert!(out.stdout.contains("pattern"), "agent is asked for a violation pattern: {}", out.stdout);
}

#[test]
fn violation_unknown_id_fails_loud() {
    let p = Project::new();
    let out = p.gate(&["violation", R3], "", &[]);
    assert_ne!(out.code, 0);
    assert!(out.stderr.contains(R3));
}

// ---- operator commands ----

#[test]
fn demote_removes_promotion_and_counter() {
    let p = Project::new();
    p.rule(R1, "Never force-push to main", &format!("[promotion]\nlevel = \"hard\"\nat = 2026-12-04T17:12:00Z\nviolations = 2\n{FORCE_PUSH}"));
    assert_eq!(p.gate(&["demote", R1], "", &[]).code, 0);
    assert!(!p.rule_file(R1).contains("[promotion]"));
    assert_eq!(p.bash("git push --force origin main").decision(), "deny");
    p.bash("git push --force origin main").passes(); // soft again
}

#[test]
fn stale_marks_and_prune_deletes() {
    let p = Project::new();
    p.rule(R1, "a", FORCE_PUSH);
    p.rule(R2, "b", &format!("status = \"ended\"\n{FORCE_PUSH}"));
    p.rule(R3, "c", FORCE_PUSH);
    assert_eq!(p.gate(&["stale", R1], "", &[]).code, 0);
    assert!(p.rule_file(R1).contains("status = \"stale\""));
    let out = p.gate(&["prune"], "", &[]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert_eq!(saved_ids(&p), vec![R3.to_string()]);
    assert!(out.stdout.contains("2"), "reports how many: {}", out.stdout);
}

#[test]
fn prune_dry_run_deletes_nothing() {
    let p = Project::new();
    p.rule(R1, "a", &format!("status = \"ended\"\n{FORCE_PUSH}"));
    assert_eq!(p.gate(&["--dry-run", "prune"], "", &[]).code, 0);
    assert!(p.exists(&p.rule_path(R1)));
}

#[test]
fn bypass_lets_one_call_through_a_hard_rule() {
    let p = Project::new();
    p.rule(R1, "Never force-push to main", &format!("[promotion]\nlevel = \"hard\"\nat = 2026-12-04T17:12:00Z\nviolations = 2\n{FORCE_PUSH}"));
    assert_eq!(p.gate(&["bypass", R1], "", &[]).code, 0);
    p.bash("git push --force origin main").passes();
    assert_eq!(p.bash("git push --force origin main").decision(), "deny", "one call only");
}

// ---- doctor ----

#[test]
fn doctor_passes_on_a_healthy_project() {
    let p = Project::new();
    p.rule(R1, "Never force-push to main", FORCE_PUSH);
    p.hook_ok("session-start", "session_start", json!({}));
    let out = p.gate(&["doctor"], "", &[]);
    assert_eq!(out.code, 0, "{}{}", out.stdout, out.stderr);
    assert!(out.stdout.contains("gitleaks"), "{}", out.stdout);
}

#[test]
fn doctor_fails_on_broken_rule() {
    let p = Project::new();
    p.hook_ok("session-start", "session_start", json!({}));
    p.write(".claude/gate/rules/broken.toml", "nope = [");
    let out = p.gate(&["doctor"], "", &[]);
    assert_ne!(out.code, 0);
    assert!(out.stdout.contains("broken.toml") || out.stderr.contains("broken.toml"));
}

#[test]
fn doctor_fails_on_secret_in_store() {
    let p = Project::new();
    p.hook_ok("session-start", "session_start", json!({}));
    let token = format!("{}_{}", "ghp", "aB3dE5gH7jK9mN1pQ2rS4tU6vW8xY0zC1234");
    p.rule(R1, &format!("token {token}"), "");
    let out = p.gate(&["doctor"], "", &[]);
    assert_eq!(out.code, 1, "doctor reports failed checks with exit 1: {}", out.stderr);
    assert!(out.stdout.contains(R1) && out.stdout.contains("secret"), "names the rule: {}", out.stdout);
    assert!(!out.stdout.contains(&token) && !out.stderr.contains(&token), "doctor never prints the secret");
}

#[test]
fn doctor_fails_on_loose_modes() {
    let p = Project::new();
    p.hook_ok("session-start", "session_start", json!({}));
    std::fs::set_permissions(p.path(".claude/gate/config.toml"), std::os::unix::fs::PermissionsExt::from_mode(0o644)).unwrap();
    assert_ne!(p.gate(&["doctor"], "", &[]).code, 0);
}
