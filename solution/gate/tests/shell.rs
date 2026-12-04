use gate::shell::{Env, Invocation, ParseError, binaries_best_effort, fingerprint, parse};

fn inv(binary: &str, args: &[&str]) -> Invocation {
    Invocation { binary: binary.into(), args: args.iter().map(|s| s.to_string()).collect() }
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
    assert!(p("echo main | xargs git push -f origin").contains(&inv("git", &["push", "-f", "origin"])));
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
