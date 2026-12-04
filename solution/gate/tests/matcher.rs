mod common;

use common::{FORCE_PUSH, R1, rule_toml};
use gate::matcher::{bash_violates, content_violates, in_scope, triggered};
use gate::schema::Rule;
use gate::shell::Invocation;
use std::path::Path;

fn rule(body: &str) -> Rule {
    Rule::from_toml(&rule_toml(R1, "r", body)).unwrap()
}

fn inv(cmd: &str) -> Invocation {
    let mut words = cmd.split_whitespace().map(String::from);
    Invocation { binary: words.next().unwrap(), args: words.collect(), dynamic: false }
}

#[test]
fn command_prefix_and_any_arg_match() {
    let r = rule(FORCE_PUSH);
    let v = &r.violation[0];
    assert!(bash_violates(v, &inv("git push --force origin main")));
    assert!(bash_violates(v, &inv("git push origin main -f")));
    assert!(!bash_violates(v, &inv("git push origin main")));
    assert!(!bash_violates(v, &inv("git pull --force")));
    assert!(!bash_violates(v, &inv("gitk push --force")));
}

#[test]
fn bundled_short_flags_are_expanded() {
    let r = rule(FORCE_PUSH);
    assert!(bash_violates(&r.violation[0], &inv("git push -uf origin main")));
}

#[test]
fn long_flags_match_exactly() {
    let r = rule(FORCE_PUSH);
    assert!(!bash_violates(&r.violation[0], &inv("git push --force-with-lease origin")));
}

#[test]
fn args_all_needs_every_token() {
    let r = rule("[[violation]]\ntool = \"Bash\"\ncommand = [\"rm\"]\nargs_all = [\"-r\", \"migrations\"]\nhint = \"h\"\n");
    assert!(bash_violates(&r.violation[0], &inv("rm -rf migrations")));
    assert!(!bash_violates(&r.violation[0], &inv("rm -rf build")));
}

#[test]
fn command_without_args_matches_on_prefix_alone() {
    let r = rule("[[violation]]\ntool = \"Bash\"\ncommand = [\"npm\", \"install\"]\nhint = \"use pnpm\"\n");
    assert!(bash_violates(&r.violation[0], &inv("npm install left-pad")));
    assert!(!bash_violates(&r.violation[0], &inv("pnpm install")));
}

#[test]
fn content_regex_matches_new_content() {
    let r = rule("[[violation]]\ntool = \"Edit\"\ncontent = '#[0-9a-fA-F]{6}\\b'\nhint = \"tokens\"\n");
    assert!(content_violates(&r.violation[0], "color: #ff00aa;"));
    assert!(!content_violates(&r.violation[0], "color: theme.accent;"));
}

#[test]
fn scope_paths_are_globs_from_project_root() {
    let r = rule("[scope]\npaths = [\"src/ui/**\"]\n");
    assert!(in_scope(&r, "Edit", Some(Path::new("src/ui/button.rs"))));
    assert!(in_scope(&r, "Edit", Some(Path::new("src/ui/forms/input.rs"))));
    assert!(!in_scope(&r, "Edit", Some(Path::new("src/core/db.rs"))));
}

#[test]
fn scope_tools_limit_the_tool() {
    let r = rule("[scope]\ntools = [\"Edit\", \"Write\"]\npaths = [\"src/ui/**\"]\n");
    assert!(in_scope(&r, "Write", Some(Path::new("src/ui/a.rs"))));
    assert!(!in_scope(&r, "Read", Some(Path::new("src/ui/a.rs"))));
}

#[test]
fn empty_scope_tools_means_any_tool() {
    let r = rule("[scope]\npaths = [\"src/ui/**\"]\n");
    assert!(in_scope(&r, "Read", Some(Path::new("src/ui/a.rs"))));
}

#[test]
fn path_scoped_rule_is_out_of_scope_without_a_path() {
    let r = rule("[scope]\npaths = [\"src/ui/**\"]\n");
    assert!(!in_scope(&r, "Bash", None));
}

#[test]
fn rule_without_paths_is_in_scope_for_bash() {
    assert!(in_scope(&rule(FORCE_PUSH), "Bash", None));
}

#[test]
fn triggers_match_whole_words_ignoring_case() {
    let r = rule("[scope]\ntriggers = [\"release\"]\n");
    assert!(triggered(&r, "Let's cut a Release today"));
    assert!(triggered(&r, "release: bump version"));
    assert!(!triggered(&r, "prerelease build"));
    assert!(!triggered(&r, "fix the login bug"));
}

// ---- evasion forms (adversarial review R3-8) ----

use gate::matcher::bash_uncertain;

#[test]
fn git_global_options_before_subcommand_are_skipped() {
    let r = rule(FORCE_PUSH);
    for cmd in ["git -C /repo push -f", "git -c core.x=y push --force", "git --no-pager push -f", "git --git-dir=.git push -f"] {
        assert!(bash_violates(&r.violation[0], &inv(cmd)), "{cmd}");
    }
}

#[test]
fn npm_global_options_and_aliases() {
    let r = rule("[[violation]]\ntool = \"Bash\"\ncommand = [\"npm\", \"install\"]\nhint = \"use pnpm\"\n");
    for cmd in ["npm --prefix web install", "npm i left-pad", "npm add left-pad", "npm isntall left-pad"] {
        assert!(bash_violates(&r.violation[0], &inv(cmd)), "{cmd}");
    }
    assert!(!bash_violates(&r.violation[0], &inv("npm run build")));
}

#[test]
fn unique_long_flag_prefix_matches() {
    let r = rule(FORCE_PUSH);
    assert!(bash_violates(&r.violation[0], &inv("git push --forc origin main")));
    assert!(!bash_violates(&r.violation[0], &inv("git push --f origin main")), "--f is ambiguous in git");
}

#[test]
fn glob_tokens_in_args_any() {
    let r = rule("[[violation]]\ntool = \"Bash\"\ncommand = [\"git\", \"push\"]\nargs_any = [\"--force\", \"-f\", \"+*\"]\nhint = \"h\"\n");
    assert!(bash_violates(&r.violation[0], &inv("git push origin +main")));
    assert!(bash_violates(&r.violation[0], &inv("git push origin +HEAD:main")));
    assert!(!bash_violates(&r.violation[0], &inv("git push origin main")));
}

#[test]
fn dynamic_args_are_uncertain_only_under_a_matching_prefix() {
    let r = rule(FORCE_PUSH);
    let v = &r.violation[0];
    let mut push = inv("git push main");
    push.dynamic = true;
    assert!(bash_uncertain(v, &push), "git push with an unknown argument");
    let mut commit = inv("git commit -m");
    commit.dynamic = true;
    assert!(!bash_uncertain(v, &commit), "other git subcommands are unaffected");
    let mut forced = inv("git push -f");
    forced.dynamic = true;
    assert!(!bash_uncertain(v, &forced), "a literal already decides: it violates");
    assert!(bash_violates(v, &forced));
}

#[test]
fn content_rule_applies_to_every_writing_tool() {
    let r = rule("[scope]\npaths = [\"src/ui/**\"]\n[[violation]]\ntool = \"Edit\"\ncontent = '#[0-9a-fA-F]{6}'\nhint = \"tokens\"\n");
    for tool in ["Edit", "Write", "MultiEdit", "NotebookEdit"] {
        assert!(in_scope(&r, tool, Some(Path::new("src/ui/a.rs"))), "{tool}");
    }
}
