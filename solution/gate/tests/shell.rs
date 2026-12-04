use gate::shell::{Env, Invocation, ParseError, binaries_best_effort, fingerprint, fingerprint_command, parse};

fn inv(binary: &str, args: &[&str]) -> Invocation {
    Invocation { binary: binary.into(), args: args.iter().map(|s| s.to_string()).collect(), dynamic: false }
}

fn p(cmd: &str) -> Vec<Invocation> {
    parse(cmd, &Env::new()).unwrap_or_else(|e| panic!("{cmd:?} failed to parse: {e:?}"))
}

#[test]
fn simple_command() {
    assert_eq!(p("git push --force origin main"), vec![inv("git", &["push", "--force", "origin", "main"])]);
}

#[test]
fn quotes_are_removed() {
    assert_eq!(p(r#"git commit -m "a message" '--force'"#), vec![inv("git", &["commit", "-m", "a message", "--force"])]);
}

#[test]
fn lists_and_pipelines_split() {
    assert_eq!(
        p("cd repo && git push -f; echo done | tee log || true"),
        vec![
            inv("cd", &["repo"]),
            inv("git", &["push", "-f"]),
            inv("echo", &["done"]),
            inv("tee", &["log"]),
            inv("true", &[]),
        ]
    );
}

#[test]
fn command_substitution_is_walked() {
    let got = p("echo $(git push --force)");
    assert!(got.contains(&inv("git", &["push", "--force"])), "{got:?}");
}

#[test]
fn subshell_and_group_are_walked() {
    assert!(p("(git push -f)").contains(&inv("git", &["push", "-f"])));
    assert!(p("{ git push -f; }").contains(&inv("git", &["push", "-f"])));
}

#[test]
fn env_prefix_assignment_is_dropped() {
    assert_eq!(p("GIT_TRACE=1 git push -f"), vec![inv("git", &["push", "-f"])]);
}

#[test]
fn wrappers_are_unwrapped() {
    for cmd in ["env X=1 git push -f", "sudo git push -f", "sudo -u bob git push -f", "nohup git push -f", "time git push -f"] {
        assert!(p(cmd).contains(&inv("git", &["push", "-f"])), "{cmd}: {:?}", p(cmd));
    }
}

#[test]
fn bash_c_is_parsed_again() {
    for cmd in [r#"bash -c "git push -f""#, "sh -c 'git push -f'", r#"zsh -lc "git push -f""#] {
        assert!(p(cmd).contains(&inv("git", &["push", "-f"])), "{cmd}: {:?}", p(cmd));
    }
}

#[test]
fn xargs_runs_its_command() {
    let got = p("echo main | xargs git push -f origin");
    assert!(
        got.iter().any(|i| i.binary == "git" && i.args == ["push", "-f", "origin"] && i.dynamic),
        "xargs appends words read from stdin, so its command is dynamic: {got:?}"
    );
}

#[test]
fn literal_assignment_is_resolved() {
    assert!(p("F=--force; git push $F").contains(&inv("git", &["push", "--force"])));
    assert!(p("G=git && $G push -f").contains(&inv("git", &["push", "-f"])));
}

#[test]
fn env_var_is_resolved_from_env() {
    let env: Env = [("PUSHFLAGS".to_string(), "--force".to_string())].into();
    let got = parse("git push $PUSHFLAGS", &env).unwrap();
    assert!(got.contains(&inv("git", &["push", "--force"])), "{got:?}");
}

#[test]
fn function_defined_in_the_command_is_resolved() {
    let got = p("fp() { git push --force \"$@\"; }; fp origin main");
    assert!(got.contains(&inv("git", &["push", "--force", "origin", "main"])), "{got:?}");
}

#[test]
fn path_to_binary_is_normalized() {
    assert_eq!(p("/usr/bin/git push -f"), vec![inv("git", &["push", "-f"])]);
}

#[test]
fn syntax_error_is_an_error() {
    assert!(matches!(parse("git push $(", &Env::new()), Err(ParseError::Syntax(_))));
}

#[test]
fn unresolvable_binary_is_an_error() {
    assert!(matches!(parse("$(which git) push -f", &Env::new()), Err(ParseError::Unresolvable(_))));
}

#[test]
fn best_effort_binaries_work_on_broken_input() {
    let got = binaries_best_effort("cd x && git push $(");
    assert!(got.contains(&"git".to_string()) && got.contains(&"cd".to_string()), "{got:?}");
}

#[test]
fn fingerprint_ignores_quoting_and_spacing() {
    assert_eq!(fingerprint(&p("git push  --force origin")), fingerprint(&p(r#"git push "--force" 'origin'"#)));
}

#[test]
fn fingerprint_differs_for_different_args() {
    assert_ne!(fingerprint(&p("git push --force origin main")), fingerprint(&p("git push origin main")));
    assert_eq!(fingerprint(&p("git status")).len(), 64, "sha256 hex");
}

// ---- evasion forms a careless agent produces (adversarial review R3-8, R3-12) ----

#[test]
fn more_wrappers_are_unwrapped() {
    for cmd in ["timeout 60 git push -f", "command git push -f", "exec git push -f", "nice -n 10 git push -f", "stdbuf -oL git push -f", "caffeinate -i git push -f", r"\git push -f"] {
        assert!(p(cmd).contains(&inv("git", &["push", "-f"])), "{cmd}: {:?}", p(cmd));
    }
}

#[test]
fn eval_is_parsed_again() {
    assert!(p(r#"eval "git push -f""#).contains(&inv("git", &["push", "-f"])));
}

#[test]
fn shell_fed_by_pipe_or_heredoc_is_parsed() {
    assert!(p("echo 'git push -f' | sh").contains(&inv("git", &["push", "-f"])));
    assert!(p("bash <<EOF\ngit push -f\nEOF").contains(&inv("git", &["push", "-f"])));
}

#[test]
fn heredoc_commit_message_resolves_to_a_literal() {
    let got = p("git commit -m \"$(cat <<'EOF'\nFix the thing\n\nCo-Authored-By: X\nEOF\n)\"");
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!(got[0].binary, "git");
    assert!(!got[0].dynamic, "a heredoc message is literal: {got:?}");
    assert!(got[0].args[2].starts_with("Fix the thing"), "{got:?}");
}

#[test]
fn unresolvable_argument_marks_dynamic() {
    let got = p("git push $(cat remote.txt) main");
    assert_eq!(got[0].binary, "git");
    assert!(got[0].dynamic, "{got:?}");
    assert_eq!(got[0].args, vec!["push", "main"]);
}

#[test]
fn unset_variable_argument_marks_dynamic() {
    assert!(p("git push $NOT_SET_ANYWHERE").iter().any(|i| i.dynamic));
}

/// `fingerprint_command` takes no environment, so env values cannot enter the
/// fingerprint: that signature is the guarantee. `$T` stays the text `$T`.
#[test]
fn fingerprint_uses_tokens_before_env_resolution() {
    let fp: fn(&str) -> Result<String, ParseError> = fingerprint_command;
    assert_eq!(fp("curl -H $T x").unwrap(), fp("curl  -H \"$T\" x").unwrap(), "quoting and spacing are normalized");
    assert_ne!(fp("curl -H $T x").unwrap(), fp("curl -H $U x").unwrap(), "different variables differ");
}

// ---- heredoc bodies (review B2: bash runs substitutions in unquoted heredocs) ----

fn runs_push(cmd: &str) -> bool {
    p(cmd).iter().any(|i| i.binary == "git" && i.args.first().is_some_and(|a| a == "push"))
}

#[test]
fn substitutions_in_an_unquoted_heredoc_are_parsed() {
    for cmd in [
        "cat <<EOF\n`git push --force origin main`\nEOF",
        "cat <<EOF\nbefore `git push -f` after\nEOF",
        "cat <<-EOF\n\tx `git push -f` y\n\tEOF",
        "cat <<EOF\n$(git push --force origin main)\nEOF",
        "cat <<-EOF\n\t$(git push -f)\n\tEOF",
    ] {
        assert!(runs_push(cmd), "{cmd:?}: {:?}", p(cmd));
    }
}

#[test]
fn quoted_heredocs_and_escaped_backticks_run_nothing() {
    for cmd in [
        "cat <<'EOF'\n`git push -f`\n$(git push -f)\nEOF",
        "cat <<\"EOF\"\n`git push -f`\n$(git push -f)\nEOF",
        "cat <<EOF\n\\`git push -f\\`\nEOF",
    ] {
        assert!(!runs_push(cmd), "{cmd:?}: {:?}", p(cmd));
    }
}

#[test]
fn unterminated_backtick_in_a_heredoc_is_a_syntax_error() {
    assert!(matches!(parse("cat <<EOF\n`git push -f\nEOF", &Env::new()), Err(ParseError::Syntax(_))));
}
