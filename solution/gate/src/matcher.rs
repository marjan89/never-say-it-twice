//! Deterministic matching of rules against tool calls.

use crate::schema::{Rule, Violation, WRITING_TOOLS};
use crate::shell::Invocation;
use globset::{GlobBuilder, GlobSetBuilder};
use regex::Regex;
use std::path::{Component, Path};

/// Does this Bash invocation break the violation block?
/// `command` is a prefix of binary + args; `args_any`/`args_all` are exact
/// tokens, with bundled short flags expanded (`-uf` holds `-f`).
pub fn bash_violates(v: &Violation, inv: &Invocation) -> bool {
    let Some(rest) = after_prefix(&v.command, inv) else { return false };
    let holds = |pattern: &String| rest.iter().any(|arg| token_matches(pattern, arg));
    (v.args_any.is_empty() || v.args_any.iter().any(holds)) && v.args_all.iter().all(holds)
}

/// The command prefix matches but no literal argument decides, and the
/// invocation has dynamic arguments: the caller fails closed (or open).
/// A dynamic word may also stand where the prefix wants a subcommand
/// (`git $(echo push) -f`): that is uncertain too.
pub fn bash_uncertain(v: &Violation, inv: &Invocation) -> bool {
    if !inv.dynamic || v.command.is_empty() || bash_violates(v, inv) {
        return false;
    }
    if after_prefix(&v.command, inv).is_some() {
        return true;
    }
    let binary = basename(&v.command[0]);
    if binary != inv.binary {
        return false;
    }
    let wanted = canonical(binary, &v.command[1..]);
    let got = canonical(binary, &inv.args);
    for (k, want) in wanted.iter().enumerate() {
        match got.get(k) {
            None => return true,
            Some(token) if token.starts_with('-') => return true,
            Some(token) if token != want => return false,
            Some(_) => {}
        }
    }
    true
}

/// Does the invocation start with `prefix` (binary + subcommands)? Global
/// options of the binary are skipped and built-in subcommand aliases are
/// resolved, exactly as `bash_violates` does.
pub fn command_matches(prefix: &[String], inv: &Invocation) -> bool {
    after_prefix(prefix, inv).is_some()
}

/// Does new file content break the violation block's `content` regex?
/// A regex that does not compile counts as a violation: schema validation
/// rejects such rules, so this only fails closed on a broken store.
pub fn content_violates(v: &Violation, content: &str) -> bool {
    match &v.content {
        Some(pattern) => Regex::new(pattern).map_or(true, |re| re.is_match(content)),
        None => false,
    }
}

/// Is the rule in scope for this tool and path? `path` is relative to the
/// project root; `None` for tools without a path (Bash).
pub fn in_scope(rule: &Rule, tool: &str, path: Option<&Path>) -> bool {
    let scope = &rule.scope;
    if !scope.tools.is_empty() && !scope.tools.iter().any(|listed| tool_matches(listed, tool)) {
        return false;
    }
    if scope.paths.is_empty() {
        return true;
    }
    let Some(path) = path else { return false };
    let path: std::path::PathBuf = path.components().filter(|c| !matches!(c, Component::CurDir)).collect();
    let mut globs = GlobSetBuilder::new();
    for pattern in &scope.paths {
        match GlobBuilder::new(pattern.trim_start_matches("./")).literal_separator(true).build() {
            Ok(glob) => {
                globs.add(glob);
            }
            // Validation rejects bad globs; a broken one in the store keeps
            // the rule in scope rather than silently dropping it.
            Err(_) => return true,
        }
    }
    globs.build().map_or(true, |set| set.is_match(&path))
}

/// Does a block or scope written for `listed` apply to a call of `tool`?
/// Edit, Write, MultiEdit and NotebookEdit are one family: content rules
/// apply to every tool that writes a file.
pub fn tool_matches(listed: &str, tool: &str) -> bool {
    listed == tool || (WRITING_TOOLS.contains(&listed) && WRITING_TOOLS.contains(&tool))
}

/// Does the prompt contain any of the rule's triggers? Lowercased word match,
/// with simple stemming: `release` matches releases, released, releasing,
/// but not prerelease. A trigger of several words matches them in a row.
pub fn triggered(rule: &Rule, prompt: &str) -> bool {
    let words = words(prompt);
    rule.scope.triggers.iter().any(|trigger| {
        let wanted = words_of(trigger);
        !wanted.is_empty()
            && words.windows(wanted.len()).any(|window| window.iter().zip(&wanted).all(|(w, t)| same_word(w, t)))
    })
}

fn words(text: &str) -> Vec<String> {
    words_of(text)
}

fn words_of(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_lowercase).collect()
}

fn same_word(a: &str, b: &str) -> bool {
    a == b || inflections(a).iter().any(|i| i == b) || inflections(b).iter().any(|i| i == a)
}

/// `release` -> releases, released, releasing, …
fn inflections(word: &str) -> Vec<String> {
    let mut forms: Vec<String> = ["s", "es", "ed", "ing"].iter().map(|end| format!("{word}{end}")).collect();
    if let Some(stem) = word.strip_suffix('e') {
        forms.push(format!("{word}d"));
        forms.push(format!("{stem}ing"));
    }
    if let Some(stem) = word.strip_suffix('y') {
        forms.push(format!("{stem}ies"));
        forms.push(format!("{stem}ied"));
    }
    if let Some(last) = word.chars().last().filter(|c| !"aeiouyw".contains(*c)) {
        forms.push(format!("{word}{last}ed"));
        forms.push(format!("{word}{last}ing"));
    }
    forms
}

// ---- command prefix ----

/// When `inv` starts with `prefix`, the arguments after it.
fn after_prefix(prefix: &[String], inv: &Invocation) -> Option<Vec<String>> {
    let (binary, wanted) = prefix.split_first()?;
    let binary = basename(binary);
    if binary != inv.binary {
        return None;
    }
    let wanted = canonical(binary, wanted);
    let got = canonical(binary, &inv.args);
    got.starts_with(&wanted).then(|| got[wanted.len()..].to_vec())
}

fn basename(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// Arguments with global options dropped and the subcommand written the
/// canonical way (`npm i` -> `npm install`, `npm run test` -> `npm test`).
fn canonical(binary: &str, args: &[String]) -> Vec<String> {
    let mut rest = args[global_options_end(binary, args)..].to_vec();
    let Some(first) = rest.first_mut() else { return rest };
    if let Some((name, _)) = aliases(binary).iter().find(|(_, names)| names.contains(&first.as_str())) {
        *first = name.to_string();
    }
    let script = rest.get(1).map(String::as_str);
    let drop_run = rest[0] == "run"
        && match binary {
            "npm" => script.is_some_and(|s| NPM_RUN_SHORTCUTS.contains(&s)),
            "pnpm" => script.is_some_and(|s| !PNPM_COMMANDS.contains(&s)),
            "yarn" => script.is_some_and(|s| !YARN_COMMANDS.contains(&s)),
            _ => false,
        };
    if drop_run {
        rest.remove(0);
    }
    rest
}

/// Index of the first argument after the binary's global options
/// (`git -C dir -c k=v --no-pager push` -> the index of `push`).
pub fn global_options_end(binary: &str, args: &[String]) -> usize {
    let with_value: &[&str] = match binary {
        "git" => GIT_OPTIONS_WITH_VALUE,
        "npm" => NPM_OPTIONS_WITH_VALUE,
        "pnpm" => PNPM_OPTIONS_WITH_VALUE,
        "yarn" => YARN_OPTIONS_WITH_VALUE,
        "cargo" => CARGO_OPTIONS_WITH_VALUE,
        _ => return 0,
    };
    let mut i = 0;
    while let Some(arg) = args.get(i) {
        if binary == "cargo" && i == 0 && arg.starts_with('+') {
            i += 1; // cargo +nightly build
        } else if arg.starts_with('-') && arg.len() > 1 && arg != "--" {
            i += if with_value.contains(&arg.as_str()) { 2 } else { 1 };
        } else {
            break;
        }
    }
    i.min(args.len())
}

// Global options that take the next word as their value. Options written
// `--name=value` and plain flags need no entry.

/// `git --help`: git [-C <path>] [-c <name>=<value>] [--git-dir=<path>] …
const GIT_OPTIONS_WITH_VALUE: &[&str] =
    &["-C", "-c", "--git-dir", "--work-tree", "--namespace", "--config-env", "--super-prefix", "--list-cmds"];
/// npm docs, "config": options usable before the command.
const NPM_OPTIONS_WITH_VALUE: &[&str] =
    &["--prefix", "-w", "--workspace", "--userconfig", "--globalconfig", "--cache", "--registry", "--loglevel"];
/// `pnpm --help`: -C/--dir <dir>, -F/--filter <selector>.
const PNPM_OPTIONS_WITH_VALUE: &[&str] = &["-C", "--dir", "-F", "--filter", "--workspace-dir"];
/// `yarn --help`: --cwd <dir>.
const YARN_OPTIONS_WITH_VALUE: &[&str] = &["--cwd"];
/// `cargo --help`: +toolchain, -C <dir>, -Z <flag>, --config <k=v>, --color <when>.
const CARGO_OPTIONS_WITH_VALUE: &[&str] = &["-C", "-Z", "--config", "--color", "--manifest-path"];

/// Built-in subcommand aliases: (canonical name, other spellings).
fn aliases(binary: &str) -> &'static [(&'static str, &'static [&'static str])] {
    match binary {
        "npm" => NPM_ALIASES,
        "pnpm" => PNPM_ALIASES,
        "cargo" => CARGO_ALIASES,
        _ => &[],
    }
}

/// npm's command aliases (npm docs, "commands", the Aliases line of each).
/// `npm ci` is its own command (clean-install), not an alias of install.
const NPM_ALIASES: &[(&str, &[&str])] = &[
    ("install", &["i", "in", "ins", "inst", "insta", "instal", "isnt", "isnta", "isntal", "isntall", "add"]),
    ("ci", &["clean-install", "ic", "install-clean", "isntall-clean"]),
    ("install-test", &["it"]),
    ("install-ci-test", &["cit", "clean-install-test", "sit"]),
    ("uninstall", &["unlink", "remove", "rm", "r", "un"]),
    ("update", &["up", "upgrade", "udpate"]),
    ("run", &["run-script", "rum", "urn"]),
    ("test", &["tst", "t"]),
    ("exec", &["x"]),
    ("list", &["ls", "la", "ll"]),
    ("link", &["ln"]),
    ("config", &["c"]),
    ("rebuild", &["rb"]),
    ("dedupe", &["ddp"]),
    ("search", &["find", "s", "se"]),
    ("view", &["info", "show", "v"]),
];

/// `npm test` is `npm run test`, and so on (npm docs, "scripts").
const NPM_RUN_SHORTCUTS: &[&str] = &["test", "start", "stop", "restart"];

/// pnpm's command aliases (`pnpm help`, each command's Aliases line).
const PNPM_ALIASES: &[(&str, &[&str])] = &[
    ("install", &["i"]),
    ("remove", &["rm", "uninstall", "un"]),
    ("update", &["up", "upgrade"]),
    ("list", &["ls"]),
    ("run", &["run-script"]),
    ("test", &["t", "tst"]),
    ("link", &["ln"]),
    ("unlink", &["dislink"]),
];

/// pnpm's built-in commands (`pnpm help`). `pnpm run X` is `pnpm X` only
/// when X is not one of these: `pnpm run install` runs a script.
const PNPM_COMMANDS: &[&str] = &[
    "add", "audit", "bin", "config", "create", "dedupe", "deploy", "dlx", "env", "exec", "fetch", "import", "init",
    "install", "i", "install-test", "it", "licenses", "link", "ln", "list", "ls", "outdated", "pack", "patch",
    "patch-commit", "prune", "publish", "rebuild", "remove", "rm", "uninstall", "un", "root", "run", "server",
    "setup", "store", "unlink", "update", "up", "upgrade", "why",
];

/// yarn's built-in commands (`yarn help`). `yarn run X` is `yarn X` only
/// when X is not one of these.
const YARN_COMMANDS: &[&str] = &[
    "add", "audit", "autoclean", "bin", "cache", "config", "create", "dlx", "exec", "generate-lock-entry",
    "global", "help", "import", "info", "init", "install", "licenses", "link", "list", "login", "logout", "node",
    "outdated", "owner", "pack", "policies", "publish", "remove", "run", "tag", "team", "unlink", "unplug",
    "upgrade", "upgrade-interactive", "version", "versions", "why", "workspace", "workspaces",
];

/// cargo's built-in aliases (`cargo --list`).
const CARGO_ALIASES: &[(&str, &[&str])] =
    &[("build", &["b"]), ("check", &["c"]), ("doc", &["d"]), ("new", &["n"]), ("run", &["r"]), ("test", &["t"]), ("remove", &["rm"])];

// ---- argument tokens ----

/// Does one argument hold the rule's token?
/// - a glob (`+*`) matches the whole argument;
/// - `-f` is held by a bundle of short flags (`-uf`);
/// - `--force` is matched by `--force=…` and by an abbreviation of at
///   least three letters that ends inside a word (`--forc`), as git and
///   getopt accept. An abbreviation ending at a `-` (`--force` for
///   `--force-with-lease`) is a complete option of its own, not a prefix.
fn token_matches(pattern: &str, arg: &str) -> bool {
    if arg == pattern {
        return true;
    }
    if pattern.contains(['*', '?', '[']) {
        return GlobBuilder::new(pattern).literal_separator(false).build().is_ok_and(|g| g.compile_matcher().is_match(arg));
    }
    if let Some(flag) = short_flag(pattern) {
        return arg.len() > 2
            && arg.starts_with('-')
            && !arg.starts_with("--")
            && arg[1..].chars().all(|c| c.is_ascii_alphanumeric())
            && arg[1..].contains(flag);
    }
    if pattern.starts_with("--") && pattern.len() > 2 && arg.starts_with("--") && !pattern.contains('=') {
        let name = arg.split('=').next().unwrap_or(arg);
        if name == pattern {
            return true; // --exec=value
        }
        return name.len() >= 5 && pattern.starts_with(name) && pattern.as_bytes()[name.len()] != b'-';
    }
    false
}

fn short_flag(pattern: &str) -> Option<char> {
    let mut chars = pattern.chars();
    match (chars.next(), chars.next(), chars.next()) {
        (Some('-'), Some(c), None) if c.is_ascii_alphanumeric() => Some(c),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inv(cmd: &str) -> Invocation {
        let mut words = cmd.split_whitespace().map(String::from);
        Invocation { binary: words.next().unwrap(), args: words.collect(), dynamic: false }
    }

    fn prefix(cmd: &str) -> Vec<String> {
        cmd.split_whitespace().map(String::from).collect()
    }

    #[test]
    fn command_matches_skips_global_options_and_resolves_aliases() {
        let test = prefix("npm test");
        assert!(command_matches(&test, &inv("npm test")));
        assert!(command_matches(&test, &inv("npm --prefix web test")));
        assert!(command_matches(&test, &inv("npm t")));
        assert!(command_matches(&test, &inv("npm run test")), "npm test is npm run test");
        assert!(command_matches(&prefix("npm run test"), &inv("npm test")));
        assert!(!command_matches(&test, &inv("npm run build")));
        assert!(command_matches(&prefix("cargo build"), &inv("cargo +nightly b --release")));
        assert!(command_matches(&prefix("git push"), &inv("git -C /x --no-pager -c a=b push")));
        assert!(!command_matches(&prefix("npm install"), &inv("npm ci")), "ci is its own command");
    }

    #[test]
    fn pnpm_and_yarn_run_is_dropped_only_for_scripts() {
        assert!(command_matches(&prefix("pnpm build"), &inv("pnpm run build")));
        assert!(command_matches(&prefix("pnpm run build"), &inv("pnpm build")));
        assert!(command_matches(&prefix("yarn lint"), &inv("yarn run lint")));
        assert!(!command_matches(&prefix("pnpm install"), &inv("pnpm run install")), "a script named install");
        assert!(!command_matches(&prefix("yarn add"), &inv("yarn run add")));
        assert!(command_matches(&prefix("pnpm install"), &inv("pnpm i")));
    }

    #[test]
    fn long_flag_abbreviations() {
        assert!(token_matches("--force", "--forc"));
        assert!(token_matches("--force", "--for"));
        assert!(!token_matches("--force", "--fo"));
        assert!(!token_matches("--force-with-lease", "--force"), "a whole option is not an abbreviation");
        assert!(token_matches("--exec", "--exec=foo"));
        assert!(!token_matches("--force", "--forced"));
    }

    #[test]
    fn dynamic_word_in_subcommand_position_is_uncertain() {
        let v = Violation {
            tool: "Bash".into(),
            command: prefix("git push"),
            args_any: vec!["-f".into()],
            args_all: vec![],
            content: None,
            hint: "h".into(),
        };
        let mut hidden = inv("git --force");
        hidden.dynamic = true;
        assert!(bash_uncertain(&v, &hidden), "git $(echo push) --force");
        let mut other = inv("gitk");
        other.dynamic = true;
        assert!(!bash_uncertain(&v, &other));
    }

    #[test]
    fn flags_fed_through_xargs_are_uncertain() {
        let v = Violation {
            tool: "Bash".into(),
            command: prefix("git push"),
            args_any: vec!["--force".into(), "-f".into()],
            args_all: vec![],
            content: None,
            hint: "h".into(),
        };
        let invs = crate::shell::parse("echo -f | xargs git push", &crate::shell::Env::new()).unwrap();
        let git = invs.iter().find(|i| i.binary == "git").expect("xargs runs git");
        assert!(!bash_violates(&v, git), "no literal -f in the git invocation");
        assert!(bash_uncertain(&v, git), "the -f arrives through stdin: fail closed");
    }

    #[test]
    fn writing_tools_are_one_family() {
        assert!(tool_matches("Edit", "NotebookEdit"));
        assert!(tool_matches("Write", "MultiEdit"));
        assert!(!tool_matches("Edit", "Bash"));
        assert!(!tool_matches("Read", "Edit"));
    }

    #[test]
    fn stemming() {
        for (a, b) in [("release", "releases"), ("release", "releasing"), ("release", "released"), ("deploy", "deploying"), ("stop", "stopped"), ("copy", "copies")] {
            assert!(same_word(a, b) && same_word(b, a), "{a} {b}");
        }
        assert!(!same_word("release", "prerelease"));
    }
}
