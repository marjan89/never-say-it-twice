mod common;

use common::{FORCE_PUSH, R1, rule_toml};
use gate::schema::{End, Level, Rule, SchemaError, Status};

fn parse(body: &str) -> Result<Rule, SchemaError> {
    Rule::from_toml(&rule_toml(R1, "Never force-push to main", body))
}

#[test]
fn full_example_parses_and_round_trips() {
    let body = r#"
supersedes = ["0193a2f4-0000-7000-8000-0000000000aa"]

[promotion]
level = "hard"
at = 2026-12-04T17:12:00Z
violations = 2

[scope]
tools = ["Bash", "Edit"]
paths = ["src/ui/**/*.rs"]
triggers = ["release"]
anchors = ["src/ui/theme.rs"]

[[violation]]
tool = "Bash"
command = ["git", "push"]
args_any = ["--force", "-f"]
hint = "Push to a branch"

[[violation]]
tool = "Edit"
content = '#[0-9a-fA-F]{6}\b'
hint = "Use theme tokens"

[[end]]
path = "src/legacy/**"
event = "deleted"

[[end]]
tool = "Bash"
command = ["cargo", "clippy"]
on = "success"

[[end]]
git_merged = "redesign"

[[end]]
prose = "until the redesign lands"
"#;
    let rule = parse(body).expect("full example is valid");
    assert_eq!(rule.status, Status::Active, "status defaults to active");
    assert_eq!(rule.violation.len(), 2);
    assert!(matches!(rule.end[0], End::Path { .. }));
    assert!(matches!(rule.end[1], End::Tool { .. }));
    assert!(matches!(rule.end[2], End::GitMerged { .. }));
    assert!(matches!(rule.end[3], End::Prose { .. }));
    let again = Rule::from_toml(&rule.to_toml()).expect("serialized rule parses");
    assert_eq!(rule, again);
}

#[test]
fn missing_why_is_rejected() {
    let text = rule_toml(R1, "x", "").replace("why = \"test reason\"\n", "");
    assert!(matches!(Rule::from_toml(&text), Err(SchemaError::Toml(_))));
}

#[test]
fn empty_rule_or_why_is_rejected() {
    let text = rule_toml(R1, "x", "").replace("why = \"test reason\"", "why = \"  \"");
    assert_eq!(Rule::from_toml(&text), Err(SchemaError::Empty("why")));
    let text = rule_toml(R1, "", "");
    assert_eq!(Rule::from_toml(&text), Err(SchemaError::Empty("rule")));
}

#[test]
fn empty_who_is_rejected() {
    let text = rule_toml(R1, "x", "").replace("who = \"Test Operator\"", "who = \"\"");
    assert_eq!(Rule::from_toml(&text), Err(SchemaError::Empty("provenance.who")));
}

#[test]
fn unknown_field_is_rejected() {
    assert!(matches!(parse("colour = \"red\""), Err(SchemaError::Toml(_))));
}

#[test]
fn bad_id_is_rejected() {
    let text = rule_toml("not-a-uuid", "x", "");
    assert!(matches!(Rule::from_toml(&text), Err(SchemaError::BadId(_))));
}

#[test]
fn future_schema_version_is_rejected() {
    let text = rule_toml(R1, "x", "").replace("schema = 1", "schema = 2");
    assert_eq!(Rule::from_toml(&text), Err(SchemaError::Version(2)));
}

#[test]
fn bash_violation_needs_a_command() {
    let body = "[[violation]]\ntool = \"Bash\"\nargs_any = [\"-f\"]\nhint = \"h\"\n";
    assert!(matches!(parse(body), Err(SchemaError::BadViolation(_))));
}

#[test]
fn edit_violation_needs_content() {
    let body = "[[violation]]\ntool = \"Edit\"\nhint = \"h\"\n";
    assert!(matches!(parse(body), Err(SchemaError::BadViolation(_))));
}

#[test]
fn violation_on_uninspected_tool_is_rejected() {
    let body = "[[violation]]\ntool = \"Read\"\ncontent = \"x\"\nhint = \"h\"\n";
    assert!(matches!(parse(body), Err(SchemaError::BadViolation(_))));
}

#[test]
fn violation_without_hint_is_rejected() {
    let body = "[[violation]]\ntool = \"Bash\"\ncommand = [\"git\"]\n";
    assert!(matches!(parse(body), Err(SchemaError::Toml(_))));
}

#[test]
fn bad_regex_is_rejected() {
    let body = "[[violation]]\ntool = \"Edit\"\ncontent = \"([\"\nhint = \"h\"\n";
    assert!(matches!(parse(body), Err(SchemaError::BadRegex(_))));
}

#[test]
fn bad_glob_is_rejected() {
    assert!(matches!(parse("[scope]\npaths = [\"src/[\"]\n"), Err(SchemaError::BadGlob(_))));
}

#[test]
fn unknown_end_block_is_rejected() {
    assert!(parse("[[end]]\nwhen = \"tomorrow\"\n").is_err());
}

#[test]
fn level_general_without_scope_or_violation() {
    assert_eq!(parse("").unwrap().level(), Level::General);
}

#[test]
fn level_recall_with_scope_and_no_violation() {
    assert_eq!(parse("[scope]\npaths = [\"src/ui/**\"]\n").unwrap().level(), Level::Recall);
    assert_eq!(parse("[scope]\ntriggers = [\"release\"]\n").unwrap().level(), Level::Recall);
}

#[test]
fn level_soft_with_violation() {
    assert_eq!(parse(FORCE_PUSH).unwrap().level(), Level::Soft);
}

#[test]
fn level_hard_with_promotion() {
    let body = format!("[promotion]\nlevel = \"hard\"\nat = 2026-12-04T17:12:00Z\nviolations = 2\n{FORCE_PUSH}");
    assert_eq!(parse(&body).unwrap().level(), Level::Hard);
}

#[test]
fn promotion_without_violation_is_rejected() {
    let body = "[promotion]\nlevel = \"hard\"\nat = 2026-12-04T17:12:00Z\nviolations = 2\n";
    assert!(parse(body).is_err(), "a rule with nothing to match cannot be hard");
}

// ---- added with the implementation (triage 22, 27, R1-17) ----

#[test]
fn modified_end_event_is_rejected() {
    let err = parse("[[end]]\npath = \"src/**\"\nevent = \"modified\"\n").unwrap_err();
    assert!(matches!(err, SchemaError::BadEnd(_)), "{err:?}");
    assert!(err.to_string().contains("modified"), "{err}");
}

#[test]
fn mixed_end_block_names_the_allowed_shapes() {
    let err = parse("[[end]]\npath = \"src/**\"\ntool = \"Bash\"\n").unwrap_err();
    assert!(matches!(err, SchemaError::Toml(_)), "{err:?}");
    assert!(err.to_string().contains("git_merged") && err.to_string().contains("prose"), "{err}");
}

#[test]
fn bash_violation_with_content_is_rejected() {
    let body = "[[violation]]\ntool = \"Bash\"\ncommand = [\"git\"]\ncontent = \"x\"\nhint = \"h\"\n";
    assert!(matches!(parse(body), Err(SchemaError::BadViolation(_))));
}

#[test]
fn edit_violation_with_command_is_rejected() {
    let body = "[[violation]]\ntool = \"Write\"\ncontent = \"x\"\ncommand = [\"git\"]\nhint = \"h\"\n";
    assert!(matches!(parse(body), Err(SchemaError::BadViolation(_))));
}

#[test]
fn empty_hint_is_rejected() {
    let body = "[[violation]]\ntool = \"Bash\"\ncommand = [\"git\"]\nhint = \" \"\n";
    assert_eq!(parse(body), Err(SchemaError::Empty("violation.hint")));
}

#[test]
fn bad_supersedes_id_is_rejected() {
    assert!(matches!(parse("supersedes = [\"nope\"]\n"), Err(SchemaError::BadId(_))));
}

#[test]
fn bad_anchor_glob_and_end_glob_are_rejected() {
    assert!(matches!(parse("[scope]\nanchors = [\"a/[\"]\n"), Err(SchemaError::BadGlob(_))));
    assert!(matches!(parse("[[end]]\npath = \"a/[\"\nevent = \"deleted\"\n"), Err(SchemaError::BadEnd(_))));
}

#[test]
fn empty_end_values_are_rejected() {
    assert!(matches!(parse("[[end]]\ngit_merged = \"\"\n"), Err(SchemaError::BadEnd(_))));
    assert!(matches!(parse("[[end]]\nprose = \" \"\n"), Err(SchemaError::BadEnd(_))));
    assert!(matches!(parse("[[end]]\ntool = \"Bash\"\ncommand = []\non = \"success\"\n"), Err(SchemaError::BadEnd(_))));
    assert!(matches!(parse("[[end]]\ntool = \"Edit\"\ncommand = [\"x\"]\non = \"success\"\n"), Err(SchemaError::BadEnd(_))));
}

#[test]
fn scope_commands_make_a_recall_rule() {
    let rule = parse("[scope]\ncommands = [[\"npm\", \"test\"]]\n").unwrap();
    assert_eq!(rule.level(), Level::Recall);
    assert_eq!(Rule::from_toml(&rule.to_toml()).unwrap(), rule, "round trip");
}

#[test]
fn empty_scope_command_is_rejected() {
    assert_eq!(parse("[scope]\ncommands = [[]]\n"), Err(SchemaError::Empty("scope.commands entry")));
    assert_eq!(parse("[scope]\ncommands = [[\"npm\", \"\"]]\n"), Err(SchemaError::Empty("scope.commands entry")));
}

#[test]
fn only_the_canonical_uuid_spelling_is_accepted() {
    for id in [
        "{0193a2f4-0000-7000-8000-000000000001}",
        "urn:uuid:0193a2f4-0000-7000-8000-000000000001",
        "0193a2f400007000800000000000000a",
        "0193A2F4-0000-7000-8000-00000000000A",
    ] {
        assert!(matches!(Rule::from_toml(&rule_toml(id, "x", "")), Err(SchemaError::BadId(_))), "{id}");
        let body = format!("supersedes = [\"{id}\"]\n");
        assert!(matches!(parse(&body), Err(SchemaError::BadId(_))), "supersedes {id}");
    }
}

#[test]
fn empty_list_entries_are_rejected() {
    assert_eq!(parse("[scope]\ntriggers = [\" \"]\n"), Err(SchemaError::Empty("scope.triggers entry")));
    assert_eq!(parse("[scope]\ntools = [\"\"]\n"), Err(SchemaError::Empty("scope.tools entry")));
    let any = "[[violation]]\ntool = \"Bash\"\ncommand = [\"git\"]\nargs_any = [\"\"]\nhint = \"h\"\n";
    assert_eq!(parse(any), Err(SchemaError::Empty("violation.args_any entry")));
    let all = "[[violation]]\ntool = \"Bash\"\ncommand = [\"git\"]\nargs_all = [\" \"]\nhint = \"h\"\n";
    assert_eq!(parse(all), Err(SchemaError::Empty("violation.args_all entry")));
}

#[test]
fn content_that_matches_everything_is_rejected() {
    let empty = "[[violation]]\ntool = \"Edit\"\ncontent = \"\"\nhint = \"h\"\n";
    assert_eq!(parse(empty), Err(SchemaError::Empty("violation.content")));
    let star = "[[violation]]\ntool = \"Edit\"\ncontent = \"x*\"\nhint = \"h\"\n";
    assert!(matches!(parse(star), Err(SchemaError::BadRegex(_))));
}

#[test]
fn unknown_or_miscased_scope_tool_is_rejected() {
    let err = parse("[scope]\ntools = [\"bash\"]\n").unwrap_err();
    assert!(matches!(err, SchemaError::BadTool(_)), "{err:?}");
    assert!(err.to_string().contains("\"Bash\""), "suggests the right name: {err}");
    assert!(matches!(parse("[scope]\ntools = [\"Shell\"]\n"), Err(SchemaError::BadTool(_))));
    assert!(parse("[scope]\ntools = [\"mcp__github__create_pr\", \"Read\"]\n").is_ok());
}

#[test]
fn globs_outside_the_project_are_rejected() {
    assert!(matches!(parse("[scope]\npaths = [\"/etc/**\"]\n"), Err(SchemaError::BadGlob(_))));
    assert!(matches!(parse("[scope]\nanchors = [\"../other/**\"]\n"), Err(SchemaError::BadGlob(_))));
    assert!(matches!(parse("[[end]]\npath = \"src/../../x\"\nevent = \"deleted\"\n"), Err(SchemaError::BadEnd(_))));
}

#[test]
fn anchors_alone_leave_a_rule_general() {
    assert_eq!(parse("[scope]\nanchors = [\"src/a.rs\"]\n").unwrap().level(), Level::General);
}

#[test]
fn error_messages_are_plain_words() {
    let text = rule_toml(R1, "x", "").replace("schema = 1", "schema = 2");
    let msg = Rule::from_toml(&text).unwrap_err().to_string();
    assert!(msg.contains("schema = 2") && !msg.contains("Version("), "{msg}");
}

/// The rule example in solution/docs/schema.md is a valid rule.
#[test]
fn doc_example_parses() {
    let doc = include_str!("../../docs/schema.md");
    let start = doc.find("## rules/<id>.toml").expect("section in schema.md");
    let block = &doc[start..];
    let body_start = block.find("```toml\n").unwrap() + "```toml\n".len();
    let body_end = block[body_start..].find("```").unwrap();
    let rule = Rule::from_toml(&block[body_start..body_start + body_end]).expect("doc example is valid");
    assert_eq!(rule.level(), Level::Hard);
}
