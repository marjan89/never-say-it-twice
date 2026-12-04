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
    let Some((binary, wanted)) = split_prefix(&v.command) else { return false };
    if !same_binary(binary, &inv.binary) {
        return false;
    }
    let values = short_options_with_value(binary, wanted.first().map(String::as_str));
    alignments(binary, inv).iter().any(|got| {
        got.starts_with(&wanted) && {
            let rest = &got[wanted.len()..];
            let holds = |pattern: &String| holds(pattern, rest, values);
            (v.args_any.is_empty() || v.args_any.iter().any(holds)) && v.args_all.iter().all(holds)
        }
    })
}

/// The command prefix matches but no literal argument decides, and the
/// invocation has dynamic arguments: the caller fails closed (or open).
/// A dynamic word may also stand where the prefix wants a subcommand
/// (`git $(echo push) -f`): that is uncertain too.
pub fn bash_uncertain(v: &Violation, inv: &Invocation) -> bool {
    if !inv.dynamic || bash_violates(v, inv) {
        return false;
    }
    let Some((binary, wanted)) = split_prefix(&v.command) else { return false };
    if !same_binary(binary, &inv.binary) {
        return false;
    }
    // For each way the dropped dynamic word may sit among the arguments:
    // does the prefix match, could the dynamic word complete it, or does a
    // literal rule it out?
    let mut ruled_out = false;
    let values = options_with_value(binary, wanted.first().map(String::as_str));
    for got in alignments(binary, inv) {
        match prefix_fit(&wanted, &got) {
            // `git commit -m "$(…$X…)"`: the dynamic word is the message.
            Fit::Matches if has_empty_value(&got[wanted.len()..], values) => ruled_out = true,
            Fit::Matches | Fit::Could => return true,
            Fit::Missing => {}
            Fit::No => ruled_out = true,
        }
    }
    // Every reading ran out of words before the prefix was complete: the
    // dynamic word may be the missing subcommand (`git $X`).
    !ruled_out
}

/// Subcommand options whose value is the next word (`git commit -h`,
/// `git push -h`). A dynamic word there is a value, not an option.
fn options_with_value(binary: &str, subcommand: Option<&str>) -> &'static [&'static str] {
    match (binary, subcommand) {
        ("git", Some("commit")) => &["-m", "-F", "-C", "--message", "--file", "--author", "--date"],
        ("git", Some("push")) => &["-o", "--push-option", "--repo", "--receive-pack"],
        _ => &[],
    }
}

/// Does a value-taking option stand without its value (last word, or
/// followed by another option)? Then the dropped dynamic word is that value.
/// Residual risk: several dynamic words, one filling the value and another
/// holding a flag; parse marks only that some word was dynamic.
fn has_empty_value(rest: &[String], values: &[&str]) -> bool {
    rest.iter().enumerate().any(|(i, arg)| {
        values.contains(&arg.as_str()) && rest.get(i + 1).is_none_or(|next| next.starts_with('-') && next.len() > 1)
    })
}

enum Fit {
    Matches,
    /// An option sits where the prefix wants a word: the dynamic word may be it.
    Could,
    /// The arguments end before the prefix does.
    Missing,
    No,
}

fn prefix_fit(wanted: &[String], got: &[String]) -> Fit {
    for (k, want) in wanted.iter().enumerate() {
        match got.get(k) {
            None => return Fit::Missing,
            Some(token) if token == want => {}
            Some(token) if token.starts_with('-') => return Fit::Could,
            Some(_) => return Fit::No,
        }
    }
    Fit::Matches
}

/// Does the invocation start with `prefix` (binary + subcommands)? Global
/// options of the binary are skipped and built-in subcommand aliases are
/// resolved, exactly as `bash_violates` does.
pub fn command_matches(prefix: &[String], inv: &Invocation) -> bool {
    let Some((binary, wanted)) = split_prefix(prefix) else { return false };
    same_binary(binary, &inv.binary) && alignments(binary, inv).iter().any(|got| got.starts_with(&wanted))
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
    // `src/ui/../core/db.rs` is `src/core/db.rs`; a path that climbs out of
    // the project is out of scope.
    let mut normal = std::path::PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !normal.pop() {
                    return false;
                }
            }
            other => normal.push(other),
        }
    }
    let path = normal;
    let mut globs = GlobSetBuilder::new();
    for pattern in &scope.paths {
        let glob = GlobBuilder::new(pattern.trim_start_matches("./"))
            .literal_separator(true)
            .case_insensitive(cfg!(target_os = "macos")) // APFS ignores case
            .build();
        match glob {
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

/// The rule's binary and its canonical subcommand words.
fn split_prefix(prefix: &[String]) -> Option<(&str, Vec<String>)> {
    let (binary, wanted) = prefix.split_first()?;
    let binary = basename(binary);
    Some((binary, canonical(binary, wanted)))
}

/// macOS file systems ignore case, so `GIT push` runs git there.
fn same_binary(rule: &str, invoked: &str) -> bool {
    if cfg!(target_os = "macos") { rule.eq_ignore_ascii_case(invoked) } else { rule == invoked }
}

/// Never equal to a real argument: stands for a dropped dynamic word.
const DYNAMIC_WORD: &str = "\u{0}dynamic";

/// The canonical arguments of `inv`, read every way the dynamic words
/// `parse` dropped could have sat. `git -C $(pwd) status` arrives as
/// `[-C, status]`; read as written, `status` would be the value of `-C`.
/// So for each global option that takes a value, also read it with the
/// dynamic word as that value.
fn alignments(binary: &str, inv: &Invocation) -> Vec<Vec<String>> {
    let mut readings = vec![canonical(binary, &inv.args)];
    if inv.dynamic {
        let with_value = global_options_with_value(binary);
        let end = global_options_end(binary, &inv.args);
        for (i, arg) in inv.args[..end].iter().enumerate() {
            if with_value.contains(&arg.as_str()) {
                let mut args = inv.args.clone();
                args.insert(i + 1, DYNAMIC_WORD.to_string());
                readings.push(canonical(binary, &args));
            }
        }
    }
    readings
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
    if !matches!(binary, "git" | "npm" | "pnpm" | "yarn" | "cargo") {
        return 0;
    }
    let with_value = global_options_with_value(binary);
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

fn global_options_with_value(binary: &str) -> &'static [&'static str] {
    match binary {
        "git" => GIT_OPTIONS_WITH_VALUE,
        "npm" => NPM_OPTIONS_WITH_VALUE,
        "pnpm" => PNPM_OPTIONS_WITH_VALUE,
        "yarn" => YARN_OPTIONS_WITH_VALUE,
        "cargo" => CARGO_OPTIONS_WITH_VALUE,
        _ => &[],
    }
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

/// Short options whose value may be glued on (`-mfix`, `-uno`): a bundle
/// stops at them. From `git commit -h` and `git push -h`.
fn short_options_with_value(binary: &str, subcommand: Option<&str>) -> &'static str {
    match (binary, subcommand) {
        ("git", Some("commit")) => "mFCctuS",
        ("git", Some("push")) => "o",
        _ => "",
    }
}

/// Does any argument hold the rule's token? Options are only looked for
/// before a lone `--`; after it every word is an operand.
fn holds(pattern: &str, args: &[String], values: &str) -> bool {
    let options_end = args.iter().position(|a| a == "--").unwrap_or(args.len());
    let searched = if pattern.starts_with('-') { &args[..options_end] } else { args };
    searched.iter().any(|arg| token_matches(pattern, arg, values))
}

/// Does one argument hold the rule's token?
/// - a glob (`+*`) matches the whole argument;
/// - `-f` is held by a bundle of short flags (`-uf`), up to the first
///   letter that takes a glued value (`values`) or a non-letter (`-i.bak`
///   holds `-i`; `-mfix` does not hold `-f` for git commit);
/// - `--force` is matched by `--force=…` and by an abbreviation of at
///   least three letters that ends inside a word (`--forc`), as git and
///   getopt accept. An abbreviation ending at a `-` (`--force` for
///   `--force-with-lease`) is a complete option of its own, not a prefix;
/// - other words compare as paths: `migrations/` and `./migrations` are
///   `migrations`.
fn token_matches(pattern: &str, arg: &str, values: &str) -> bool {
    if arg == pattern {
        return true;
    }
    if pattern.contains(['*', '?', '[']) {
        return GlobBuilder::new(pattern).literal_separator(false).build().is_ok_and(|g| g.compile_matcher().is_match(arg));
    }
    if let Some(flag) = short_flag(pattern) {
        if arg.len() < 3 || !arg.starts_with('-') || arg.starts_with("--") {
            return false;
        }
        for c in arg[1..].chars() {
            if c == flag {
                return true;
            }
            if !c.is_ascii_alphanumeric() || values.contains(c) {
                return false;
            }
        }
        return false;
    }
    if pattern.starts_with("--") && pattern.len() > 2 && arg.starts_with("--") && !pattern.contains('=') {
        let name = arg.split('=').next().unwrap_or(arg);
        if name == pattern {
            return true; // --exec=value
        }
        return name.len() >= 5 && pattern.starts_with(name) && pattern.as_bytes()[name.len()] != b'-';
    }
    if !pattern.starts_with('-') && !arg.starts_with('-') {
        // An unexpanded glob in the command (`rm -rf migr*`) matches the
        // rule's word when the shell could expand it to that word.
        if arg.contains(['*', '?', '[']) {
            return GlobBuilder::new(as_path(arg))
                .literal_separator(true)
                .build()
                .is_ok_and(|g| g.compile_matcher().is_match(as_path(pattern)));
        }
        return as_path(pattern) == as_path(arg);
    }
    false
}

fn as_path(word: &str) -> &str {
    let word = word.strip_prefix("./").unwrap_or(word);
    let trimmed = word.trim_end_matches('/');
    if trimmed.is_empty() { word } else { trimmed }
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
        assert!(token_matches("--force", "--forc", ""));
        assert!(token_matches("--force", "--for", ""));
        assert!(!token_matches("--force", "--fo", ""));
        assert!(!token_matches("--force-with-lease", "--force", ""), "a whole option is not an abbreviation");
        assert!(token_matches("--exec", "--exec=foo", ""));
        assert!(!token_matches("--force", "--forced", ""));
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

    fn bash_rule(command: &str, args_any: &[&str], args_all: &[&str]) -> Violation {
        Violation {
            tool: "Bash".into(),
            command: prefix(command),
            args_any: args_any.iter().map(|s| s.to_string()).collect(),
            args_all: args_all.iter().map(|s| s.to_string()).collect(),
            content: None,
            hint: "h".into(),
        }
    }

    fn dynamic(cmd: &str) -> Invocation {
        Invocation { dynamic: true, ..inv(cmd) }
    }

    #[test]
    fn dynamic_value_of_a_global_option_does_not_shift_the_subcommand() {
        let push = bash_rule("git push", &["-f", "--force"], &[]);
        let commit = bash_rule("git commit", &["-n", "--no-verify"], &[]);
        // git -C $(pwd) status  /  git -C "$(git rev-parse --show-toplevel)" log --oneline
        for cmd in ["git -C status", "git -C log --oneline"] {
            assert!(!bash_uncertain(&push, &dynamic(cmd)), "{cmd}");
            assert!(!bash_uncertain(&commit, &dynamic(cmd)), "{cmd}");
            assert!(!bash_violates(&push, &dynamic(cmd)), "{cmd}");
        }
        // git -C $(pwd) push -f  /  git -C $(pwd) push $(x)
        assert!(bash_violates(&push, &dynamic("git -C push -f")));
        assert!(bash_uncertain(&push, &dynamic("git -C push origin")));
        assert!(command_matches(&prefix("git push"), &dynamic("git -C push")));
    }

    #[test]
    fn glued_values_end_a_bundle() {
        let no_verify = bash_rule("git commit", &["-n"], &[]);
        assert!(!bash_violates(&no_verify, &inv("git commit -uno -m x")), "-uno is -u with value no");
        assert!(!bash_violates(&no_verify, &inv("git commit -mnote")));
        assert!(bash_violates(&no_verify, &inv("git commit -anm x")));
        let in_place = bash_rule("sed", &["-i"], &[]);
        assert!(bash_violates(&in_place, &inv("sed -i.bak s/a/b/ f")));
        assert!(bash_violates(&in_place, &inv("sed -Ei s/a/b/ f")));
    }

    #[test]
    fn options_after_double_dash_are_operands() {
        let push = bash_rule("git push", &["-f"], &[]);
        assert!(!bash_violates(&push, &inv("git push origin -- -f")));
        assert!(bash_violates(&push, &inv("git push -f origin -- x")));
    }

    #[test]
    fn path_tokens_compare_as_paths() {
        let rm = bash_rule("rm", &[], &["-r", "migrations"]);
        for cmd in ["rm -rf migrations/", "rm -rf ./migrations", "rm -r ./migrations/"] {
            assert!(bash_violates(&rm, &inv(cmd)), "{cmd}");
        }
        assert!(!bash_violates(&rm, &inv("rm -rf migrations-old")));
    }

    #[test]
    fn scope_paths_are_normalized() {
        let rule = Rule::from_toml(
            "schema = 1\nid = \"0193a2f4-0000-7000-8000-000000000001\"\nrule = \"r\"\nwhy = \"w\"\n\
             [scope]\npaths = [\"src/ui/**\"]\n\
             [provenance]\nwho = \"T\"\nwhen = 2026-12-04T16:47:53Z\nsource = \"operator\"\n",
        )
        .unwrap();
        let scoped = |p: &str| in_scope(&rule, "Edit", Some(Path::new(p)));
        assert!(scoped("./src/ui/a.rs"));
        assert!(scoped("src/core/../ui/a.rs"));
        assert!(!scoped("src/ui/../core/db.rs"));
        assert!(!scoped("../src/ui/a.rs"), "outside the project");
        assert_eq!(scoped("SRC/UI/a.rs"), cfg!(target_os = "macos"));
    }

    #[test]
    fn globs_in_the_command_match_as_patterns() {
        let rm = bash_rule("rm", &[], &["-r", "migrations"]);
        assert!(bash_violates(&rm, &inv("rm -rf migr*")));
        assert!(bash_violates(&rm, &inv("rm -rf ./migrations/")));
        assert!(!bash_violates(&rm, &inv("rm -rf dist/*")));
        assert!(!bash_violates(&rm, &inv("rm -rf */migrations")), "a glob of a deeper path is another path");
    }

    struct Branch(String);

    impl crate::shell::Substituter for Branch {
        fn run(&self, _argv: &[&str]) -> Option<String> {
            Some(format!("{}\n", self.0))
        }
    }

    fn with_branch(branch: &str, cmd: &str) -> Invocation {
        crate::shell::parse_with(cmd, &crate::shell::Env::new(), &Branch(branch.to_string())).unwrap().0.remove(0)
    }

    #[test]
    fn substituted_branch_name_decides() {
        let to_main = bash_rule("git push", &["main"], &[]);
        let force = bash_rule("git push", &["-f", "--force"], &[]);
        let cmd = "git push -u origin $(git branch --show-current)";
        assert!(bash_violates(&to_main, &with_branch("main", cmd)));
        assert!(!bash_violates(&to_main, &with_branch("feature", cmd)));
        assert!(!bash_uncertain(&to_main, &with_branch("feature", cmd)));
        assert!(!bash_violates(&force, &with_branch("main", cmd)) && !bash_uncertain(&force, &with_branch("main", cmd)));
    }

    #[test]
    fn dynamic_option_values_are_not_uncertain() {
        let no_verify = bash_rule("git commit", &["-n", "--no-verify"], &[]);
        let force = bash_rule("git push", &["-f", "--force"], &[]);
        let parse = |cmd: &str| crate::shell::parse(cmd, &crate::shell::Env::new()).unwrap().remove(0);
        let commit = parse("git commit -m \"$(cat <<EOF\nFix $THING\nEOF\n)\"");
        assert!(commit.dynamic);
        assert!(!bash_violates(&no_verify, &commit) && !bash_uncertain(&no_verify, &commit));
        let pushed = parse("git push origin main -o \"$(cat opt)\"");
        assert!(!bash_uncertain(&force, &pushed));
        let flags = parse("git push $(cat flags) origin");
        assert!(bash_uncertain(&force, &flags), "an unknown word that is no option value");
    }

    #[test]
    fn binary_case_follows_the_file_system() {
        let push = bash_rule("git push", &["-f"], &[]);
        assert_eq!(bash_violates(&push, &inv("GIT push -f")), cfg!(target_os = "macos"));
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
