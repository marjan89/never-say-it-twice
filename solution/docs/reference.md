# gate reference

Detail behind the [README](../../README.md). Outputs come from the shipped
`solution/bin/darwin-arm64/gate`, run on a throwaway git project with the hook
payloads in `solution/gate/tests/fixtures/hooks/`. `/plugin/bin/gate` stands
for the installed launcher's absolute path.

- [Commands](#commands)
- [State files](#state-files)
- [Network and the programs gate runs](#network-and-the-programs-gate-runs)
- [When gate fails](#when-gate-fails)
- [Build from source](#build-from-source)
- [Tests and CI](#tests-and-ci)
- [Examples](#examples)

## Commands

The hooks run `gate hook <event>`. Claude runs the agent commands. gate
answers `allow` (no permission prompt) only when the command is one plain call
of an agent command through the plugin's launcher. When Claude runs an
operator command, gate asks the operator.

```
gate persist --session <id>          save a rule (TOML on stdin)
gate persist --none --session <id>   nothing to save this turn
gate violation <id> --session <id>   the operator corrected a breach; counts toward hard
gate end <id> [--reason "..."]       end a rule (asks the operator for soft and hard rules)
gate doctor                          check the setup and the store

gate demote <id>                     operator: hard -> soft, counter reset
gate stale <id>                      operator: mark a rule stale
gate prune                           operator: delete ended and stale rules, and another repo's shadow copy
gate bypass <id> [--session <id>]    operator: let one call through a gated rule

--dry-run                            print what would be written, write nothing
```

An `<id>` is the full id or its last 8 or more hex digits (the short id
CLAUDE.md shows). An ambiguous suffix fails and lists the candidates.

`gate doctor` in the probe project:

```
ok   project root ...
ok   gitleaks: 222 secret rules compiled
ok   CLAUDE_PLUGIN_DATA is set (shadow copy of rules and promotions)
ok   repo identity: 0 root commit(s), for the shadow copy
ok   config.toml: fail_mode Closed, promote_after 2
ok   10 rules load
ok   modes 700/600 under .claude/gate
ok   no secret found in the store
```

"no secret found" means the redactor recognises no secret in the store. It
cannot see a secret the redactor does not recognise.

## State files

Everything in `.claude/gate/state/` is 600 (directories 700), local, and
ignored by git.

| File | Holds |
|---|---|
| `.gitignore` | `*` |
| `counters.toml` | per rule: `violations`, `last` (time of the last counted breach) |
| `pending.toml` | soft denies waiting for a retry: rule, session, time, and a salted sha256 of the redacted call |
| `salt` | the random salt for those hashes |
| `sessions/<session>.toml` | `transcript_path`, `prompt_id`, `cue` (the prompt had a rule cue), `operator_wrote`, `persisted` (this turn saved a rule) |
| `recalled/<session>` | ids already recalled in this session; cleared on compact and clear |
| `failures.jsonl` | failed calls of the current turn, redacted; emptied at Stop and SessionStart |
| `flags.toml` | whether the CLAUDE.md import was offered |
| `proposals.toml` | status changes of gated rules waiting for the operator |
| `bypass.toml` | one-call bypasses the operator granted |
| `plugin-data` | the `CLAUDE_PLUGIN_DATA` path a hook last saw, so agent commands use the same shadow copy |

## Network and the programs gate runs

gate makes no network calls. It contains no HTTP or socket code, and it makes
no model calls.

The only program gate starts is `git`, and only for reads:

| Call | Why |
|---|---|
| `git ls-files -z -co --exclude-standard -- <.env*/.npmrc/.pgpass globs>`, and the same with `-oi --directory` | find secret files whose values must be redacted |
| `git merge-base --is-ancestor <branch tip> HEAD` | the `git_merged` end condition |
| `git rev-list --max-parents=0 --all --reflog` | repo identity of the shadow copy; only at SessionStart, in doctor, and before a restore |
| `git config user.name` | `who` in a rule's provenance (`gate persist` only) |

gate reads branch names, HEAD and git aliases from git's files, without running
git. Every git call goes through
[src/gitexec.rs](../gate/src/gitexec.rs), which:

- passes arguments as argv, never through a shell;
- adds `--no-pager -c core.fsmonitor=false -c core.untrackedCache=false
  -c core.hooksPath=/dev/null -c protocol.allow=never`, so the repo's config
  cannot make git run a program or reach the network;
- sets `GIT_OPTIONAL_LOCKS=0`, `GIT_TERMINAL_PROMPT=0` and `GIT_NO_LAZY_FETCH=1`;
- removes inherited `GIT_DIR`, `GIT_WORK_TREE` and similar variables;
- gives git no stdin and kills it after 5 seconds.

gate never runs the commands Claude wants to run, and never runs `$(...)` in
them. It parses them instead. A few git queries in a substitution (the current
branch, `pwd`) are answered by reading files.

## When gate fails

- **A call gate cannot check**: a command it cannot parse, or an argument of a
  ruled program it cannot know. `fail_mode = "closed"` (the default) denies
  the call. `"open"` lets it through, with a note to Claude and a
  `systemMessage` to the operator.
- **A broken rule file**: `PreToolUse` blocks and names the file; the other
  hooks report it.
- **gate errors or panics**:
  - `PreToolUse` blocks (exit 2) when the project has rules, and lets the
    call through with a `systemMessage` when it has none.
  - `SessionStart` and `UserPromptSubmit` report the error; blocking there
    would erase the prompt.
  - `Stop` reports it and never loops.
- **The binary is missing, not executable or killed**: the launcher
  ([solution/bin/gate](../bin/gate)) maps it the same way. In a project with
  rules, it exits 2 on tool hooks and 1 on the others, naming the hook. In a
  project without rules, it exits 0 with a `systemMessage`.
  `.github/workflows/launcher-test.sh` tests each case.

## Build from source

You need a Rust toolchain (edition 2024) and a C compiler (tree-sitter has C
sources).

```
cd solution/gate
cargo build --release --locked
cp target/release/gate ../bin/<os>-<arch>/gate     # darwin-arm64, darwin-x64, linux-x64, linux-arm64
```

Then run `<plugin>/bin/gate doctor` from your project.

## Tests and CI

`cargo test --locked` in `solution/gate`. The tests run gate's real binary
against temporary git projects in a cleared environment: no global git config,
a temporary HOME. They use hook payloads captured from real Claude Code
sessions.

[.github/workflows/build.yml](../../.github/workflows/build.yml) runs on every
push to `main` that touches gate:

1. `cargo test --locked`, replay included, on ubuntu-24.04 and macos-15, plus
   the launcher test.
2. Release builds for the four platforms, each smoke-tested with `--help`.
3. A commit of the binaries and `SHA256SUMS` to `main`.

Replay ([tests/replay.rs](../gate/tests/replay.rs)) runs each recorded gate
call again. It restores the project, plugin data, transcript and
`CLAUDE_ENV_FILE` as they were before the call. Then it compares the exit
status, stdout, stderr, `.claude/gate`, CLAUDE.md, `.gitignore`, the plugin
data and the env file after the call. Only these may differ: paths, rule ids
gate creates during the call (and their short form), timestamps gate writes
during the call, the date on a new rule's CLAUDE.md line, and the fingerprint
salt when the call created `state/salt`. Recording and import:
[tests/e2e/](../gate/tests/e2e/).

## Examples

A trigger rule:

```toml
rule = "Release notes go in CHANGELOG.md, newest first"
why = "The release script reads the top entry"
[scope]
triggers = ["release"]
```

The prompt "prepare the releases for friday" adds to Claude's context:

```
gate recall: [...412b576c1f7f] Release notes go in CHANGELOG.md, newest first (why: The release script reads the top entry)
```

"fix the login bug" adds nothing.

A content rule:

```toml
rule = "No raw hex colours in UI code"
why = "Theme tokens keep dark mode working"
[scope]
paths = ["src/ui/**/*.rs"]
[[violation]]
tool = "Edit"
content = '#[0-9a-fA-F]{6}\b'
hint = "Use the colour tokens from src/ui/theme.rs"
```

- Edit of `src/ui/theme.rs` adding `"#ff00aa"`: denied with the hint.
- The same edit of `src/other.rs`: allowed.
- `sed -i.bak s/x/y/ src/ui/theme.rs`: denied with "Write it with the Edit or
  Write tool so gate can check the new content."

A lesson about a command:

```toml
rule = "Run cargo test with --locked"
why = "CI fails on an unlocked build"
[scope]
commands = [["cargo", "test"]]
```

`cargo test -q` brings back `gate recall: [...] Run cargo test with --locked
(why: CI fails on an unlocked build)`. `cargo build` does not.

Store protection: `rm -rf .claude/gate` and
`sed -i s/a/b/ .claude/gate/config.toml` are denied: "The store changes only
through gate's commands; the operator can edit it by hand."
