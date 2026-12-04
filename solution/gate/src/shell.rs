//! Bash command -> the simple commands it runs, via tree-sitter-bash.
//!
//! Splits lists, pipelines and substitutions; unwraps `env`, `sudo`, `bash -c`,
//! `xargs` and `VAR=x` prefixes; resolves literal assignments and functions
//! defined in the same command, then parses again and matches.
//!
//! Everything gate cannot see through fails loud: a syntax error, a binary that
//! is not a literal, a script fed to a shell from somewhere unknown, or input
//! past the limits below is an error, never an empty list.

use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use tree_sitter::{Node, Parser, Tree};

/// One simple command: the binary and its arguments, quotes removed.
/// `dynamic` is set when an argument could not be resolved to a literal
/// (`$(curl …)`, an unset `$VAR`); such arguments are left out of `args`.
/// A heredoc fed to `$(cat <<'EOF' …)` resolves to its literal text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invocation {
    pub binary: String,
    pub args: Vec<String>,
    pub dynamic: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ParseError {
    /// tree-sitter reported an error node.
    Syntax(String),
    /// A word gate cannot resolve to a literal, such as `$(curl …)` as a binary.
    Unresolvable(String),
    /// The command is too large or nests too deeply to inspect safely.
    Limit(String),
}

/// Environment used to resolve `$VAR` in binary and argument position.
/// Values are used for matching only and never written anywhere.
pub type Env = HashMap<String, String>;

/// An output redirection (`>`, `>>`, `>|`, `&>`, `&>>`, `<>`). The file is
/// opened after `invocations[..at]` ran, so a caller tracking `cd` knows the
/// directory it lands in. `target` is `None` when it is not a literal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Redirect {
    pub at: usize,
    pub target: Option<String>,
    pub append: bool,
}

/// Largest command (and largest expanded word) gate inspects.
pub const MAX_INPUT: usize = 64 * 1024;
/// How many scripts deep gate follows `eval`, `bash -c`, function calls and
/// shells fed by a pipe or heredoc.
pub const MAX_SCRIPT_DEPTH: usize = 16;
/// How deep gate follows nested syntax (`$( $( … ) )`, `( ( … ) )`).
/// Bounds the recursion, so hostile input cannot overflow the stack.
pub const MAX_NESTING: usize = 256;
/// Most invocations one command may expand to (loops, recursive functions).
pub const MAX_INVOCATIONS: usize = 4096;
/// Most units of work (syntax nodes, words, scripts) gate spends on one
/// command. Nested loops and function fan-out multiply work without
/// recording invocations; a hook that times out would let the call through.
pub const MAX_STEPS: usize = 100_000;
/// Wall-clock bound on top of MAX_STEPS.
pub const DEADLINE: std::time::Duration = std::time::Duration::from_millis(500);

/// Read-only probes whose failure only means "not there" (operator
/// decision on exploration probes).
const QUIET_PROBES: [&str; 7] = ["cat", "ls", "head", "tail", "wc", "stat", "file"];

/// Is the command only tests (`test`, `[`, `[[`) and read-only probes
/// (QUIET_PROBES) whose stderr goes to /dev/null, in lists and pipelines?
/// Its non-zero exit then says "not there", not "this project works
/// differently". Anything else (another command, a substitution, a probe
/// that shows its errors, a subshell) makes it false. From the tree-sitter
/// parse, never the text.
pub fn only_quiet_probes(command: &str) -> bool {
    let Ok(tree) = parse_tree(command) else {
        return false;
    };
    let mut leaves = 0usize;
    quiet(tree.root_node(), command, false, &mut leaves) && leaves > 0
}

fn quiet(node: Node, src: &str, stderr_discarded: bool, leaves: &mut usize) -> bool {
    let mut cursor = node.walk();
    let children: Vec<Node> = node.named_children(&mut cursor).filter(|c| c.kind() != "comment").collect();
    match node.kind() {
        // Statements separated by `;` or a newline: bash returns only the
        // last one's status, so only the last decides (operator refinement).
        // An earlier `make build` that failed is then not seen either.
        "program" => children.last().is_some_and(|c| quiet(*c, src, false, leaves)),
        // `&&`, `||` and pipelines: every element may be what failed.
        "list" | "pipeline" => children.into_iter().all(|c| quiet(c, src, false, leaves)),
        "redirected_statement" => {
            let mut cursor = node.walk();
            let redirects: Vec<Node> = node.children_by_field_name("redirect", &mut cursor).collect();
            let mut discarded = false;
            for r in &redirects {
                match stderr_to_null(*r, src) {
                    Some(true) => discarded = true,
                    Some(false) => {}
                    None => return false, // heredoc, herestring, input: not a plain probe
                }
            }
            // tree-sitter-bash hangs `a && b 2>/dev/null` on the whole list,
            // but bash applies the redirect to `b` alone.
            node.child_by_field_name("body").is_some_and(|b| quiet_last(b, src, discarded, leaves))
        }
        "test_command" => {
            *leaves += 1;
            !has_substitution(node)
        }
        "command" => {
            *leaves += 1;
            if has_substitution(node) {
                return false;
            }
            let Some(name) = node.child_by_field_name("name") else {
                return false;
            };
            let name = text(name, src);
            matches!(name, "test" | "[" | "[[") || (stderr_discarded && QUIET_PROBES.contains(&name))
        }
        _ => false,
    }
}

/// As `quiet`, with a redirect that applies only to the last command of a
/// list or pipeline.
fn quiet_last(node: Node, src: &str, stderr_discarded: bool, leaves: &mut usize) -> bool {
    if !matches!(node.kind(), "list" | "pipeline") {
        return quiet(node, src, stderr_discarded, leaves);
    }
    let mut cursor = node.walk();
    let children: Vec<Node> = node.named_children(&mut cursor).filter(|c| c.kind() != "comment").collect();
    let Some((last, rest)) = children.split_last() else {
        return false;
    };
    rest.iter().all(|c| quiet(*c, src, false, leaves)) && quiet_last(*last, src, stderr_discarded, leaves)
}

/// Some(true): the redirect sends stderr to /dev/null (`2>/dev/null`,
/// `&>/dev/null`, `&>>/dev/null`). Some(false): another output redirect.
/// None: a redirect that feeds input.
fn stderr_to_null(node: Node, src: &str) -> Option<bool> {
    if node.kind() != "file_redirect" {
        return None;
    }
    let mut cursor = node.walk();
    let operator = node
        .children(&mut cursor)
        .find(|c| !c.is_named())
        .map(|c| text(c, src).to_string())
        .unwrap_or_default();
    if operator.starts_with('<') {
        return None;
    }
    let descriptor = node
        .named_children(&mut node.walk())
        .find(|c| c.kind() == "file_descriptor")
        .map(|c| text(c, src).to_string());
    let to_null = node.child_by_field_name("destination").is_some_and(|d| text(d, src) == "/dev/null");
    let stderr = operator.starts_with('&') || descriptor.as_deref() == Some("2");
    Some(to_null && stderr)
}

fn has_substitution(node: Node) -> bool {
    let mut stack = vec![node];
    while let Some(n) = stack.pop() {
        if matches!(n.kind(), "command_substitution" | "process_substitution" | "arithmetic_expansion" | "expansion" | "simple_expansion") {
            return true;
        }
        let mut cursor = n.walk();
        stack.extend(n.named_children(&mut cursor).collect::<Vec<_>>());
    }
    false
}

/// When the whole command is ONE pipeline (two or more stages, nothing
/// before or after it: no `&&`, `;`, ...), its stages, each as the
/// invocations it runs (resolved as `parse` does). Otherwise None.
pub fn single_pipeline_stages(command: &str, env: &Env) -> Result<Option<Vec<Vec<Invocation>>>, ParseError> {
    let tree = parse_tree(command)?;
    let root = tree.root_node();
    let mut cursor = root.walk();
    let top: Vec<Node> = root.named_children(&mut cursor).filter(|c| c.kind() != "comment").collect();
    let [only] = top.as_slice() else {
        return Ok(None);
    };
    if only.kind() != "pipeline" {
        return Ok(None);
    }
    let mut cursor = only.walk();
    let stages: Vec<Node> = only.named_children(&mut cursor).filter(|c| c.kind() != "comment").collect();
    if stages.len() < 2 {
        return Ok(None);
    }
    stages
        .into_iter()
        .map(|stage| parse(&command[stage.byte_range()], env))
        .collect::<Result<Vec<_>, _>>()
        .map(Some)
}

pub fn parse(command: &str, env: &Env) -> Result<Vec<Invocation>, ParseError> {
    parse_with_redirects(command, env).map(|(invocations, _)| invocations)
}

/// `parse`, plus the output redirections of the command.
pub fn parse_with_redirects(command: &str, env: &Env) -> Result<(Vec<Invocation>, Vec<Redirect>), ParseError> {
    let mut walker = Walker::new(Some(env));
    walker.script(command)?;
    Ok((walker.out, walker.redirects))
}

/// Runs a read-only command for its output, on gate's behalf. gate itself
/// never runs anything: the caller runs `argv` in `dir` (no shell, a short
/// timeout) and returns `None` on any failure.
pub trait Substituter {
    fn run(&self, dir: &Path, argv: &[&str]) -> Option<String>;
}

/// Read-only commands whose `$(…)` gate may evaluate through a
/// `Substituter`, matched on the exact argv (no other flags, no pipes).
pub const SUBSTITUTABLE: &[(&[&str], &str)] = &[
    (&["git", "branch", "--show-current"], "the current branch name"),
    (&["git", "rev-parse", "--abbrev-ref", "HEAD"], "the current branch name, or HEAD"),
    (&["git", "rev-parse", "--show-toplevel"], "the repository root"),
    (&["git", "rev-parse", "HEAD"], "the current commit"),
    (&["pwd"], "the working directory"),
];

/// `parse_with_redirects`, and `$(…)` of a SUBSTITUTABLE command resolves to
/// the value `substituter` returns, as a literal. Any other substitution is
/// never passed to it.
///
/// `dir` is where the command starts (the hook's `cwd`). gate follows
/// literal `cd`, `pushd` and `popd` and runs the substitution in the
/// directory reached by then; after a `cd` it cannot follow (`cd "$X"`,
/// `cd -`) nothing is substituted and the word stays dynamic.
pub fn parse_with(
    command: &str,
    env: &Env,
    dir: &Path,
    substituter: &dyn Substituter,
) -> Result<(Vec<Invocation>, Vec<Redirect>), ParseError> {
    let mut walker = Walker::new(Some(env));
    walker.substituter = Some(substituter);
    walker.dir = Some(dir.to_path_buf());
    walker.script(command)?;
    Ok((walker.out, walker.redirects))
}

/// Every binary name the command could run, for the fail-closed decision.
/// Works on a best-effort token scan, so it is usable when `parse` fails.
/// It errs on the side of listing too many names.
pub fn binaries_best_effort(command: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    let mut add = |name: &str| {
        let name = basename(name.trim_start_matches('\\'));
        if !name.is_empty() && !found.iter().any(|f| f == name) {
            found.push(name.to_string());
        }
    };

    // What tree-sitter recovers despite errors.
    if let Some(tree) = new_parser().parse(command, None) {
        let mut stack = vec![tree.root_node()];
        while let Some(node) = stack.pop() {
            if node.kind() == "command_name"
                && let Ok(text) = node.utf8_text(command.as_bytes())
            {
                add(text.trim_matches(|c| c == '"' || c == '\''));
            }
            let mut cursor = node.walk();
            stack.extend(node.named_children(&mut cursor));
        }
    }

    // A plain token scan. Operators and quotes split the command into
    // segments; in each, the first word is a binary and wrappers are
    // followed with the same rules `parse` uses.
    let mut segments: Vec<Vec<Word>> = Vec::new();
    let mut segment: Vec<Word> = Vec::new();
    let mut token = String::new();
    for c in command.chars() {
        let operator = ";&|(){}`'\"!<>\n".contains(c);
        if (c.is_whitespace() || operator) && !token.is_empty() {
            segment.push(scanned_word(std::mem::take(&mut token)));
        }
        if operator {
            segments.push(std::mem::take(&mut segment));
        } else if !c.is_whitespace() {
            token.push(c);
        }
    }
    if !token.is_empty() {
        segment.push(scanned_word(token));
    }
    segments.push(segment);
    for words in segments {
        let mut words = words[skip_assignments_in(&words)..].to_vec();
        for _ in 0..MAX_SCRIPT_DEPTH {
            let Some(Some(first)) = words.first() else { break };
            let binary = basename(first).to_string();
            add(&binary);
            match unwrap(&binary, &words[1..]) {
                Unwrap::Command(next) => words = next,
                Unwrap::Commands(groups) => {
                    for name in groups.iter().filter_map(|g| g.first().cloned().flatten()) {
                        add(&name);
                    }
                    break;
                }
                _ => break,
            }
        }
    }
    found
}

/// A token of the best-effort scan: expansions are not literals.
fn scanned_word(token: String) -> Word {
    if token.starts_with('$') { None } else { Some(token.trim_start_matches('\\').to_string()) }
}

/// sha256 over the normalized invocations, hex encoded.
/// The invocations from `parse` hold values resolved from the environment:
/// anything written to disk (pending.toml) must use `fingerprint_command`.
pub fn fingerprint(invocations: &[Invocation]) -> String {
    let mut hash = Sha256::new();
    for inv in invocations {
        // Length-prefixed, so ["ab"] and ["a","b"] never collide.
        for token in std::iter::once(&inv.binary).chain(&inv.args) {
            hash.update((token.len() as u64).to_le_bytes());
            hash.update(token.as_bytes());
        }
        hash.update([if inv.dynamic { 1 } else { 2 }]);
    }
    hex::encode(hash.finalize())
}

/// Fingerprint of a command as written. It takes no environment, so values of
/// environment variables can never enter it: `$NAME` stays the text `$NAME`.
/// Quoting and spacing are normalized; literals assigned in the command itself
/// are resolved as in `parse`.
pub fn fingerprint_command(command: &str) -> Result<String, ParseError> {
    let mut walker = Walker::new(None);
    walker.script(command)?;
    Ok(fingerprint(&walker.out))
}

/// Replace repo git aliases with what they run. `aliases` maps an alias name
/// (without `alias.`) to its definition split into words, as read from
/// `git config --get-regexp ^alias\.`. A definition starting with `!` is a
/// shell command: it is parsed as one, with the remaining arguments appended
/// as git does. Aliases may chain up to 5 deep; an alias gate cannot read
/// leaves the invocation in place, marked dynamic.
pub fn expand_git_aliases(invs: Vec<Invocation>, aliases: &HashMap<String, Vec<String>>) -> Vec<Invocation> {
    let mut result = Vec::new();
    for inv in invs {
        expand_git_alias(inv, aliases, 0, &mut result);
    }
    result
}

fn expand_git_alias(inv: Invocation, aliases: &HashMap<String, Vec<String>>, depth: usize, out: &mut Vec<Invocation>) {
    if inv.binary != "git" {
        out.push(inv);
        return;
    }
    let start = crate::matcher::global_options_end("git", &inv.args);
    let Some(name) = inv.args.get(start) else {
        out.push(inv);
        return;
    };
    // `git -c alias.p=push p` defines an alias for this one call; it wins
    // over the repo's config, as git's own -c does.
    let inline: Option<Vec<String>> = inv.args[..start].windows(2).rev().find_map(|pair| {
        let definition = pair[1].strip_prefix("alias.")?.strip_prefix(name.as_str())?.strip_prefix('=')?;
        (pair[0] == "-c").then(|| definition.split_whitespace().map(String::from).collect())
    });
    // git never lets an alias shadow one of its own commands.
    let definition = inline.as_ref().or_else(|| aliases.get(name));
    let Some(definition) = definition.filter(|_| !GIT_COMMANDS.contains(&name.as_str())) else {
        out.push(inv);
        return;
    };
    if depth >= 5 {
        out.push(Invocation { dynamic: true, ..inv });
        return;
    }
    let body = definition.join(" ");
    let rest = &inv.args[start + 1..];
    if let Some(shell) = body.strip_prefix('!') {
        // git runs `sh -c '<body> "$@"' '<body>' args…`
        let mut walker = Walker::new(Some(&EMPTY_ENV));
        walker.positional = Some(Positional { args: rest.to_vec(), dynamic: inv.dynamic });
        match walker.script(&format!("{shell} \"$@\"")) {
            Ok(_) => out.extend(walker.out),
            Err(_) => out.push(Invocation { dynamic: true, ..inv }),
        }
        return;
    }
    match parse(&format!("git {body}"), &Env::new()).as_deref() {
        Ok([expanded]) if expanded.binary == "git" => {
            let mut args = inv.args[..start].to_vec();
            args.extend(expanded.args.iter().cloned());
            args.extend(rest.iter().cloned());
            let next = Invocation { binary: "git".into(), args, dynamic: inv.dynamic || expanded.dynamic };
            expand_git_alias(next, aliases, depth + 1, out);
        }
        _ => out.push(Invocation { dynamic: true, ..inv }),
    }
}

static EMPTY_ENV: std::sync::LazyLock<Env> = std::sync::LazyLock::new(Env::new);

/// A dynamic word that was one double-quoted string: at `index` in the
/// command's words, with the option text glued in front of it, if any
/// (`--message="$(…)"`, `-m"$(…)"`).
struct QuotedDynamic {
    index: usize,
    glued: Option<String>,
}

/// `git commit -m "$(cat <<EOF … $X … EOF)"`: a double-quoted dynamic word
/// right after an option that takes a value is that value, one word that is
/// never an option. It is dropped without making the invocation dynamic;
/// glued to its option, only the option is kept. Unquoted, word splitting
/// could make it several words, flags included, so it stays dynamic.
fn drop_quoted_option_values(words: &mut Vec<Word>, quoted_dynamic: &[QuotedDynamic]) {
    let Some(Some(first)) = words.first() else { return };
    let binary = basename(first).to_string();
    let literal: Vec<String> = words[1..].iter().map_while(Clone::clone).collect();
    let subcommand_at = 1 + crate::matcher::global_options_end(&binary, &literal);
    let values = crate::matcher::options_with_value(&binary, literal.get(subcommand_at - 1).map(String::as_str));
    let after_subcommand = |i: usize| i > subcommand_at;
    let mut drop = Vec::new();
    for quoted in quoted_dynamic {
        let i = quoted.index;
        match &quoted.glued {
            Some(option) if after_subcommand(i) && values.contains(&option.trim_end_matches('=')) => {
                words[i] = Some(option.clone());
            }
            Some(_) => {}
            None if after_subcommand(i - 1)
                && words[i - 1].as_deref().is_some_and(|option| values.contains(&option)) =>
            {
                drop.push(i);
            }
            None => {}
        }
    }
    for i in drop.into_iter().rev() {
        words.remove(i);
    }
}

/// `--message="$(…)"` or `-m"$(…)"`: an option word glued to one
/// double-quoted string. Returns the option as written (`--message=`, `-m`).
fn glued_option(node: Node, src: &str) -> Option<String> {
    if node.kind() != "concatenation" || node.named_child_count() != 2 {
        return None;
    }
    let (option, value) = (node.named_child(0)?, node.named_child(1)?);
    let option_text = text(option, src);
    let glued = option.kind() == "word"
        && value.kind() == "string"
        && option.end_byte() == value.start_byte()
        && option_text.starts_with('-')
        && (option_text.ends_with('=') || (option_text.len() == 2 && !option_text.starts_with("--")));
    glued.then(|| option_text.to_string())
}

/// Environment variables that point git at another repository: assigning
/// one may change what a SUBSTITUTABLE command would read.
const GIT_LOCATION_VARIABLES: &[&str] = &["GIT_DIR", "GIT_WORK_TREE", "GIT_COMMON_DIR"];

/// Commands that change nothing a SUBSTITUTABLE command reads. A value is
/// only substituted while every earlier invocation is one of these (or a
/// followed `cd`/`pushd`/`popd`): after `git checkout main`, the branch
/// read before the command ran would be wrong.
const READ_ONLY: &[&str] = &["echo", "printf", "ls", "cat", "pwd", "true", "test", "[", "cd", "pushd", "popd"];

/// git subcommands that only read (`git branch` only with --show-current).
const READ_ONLY_GIT: &[&str] = &["status", "log", "diff", "show", "rev-parse"];

fn leaves_state_alone(binary: &str, args: &[Word]) -> bool {
    if READ_ONLY.contains(&binary) {
        return true;
    }
    if binary != "git" {
        return false;
    }
    let Some(args) = args.iter().cloned().collect::<Option<Vec<String>>>() else { return false };
    let rest = &args[crate::matcher::global_options_end("git", &args)..];
    match rest.first().map(String::as_str) {
        Some(sub) if READ_ONLY_GIT.contains(&sub) => true,
        Some("branch") => rest[1..] == ["--show-current"],
        _ => false,
    }
}

/// The argv of a statement when it is exactly one SUBSTITUTABLE command
/// written with plain words.
fn substitutable<'s>(statement: Node, src: &'s str) -> Option<Vec<&'s str>> {
    if statement.kind() != "command" {
        return None;
    }
    let mut cursor = statement.walk();
    let words: Vec<Node> = statement.named_children(&mut cursor).collect();
    let mut argv = Vec::new();
    for word in words {
        let word = if word.kind() == "command_name" { word.named_child(0)? } else { word };
        if word.kind() != "word" {
            return None;
        }
        argv.push(text(word, src));
    }
    SUBSTITUTABLE.iter().any(|(allowed, _)| *allowed == argv.as_slice()).then_some(argv)
}

/// git's own commands: an alias with one of these names is ignored by git.
const GIT_COMMANDS: &[&str] = &[
    "add", "am", "archive", "bisect", "blame", "branch", "bundle", "checkout", "cherry-pick", "clean", "clone",
    "commit", "config", "describe", "diff", "fetch", "format-patch", "gc", "grep", "init", "log", "merge", "mv",
    "notes", "pull", "push", "range-diff", "rebase", "reflog", "remote", "reset", "restore", "revert", "rm",
    "shortlog", "show", "sparse-checkout", "stash", "status", "submodule", "switch", "tag", "worktree",
];

const SHELLS: &[&str] = &["bash", "sh", "zsh", "dash", "ksh", "mksh", "ash"];

// ---- the walker ----

/// A word after expansion; `None` when it is not a literal.
type Word = Option<String>;

#[derive(Clone)]
struct Positional {
    args: Vec<String>,
    dynamic: bool,
}

/// What a command reads on standard input.
#[derive(Clone)]
enum Stdin {
    /// Whatever gate's caller gives it; not inspected.
    Inherited,
    /// Text from a pipe, heredoc or file; `None` when not a literal.
    Text(Option<String>),
}

/// Pieces of a word before field splitting.
enum Part {
    /// Quoted or literal text: never split.
    Lit(String),
    /// An unquoted expansion: split on whitespace.
    Split(String),
    /// Quoted `"$@"`: one field per positional argument.
    Many(Vec<String>),
    /// Not a literal.
    Dyn,
}

struct Walker<'e> {
    /// `None` keeps `$NAME` as text (fingerprints never see env values).
    env: Option<&'e Env>,
    /// Evaluates SUBSTITUTABLE commands; `None` leaves them dynamic.
    substituter: Option<&'e dyn Substituter>,
    /// The working directory so far; `None` once a `cd` cannot be followed.
    dir: Option<PathBuf>,
    /// `pushd` history, for `popd`.
    dir_stack: Vec<Option<PathBuf>>,
    /// Something ran that may change what a substitution would read
    /// (`git checkout`, a script, anything not known to be read-only).
    state_changed: bool,
    /// Assignments made earlier in the command; `None` = assigned a non-literal.
    vars: HashMap<String, Option<String>>,
    /// Functions defined earlier in the command: name -> body source.
    functions: HashMap<String, String>,
    /// `alias name=value` defined earlier in the command.
    aliases: HashMap<String, String>,
    /// `$1`, `$@` …: known inside a function call or `bash -c` script.
    positional: Option<Positional>,
    out: Vec<Invocation>,
    redirects: Vec<Redirect>,
    script_depth: usize,
    nesting: usize,
    /// Work done so far, bounded by MAX_STEPS and DEADLINE.
    steps: usize,
    started: std::time::Instant,
}

fn new_parser() -> Parser {
    let mut parser = Parser::new();
    parser.set_language(&tree_sitter_bash::LANGUAGE.into()).expect("tree-sitter-bash matches the tree-sitter ABI");
    parser
}

fn parse_tree(text: &str) -> Result<Tree, ParseError> {
    let tree = new_parser()
        .parse(text, None)
        .ok_or_else(|| ParseError::Syntax("tree-sitter could not parse the command".into()))?;
    let root = tree.root_node();
    if root.has_error() {
        // Find the first ERROR or MISSING node without recursion.
        let mut stack = vec![root];
        while let Some(node) = stack.pop() {
            if node.is_error() || node.is_missing() {
                let what = if node.is_missing() { format!("missing {}", node.kind()) } else { "unexpected text".into() };
                return Err(ParseError::Syntax(format!("{what} at byte {}", node.start_byte())));
            }
            let mut cursor = node.walk();
            let children: Vec<Node> = node.children(&mut cursor).collect();
            stack.extend(children.into_iter().rev());
        }
        return Err(ParseError::Syntax("syntax error".into()));
    }
    Ok(tree)
}

fn text<'s>(node: Node, src: &'s str) -> &'s str {
    &src[node.byte_range()]
}

fn basename(path: &str) -> &str {
    if path.contains('/') { path.rsplit('/').find(|s| !s.is_empty()).unwrap_or(path) } else { path }
}

impl<'e> Walker<'e> {
    fn new(env: Option<&'e Env>) -> Self {
        Walker {
            env,
            substituter: None,
            dir: Some(PathBuf::from(".")),
            dir_stack: Vec::new(),
            state_changed: false,
            vars: HashMap::new(),
            functions: HashMap::new(),
            aliases: HashMap::new(),
            positional: None,
            out: Vec::new(),
            redirects: Vec::new(),
            script_depth: 0,
            nesting: 0,
            steps: 0,
            started: std::time::Instant::now(),
        }
    }

    /// Parse and walk one script; returns its output when it is a literal.
    fn script(&mut self, source: &str) -> Result<Option<String>, ParseError> {
        self.script_with_stdin(source, Stdin::Inherited)
    }

    /// Count one unit of work. Loops and function fan-out can multiply work
    /// without recording anything, so every walk, word and script counts.
    fn step(&mut self) -> Result<(), ParseError> {
        self.steps += 1;
        if self.steps > MAX_STEPS {
            return Err(ParseError::Limit(format!("command takes more than {MAX_STEPS} steps to inspect")));
        }
        if self.steps.is_multiple_of(256) && self.started.elapsed() > DEADLINE {
            return Err(ParseError::Limit(format!("command takes longer than {DEADLINE:?} to inspect")));
        }
        Ok(())
    }

    fn script_with_stdin(&mut self, source: &str, stdin: Stdin) -> Result<Option<String>, ParseError> {
        self.step()?;
        if source.len() > MAX_INPUT {
            return Err(ParseError::Limit(format!("command is {} bytes, gate inspects at most {MAX_INPUT}", source.len())));
        }
        if self.script_depth >= MAX_SCRIPT_DEPTH {
            return Err(ParseError::Limit(format!("scripts nest more than {MAX_SCRIPT_DEPTH} deep (eval, bash -c, functions)")));
        }
        let tree = parse_tree(source)?;
        self.script_depth += 1;
        let result = self.walk(tree.root_node(), source, &stdin);
        self.script_depth -= 1;
        result
    }

    fn walk(&mut self, node: Node, src: &str, stdin: &Stdin) -> Result<Option<String>, ParseError> {
        self.step()?;
        self.nesting += 1;
        let result = if self.nesting > MAX_NESTING {
            Err(ParseError::Limit(format!("command nests more than {MAX_NESTING} levels deep")))
        } else {
            self.walk_node(node, src, stdin)
        };
        self.nesting -= 1;
        result
    }

    fn walk_node(&mut self, node: Node, src: &str, stdin: &Stdin) -> Result<Option<String>, ParseError> {
        match node.kind() {
            "comment" => Ok(None),
            "command" => self.command(node, src, stdin),
            "redirected_statement" => self.redirected(node, src, stdin),
            "pipeline" => self.pipeline(node, src, stdin),
            "variable_assignment" => {
                self.assign(node, src)?;
                Ok(None)
            }
            "function_definition" => {
                if let (Some(name), Some(body)) = (node.child_by_field_name("name"), node.child_by_field_name("body")) {
                    self.functions.insert(text(name, src).to_string(), text(body, src).to_string());
                }
                Ok(None)
            }
            "unset_command" => {
                let mut cursor = node.walk();
                for child in node.named_children(&mut cursor) {
                    if child.kind() == "variable_name" {
                        self.vars.insert(text(child, src).to_string(), Some(String::new()));
                    }
                }
                Ok(None)
            }
            "for_statement" => self.for_loop(node, src),
            "subshell" => self.in_subshell(|w| {
                let mut cursor = node.walk();
                let children: Vec<Node> = node.named_children(&mut cursor).filter(|c| c.kind() != "comment").collect();
                for child in children {
                    w.walk(child, src, stdin)?;
                }
                Ok(None)
            }),
            "list" => {
                // `a && b && c` nests to the left, one level per operator:
                // walk the chain in a loop so long chains do not count as
                // deep nesting.
                let mut spine = vec![node];
                while let Some(inner) = spine.last().and_then(|n| n.named_child(0)).filter(|c| c.kind() == "list") {
                    spine.push(inner);
                }
                let innermost = spine.pop().expect("starts with node");
                let mut cursor = innermost.walk();
                let first: Vec<Node> = innermost.named_children(&mut cursor).filter(|c| c.kind() != "comment").collect();
                for child in first {
                    self.walk(child, src, stdin)?;
                }
                for outer in spine.into_iter().rev() {
                    let mut cursor = outer.walk();
                    let rest: Vec<Node> = outer.named_children(&mut cursor).skip(1).filter(|c| c.kind() != "comment").collect();
                    for child in rest {
                        self.walk(child, src, stdin)?;
                    }
                }
                Ok(None)
            }
            "command_substitution" | "process_substitution" => {
                self.substitution(node, src)?;
                Ok(None)
            }
            _ => {
                // Lists, groups, subshells, if/while/case, declarations,
                // tests: walk every child in order. The output of a block is
                // known only when it has one statement.
                let mut cursor = node.walk();
                let children: Vec<Node> = node.named_children(&mut cursor).filter(|c| c.kind() != "comment").collect();
                let mut output = None;
                for child in &children {
                    output = self.walk(*child, src, stdin)?;
                }
                Ok(if children.len() == 1 { output } else { None })
            }
        }
    }

    fn assign(&mut self, node: Node, src: &str) -> Result<(), ParseError> {
        let Some(name) = node.child_by_field_name("name") else { return Ok(()) };
        let value = match node.child_by_field_name("value") {
            Some(value) => self.expand_joined(value, src)?,
            None => Some(String::new()),
        };
        let name = text(name, src);
        if GIT_LOCATION_VARIABLES.contains(&name) {
            self.state_changed = true;
        }
        self.vars.insert(name.to_string(), value);
        Ok(())
    }

    fn for_loop(&mut self, node: Node, src: &str) -> Result<Option<String>, ParseError> {
        let Some(body) = node.child_by_field_name("body") else { return Ok(None) };
        let var = node.child_by_field_name("variable").map(|v| text(v, src).to_string());
        let mut cursor = node.walk();
        let value_nodes: Vec<Node> = node.children_by_field_name("value", &mut cursor).collect();
        let mut values: Vec<Word> = Vec::new();
        for value in value_nodes {
            values.extend(self.expand(value, src)?);
        }
        let literal: Option<Vec<String>> = values.iter().cloned().collect();
        match (var, literal) {
            (Some(var), Some(values)) if !values.is_empty() && values.len() <= 256 => {
                for value in values {
                    self.vars.insert(var.clone(), Some(value));
                    self.walk(body, src, &Stdin::Inherited)?;
                }
            }
            (var, _) => {
                if let Some(var) = var {
                    self.vars.insert(var, None);
                }
                self.walk(body, src, &Stdin::Inherited)?;
            }
        }
        Ok(None)
    }

    fn pipeline(&mut self, node: Node, src: &str, stdin: &Stdin) -> Result<Option<String>, ParseError> {
        let mut cursor = node.walk();
        let stages: Vec<Node> = node.named_children(&mut cursor).filter(|c| c.kind() != "comment").collect();
        let mut input = stdin.clone();
        let mut output = None;
        let single = stages.len() == 1;
        for stage in stages {
            // Each stage of a real pipeline runs in its own subshell.
            output = if single { self.walk(stage, src, &input)? } else { self.in_subshell(|w| w.walk(stage, src, &input))? };
            input = Stdin::Text(output.clone());
        }
        Ok(output)
    }

    /// `body > file`, `body <<EOF … EOF`, `body < file`.
    fn redirected(&mut self, node: Node, src: &str, stdin: &Stdin) -> Result<Option<String>, ParseError> {
        // tree-sitter-bash hangs `a && b > f` and `a | b > f` on the whole
        // list, but bash applies the redirect to `b` alone: walk the leading
        // part first, then the last command with the redirects.
        let mut body = node.child_by_field_name("body");
        let mut input = stdin.clone();
        while let Some(list) = body.filter(|b| matches!(b.kind(), "list" | "pipeline")) {
            let mut cursor = list.walk();
            let parts: Vec<Node> = list.named_children(&mut cursor).filter(|c| c.kind() != "comment").collect();
            let Some((last, leading)) = parts.split_last() else { break };
            for part in leading {
                let output = self.walk(*part, src, &input)?;
                if list.kind() == "pipeline" {
                    input = Stdin::Text(output);
                }
            }
            body = Some(*last);
        }
        self.redirected_body(node, body, src, input)
    }

    fn redirected_body(&mut self, node: Node, body: Option<Node>, src: &str, stdin: Stdin) -> Result<Option<String>, ParseError> {
        let mut input = stdin;
        let mut writes_stdout = false;
        // A heredoc line may continue with a pipeline: `cat <<EOF | sh`.
        let mut continuation: Option<Node> = None;
        let mut cursor = node.walk();
        let redirects: Vec<Node> = node.children_by_field_name("redirect", &mut cursor).collect();
        for redirect in redirects {
            self.redirect(redirect, src, &mut input, &mut writes_stdout)?;
            if redirect.kind() == "heredoc_redirect" {
                let mut c = redirect.walk();
                for child in redirect.named_children(&mut c) {
                    match child.kind() {
                        "heredoc_start" | "heredoc_body" | "heredoc_end" | "file_redirect" | "herestring_redirect" => {}
                        _ => continuation = Some(child),
                    }
                }
            }
        }
        let output = match body {
            Some(body) => self.walk(body, src, &input)?,
            None => None,
        };
        let output = if writes_stdout { None } else { output };
        match continuation {
            Some(rest) if rest.kind() == "pipeline" || rest.kind() == "command" => {
                self.walk(rest, src, &Stdin::Text(output))
            }
            Some(rest) => self.walk(rest, src, &Stdin::Inherited),
            None => Ok(output),
        }
    }

    /// Apply one redirect: heredocs and herestrings set stdin, `<` reads an
    /// unknown file, output redirects are recorded.
    fn redirect(&mut self, node: Node, src: &str, input: &mut Stdin, writes_stdout: &mut bool) -> Result<(), ParseError> {
        match node.kind() {
            "heredoc_redirect" => {
                *input = Stdin::Text(self.heredoc(node, src)?);
                let mut cursor = node.walk();
                let nested: Vec<Node> = node.named_children(&mut cursor).filter(|c| c.kind() == "file_redirect").collect();
                for child in nested {
                    self.redirect(child, src, input, writes_stdout)?;
                }
            }
            "herestring_redirect" => {
                let mut cursor = node.walk();
                let word = node.named_children(&mut cursor).next();
                *input = Stdin::Text(match word {
                    Some(word) => self.expand_joined(word, src)?.map(|s| s + "\n"),
                    None => None,
                });
            }
            "file_redirect" => {
                let mut cursor = node.walk();
                let operator = node
                    .children(&mut cursor)
                    .find(|c| !c.is_named())
                    .map(|c| text(c, src).to_string())
                    .unwrap_or_default();
                let descriptor = node
                    .named_children(&mut node.walk())
                    .find(|c| c.kind() == "file_descriptor")
                    .map(|c| text(c, src).to_string());
                let Some(destination) = node.child_by_field_name("destination") else { return Ok(()) };
                let is_dup = (operator == ">&" || operator == "<&") && destination.kind() == "number";
                if is_dup || operator == ">&-" || operator == "<&-" {
                    return Ok(());
                }
                let target = self.expand_joined(destination, src)?;
                match operator.as_str() {
                    "<" => *input = Stdin::Text(None),
                    ">" | ">>" | ">|" | "&>" | "&>>" | ">&" | "<>" => {
                        if descriptor.as_deref().is_none_or(|d| d == "1") || operator.starts_with('&') {
                            *writes_stdout = true;
                        }
                        self.redirects.push(Redirect { at: self.out.len(), target, append: operator.ends_with(">>") });
                    }
                    _ => {}
                }
            }
            _ => {
                self.walk(node, src, &Stdin::Inherited)?;
            }
        }
        Ok(())
    }

    /// The text a heredoc feeds; `None` when it expands something unknown.
    fn heredoc(&mut self, node: Node, src: &str) -> Result<Option<String>, ParseError> {
        let mut cursor = node.walk();
        let children: Vec<Node> = node.children(&mut cursor).collect();
        let strip_tabs = children.iter().any(|c| !c.is_named() && text(*c, src) == "<<-");
        let quoted = children
            .iter()
            .find(|c| c.kind() == "heredoc_start")
            .is_some_and(|start| text(*start, src).contains(['\'', '"', '\\']));
        let Some(body) = children.iter().find(|c| c.kind() == "heredoc_body") else { return Ok(Some(String::new())) };
        let raw = if quoted {
            Some(text(*body, src).to_string())
        } else {
            let body_text = text(*body, src);
            let scripts = substitution_scripts(body_text)?;
            if !scripts.is_empty() {
                // bash runs `…` and $(…) in an unquoted body, but
                // tree-sitter-bash leaves backticks (and, in <<- bodies,
                // $(…)) as plain text. Walk each one as the script it is;
                // the body is then not a literal.
                for script in scripts {
                    self.in_subshell(|w| w.script(&script))?;
                }
                None
            } else {
                let mut parts = Vec::new();
                self.gaps(*body, src, body.start_byte(), body.end_byte(), true, unescape_heredoc, &mut parts)?;
                join_parts(parts)
            }
        };
        Ok(raw.map(|body| {
            if strip_tabs {
                body.lines().map(|l| l.trim_start_matches('\t')).collect::<Vec<_>>().join("\n") + "\n"
            } else {
                body
            }
        }))
    }

    /// `$( … )`, `` ` … ` ``, `<( … )`: walk what runs inside. Returns the
    /// output when it is a literal (echo, printf, cat of a heredoc).
    fn substitution(&mut self, node: Node, src: &str) -> Result<Option<String>, ParseError> {
        let start = self.out.len();
        let redirects = self.redirects.len();
        let mut cursor = node.walk();
        let children: Vec<Node> = node.named_children(&mut cursor).filter(|c| c.kind() != "comment").collect();
        let mut output = None;
        let dir = self.dir.clone();
        self.in_subshell(|w| {
            for child in &children {
                output = w.walk(*child, src, &Stdin::Inherited)?;
            }
            Ok(())
        })?;
        if children.len() != 1 || node.kind() == "process_substitution" {
            return Ok(None);
        }
        if output.is_none()
            && !self.state_changed
            && let (Some(substituter), Some(dir)) = (self.substituter, dir)
            && let Some(argv) = substitutable(children[0], src)
        {
            return Ok(substituter.run(&dir, &argv).map(|s| s.trim_end_matches('\n').to_string()));
        }
        // A pure text producer whose output became a literal is not an
        // action of its own: `$(cat <<'EOF' … EOF)` is just the message.
        if output.is_some()
            && self.redirects.len() == redirects
            && self.out[start..].iter().all(|i| matches!(i.binary.as_str(), "echo" | "printf" | "cat"))
        {
            self.out.truncate(start);
        }
        Ok(output.map(|s| s.trim_end_matches('\n').to_string()))
    }

    // ---- simple commands ----

    fn command(&mut self, node: Node, src: &str, stdin: &Stdin) -> Result<Option<String>, ParseError> {
        let mut input = stdin.clone();
        let mut writes_stdout = false;
        let mut words: Vec<Word> = Vec::new();
        // Indices of dynamic words that were one double-quoted word.
        let mut quoted_dynamic: Vec<QuotedDynamic> = Vec::new();
        let mut prefix: Vec<(String, Word)> = Vec::new();
        let mut cursor = node.walk();
        let mut children = Vec::new();
        if cursor.goto_first_child() {
            loop {
                if cursor.node().is_named() {
                    children.push((cursor.field_name(), cursor.node()));
                }
                if !cursor.goto_next_sibling() {
                    break;
                }
            }
        }
        // The command is listed first, then the substitutions in its words
        // (`git push $(cat remote)` -> git, cat). Its redirects are opened
        // before anything it runs.
        let start = self.out.len();
        let redirects_start = self.redirects.len();
        for (field, child) in children {
            match (field, child.kind()) {
                (_, "variable_assignment") => {
                    let name = child.child_by_field_name("name").map(|n| text(n, src).to_string());
                    let value = match child.child_by_field_name("value") {
                        Some(v) => self.expand_joined(v, src)?,
                        None => Some(String::new()),
                    };
                    if let Some(name) = name {
                        prefix.push((name, value));
                    }
                }
                (Some("redirect"), _) => self.redirect(child, src, &mut input, &mut writes_stdout)?,
                (Some("name"), _) => words.extend(self.expand_children(child, src)?),
                (Some("argument"), _) => {
                    let fields = self.expand(child, src)?;
                    if fields == [None] {
                        if child.kind() == "string" {
                            quoted_dynamic.push(QuotedDynamic { index: words.len(), glued: None });
                        } else if let Some(option) = glued_option(child, src) {
                            quoted_dynamic.push(QuotedDynamic { index: words.len(), glued: Some(option) });
                        }
                    }
                    words.extend(fields);
                }
                _ => {
                    self.walk(child, src, &Stdin::Inherited)?;
                }
            }
        }
        for redirect in &mut self.redirects[redirects_start..] {
            redirect.at = start;
        }
        if words.is_empty() {
            return Ok(None);
        }
        drop_quoted_option_values(&mut words, &quoted_dynamic);
        let substitutions: Vec<Invocation> = self.out.drain(start..).collect();
        // `VAR=x cmd`: VAR is set for what cmd runs (bash -c, eval, functions).
        let saved: Vec<(String, Option<Option<String>>)> =
            prefix.iter().map(|(name, _)| (name.clone(), self.vars.get(name).cloned())).collect();
        for (name, value) in prefix {
            self.vars.insert(name, value);
        }
        let result = self.run(words, &input);
        for (name, old) in saved {
            match old {
                Some(value) => self.vars.insert(name, value),
                None => self.vars.remove(&name),
            };
        }
        let output = result?;
        self.out.extend(substitutions);
        Ok(if writes_stdout { None } else { output })
    }

    /// Record one invocation and follow what it runs: wrappers, shells,
    /// `eval`, functions. Returns the command's output when it is a literal.
    fn run(&mut self, words: Vec<Word>, stdin: &Stdin) -> Result<Option<String>, ParseError> {
        let mut words = words;
        // Functions and aliases apply to the command word as written (and
        // after `time`), never to what `command`, `builtin`, `exec`, `sudo`
        // or another wrapper runs: those run the real binary.
        let mut shell_lookup = true;
        let mut alias_rounds = 0;
        loop {
            let Some(first) = words.first() else { return Ok(None) };
            let Some(raw) = first.clone() else {
                return Err(ParseError::Unresolvable("the command name is not a literal".into()));
            };
            let rest: Vec<Word> = words[1..].to_vec();
            if shell_lookup && alias_rounds < MAX_SCRIPT_DEPTH && !raw.contains('/') {
                if let Some(value) = self.aliases.get(&raw).cloned() {
                    alias_rounds += 1;
                    let mut expanded = self.alias_words(&value)?;
                    expanded.extend(rest);
                    words = expanded;
                    continue;
                }
                if let Some(body) = self.functions.get(&raw).cloned() {
                    return self.call(&body, &rest);
                }
            }
            let binary = basename(&raw).to_string();
            shell_lookup = binary == "time";
            self.change_dir(&binary, &rest);
            if !leaves_state_alone(&binary, &rest) {
                self.state_changed = true;
            }
            if binary == "alias" {
                for definition in rest.iter().flatten() {
                    if let Some((name, value)) = definition.split_once('=') {
                        self.aliases.insert(name.to_string(), value.to_string());
                    }
                }
            }
            if self.out.len() >= MAX_INVOCATIONS {
                return Err(ParseError::Limit(format!("command expands to more than {MAX_INVOCATIONS} invocations")));
            }
            self.out.push(Invocation {
                binary: binary.clone(),
                args: rest.iter().flatten().cloned().collect(),
                dynamic: rest.iter().any(Option::is_none),
            });
            match unwrap(&binary, &rest) {
                Unwrap::Command(next) => words = next,
                Unwrap::Commands(groups) => {
                    for group in groups {
                        self.run(group, &Stdin::Inherited)?;
                    }
                    return Ok(None);
                }
                Unwrap::Script(script, positional) => {
                    let Some(script) = script else {
                        return Err(ParseError::Unresolvable(format!("{binary} runs a script that is not a literal")));
                    };
                    return match positional {
                        // `bash -c`: a child shell, its cd stays inside.
                        Some(args) => self.in_subshell(|w| w.with_positional(&args, |w| w.script(&script))),
                        None => self.script(&script),
                    };
                }
                Unwrap::StdinScript => {
                    return match stdin {
                        Stdin::Inherited => Ok(None),
                        Stdin::Text(Some(script)) => {
                            let script = script.clone();
                            self.in_subshell(|w| w.script(&script))
                        }
                        Stdin::Text(None) => Err(ParseError::Unresolvable(format!(
                            "{binary} reads its script from input gate cannot resolve"
                        ))),
                    };
                }
                Unwrap::Done => return Ok(output_of(&binary, &rest, stdin)),
            }
        }
    }

    /// The words of an alias value (`alias g='git -C x'` -> git, -C, x).
    /// A value that is more than one simple command is not followed.
    fn alias_words(&mut self, value: &str) -> Result<Vec<Word>, ParseError> {
        self.step()?;
        let tree = parse_tree(value)?;
        let root = tree.root_node();
        let command = root.named_child(0).filter(|c| root.named_child_count() == 1 && c.kind() == "command");
        let Some(command) = command else {
            return Err(ParseError::Unresolvable(format!("alias value {value:?} is not a simple command")));
        };
        let mut words = Vec::new();
        let mut cursor = command.walk();
        let children: Vec<Node> = command.named_children(&mut cursor).collect();
        for child in children {
            match child.kind() {
                "command_name" => words.extend(self.expand_children(child, value)?),
                "variable_assignment" | "file_redirect" | "herestring_redirect" => {
                    return Err(ParseError::Unresolvable(format!("alias value {value:?} is not a simple command")));
                }
                _ => words.extend(self.expand(child, value)?),
            }
        }
        Ok(words)
    }

    /// Run `f` as a subshell: a `cd` inside does not change the directory
    /// outside.
    fn in_subshell<T>(&mut self, f: impl FnOnce(&mut Self) -> Result<T, ParseError>) -> Result<T, ParseError> {
        let (dir, stack) = (self.dir.clone(), self.dir_stack.clone());
        let result = f(self);
        self.dir = dir;
        self.dir_stack = stack;
        result
    }

    /// Follow `cd`, `pushd` and `popd`.
    fn change_dir(&mut self, binary: &str, args: &[Word]) {
        let operands: Vec<&Word> = args.iter().filter(|a| !a.as_deref().is_some_and(|a| a.starts_with('-') && a.len() > 1)).collect();
        match binary {
            "cd" => {
                self.dir = match operands.first() {
                    None => self.home(),
                    Some(Some(target)) if target != "-" => self.resolve_dir(target),
                    _ => None,
                }
            }
            "pushd" => {
                let next = match operands.first() {
                    Some(Some(target)) if !target.starts_with('+') && target != "-" => self.resolve_dir(target),
                    _ => None,
                };
                self.dir_stack.push(self.dir.take());
                self.dir = next;
            }
            "popd" => self.dir = if operands.is_empty() { self.dir_stack.pop().flatten() } else { None },
            _ => {}
        }
    }

    fn home(&self) -> Option<PathBuf> {
        self.env.and_then(|env| env.get("HOME")).map(PathBuf::from)
    }

    fn resolve_dir(&self, target: &str) -> Option<PathBuf> {
        let target = if target == "~" {
            self.home()?
        } else if let Some(rest) = target.strip_prefix("~/") {
            self.home()?.join(rest)
        } else if target.starts_with('~') {
            return None; // ~user
        } else {
            PathBuf::from(target)
        };
        Some(if target.is_absolute() { target } else { self.dir.as_ref()?.join(target) })
    }

    /// Call a function defined earlier in the command with `args` as `$@`.
    fn call(&mut self, body: &str, args: &[Word]) -> Result<Option<String>, ParseError> {
        self.with_positional(args, |w| w.script(body))
    }

    fn with_positional<T>(&mut self, args: &[Word], f: impl FnOnce(&mut Self) -> T) -> T {
        let positional = Positional { args: args.iter().flatten().cloned().collect(), dynamic: args.iter().any(Option::is_none) };
        let saved = self.positional.replace(positional);
        let result = f(self);
        self.positional = saved;
        result
    }

    // ---- words ----

    /// Expand every named child of `node` (a `command_name` wraps one word).
    fn expand_children(&mut self, node: Node, src: &str) -> Result<Vec<Word>, ParseError> {
        let mut cursor = node.walk();
        let children: Vec<Node> = node.named_children(&mut cursor).collect();
        let mut words = Vec::new();
        for child in children {
            words.extend(self.expand(child, src)?);
        }
        Ok(words)
    }

    /// One word -> its fields after expansion and splitting.
    fn expand(&mut self, node: Node, src: &str) -> Result<Vec<Word>, ParseError> {
        let mut parts = Vec::new();
        self.parts(node, src, false, &mut parts)?;
        if parts.iter().any(|p| matches!(p, Part::Dyn)) {
            return Ok(vec![None]);
        }
        let mut fields = Vec::new();
        let mut current = String::new();
        let mut started = false;
        for part in parts {
            match part {
                Part::Lit(s) => {
                    current.push_str(&s);
                    started = true;
                }
                Part::Split(s) => {
                    if s.starts_with(char::is_whitespace) && started {
                        fields.push(std::mem::take(&mut current));
                        started = false;
                    }
                    for (i, piece) in s.split_whitespace().enumerate() {
                        if i > 0 {
                            fields.push(std::mem::take(&mut current));
                        }
                        current.push_str(piece);
                        started = true;
                    }
                    if s.ends_with(char::is_whitespace) && started {
                        fields.push(std::mem::take(&mut current));
                        started = false;
                    }
                }
                Part::Many(items) => {
                    for (i, item) in items.into_iter().enumerate() {
                        if i > 0 {
                            fields.push(std::mem::take(&mut current));
                        }
                        current.push_str(&item);
                        started = true;
                    }
                }
                Part::Dyn => unreachable!("handled above"),
            }
            if current.len() > MAX_INPUT {
                return Err(ParseError::Limit(format!("a word expands past {MAX_INPUT} bytes")));
            }
        }
        if started {
            fields.push(current);
        }
        Ok(fields.into_iter().map(Some).collect())
    }

    /// A word expanded to one string, as in an assignment value or a
    /// redirect target (no field splitting).
    fn expand_joined(&mut self, node: Node, src: &str) -> Result<Option<String>, ParseError> {
        let mut parts = Vec::new();
        self.parts(node, src, true, &mut parts)?;
        Ok(join_parts(parts))
    }

    fn parts(&mut self, node: Node, src: &str, quoted: bool, parts: &mut Vec<Part>) -> Result<(), ParseError> {
        self.step()?;
        self.nesting += 1;
        let result = if self.nesting > MAX_NESTING {
            Err(ParseError::Limit(format!("command nests more than {MAX_NESTING} levels deep")))
        } else {
            self.parts_of(node, src, quoted, parts)
        };
        self.nesting -= 1;
        result
    }

    fn parts_of(&mut self, node: Node, src: &str, quoted: bool, parts: &mut Vec<Part>) -> Result<(), ParseError> {
        let raw = text(node, src);
        match node.kind() {
            // `{a,b}` and `{1..3}` become several words, as bash expands them.
            // Globs stay literal patterns: the matcher compares them as such.
            "word" | "brace_expression" if !quoted && has_brace(raw) => match expand_braces(raw) {
                Some(words) => parts.push(Part::Many(words.iter().map(|w| unescape_word(w)).collect())),
                None => parts.push(Part::Dyn),
            },
            "word" | "number" | "variable_name" => parts.push(Part::Lit(if quoted { raw.to_string() } else { unescape_word(raw) })),
            "string_content" | "heredoc_content" => parts.push(Part::Lit(unescape_double(raw))),
            "raw_string" => parts.push(Part::Lit(raw[1..raw.len() - 1].to_string())),
            "ansi_c_string" => parts.push(Part::Lit(unescape_ansi_c(&raw[2..raw.len() - 1]))),
            "string" | "translated_string" => {
                let open = raw.find('"').map_or(0, |i| i + 1);
                let (start, end) = (node.start_byte() + open, node.end_byte().saturating_sub(1).max(node.start_byte() + open));
                self.gaps(node, src, start, end, true, unescape_double, parts)?;
            }
            // tree-sitter splits `--{force,x}` into plain words: expand
            // them as one. Braces mixed with quotes or expansions are not
            // followed.
            "concatenation" if !quoted && has_brace(&literal_children(node, src)) => {
                let mut cursor = node.walk();
                let plain = node.named_children(&mut cursor).all(|c| matches!(c.kind(), "word" | "number" | "brace_expression"));
                match expand_braces(raw).filter(|_| plain) {
                    Some(words) => parts.push(Part::Many(words.iter().map(|w| unescape_word(w)).collect())),
                    None => parts.push(Part::Dyn),
                }
            }
            "concatenation" => self.gaps(node, src, node.start_byte(), node.end_byte(), quoted, unescape_word, parts)?,
            "simple_expansion" => parts.push(self.variable(raw.trim_start_matches('$'), quoted)),
            "expansion" => {
                let inner = &raw[2..raw.len() - 1];
                let plain = !inner.is_empty()
                    && (inner.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') || matches!(inner, "@" | "*"));
                if plain {
                    parts.push(self.variable(inner, quoted));
                } else {
                    // `${X:-default}`, `${#X}`, `${X/a/b}`: not followed.
                    self.walk(node, src, &Stdin::Inherited)?;
                    parts.push(Part::Dyn);
                }
            }
            "command_substitution" => match self.substitution(node, src)? {
                Some(output) if quoted => parts.push(Part::Lit(output)),
                Some(output) => parts.push(Part::Split(output)),
                None => parts.push(Part::Dyn),
            },
            _ => {
                // Process substitution, arithmetic, brace expansion …: walk
                // what runs inside, the value itself is not a literal.
                self.walk(node, src, &Stdin::Inherited)?;
                parts.push(Part::Dyn);
            }
        }
        Ok(())
    }

    /// The text of `node` between `start` and `end`: named children are
    /// expanded, the text between them is literal.
    #[allow(clippy::too_many_arguments)]
    fn gaps(
        &mut self,
        node: Node,
        src: &str,
        start: usize,
        end: usize,
        quoted: bool,
        unescape: fn(&str) -> String,
        parts: &mut Vec<Part>,
    ) -> Result<(), ParseError> {
        let mut at = start;
        let mut cursor = node.walk();
        let children: Vec<Node> = node.named_children(&mut cursor).collect();
        for child in children {
            if child.start_byte() > at {
                parts.push(Part::Lit(unescape(&src[at..child.start_byte().min(end)])));
            }
            self.parts(child, src, quoted, parts)?;
            at = child.end_byte();
        }
        if end > at {
            parts.push(Part::Lit(unescape(&src[at..end])));
        }
        Ok(())
    }

    fn variable(&self, name: &str, quoted: bool) -> Part {
        let value = |v: String| if quoted { Part::Lit(v) } else { Part::Split(v) };
        let positional = self.positional.as_ref().filter(|p| !p.dynamic);
        match name {
            "@" => match positional {
                Some(p) if quoted => Part::Many(p.args.clone()),
                Some(p) => Part::Split(p.args.join(" ")),
                None => Part::Dyn,
            },
            "*" => positional.map_or(Part::Dyn, |p| value(p.args.join(" "))),
            "#" => positional.map_or(Part::Dyn, |p| Part::Lit(p.args.len().to_string())),
            n if n.chars().all(|c| c.is_ascii_digit()) => match (n.parse::<usize>(), positional) {
                (Ok(i), Some(p)) if i > 0 => value(p.args.get(i - 1).cloned().unwrap_or_default()),
                _ => Part::Dyn,
            },
            n if !n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') => Part::Dyn, // $? $$ $! $-
            n => match self.vars.get(n) {
                Some(Some(v)) => value(v.clone()),
                Some(None) => Part::Dyn,
                None => match self.env {
                    Some(env) => env.get(n).cloned().map_or(Part::Dyn, value),
                    None => Part::Lit(format!("${n}")),
                },
            },
        }
    }
}

/// Does unquoted text hold a brace expansion (`{a,b}`, `{1..3}`)?
fn has_brace(raw: &str) -> bool {
    find_brace(raw).is_some()
}

/// The byte range of the first unescaped `{…}` holding a top-level `,` or
/// `..`, and whether it is a list.
fn find_brace(raw: &str) -> Option<(usize, usize)> {
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 1,
            b'{' => {
                let mut depth = 0;
                let mut special = false;
                let mut j = i + 1;
                while j < bytes.len() {
                    match bytes[j] {
                        b'\\' => j += 1,
                        b'{' => depth += 1,
                        b'}' if depth == 0 => break,
                        b'}' => depth -= 1,
                        b',' if depth == 0 => special = true,
                        b'.' if depth == 0 && bytes.get(j + 1) == Some(&b'.') => special = true,
                        _ => {}
                    }
                    j += 1;
                }
                if j < bytes.len() && special {
                    return Some((i, j));
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// Brace expansion of one unquoted word, still escaped: `a{b,c}d` -> abd,
/// acd; `{1..3}` and `{a..c}` -> ranges. `None` past 256 words or for a
/// form gate does not expand (steps, nesting).
fn expand_braces(raw: &str) -> Option<Vec<String>> {
    let Some((open, close)) = find_brace(raw) else { return Some(vec![raw.to_string()]) };
    let (prefix, body, suffix) = (&raw[..open], &raw[open + 1..close], &raw[close + 1..]);
    if body.contains('{') {
        return None;
    }
    let items: Vec<String> = if body.contains(',') {
        body.split(',').map(String::from).collect()
    } else {
        let (from, to) = body.split_once("..")?;
        if let (Ok(a), Ok(b)) = (from.parse::<i64>(), to.parse::<i64>()) {
            if a.abs_diff(b) >= 256 {
                return None;
            }
            let range: Vec<i64> = if a <= b { (a..=b).collect() } else { (b..=a).rev().collect() };
            range.iter().map(i64::to_string).collect()
        } else {
            let (mut a, mut b) = (from.chars(), to.chars());
            let (a, b) = match (a.next(), a.next(), b.next(), b.next()) {
                (Some(a), None, Some(b), None) if a.is_ascii_alphabetic() && b.is_ascii_alphabetic() => (a, b),
                _ => return None,
            };
            let range: Vec<char> = if a <= b { (a..=b).collect() } else { (b..=a).rev().collect() };
            range.iter().map(char::to_string).collect()
        }
    };
    let mut words = Vec::new();
    for item in items {
        words.extend(expand_braces(&format!("{prefix}{item}{suffix}"))?);
        if words.len() > 256 {
            return None;
        }
    }
    Some(words)
}

/// The unquoted word pieces of a concatenation, joined.
fn literal_children(node: Node, src: &str) -> String {
    let mut cursor = node.walk();
    node.named_children(&mut cursor).filter(|c| matches!(c.kind(), "word" | "number" | "brace_expression")).map(|c| text(c, src)).collect()
}

fn join_parts(parts: Vec<Part>) -> Option<String> {
    let mut joined = String::new();
    for part in parts {
        match part {
            Part::Lit(s) | Part::Split(s) => joined.push_str(&s),
            Part::Many(items) => joined.push_str(&items.join(" ")),
            Part::Dyn => return None,
        }
    }
    Some(joined)
}

// ---- wrappers ----

enum Unwrap {
    /// A wrapper: these words are the command it runs.
    Command(Vec<Word>),
    /// `find -exec …`: several commands.
    Commands(Vec<Vec<Word>>),
    /// `bash -c script`, `eval …`: a script to parse (with `$0 $1 …` for -c).
    Script(Option<String>, Option<Vec<Word>>),
    /// A shell reading its script from stdin.
    StdinScript,
    /// An ordinary command.
    Done,
}

/// Skip the options of a wrapper; returns the index of the first operand.
/// `with_value` lists options that take the next word as their value.
/// A dynamic word stops the scan: it may be the command.
fn skip_options(args: &[Word], with_value: &[&str]) -> usize {
    let mut i = 0;
    while let Some(Some(arg)) = args.get(i) {
        if arg == "--" {
            return i + 1;
        }
        if !arg.starts_with('-') || arg.len() == 1 {
            break;
        }
        i += if option_takes_next(arg, with_value) { 2 } else { 1 };
    }
    i
}

/// Does this option word take the next word as its value? `-u` does;
/// so does a bundle ending in it (`sudo -iu bob`), but not one where the
/// value is glued on (`-ubob`).
fn option_takes_next(arg: &str, with_value: &[&str]) -> bool {
    if with_value.contains(&arg) {
        return true;
    }
    if arg.starts_with("--") || arg.contains('=') {
        return false;
    }
    let letters: Vec<char> = arg.chars().skip(1).collect();
    for (k, c) in letters.iter().enumerate() {
        if with_value.contains(&format!("-{c}").as_str()) {
            return k == letters.len() - 1;
        }
    }
    false
}

fn is_assignment(word: &Word) -> bool {
    word.as_deref().is_some_and(|w| {
        w.split_once('=').is_some_and(|(name, _)| !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
    })
}

fn has(args: &[Word], flags: &[&str]) -> bool {
    args.iter().flatten().any(|a| flags.contains(&a.as_str()))
}

fn unwrap(binary: &str, args: &[Word]) -> Unwrap {
    let rest = |i: usize| -> Unwrap {
        if i < args.len() { Unwrap::Command(args[i..].to_vec()) } else { Unwrap::Done }
    };
    let skip_assignments = |mut i: usize| {
        while i < args.len() && is_assignment(&args[i]) {
            i += 1;
        }
        i
    };
    match binary {
        "env" => {
            // `env -S "cmd args"` splits its value into words.
            let mut i = 0;
            let mut split: Vec<Word> = Vec::new();
            while let Some(Some(arg)) = args.get(i) {
                if arg == "--" {
                    i += 1;
                    break;
                }
                if !arg.starts_with('-') || arg.len() == 1 {
                    break;
                }
                if arg == "-S" || arg == "--split-string" {
                    if let Some(value) = args.get(i + 1) {
                        split = match value {
                            Some(v) => v.split_whitespace().map(|s| Some(s.to_string())).collect(),
                            None => vec![None],
                        };
                    }
                    i += 2;
                    break;
                }
                if let Some(value) = arg.strip_prefix("--split-string=").or(arg.strip_prefix("-S")) {
                    split = value.split_whitespace().map(|s| Some(s.to_string())).collect();
                    i += 1;
                    break;
                }
                i += if ["-u", "--unset", "-C", "--chdir", "-P"].contains(&arg.as_str()) { 2 } else { 1 };
            }
            let i = skip_assignments(i);
            let mut words = split;
            words.extend(args[i.min(args.len())..].iter().cloned());
            let i = skip_assignments_in(&words);
            if i < words.len() { Unwrap::Command(words[i..].to_vec()) } else { Unwrap::Done }
        }
        "sudo" | "doas" => {
            if has(args, &["-e", "--edit", "-l", "--list", "-v", "--validate", "-k", "-K", "-V", "--version"]) {
                return Unwrap::Done;
            }
            let i = skip_options(
                args,
                &[
                    "-u", "--user", "-g", "--group", "-h", "--host", "-p", "--prompt", "-C", "--close-from", "-r",
                    "--role", "-t", "--type", "-U", "--other-user", "-D", "--chdir", "-R", "--chroot", "-T",
                    "--command-timeout",
                ],
            );
            rest(skip_assignments(i))
        }
        "nohup" | "builtin" | "setsid" => rest(skip_options(args, &[])),
        "coproc" => rest(0),
        "watch" => {
            // watch runs its words through `sh -c`, unless -x.
            let i = skip_options(args, &["-n", "--interval", "-q"]);
            if i >= args.len() {
                Unwrap::Done
            } else if has(&args[..i], &["-x", "--exec"]) {
                rest(i)
            } else {
                Unwrap::Script(args[i..].iter().cloned().collect::<Option<Vec<_>>>().map(|a| a.join(" ")), None)
            }
        }
        "flock" => {
            // flock [options] <file|fd> <command…> | -c <script>
            let i = skip_options(args, &["-w", "--timeout", "-E", "--conflict-exit-code"]);
            match args.get(i + 1).cloned().flatten().as_deref() {
                Some("-c" | "--command") => Unwrap::Script(args.get(i + 2).cloned().flatten(), None),
                _ => rest(i + 1),
            }
        }
        "script" => {
            // Linux: script -c <cmd> [file]; macOS: script [-q] [file [command…]]
            if let Some(k) = args.iter().position(|a| matches!(a.as_deref(), Some("-c" | "--command"))) {
                return Unwrap::Script(args.get(k + 1).cloned().flatten(), None);
            }
            rest(skip_options(args, &["-t", "-T", "-F"]) + 1)
        }
        "su" => match args.iter().position(|a| matches!(a.as_deref(), Some("-c" | "--command"))) {
            Some(k) => Unwrap::Script(args.get(k + 1).cloned().flatten(), None),
            None => Unwrap::Done,
        },
        "source" | "." => match args.first() {
            None => Unwrap::Done,
            // `source <(…)`: a script gate cannot see.
            Some(None) => Unwrap::Script(None, None),
            Some(Some(file)) if matches!(file.as_str(), "/dev/stdin" | "/dev/fd/0" | "-") => Unwrap::StdinScript,
            Some(Some(_)) => Unwrap::Done,
        },
        "time" => rest(skip_options(args, &["-f", "--format", "-o", "--output"])),
        "timeout" => {
            let i = skip_options(args, &["-s", "--signal", "-k", "--kill-after"]);
            rest(i + 1) // the duration
        }
        "command" => {
            if has(args, &["-v", "-V"]) {
                return Unwrap::Done;
            }
            rest(skip_options(args, &[]))
        }
        "exec" => rest(skip_options(args, &["-a"])),
        "nice" => rest(skip_options(args, &["-n", "--adjustment"])),
        "stdbuf" => rest(skip_options(args, &["-i", "-o", "-e", "--input", "--output", "--error"])),
        "caffeinate" => rest(skip_options(args, &["-t", "-w"])),
        "xargs" => {
            let i = skip_options(
                args,
                &[
                    "-I", "-L", "-n", "-P", "-s", "-E", "-d", "-a", "--arg-file", "--delimiter", "--max-args",
                    "--max-procs", "--max-chars", "--max-lines", "--eof", "--replace", "--process-slot-var",
                ],
            );
            // xargs appends words it reads at run time: the command it runs
            // always has arguments gate cannot see (a trailing dynamic word).
            let mut command = if i < args.len() { args[i..].to_vec() } else { vec![Some("echo".into())] };
            command.push(None);
            Unwrap::Command(command)
        }
        "find" => {
            let mut groups = Vec::new();
            let mut i = 0;
            while i < args.len() {
                if matches!(args[i].as_deref(), Some("-exec" | "-execdir" | "-ok" | "-okdir")) {
                    let end = args[i + 1..]
                        .iter()
                        .position(|a| matches!(a.as_deref(), Some(";" | "+")))
                        .map_or(args.len(), |p| i + 1 + p);
                    if end > i + 1 {
                        groups.push(args[i + 1..end].to_vec());
                    }
                    i = end;
                }
                i += 1;
            }
            if groups.is_empty() { Unwrap::Done } else { Unwrap::Commands(groups) }
        }
        "eval" => Unwrap::Script(args.iter().cloned().collect::<Option<Vec<_>>>().map(|a| a.join(" ")), None),
        shell if SHELLS.contains(&shell) => shell_script(args),
        _ => Unwrap::Done,
    }
}

fn skip_assignments_in(words: &[Word]) -> usize {
    words.iter().take_while(|w| is_assignment(w)).count()
}

/// `bash -c 'script' $0 $1 …`, `bash script.sh`, `bash` reading stdin.
fn shell_script(args: &[Word]) -> Unwrap {
    let mut command_flag = false;
    let mut stdin_flag = false;
    let mut i = 0;
    while let Some(arg) = args.get(i) {
        let Some(arg) = arg else {
            // A dynamic word where the script or an option goes.
            return Unwrap::Script(None, None);
        };
        if arg == "--" || arg == "-" {
            i += 1;
            break;
        }
        if arg.starts_with("--") {
            i += if matches!(arg.as_str(), "--rcfile" | "--init-file") { 2 } else { 1 };
            continue;
        }
        if (arg.starts_with('-') || arg.starts_with('+')) && arg.len() > 1 {
            let flags = &arg[1..];
            if arg.starts_with('-') {
                command_flag |= flags.contains('c');
                stdin_flag |= flags.contains('s');
            }
            // -o option / -O shopt take the next word.
            i += if flags.contains('o') || flags.contains('O') { 2 } else { 1 };
            continue;
        }
        break;
    }
    if command_flag {
        return match args.get(i) {
            Some(script) => Unwrap::Script(script.clone(), Some(args.get(i + 2..).unwrap_or_default().to_vec())),
            None => Unwrap::Done,
        };
    }
    if stdin_flag || i >= args.len() { Unwrap::StdinScript } else { Unwrap::Done }
}

/// What a pure text producer prints, when that is a literal.
fn output_of(binary: &str, args: &[Word], stdin: &Stdin) -> Option<String> {
    let args: Vec<String> = args.iter().cloned().collect::<Option<_>>()?;
    match binary {
        "echo" => {
            let mut newline = true;
            let mut escapes = false;
            let mut i = 0;
            while let Some(flag) = args.get(i).filter(|a| a.len() > 1 && a.starts_with('-') && a[1..].chars().all(|c| "neE".contains(c))) {
                newline &= !flag.contains('n');
                escapes |= flag.contains('e');
                i += 1;
            }
            let text = args[i..].join(" ");
            let text = if escapes { unescape_ansi_c(&text) } else { text };
            Some(if newline { text + "\n" } else { text })
        }
        "printf" => {
            let (format, values) = args.split_first()?;
            let pieces: Vec<&str> = format.split("%s").collect();
            if pieces.iter().any(|p| p.replace("%%", "").contains('%')) || values.len() > pieces.len() - 1 {
                return None;
            }
            let mut out = String::new();
            for (i, piece) in pieces.iter().enumerate() {
                out.push_str(&piece.replace("%%", "%"));
                if i + 1 < pieces.len() {
                    out.push_str(values.get(i).map_or("", String::as_str));
                }
            }
            Some(unescape_ansi_c(&out))
        }
        "cat" if args.is_empty() || args == ["-"] => match stdin {
            Stdin::Text(text) => text.clone(),
            Stdin::Inherited => None,
        },
        _ => None,
    }
}

// ---- quoting ----

/// The scripts bash runs while expanding an unquoted heredoc body: the
/// inside of every `$(…)` and `` `…` `` (with `` \` ``, `\\` and `\$`
/// unescaped, as bash does inside backticks), nested ones included through
/// the walk of each script. `$((…))` is arithmetic: only the substitutions
/// inside it run. An escaped `\$` or `` \` `` is text. An unterminated
/// span is a syntax error.
fn substitution_scripts(body: &str) -> Result<Vec<String>, ParseError> {
    let unterminated = || ParseError::Syntax("unterminated substitution in a heredoc".into());
    let chars: Vec<char> = body.chars().collect();
    let mut scripts = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '\\' => i += 2,
            '`' => {
                let mut script = String::new();
                i += 1;
                loop {
                    match chars.get(i) {
                        None => return Err(unterminated()),
                        Some('`') => break,
                        Some('\\') => {
                            match chars.get(i + 1) {
                                Some(next @ ('`' | '\\' | '$')) => script.push(*next),
                                Some(next) => {
                                    script.push('\\');
                                    script.push(*next);
                                }
                                None => return Err(unterminated()),
                            }
                            i += 1;
                        }
                        Some(other) => script.push(*other),
                    }
                    i += 1;
                }
                scripts.push(script);
                i += 1;
            }
            '$' if chars.get(i + 1) == Some(&'(') => {
                let end = closing_paren(&chars, i + 1).ok_or_else(unterminated)?;
                let inner: String = chars[i + 2..end].iter().collect();
                match inner.strip_prefix('(').and_then(|a| a.strip_suffix(')')) {
                    // $((…)): arithmetic, look inside for substitutions.
                    Some(arithmetic) => scripts.extend(substitution_scripts(arithmetic)?),
                    None => scripts.push(inner),
                }
                i = end + 1;
            }
            _ => i += 1,
        }
    }
    Ok(scripts)
}

/// The index of the `)` closing the `(` at `open`, skipping quoted text,
/// escapes, comments and nested parentheses.
fn closing_paren(chars: &[char], open: usize) -> Option<usize> {
    let mut depth = 0;
    let mut i = open;
    while i < chars.len() {
        match chars[i] {
            '\\' => i += 1,
            // `#` starting a word comments out the rest of the line.
            '#' if i > open && (chars[i - 1].is_whitespace() || ";&|(".contains(chars[i - 1])) => {
                while i < chars.len() && chars[i] != '\n' {
                    i += 1;
                }
                continue;
            }
            '\'' => i += chars[i + 1..].iter().position(|&c| c == '\'')? + 1,
            '"' => {
                i += 1;
                while chars.get(i)? != &'"' {
                    if chars[i] == '\\' {
                        i += 1;
                    }
                    i += 1;
                }
            }
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// Unquoted text: a backslash quotes the next character; `\<newline>` joins lines.
fn unescape_word(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('\n') | None => {}
                Some(next) => out.push(next),
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Inside double quotes a backslash only quotes `$ \` " \ newline`.
fn unescape_double(s: &str) -> String {
    unescape_some(s, &['$', '`', '"', '\\', '\n'])
}

/// In an unquoted heredoc a backslash only quotes `$ \` \ newline`.
fn unescape_heredoc(s: &str) -> String {
    unescape_some(s, &['$', '`', '\\', '\n'])
}

fn unescape_some(s: &str, quotable: &[char]) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' && chars.peek().is_some_and(|n| quotable.contains(n)) {
            let next = chars.next().expect("peeked");
            if next != '\n' {
                out.push(next);
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// `$'…'` escapes (also used for `echo -e` and printf formats): the named
/// ones, `\xHH`, octal `\NNN` and `\0NNN`, `\uHHHH`, `\UHHHHHHHH`, `\cX`.
fn unescape_ansi_c(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    // Up to `max` digits of `radix` -> the character they encode.
    let number = |chars: &mut std::iter::Peekable<std::str::Chars>, radix: u32, max: usize| -> Option<char> {
        let mut value = 0u32;
        let mut digits = 0;
        while digits < max {
            let Some(d) = chars.peek().and_then(|c| c.to_digit(radix)) else { break };
            value = value * radix + d;
            chars.next();
            digits += 1;
        }
        if digits == 0 { None } else { char::from_u32(value) }
    };
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        let Some(next) = chars.next() else {
            out.push('\\');
            break;
        };
        let decoded = match next {
            'n' => Some('\n'),
            't' => Some('\t'),
            'r' => Some('\r'),
            'a' => Some('\x07'),
            'b' => Some('\x08'),
            'e' | 'E' => Some('\x1b'),
            'f' => Some('\x0c'),
            'v' => Some('\x0b'),
            '\\' | '\'' | '"' | '?' => Some(next),
            'x' => number(&mut chars, 16, 2),
            'u' => number(&mut chars, 16, 4),
            'U' => number(&mut chars, 16, 8),
            '0' => Some(number(&mut chars, 8, 3).unwrap_or('\0')),
            '1'..='7' => {
                let first = next.to_digit(8).expect("octal digit");
                let rest = {
                    let mut value = first;
                    for _ in 0..2 {
                        match chars.peek().and_then(|c| c.to_digit(8)) {
                            Some(d) => {
                                value = value * 8 + d;
                                chars.next();
                            }
                            None => break,
                        }
                    }
                    value
                };
                char::from_u32(rest)
            }
            'c' => chars.next().and_then(|x| char::from_u32(x.to_ascii_uppercase() as u32 ^ 0x40)),
            _ => None,
        };
        match decoded {
            Some(ch) => out.push(ch),
            None => {
                out.push('\\');
                out.push(next);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(cmd: &str) -> Vec<Invocation> {
        parse(cmd, &Env::new()).unwrap_or_else(|e| panic!("{cmd:?}: {e:?}"))
    }

    fn has_force_push(cmd: &str) -> bool {
        p(cmd).iter().any(|i| i.binary == "git" && i.args.first().map(String::as_str) == Some("push") && i.args.contains(&"-f".to_string()))
    }

    fn limit(result: Result<Vec<Invocation>, ParseError>) -> bool {
        matches!(result, Err(ParseError::Limit(_)))
    }

    #[test]
    fn input_over_the_size_limit_is_refused() {
        let cmd = format!("echo {}", "a".repeat(MAX_INPUT));
        assert!(limit(parse(&cmd, &Env::new())));
    }

    #[test]
    fn deeply_nested_substitutions_hit_the_nesting_limit() {
        let depth = 400;
        let cmd = format!("{}git push -f{}", "echo $(".repeat(depth), ")".repeat(depth));
        assert!(limit(parse(&cmd, &Env::new())));
    }

    #[test]
    fn deeply_nested_subshells_hit_the_nesting_limit() {
        let depth = 2000;
        let cmd = format!("{}git push -f{}", "( ".repeat(depth), " )".repeat(depth));
        assert!(limit(parse(&cmd, &Env::new())));
    }

    /// `a0='git push -f'; a1='<wrapper> "$a0"'; …; <wrapper> "$aN"`: every
    /// level runs the one below it, and the text stays small.
    fn chain(wrapper: &str, levels: usize) -> String {
        let mut cmd = "export a0='git push -f'; ".to_string();
        for i in 1..levels {
            cmd += &format!("export a{i}='{wrapper} \"$a{}\"'; ", i - 1);
        }
        cmd + &format!("{wrapper} \"$a{}\"", levels - 1)
    }

    #[test]
    fn chained_eval_hits_the_script_depth_limit() {
        assert!(has_force_push(&chain("eval", 8)), "a few levels are followed");
        assert!(limit(parse(&chain("eval", MAX_SCRIPT_DEPTH + 1), &Env::new())));
    }

    #[test]
    fn bash_c_inside_bash_c_hits_the_script_depth_limit() {
        assert!(has_force_push(&chain("bash -c", 8)), "a few levels are followed");
        assert!(limit(parse(&chain("bash -c", MAX_SCRIPT_DEPTH + 1), &Env::new())));
    }

    #[test]
    fn chained_functions_hit_the_script_depth_limit() {
        let chain = |n: usize| {
            let defs: String = (0..n).map(|i| format!("f{i}() {{ f{}; }}; ", i + 1)).collect();
            format!("{defs}f{n}() {{ git push -f; }}; f0")
        };
        assert!(has_force_push(&chain(8)));
        assert!(limit(parse(&chain(MAX_SCRIPT_DEPTH + 1), &Env::new())));
    }

    #[test]
    fn a_few_levels_of_nesting_still_parse() {
        assert!(has_force_push("bash -c 'eval \"sh -c \\\"git push -f\\\"\"'"));
        assert!(has_force_push("echo $(echo $(echo $(git push -f)))"));
    }

    #[test]
    fn self_calling_function_hits_a_limit() {
        assert!(limit(parse("f() { f; }; f", &Env::new())));
    }

    #[test]
    fn exponential_function_calls_hit_a_limit() {
        assert!(limit(parse("f() { git status; f; f; }; f", &Env::new())));
    }

    #[test]
    fn nested_loops_hit_the_step_limit() {
        let values = (0..16).map(|i| i.to_string()).collect::<Vec<_>>().join(" ");
        let mut cmd = "x=1; git push -f".to_string();
        for depth in 0..7 {
            cmd = format!("for v{depth} in {values}; do {cmd}; done");
        }
        let started = std::time::Instant::now();
        assert!(limit(parse(&cmd, &Env::new())));
        assert!(started.elapsed() < std::time::Duration::from_secs(2), "{:?}", started.elapsed());
    }

    #[test]
    fn function_fan_out_hits_the_step_limit() {
        let mut cmd = "f0() { [[ 1 ]]; git push -f; }; ".to_string();
        for i in 1..8 {
            cmd += &format!("f{i}() {{ {} }}; ", format!("f{}; ", i - 1).repeat(10));
        }
        cmd += "f7";
        let started = std::time::Instant::now();
        assert!(limit(parse(&cmd, &Env::new())));
        assert!(started.elapsed() < std::time::Duration::from_secs(2), "{:?}", started.elapsed());
    }

    #[test]
    fn doubling_a_variable_hits_the_word_limit() {
        let cmd = format!("a=xxxxxxxx; {} echo $a", "a=$a$a; ".repeat(20));
        assert!(limit(parse(&cmd, &Env::new())));
    }

    #[test]
    fn heredoc_piped_into_a_shell_is_parsed() {
        assert!(has_force_push("cat <<EOF | sh\ngit push -f\nEOF"));
        assert!(has_force_push("sh <<< 'git push -f'"));
    }

    #[test]
    fn shell_reading_an_unknown_pipe_is_unresolvable() {
        assert!(matches!(parse("curl -s example.invalid | sh", &Env::new()), Err(ParseError::Unresolvable(_))));
        assert!(matches!(parse("sh < script.sh", &Env::new()), Err(ParseError::Unresolvable(_))));
    }

    #[test]
    fn bash_c_with_an_unknown_script_is_unresolvable() {
        assert!(matches!(parse("bash -c \"$(curl x)\"", &Env::new()), Err(ParseError::Unresolvable(_))));
        assert!(matches!(parse("eval $UNKNOWN", &Env::new()), Err(ParseError::Unresolvable(_))));
    }

    #[test]
    fn dynamic_word_in_a_wrapper_command_position_is_unresolvable() {
        assert!(matches!(parse("sudo $(which git) push -f", &Env::new()), Err(ParseError::Unresolvable(_))));
        assert!(matches!(parse("env $CMD push -f", &Env::new()), Err(ParseError::Unresolvable(_))));
    }

    #[test]
    fn more_unwrapping() {
        for cmd in [
            "env -i PATH=/bin git push -f",
            "env -S 'git push -f'",
            "sudo -E VAR=1 git push -f",
            "doas -u root git push -f",
            "timeout -s KILL 5m git push -f",
            "xargs -0 -n 1 git push -f",
            "find . -name x -exec git push -f \\;",
            "for f in -f; do git push $f; done",
            "bash -lc 'git push \"$1\"' sh -f",
            "X=-f bash -c 'git push $X'",
            "if true; then git push -f; fi",
            "printf 'git push -f\\n' | bash",
            "echo $(printf %s 'git push -f') | sh",
        ] {
            assert!(has_force_push(cmd), "{cmd}: {:?}", p(cmd));
        }
    }

    #[test]
    fn review_evasions_are_followed() {
        for cmd in [
            "git() { :; }; command git push -f",
            "git() { :; }; builtin git push -f",
            "git push $'\\x2df'",
            "git push $'\\055f'",
            "git push $'\\u002df'",
            "echo -e 'git push \\x2df' | sh",
            "setsid git push -f",
            "watch -n 5 git push -f",
            "watch -x git push -f",
            "flock /tmp/lock git push -f",
            "flock /tmp/lock -c 'git push -f'",
            "script -q /dev/null git push -f",
            "script -c 'git push -f' /dev/null",
            "su -c 'git push -f' bob",
            "sudo -iu bob git push -f",
            "coproc git push -f",
            ". /dev/stdin <<< 'git push -f'",
            "alias g=git; g push -f",
            "shopt -s expand_aliases; alias p='git push'; p -f",
        ] {
            assert!(has_force_push(cmd), "{cmd}: {:?}", p(cmd));
        }
    }

    #[test]
    fn long_and_chains_are_not_deep_nesting() {
        let cmd = format!("{}git push -f", "true && ".repeat(2 * MAX_NESTING));
        assert!(has_force_push(&cmd));
    }

    #[test]
    fn functions_still_shadow_the_bare_name() {
        let got = p("git() { echo hi; }; git push -f");
        assert!(!got.iter().any(|i| i.binary == "git"), "{got:?}");
    }

    #[test]
    fn sourcing_an_unknown_script_is_unresolvable() {
        assert!(matches!(parse("source <(curl -s x)", &Env::new()), Err(ParseError::Unresolvable(_))));
        assert!(p("source venv/bin/activate").iter().any(|i| i.binary == "source"));
    }

    #[test]
    fn braces_expand_and_globs_stay_patterns() {
        assert_eq!(p("git push --{force,x}")[0].args, ["push", "--force", "--x"]);
        assert_eq!(p("git push -{f,q}")[0].args, ["push", "-f", "-q"]);
        assert_eq!(p("echo a{1..3}b x{c..a}")[0].args, ["a1b", "a2b", "a3b", "xc", "xb", "xa"]);
        assert_eq!(p("echo \\{a,b\\} {x} a,b")[0].args, ["{a,b}", "{x}", "a,b"]);
        assert!(p("echo {1..100000}")[0].dynamic, "too many words");
        assert!(p("echo {a,{b,c}}")[0].dynamic, "nested braces are not followed");
        assert_eq!(p("rm -rf migr* dist/?.js")[0].args, ["-rf", "migr*", "dist/?.js"]);
        let got = p("for f in src/*.rs; do rustfmt $f; done");
        assert!(got.iter().any(|i| i.binary == "rustfmt" && i.args == ["src/*.rs"]), "{got:?}");
    }

    struct Stub(Option<&'static str>, std::cell::RefCell<Vec<String>>);

    impl Substituter for Stub {
        fn run(&self, _dir: &Path, argv: &[&str]) -> Option<String> {
            self.1.borrow_mut().push(argv.join(" "));
            self.0.map(|v| format!("{v}\n"))
        }
    }

    fn with(stub: &Stub, cmd: &str) -> Vec<Invocation> {
        parse_with(cmd, &Env::new(), Path::new("."), stub).unwrap().0
    }

    #[test]
    fn allowlisted_substitutions_resolve_through_the_substituter() {
        let main = Stub(Some("main"), Default::default());
        let got = with(&main, "git push -u origin $(git branch --show-current)");
        assert_eq!(got[0], Invocation { binary: "git".into(), args: vec!["push".into(), "-u".into(), "origin".into(), "main".into()], dynamic: false });
        assert!(got.iter().any(|i| i.args == ["branch", "--show-current"]), "the substitution itself is still listed");
        assert_eq!(with(&main, "cd \"$(git rev-parse --show-toplevel)\"")[0].args, ["main"]);
        assert_eq!(*main.1.borrow(), ["git branch --show-current", "git rev-parse --show-toplevel"]);
    }

    #[test]
    fn substituter_failure_leaves_the_word_dynamic() {
        let none = Stub(None, Default::default());
        assert!(with(&none, "git push origin $(git branch --show-current)")[0].dynamic);
        assert!(p("git push origin $(git branch --show-current)")[0].dynamic, "parse has no substituter");
    }

    #[test]
    fn other_substitutions_never_reach_the_substituter() {
        let stub = Stub(Some("main"), Default::default());
        for cmd in [
            "git push $(cat x)",
            "git push $(git branch --show-current --all)",
            "git push $(git branch --show-current | head)",
            "git push $(\"git\" branch --show-current)",
            "git push $(git branch --show-current; rm -rf x)",
        ] {
            assert!(with(&stub, cmd)[0].dynamic, "{cmd}");
        }
        assert!(stub.1.borrow().is_empty(), "{:?}", stub.1.borrow());
    }

    /// Records (dir, argv) of every call and answers "main".
    #[derive(Default)]
    struct Recorder(std::cell::RefCell<Vec<(String, String)>>);

    impl Substituter for Recorder {
        fn run(&self, dir: &Path, argv: &[&str]) -> Option<String> {
            self.0.borrow_mut().push((dir.display().to_string(), argv.join(" ")));
            Some("main\n".into())
        }
    }

    fn calls(cmd: &str) -> Vec<(String, String)> {
        let recorder = Recorder::default();
        let env: Env = [("HOME".to_string(), "/home/u".to_string())].into();
        parse_with(cmd, &env, Path::new("/start"), &recorder).unwrap();
        recorder.0.into_inner()
    }

    #[test]
    fn substitution_runs_where_cd_went() {
        let branch = "git branch --show-current".to_string();
        assert_eq!(calls("git push origin $(git branch --show-current)"), [("/start".into(), branch.clone())]);
        assert_eq!(calls("cd /wt && git push -u origin $(git branch --show-current)"), [("/wt".into(), branch.clone())]);
        assert_eq!(calls("cd sub && cd ../wt && git push origin $(git branch --show-current)"), [("/start/sub/../wt".into(), branch.clone())]);
        assert_eq!(calls("cd ~/wt; git push origin $(git branch --show-current)"), [("/home/u/wt".into(), branch.clone())]);
        assert_eq!(calls("pushd /a && popd && git push origin $(git branch --show-current)"), [("/start".into(), branch.clone())]);
        assert_eq!(calls("(cd a) && git push origin $(git branch --show-current)"), [("/start".into(), branch.clone())], "a subshell cd does not leak");
        assert_eq!(calls("cd a | cat; git push origin $(git branch --show-current)"), [("/start".into(), branch.clone())], "pipeline stages are subshells");
        assert_eq!(calls("cd /wt && git status && git push -u origin $(git branch --show-current)"), [("/wt".into(), branch)]);
    }

    #[test]
    fn untracked_cd_or_state_change_blocks_substitution() {
        for cmd in [
            "cd \"$X\" && git push origin $(git branch --show-current)",
            "cd - && git push origin $(git branch --show-current)",
            "cd ~bob && git push origin $(git branch --show-current)",
            "pushd +1 && git push origin $(git branch --show-current)",
            "git checkout main && git push origin $(git branch --show-current)",
            "(git switch main) && git push origin $(git branch --show-current)",
            "./switch.sh && git push origin $(git branch --show-current)",
            "git branch -m main && git push origin $(git branch --show-current)",
        ] {
            assert!(calls(cmd).is_empty(), "{cmd}");
            let recorder = Recorder::default();
            let invs = parse_with(cmd, &Env::new(), Path::new("/start"), &recorder).unwrap().0;
            assert!(invs.iter().any(|i| i.binary == "git" && i.args.first().is_some_and(|a| a == "push") && i.dynamic), "{cmd}");
        }
    }

    #[test]
    fn quoted_option_values_are_not_dynamic() {
        let got = p("git commit -m \"$(cat <<EOF\nFix $THING\nEOF\n)\" -q");
        assert_eq!(got[0], Invocation { binary: "git".into(), args: vec!["commit".into(), "-m".into(), "-q".into()], dynamic: false });
        assert!(!p("git push -o \"$(cat opt)\" origin")[0].dynamic);
        assert!(p("git commit -m $(cat msg)")[0].dynamic, "unquoted: word splitting");
        assert_eq!(p("git commit -m $(echo \"x --no-verify\")")[0].args, ["commit", "-m", "x", "--no-verify"], "split as bash does");
        assert!(p("git commit \"$(cat flags)\"")[0].dynamic, "not after a value option");
        assert!(p("git log -m \"$(cat x)\"")[0].dynamic, "-m takes no value in git log");
    }

    #[test]
    fn heredoc_substitutions_keep_their_own_quoting() {
        for cmd in [
            "cat <<EOF\n$(git push \"-f\")\nEOF",
            "cat <<EOF\n`git push \"-f\"`\nEOF",
            "cat <<EOF\n$(echo \"a\" | sh -c \"git push -f\")\nEOF",
            "cat <<EOF\nSay \"hi\" and $(git push '-f') (done) \"bye\"\nEOF",
            "cat <<EOF\n$((1 + $(git push -f)))\nEOF",
            "cat <<EOF\n$(echo \")\" ; git push -f)\nEOF",
        ] {
            assert!(has_force_push(cmd), "{cmd:?}: {:?}", parse(cmd, &Env::new()));
        }
        assert!(!has_force_push("cat <<EOF\nprice: \\$(git push -f)\nEOF"), "escaped");
        assert!(matches!(parse("cat <<EOF\n$(git push -f\nEOF", &Env::new()), Err(ParseError::Syntax(_))));
    }

    /// B3 regressions: each failed on 4bf81f7 (checked).
    #[test]
    fn heredoc_double_quotes_inside_a_substitution_are_shell_quotes() {
        let push_f = Invocation { binary: "git".into(), args: vec!["push".into(), "-f".into()], dynamic: false };
        assert!(p("cat <<EOF\n$(git push \"-f\")\nEOF").contains(&push_f));
    }

    #[test]
    fn heredoc_quotes_inside_backticks_are_shell_quotes() {
        let push_f = Invocation { binary: "git".into(), args: vec!["push".into(), "-f".into()], dynamic: false };
        assert!(p("cat <<EOF\n`git push \"-f\"`\nEOF").contains(&push_f));
        assert!(p("cat <<EOF\n`git push '-f'`\nEOF").contains(&push_f));
    }

    #[test]
    fn heredoc_pipeline_with_quotes_inside_a_substitution_parses() {
        let got = parse("cat <<EOF\n$(echo \"a\" | sh -c \"git push -f\")\nEOF", &Env::new());
        let got = got.expect("a valid command must parse");
        assert!(got.contains(&Invocation { binary: "git".into(), args: vec!["push".into(), "-f".into()], dynamic: false }), "{got:?}");
    }

    #[test]
    fn heredoc_substitution_does_not_end_inside_a_comment() {
        assert!(has_force_push("cat <<EOF\n$(echo hi # a ) comment\ngit push -f)\nEOF"));
        assert!(has_force_push("cat <<EOF\n$(echo a#b; git push -f)\nEOF"), "# inside a word is not a comment");
    }

    #[test]
    fn heredoc_quoted_prose_outside_substitutions_is_text() {
        let got = p("cat <<EOF\nrun \"git push -f\" and 'rm -rf x' later\nEOF");
        assert_eq!(got, [Invocation { binary: "cat".into(), args: vec![], dynamic: false }]);
        let got = p("cat <<EOF\nsay \"hi\" $(git status) \"git push -f\"\nEOF");
        assert!(!got.iter().any(|i| i.args.first().is_some_and(|a| a == "push")), "{got:?}");
        assert!(got.iter().any(|i| i.args == ["status"]), "{got:?}");
    }

    #[test]
    fn glued_quoted_option_values_are_not_dynamic() {
        let got = p("git commit --message=\"$(cat msg)\" -q");
        assert_eq!(got[0].args, ["commit", "--message=", "-q"]);
        assert!(!got[0].dynamic);
        let got = p("git commit -m\"$(cat msg)\"");
        assert_eq!(got[0].args, ["commit", "-m"]);
        assert!(!got[0].dynamic);
        assert!(p("git commit --message=$(cat msg)")[0].dynamic, "unquoted");
        assert!(p("git commit --fixup=\"$(cat x)\"")[0].dynamic, "not a listed value option");
    }

    #[test]
    fn exporting_git_location_blocks_substitution() {
        for cmd in [
            "export GIT_DIR=../wt/.git; git push origin $(git branch --show-current)",
            "GIT_WORK_TREE=../wt; git push origin $(git branch --show-current)",
        ] {
            assert!(calls(cmd).is_empty(), "{cmd}");
        }
        assert_eq!(calls("GIT_DIR=x git push origin $(git branch --show-current)").len(), 1, "a prefix applies to git push only");
    }

    #[test]
    fn wrappers_are_recorded_too() {
        let got = p("sudo -u bob git push -f");
        assert_eq!(got[0].binary, "sudo");
        assert_eq!(got[1], Invocation { binary: "git".into(), args: vec!["push".into(), "-f".into()], dynamic: false });
    }

    #[test]
    fn word_splitting_and_quoting() {
        assert_eq!(p("F='-f --x'; git push $F")[0].args, ["push", "-f", "--x"]);
        assert_eq!(p("F='-f --x'; git push \"$F\"")[0].args, ["push", "-f --x"]);
        assert_eq!(p(r#"echo "a"'b'c\ d $'e\tf'"#)[0].args, ["abc d", "e\tf"]);
        assert_eq!(p(r#"echo "x\"y\$z\n""#)[0].args, ["x\"y$z\\n"]);
    }

    #[test]
    fn redirect_targets_are_reported() {
        let (invs, redirects) = parse_with_redirects("cd web && echo x > out.txt 2>&1; cat <<EOF >> log\nhi\nEOF", &Env::new()).unwrap();
        assert_eq!(invs.iter().map(|i| i.binary.as_str()).collect::<Vec<_>>(), ["cd", "echo", "cat"]);
        assert_eq!(
            redirects,
            vec![
                Redirect { at: 1, target: Some("out.txt".into()), append: false },
                Redirect { at: 2, target: Some("log".into()), append: true },
            ]
        );
        let (_, redirects) = parse_with_redirects("echo x > \"$(mktemp)\"", &Env::new()).unwrap();
        assert_eq!(redirects[0].target, None);
    }

    #[test]
    fn group_redirect_points_at_its_first_command() {
        let (_, redirects) = parse_with_redirects("cd a; { echo x; echo y; } > f", &Env::new()).unwrap();
        assert_eq!(redirects, vec![Redirect { at: 1, target: Some("f".into()), append: false }]);
    }

    #[test]
    fn fingerprint_command_keeps_env_names_not_values() {
        assert_eq!(fingerprint_command("curl -H $T x").unwrap(), fingerprint_command("curl  -H \"$T\" x").unwrap());
        assert_ne!(fingerprint_command("curl -H $T x").unwrap(), fingerprint_command("curl -H $U x").unwrap());
        assert!(fingerprint_command("git push $(").is_err());
    }

    #[test]
    fn git_aliases_expand() {
        let aliases: HashMap<String, Vec<String>> = [
            ("pf".to_string(), vec!["push".to_string(), "--force".to_string()]),
            ("yolo".to_string(), vec!["!git".to_string(), "push".to_string(), "-f".to_string()]),
            ("loop".to_string(), vec!["loop".to_string()]),
            ("push".to_string(), vec!["status".to_string()]),
        ]
        .into();
        let expand = |cmd: &str| expand_git_aliases(p(cmd), &aliases);
        assert_eq!(expand("git -C x pf origin")[0].args, ["-C", "x", "push", "--force", "origin"]);
        assert!(expand("git yolo origin").iter().any(|i| i.args == ["push", "-f", "origin"]));
        assert!(expand("git loop")[0].dynamic, "endless alias chain is marked dynamic");
        assert_eq!(expand("git push")[0].args, ["push"], "aliases never shadow git commands");
        assert_eq!(expand("ls pf")[0].args, ["pf"]);
        let inline = expand_git_aliases(p("git -c alias.p=push p -f"), &HashMap::new());
        assert_eq!(inline[0].args, ["-c", "alias.p=push", "push", "-f"]);
    }

    #[test]
    fn best_effort_finds_binaries_behind_wrappers_and_quotes() {
        let got = binaries_best_effort("sudo -u x git push $( ; bash -c \"rm -rf /\"");
        for want in ["sudo", "git", "bash", "rm"] {
            assert!(got.contains(&want.to_string()), "{want}: {got:?}");
        }
    }
}
