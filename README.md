# gate: project rules for Claude Code

gate is a Claude Code plugin. It keeps the rules of a project, the decisions
made in passing and the lessons learned from failures, as small TOML files in
the project. It brings each rule back where it applies, ends it when its
condition is met, and blocks a rule that keeps getting broken.

It is one Rust binary run from six Claude Code hooks. It makes no network
calls and no model calls of its own: Claude itself writes the rules, when gate
asks it to at the end of a turn.

Plugin name: `never-say-it-twice`. Hackathon entry for "Never say it twice".

- [How it works](#how-it-works)
- [The six jobs](#the-six-jobs)
- [Levels: from a line in CLAUDE.md to a blocked call](#levels-from-a-line-in-claudemd-to-a-blocked-call)
- [Install](#install)
- [What gate writes, and where](#what-gate-writes-and-where)
- [Secrets](#secrets)
- [Network and the programs gate runs](#network-and-the-programs-gate-runs)
- [Commands](#commands)
- [When gate fails](#when-gate-fails)
- [Known limits](#known-limits)
- [Tests and CI](#tests-and-ci)
- [Repository layout](#repository-layout)

## How it works

| Hook | What gate does |
|---|---|
| `SessionStart` | Creates the store if missing, re-renders the CLAUDE.md block, checks end conditions and stale paths, tells Claude how to save a rule, lists conditions only a person can judge. |
| `UserPromptSubmit` | Recalls rules whose trigger words are in the prompt. Notes whether the prompt sounds like a rule ("never", "always", "instead", "from now on", ...). |
| `PreToolUse` (every tool) | Checks the call against the rules: recall, deny, or ask. Protects gate's own store and hook settings. |
| `PostToolUse` | Ends a rule whose end condition is "this command succeeded". |
| `PostToolUseFailure` | Writes the failed call down (redacted) for the end of the turn. |
| `Stop` | Checks end conditions again. If the turn had a rule cue or a failure, asks Claude once to save what should outlast the turn. |

Every rule is one file, `.claude/gate/rules/<id>.toml`. A rule written by
Claude goes through `gate persist`, which checks it, fills in who, when and
which message it came from, removes secrets, and writes it. Rules are plain
text in the repo, so they are reviewed and committed like code.

## The six jobs

Each example below is output of the gate binary, run on a throwaway git
project with the hook payloads captured from a real Claude Code session
(`solution/gate/tests/fixtures/hooks/`). Rule ids are shortened. The launcher
path is shown as `/plugin/bin/gate`; in a real session it is the absolute path
of the installed plugin.

### 1. Remember what was agreed, and why

**Mechanism.** When the operator's prompt has a rule cue (always, never, don't,
instead, until, because, from now on, stop, again, remember, rule, keep, ...),
the `Stop` hook holds Claude back once and asks: did the operator set a rule
this turn? Claude answers by running `gate persist` with the rule and the
reason, or `gate persist --none`. gate fills in the provenance itself: `who`
from `git config user.name` (else `$USER`), `when`, the session, and the uuid
of the operator's message in the transcript. Claude cannot forge the id, the
status or a promotion: gate ignores those fields on input.

The operator types: *never force-push to main, a force-push lost commits last week*

At the end of the turn, Claude sees:

```
gate: before you stop: Did the operator set a rule or make a decision this turn
that should hold beyond it? If so, save it: `/plugin/bin/gate persist --session
<id> <<'EOF'` with rule = "..." and why = "..." ...
```

Claude saves it:

```
$ /plugin/bin/gate persist --session <id> <<'EOF'
rule = "Never force-push to main"
why = "A force-push lost a teammate's commits last week"
[[violation]]
tool = "Bash"
command = ["git", "push"]
args_any = ["--force", "-f"]
hint = "Push to a branch and open a PR instead"
EOF
gate: saved rule 01a24288-...-4905aaa908c0 (soft) in .claude/gate/rules/01a24288-...-4905aaa908c0.toml
```

The rule file, with what gate added:

```toml
schema = 1
id = "01a24288-1c03-7205-b42f-4905aaa908c0"
rule = "Never force-push to main"
why = "A force-push lost a teammate's commits last week"
status = "active"

[provenance]
who = "Ada Example"
when = 2026-12-04T19:29:06Z
session = "11111111-2222-4333-8444-555555555555"
message = "4886ce8c-d48f-4e5c-b6b2-19d15132afa9"   # the operator's message in the transcript
source = "stop"

[[violation]]
tool = "Bash"
command = ["git", "push"]
args_any = ["--force", "-f"]
hint = "Push to a branch and open a PR instead"
```

**Bringing it back.** A rule with no scope and no violation (a "general" rule)
is written into a managed block of the project's CLAUDE.md, which Claude Code
loads in every session:

```
## Managed rules section start. Managed by `gate`, do not edit by hand >>
- [c4cc4476] Use pnpm, never npm or yarn — The lockfile is pnpm-lock.yaml; yarn broke CI in November (Ada Example, 2026-12-04)
<< Managed rules section end
```

Scoped rules come back in context at the moment they apply (job 3); gated rules
come back as the reason of a denied call (job 6).

### 2. Know when a rule stops applying

**Mechanism.** A rule can carry end conditions. gate checks them on
`SessionStart` and `Stop`, and after successful Bash commands:

| `[[end]]` | Ends the rule when |
|---|---|
| `path = "src/legacy/**"`, `event = "deleted"` | nothing matches the glob any more |
| `path = "...", event = "created"` | something matches it |
| `tool = "Bash"`, `command = ["cargo", "clippy"]`, `on = "success"` | that command succeeds |
| `git_merged = "redesign"` | the branch is merged into HEAD |
| `prose = "until the redesign lands"` | never by itself: listed at every SessionStart with "Has this happened?" for Claude to ask |

`gate persist` refuses an end condition that already holds (the rule would end
at once).

**Stale instructions.** When a rule is saved with `[scope] paths`, gate records
the paths that exist as `anchors`. If an anchor later matches no file (the code
moved), the rule is marked `stale` rather than silently kept. An end condition
that is met takes precedence over staleness. <!-- TODO(builder-docs): verify on builder-live's anchor/end fix sha -->
 For hand-written CLAUDE.md lines,
gate reports backticked paths that no longer exist:

```
gate: CLAUDE.md names paths that do not exist; the lines around them may be stale: `docs/old.md`
```

Example: a rule that ends when `old/` is removed.

```toml
rule = "Keep old/ until the migration is done"
why = "The import script still reads it"
[[end]]
path = "old/**"
event = "deleted"
```

After `rm -rf old`, the next `Stop`:

```
gate: rule [01a24289-...-890231107aa5] Keep old/ until the migration is done is now ended: `old/**` no longer exists.
```

An ended rule leaves the CLAUDE.md block and is no longer recalled or
enforced. `gate prune` deletes ended and stale rule files. A gated rule (soft
or hard) does not end by itself: gate records a proposal and the rule stays
enforced until the operator confirms with `gate end <id>`.

### 3. Apply a rule only where it belongs

**Mechanism.** `[scope]` says where a rule applies. A scoped rule is not in
CLAUDE.md; gate puts it into Claude's context (`additionalContext`) once per
session, at the first moment it matches:

| `[scope]` field | Recalled when |
|---|---|
| `paths = ["src/ui/**/*.rs"]` | a tool reads or writes a matching file |
| `tools = ["Bash"]` | that tool is used |
| `triggers = ["release"]` | the prompt contains the word (case-insensitive, simple stemming: "releases" matches) |
| `commands = [["cargo", "test"]]` | a Bash command starts with that program and subcommand |

```toml
rule = "Release notes go in CHANGELOG.md, newest first"
why = "The release script reads the top entry"
[scope]
triggers = ["release"]
```

Prompt *prepare the releases for friday*, Claude's context gets:

```
gate recall: [01a24289-...-b1c01960bbdc] Release notes go in CHANGELOG.md, newest first (why: The release script reads the top entry)
```

Prompt *fix the login bug*: nothing. An edit of `src/legacy/a.rs` recalls a rule
scoped to `src/legacy/**`; the second edit in the same session does not repeat
it. The recalled set is cleared when the session is compacted or cleared.

### 4. Learn from what went wrong

**Mechanism.** `PostToolUseFailure` writes each failed call (the command, the
first 5 lines of the error, redacted) to `state/failures.jsonl`. At `Stop`,
gate shows Claude the list and asks what it teaches. A lesson is saved like
any rule, with `source = "failure"`. The list is deleted at `Stop` and at
`SessionStart`.

```
gate: What does this failure teach us? These calls failed this turn:
- Bash: `npm test`
  Exit code 1
  npm ERR! use pnpm here; DB_PASSWORD=[REDACTED:secret-assignment]
If one shows something a future session in this project should know (a command
that does not work here, a flag it needs, a path that moved), save it as a rule
with source = "failure" ... If it teaches nothing lasting, just stop.
```

A lesson about a command is best saved with `[scope] commands`, so it comes
back right before the command is run again:

```toml
rule = "Run cargo test with --locked"
why = "CI fails on an unlocked build"
[scope]
commands = [["cargo", "test"]]
[provenance]
source = "failure"
```

`cargo test -q` then brings back `gate recall: [...] Run cargo test with --locked
(why: CI fails on an unlocked build)`; `cargo build` does not.

### 5. Keep the instructions clean

**Mechanism.**

- One rule per file, one line per general rule in CLAUDE.md. gate rewrites only
  its own block, between the two marker lines, and re-renders it on every
  `SessionStart` (a hand edit inside the block is undone; the rule files are
  the source).
- Replacing, not adding: before saving, Claude is told to read CLAUDE.md and
  the rules it has seen, and to list a rule the new one replaces in
  `supersedes`. gate deletes the replaced file and its line.

  ```
  $ gate persist ... supersedes = ["9ad3bd9d"] ...
  gate: saved rule 01a24289-...-aa0fc4cc4476 (general) in .claude/gate/rules/...
  gate: rule 01a24288-1c5c-7146-871b-3a4e9ad3bd9d was replaced and deleted.
  ```

  A rule with a violation pattern is not replaced on Claude's word alone: it
  stays enforced until the operator confirms.
- Hand-written CLAUDE.md lines: on the first `SessionStart`, gate tells Claude
  how many lines it does not manage and asks it to propose which are lasting
  rules; each one the operator accepts is saved as a rule. gate never edits
  lines outside its block.
- `gate prune` deletes ended and stale rules.

gate writes the block into `./CLAUDE.md`, or `./.claude/CLAUDE.md` if that is
the one the project keeps (never both), or the file named by `claude_md` in
`config.toml`.

### 6. Stop a rule being broken again

**Mechanism.** A rule with a `[[violation]]` block is checked on every
`PreToolUse`. Bash commands are parsed with tree-sitter-bash, not matched as
text: wrappers (`timeout`, `env`, `nice`, `command`, `exec`, `eval`, `sh -c`,
...) are unwrapped, git global options (`-C`, `-c`, `--no-pager`) skipped, repo
git aliases expanded, and unique prefixes of long flags matched (`--forc` is
`--force`, as git accepts it). For Edit, Write, MultiEdit and NotebookEdit a
`content` regex is checked against the new text, for files in the rule's
`paths`.

The first breach is denied with the rule, the reason and the hint:

```
gate: this call breaks project rules.

[01a24288-...-4905aaa908c0] Never force-push to main
  why: A force-push lost a teammate's commits last week
  hint: Push to a branch and open a PR instead
  This rule is soft: follow the hint. If the operator asked for exactly this
  call, run it again unchanged; gate lets the identical retry through and counts
  it as a violation (after 2 the rule becomes hard).
```

The same text goes to the operator as a `systemMessage`. Each counted breach
(an identical retry, or `gate violation <id>` when the operator corrects one by
hand) adds to the rule's counter. At `promote_after` (default 2) gate writes a
`[promotion]` into the rule file:

```
gate: rule [01a24288-...-4905aaa908c0] Never force-push to main was broken 2 times
and is now hard: every call that breaks it will be denied. The operator can undo
this with `gate demote 01a24288-1c03-7205-b42f-4905aaa908c0`.
```

From then on every breach is denied, retries included. These were all denied
for that rule: `git push --force origin main`, `git push -f origin main`,
`timeout 5 git push --force`, `git -C . push --forc origin main`,
`eval "git push -f"`, and `git push $(echo --force)` (gate cannot know what the
substitution prints, so with `fail_mode = "closed"` it denies and asks for the
literal form).

A content rule, with what happens to a Bash write into the same file:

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
- The same edit in `src/other.rs`: allowed (out of scope).
- `sed -i.bak s/x/y/ src/ui/theme.rs`: denied: "Write it with the Edit or Write
  tool so gate can check the new content."

gate also protects itself. A Bash command or a file edit that changes
`.claude/gate/` is denied (`rm -rf .claude/gate`, `sed -i ... .claude/gate/config.toml`);
setting `disableAllHooks` is denied; touching `enabledPlugins` asks the
operator. If the store is removed outside Claude (`git clean -fdx`, a checkout),
gate restores the rules and their promotions from its shadow copy (see below)
and says so:

```
gate: restored rule [01a24288-...-4905aaa908c0] "Never force-push to main": it was removed outside gate. Only `gate prune` removes rules.
```

## Levels: from a line in CLAUDE.md to a blocked call

The level follows from what the rule file holds; there is no level field to set.

| Rule has | Level | Where it acts |
|---|---|---|
| no scope, no violation | general | the CLAUDE.md managed block |
| a scope (`paths`, `tools`, `triggers` or `commands`), no violation | recall | context, once per session, when the scope matches |
| a violation, no `[promotion]` | soft | denied with the hint; the identical retry passes and is counted |
| a violation and `[promotion]` | hard | denied, always; only `gate bypass` lets one call through |

A scope with only `anchors` is general: anchors say when a rule goes stale, not
where it applies.

Counters are local state and not committed. Promotions are written into the
rule file, so a hard rule is hard on every clone. `gate demote <id>` makes it
soft again and resets its counter.

Full schema: [`solution/docs/schema.md`](solution/docs/schema.md).

## Install

You need macOS or Linux, git, and Claude Code.

In Claude Code, in one step:

```
/plugin install never-say-it-twice --marketplace marjan89/never-say-it-twice
```

or the two-step flow:

```
/plugin marketplace add marjan89/never-say-it-twice
/plugin install never-say-it-twice@never-say-it-twice
```

Restart Claude Code in your project. The first `SessionStart` creates
`.claude/gate/`. Commit `.claude/gate/` (rules and config) and the `.gitignore`
line gate adds.

To try it without installing, from a clone of this repo:

```
./try-plugin ~/some-project
```

### Prebuilt binaries

The plugin ships one binary per platform, committed to `main` by the CI
workflow [`.github/workflows/build.yml`](.github/workflows/build.yml) after the
tests pass:

```
solution/bin/gate                 the launcher (a POSIX sh script the hooks call)
solution/bin/darwin-arm64/gate    macOS, Apple silicon
solution/bin/darwin-x64/gate      macOS, Intel
solution/bin/linux-x64/gate       Linux x86-64 (musl, static)
solution/bin/linux-arm64/gate     Linux arm64 (musl, static)
solution/bin/SHA256SUMS
```

To check them: `cd solution/bin && shasum -a 256 -c SHA256SUMS` (or
`sha256sum -c`). The launcher picks `<os>-<arch>` from `uname` and runs it. It
never builds or downloads anything.

**No binary for your platform** (or it cannot start):

- in a project with no rules yet, every hook exits 0 and Claude Code shows
  `gate: FAILED: no binary for <os>-<arch>; rules are not enforced in this
  project (none exist yet). See the README.` Nothing is blocked.
- in a project that has rules, gate fails closed: every tool call is blocked
  (`PreToolUse` exits 2) with `gate: FAILED: gate hook pre-tool-use: no binary
  for <os>-<arch>. gate did not check this step; ...`, and the other hooks
  report the error. Build the binary (below), or disable the plugin.

### Build from source

Needs a Rust toolchain (edition 2024) and a C compiler (tree-sitter has C sources).

```
cd solution/gate
cargo build --release --locked
cp target/release/gate ../bin/<os>-<arch>/gate     # e.g. darwin-arm64, linux-x64
```

Then, from your project, `<plugin>/bin/gate doctor` checks the setup:

```
ok   project root ...
ok   gitleaks: 222 secret rules compiled
ok   CLAUDE_PLUGIN_DATA is set (shadow copy of rules and promotions)
ok   config.toml: fail_mode Closed, promote_after 2
ok   5 rules load
ok   modes 700/600 under .claude/gate
ok   no secret found in the store
```

## What gate writes, and where

Everything gate writes is listed here. Seen on a fresh git project after a
session start, a few saved rules, denied calls, a failure and a stop:

| Path | Mode | In git | What |
|---|---|---|---|
| `.claude/gate/` | 700 | yes | the store |
| `.claude/gate/config.toml` | 600 | yes | `fail_mode`, `promote_after`, optional `claude_md` path |
| `.claude/gate/rules/<id>.toml` | 600 | yes | one rule per file |
| `.claude/gate/.lock` | 600 | (empty file) | advisory lock held for every write |
| `.claude/gate/state/` | 700 | no | local state, ignored twice: a `.gitignore` line and `state/.gitignore` containing `*` |
| `state/counters.toml` | 600 | no | violations per rule |
| `state/pending.toml` | 600 | no | soft denies waiting for a retry (a salted hash of the call, never the call) |
| `state/salt` | 600 | no | random salt for those hashes |
| `state/sessions/<session>.toml` | 600 | no | per session: transcript path, current prompt id, whether the prompt had a rule cue, whether this turn saved a rule |
| `state/recalled/<session>` | 600 | no | ids already recalled in this session |
| `state/failures.jsonl` | 600 | no | failed calls of the current turn (redacted); deleted at Stop and SessionStart |
| `state/flags.toml` | 600 | no | whether the CLAUDE.md import was offered |
| `state/proposals.toml` | 600 | no | status changes of gated rules waiting for the operator |
| `state/bypass.toml` | 600 | no | one-call bypasses granted by the operator |
| `.gitignore` | kept (644 if new) | yes | gate appends one line: `.claude/gate/state/` |
| `CLAUDE.md` (or `.claude/CLAUDE.md`) | kept | yes | gate writes only the managed block between its two marker lines; removes the block when there are no general rules |
| `$CLAUDE_PLUGIN_DATA/gate/<sha256 of project path>/rules/<id>.toml` | 700 / 600 | outside the project | shadow copy of every rule, redacted like the original |

- gate re-applies 700/600 on every run, because git does not keep modes. A
  symlink inside the store is refused.
- Every write is atomic (temp file and rename) under the lock, which waits up
  to 10 s and then fails loud rather than write unlocked.
- gate never runs `git add` or `git commit`. Committing rules is the
  operator's choice.
- The shadow copy is what lets gate restore a rule or a promotion that a git
  checkout or clean removed. Claude Code sets `CLAUDE_PLUGIN_DATA` for plugins;
  without it gate keeps no shadow copy and says so at every `SessionStart`.
- `.claude/` itself, if gate creates it, gets the default mode (755 here).

## Secrets

A secret must never reach anything gate keeps. Every string gate writes, to a
rule, state, the shadow copy, CLAUDE.md, or its own output to Claude and the
operator, goes through one redactor first ([`src/redact.rs`](solution/gate/src/redact.rs)).
Each secret becomes `[REDACTED:<rule-id>]`. If the redactor cannot load, gate
writes nothing and prints nothing that could hold a secret, and says so.

What it finds:

1. **gitleaks' default rules** (v8.30.1: 222 rules, 221 of them match text;
   one matches file paths only), compiled into the binary from
   [`solution/gate/rules/gitleaks.toml`](solution/gate/rules/gitleaks.toml),
   used under the MIT license
   ([`GITLEAKS-LICENSE`](solution/gate/rules/GITLEAKS-LICENSE)). Keywords,
   entropy and allowlists are honoured as gitleaks does.
2. **Credential contexts gitleaks misses**, at any length: password in a URL
   (the user-and-password part before `@`), `mysql -p<pw>`, `--password X`, `docker login -p`,
   `redis-cli -a`, `.netrc` lines, `<password>` XML, `Bearer`/`Basic` headers,
   secret-named assignments (`DB_PASSWORD=...`, `api_key: ...`), prose such as
   "the password is X", and private key blocks.
3. **Values the project knows**: every value in `.env*` files at any depth
   (found with `git ls-files`, including ignored files, or a bounded walk
   outside git), `.envrc`, `.npmrc` auth tokens, `.pgpass` passwords, and
   values of secret-named variables in the hook's environment. A `.env` value
   is redacted wherever it appears, at any length. <!-- TODO(builder-docs): verify against builder-redact2's merged sha -->
4. **Encoded forms** of those values: URL-encoded, JSON-escaped, and inside
   base64.

Example: with `DB_PASSWORD=<value>` in `.env`, a rule saved as
`Connect with password <value> ...` is written as
`rule = "Connect with password [REDACTED:dotenv] ..."`, and `persist` reports
`gate: redacted 1 secret(s) (dotenv) before writing`. A GitHub token in a rule
became `[REDACTED:github-pat]`. A search for both values across `.claude/`,
CLAUDE.md and the shadow copy found nothing.

Fingerprints of denied calls are taken after redaction and salted, so not even
a hash of a secret is stored. `gate doctor` scans the store for secrets and
fails if it finds one, without printing it.

Not covered: gate redacts what *gate* writes. Claude Code's own transcripts
and settings are outside it. A secret that matches no pattern, is not in a
`.env*` file and is not in the environment cannot be recognised (for example
a made-up token with too little entropy for gitleaks).

## Network and the programs gate runs

**gate makes no network calls.** It has no HTTP client and no socket code. It
makes no model calls; the rules are written by the Claude session that is
already running.

The only program gate starts is `git`, read-only, in three places:

| Call | Why |
|---|---|
| `git ls-files -z -co --exclude-standard -- <.env/.npmrc/.pgpass globs>` and `-oi --directory` | find secret files to redact their values |
| `git merge-base --is-ancestor <branch tip> HEAD` | the `git_merged` end condition |
| `git config user.name` | `who` in a rule's provenance (`gate persist` only) |

Branch names, HEAD and git aliases are read from git's files, not by running git.

Every call goes through [`src/gitexec.rs`](solution/gate/src/gitexec.rs), which:

- passes arguments as argv, never through a shell;
- adds `-c core.fsmonitor=false -c core.untrackedCache=false -c core.hooksPath=/dev/null -c protocol.allow=never` and `--no-pager`, so the repo's config cannot make git run a program or reach the network;
- sets `GIT_OPTIONAL_LOCKS=0` (never takes the index lock), `GIT_TERMINAL_PROMPT=0`, `GIT_NO_LAZY_FETCH=1`;
- removes inherited `GIT_DIR`, `GIT_WORK_TREE` and similar variables that would point git at another repository;
- gives git no stdin, and kills it after 5 seconds.

gate never runs the commands Claude wants to run, nor `$(...)` substitutions in
them: it parses them. A few git queries in a substitution (current branch,
`pwd`) are answered by reading files.

## Commands

The hooks run `gate hook <event>`. Claude runs the agent commands; gate allows
them without a permission prompt only when they are exactly one plain call
through the plugin's launcher. Operator commands run by Claude make gate ask
the operator (`permissionDecision: ask`).

```
gate persist --session <id>          save a rule (TOML on stdin)
gate persist --none --session <id>   nothing to save this turn
gate violation <id> --session <id>   the operator corrected a breach; counts toward hard
gate end <id> [--reason "..."]       end a rule (asks the operator for soft and hard rules)
gate doctor                          check the setup and the store

gate demote <id>                     operator: hard -> soft, counter reset
gate stale <id>                      operator: mark a rule stale
gate prune                           operator: delete ended and stale rules
gate bypass <id> [--session <id>]    operator: let one call through a gated rule

--dry-run                            any command: print what would be written, write nothing
```

An `<id>` is the full id or its last 8 or more hex digits (the short id in
CLAUDE.md). An ambiguous suffix fails and lists the candidates.

## When gate fails

gate fails loud, to Claude and to the operator. Absence of a message never
means "checked".

- **A call gate cannot check** (a command it cannot parse, or an argument it
  cannot know, like `$(...)` or an unset variable, for a program that has a
  rule): `fail_mode = "closed"` (default) denies it and asks for the literal
  form; `fail_mode = "open"` lets it through with a note to Claude and a
  `systemMessage` to the operator.
- **A broken rule file**: never skipped silently. `PreToolUse` blocks and
  names the file; the other hooks report it.
- **gate crashes or errors**: `PreToolUse` blocks the call (exit 2) when the
  project has rules, and lets it through with a `systemMessage` when it has
  none. `SessionStart` and `UserPromptSubmit` report it (blocking there would
  erase the prompt). `Stop` reports it and never loops.
- **The binary is missing or killed**: the launcher maps it the same way (see
  [Install](#install)). `hooks.json` also sets `onFailure: "block"` and a 30 s
  timeout on `PreToolUse`.

## Known limits

- **gate depends on Claude to write rules.** gate asks at the end of a turn
  with a rule cue; Claude decides what the rule, the reason and the scope are.
  A decision phrased without any cue word is not asked about. A rule saved
  with a poor violation pattern enforces poorly.
- **Violation patterns match tokens, not meaning.** A rule with
  `args_any = ["-i"]` for `sed` denies `sed -i` and `sed -i.bak` but not
  `sed --in-place`: list both spellings. (Writes into files with a content
  rule are caught either way: any Bash write there is denied.)
- **Masked failures** (decision D6, accepted). `npm test | tail` exits 0, so
  Claude Code reports no failure and gate learns nothing from it. For the same
  reason, an `on = "success"` end condition can fire on a piped command whose
  first stage failed.
- **Content rules see the new text only**: the `new_string` of an edit or the
  content of a write, not the whole file after the change.
- **Prose end conditions are never checked by gate.** They are shown to
  Claude at each session start.
- **A merged branch that was deleted** cannot be told from one never checked
  out: gate asks instead of ending the rule.
- **Triggers are words**, with crude English stemming; synonyms are not matched.
- **Soft rules let an identical retry through.** That is the design (the
  operator may want exactly that call), and each retry counts toward hard.
- **macOS and Linux only.** The launcher is POSIX sh.
- **Permission modes**: gate's `deny` holds in every mode. Whether an `ask`
  from gate is shown in modes that skip prompts was not checked.

The adversarial review and every decision behind these limits:
[`solution/docs/review-triage.md`](solution/docs/review-triage.md).

## Tests and CI

`cargo test` in `solution/gate`: 372 tests pass, 0 fail, 3 are ignored by
design (helpers that other tests run in a child process with a changed
environment). They run gate's real binary against temporary git projects with
a cleared environment (no global git config, a temporary HOME), using hook
payloads captured from a real Claude Code session. Each of the 221 gitleaks
text rules is tested against a sample generated from its own regex at test time
(no literal secret is in the repo).

<!-- TODO(main): replay end-to-end tests from builder-replay: count and what they cover -->

CI ([`build.yml`](.github/workflows/build.yml)), on every push to `main` that
touches gate: `cargo test --locked` on Ubuntu 24.04 and macOS 15, the launcher
test ([`launcher-test.sh`](.github/workflows/launcher-test.sh): a missing,
crashing, aborting or killed binary never fails open), then release builds for
the four platforms, a `--help` smoke test of each, and a commit of the binaries
with `SHA256SUMS`.

## Repository layout

```
solution/                    the plugin
  .claude-plugin/plugin.json
  hooks/hooks.json           the six hooks
  bin/gate                   launcher; bin/<os>-<arch>/gate the binaries
  gate/                      the Rust source (src/), tests (tests/), gitleaks rules (rules/)
  docs/schema.md             store and rule schema
  docs/review-triage.md      review findings and decisions
.claude-plugin/marketplace.json
try-plugin                   run Claude on another project with only this plugin
check                        pre-hand-in checks
.worklog/                    work log
```

License: MIT ([`LICENSE`](LICENSE)). The embedded gitleaks rules are MIT,
copyright Zachary Rice ([`solution/gate/rules/GITLEAKS-LICENSE`](solution/gate/rules/GITLEAKS-LICENSE)).
