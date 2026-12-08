# gate: project rules for Claude Code

gate is a Claude Code plugin (`never-say-it-twice`) that keeps a project's
rules and decisions as small TOML files in the repo. It brings each one back
where it applies, ends it when its condition is met, learns from failed
commands, and blocks a rule that keeps getting broken. It is one Rust binary
called from six hooks. It makes no network calls and no model calls.

**Demo video** (under 3 minutes, all six jobs): https://youtu.be/sYEt96zNe5o

**Install** (macOS or Linux, git, Claude Code):

```
/plugin marketplace add marjan89/never-say-it-twice
/plugin install never-say-it-twice@never-say-it-twice
```

or in one step: `/plugin install never-say-it-twice --marketplace marjan89/never-say-it-twice`.

Then restart Claude Code in your project. The plugin ships prebuilt binaries;
nothing is built or downloaded at run time.

**What it writes:** rules go in `.claude/gate/rules/*.toml` and settings in
`.claude/gate/config.toml`; commit both. Per-session state goes in
`.claude/gate/state/`, which gate gitignores. General rules also appear in a
block gate manages inside `CLAUDE.md`. A shadow copy of the rules is kept in
Claude Code's plugin data folder, outside the repo. Full list:
[section 5](#5-persistence-of-rules).

Contents:
[1. What it is about](#1-what-this-plugin-is-about) ·
[2. Design](#2-design-intention) ·
[3. Mechanical gating](#3-internals-of-the-mechanical-gating) ·
[4. The six jobs](#4-how-the-six-jobs-are-addressed) ·
[5. Persistence](#5-persistence-of-rules) ·
[6. What to expect](#6-what-the-user-can-expect) ·
[Reference](solution/docs/reference.md)

## 1. What this plugin is about

Every Claude Code session starts from zero. Something agreed in passing ("never
force-push to main, it lost commits last week") is gone by the next session.
Pasting every remark into CLAUDE.md does not fix this. Remarks pile up, go
stale, contradict each other, and are not in view at the moment they matter.

gate turns such remarks into rules with a record of who said them, when and
why. Each rule acts at its own level:

- a general rule is a line in CLAUDE.md;
- a scoped rule is recalled only when Claude works in its folder, uses its
  tool or command, or the prompt names its topic;
- a rule with a violation pattern is checked before each tool call and denied
  when broken.

A rule that keeps getting broken becomes hard: every breach is denied. A rule
ends when its condition is met, for example "until `src/legacy` is deleted".

## 2. Design intention

**Rules and decisions are one kind of entry.** A decision ("we use pnpm, the
lockfile is pnpm-lock.yaml") is a rule with provenance: who, when, why, and
the uuid of the message it came from in the transcript. Rules and decisions
share one schema ([schema.md](solution/docs/schema.md)), one file per entry,
and one lifecycle:

- **Scope.** Both are scoped by folder, tool, command or prompt word.
- **Endings.** Both end on conditions, and both go stale when the paths they
  are anchored to disappear.
- **Enforcement.** Either can carry a violation pattern, and either can be
  promoted from soft to hard.

A second kind would need a second lifecycle, and the two would drift apart.

**Mechanical where it can be, the model where it must be.** gate does not
decide what a rule means. Claude writes the rule when gate asks at the end of
a turn, and gate checks it, fills in the provenance, redacts secrets and
stores it. From then on, matching, recall, ending, counting and blocking are
done mechanically by the binary, with no model call.

**Fail loud.** Whenever gate cannot check something, it says so to Claude
(the deny reason or added context) and to the operator (a `systemMessage`). In
a project that has rules, a crash or a missing binary blocks the tool call
instead of letting it through. Silence never means "checked".

**Plain files.** Rules are reviewable TOML in the repo, committed like code.
Counters and session state are local and ignored by git. Promotions are
written into the rule file, so a hard rule is hard on every clone.

## 3. Internals of the mechanical gating

### Hooks

| Hook | What gate does |
|---|---|
| `SessionStart` | Creates the store if missing and re-renders the CLAUDE.md block. Checks end conditions and anchors. Turns on pipefail (below). Tells Claude how to save a rule. Lists end conditions only a person can judge. Offers once to turn hand-written CLAUDE.md lines into rules. Reports CLAUDE.md paths that no longer exist. |
| `UserPromptSubmit` | Recalls rules whose trigger words are in the prompt. Notes whether the prompt has a rule cue ("never", "always", "instead", "from now on", ...). |
| `PreToolUse` (every tool; `onFailure: "block"`, 30 s timeout) | Checks the call against every rule: recall (`additionalContext`), deny, or ask the operator. Guards gate's own store and the hook settings. |
| `PostToolUse` | Ends a rule whose end condition is "this command succeeded". |
| `PostToolUseFailure` | Records the failed call (redacted) for the end of the turn, unless the probe rule says it is noise. |
| `Stop` | Checks end conditions again. Then, at most once per turn, holds Claude back with a question when the turn had a rule cue ("did the operator set a rule?") or a recorded failure ("what does this failure teach us?"). |

### Levels and promotion

The level follows from the rule file; there is no level field.

| Rule has | Level | Where it acts |
|---|---|---|
| no scope, no violation | general | a line in the CLAUDE.md block |
| a scope (paths, tools, triggers or commands), no violation | recall | added to Claude's context once per session, when the scope matches |
| a violation, no `[promotion]` | soft | denied with the hint; the identical retry is let through and counted |
| a violation and `[promotion]` | hard | denied every time; only `gate bypass` (operator) lets one call through |

A gated rule (soft or hard) is shown too, not only enforced. Project-wide, it
is a CLAUDE.md line marked `(enforced)`. Scoped, it is recalled once per
session in its scope.

Counts go to a counter in `state/counters.toml`. An identical retry of a
soft-denied call counts, and so does `gate violation <id>`, which Claude runs
when the operator corrects a breach. When the counter reaches `promote_after`
(default 2), gate writes `[promotion]` into the rule file. By design, one
breach the operator corrects makes the rule hard: the retry counts once and
the correction counts again. `gate demote <id>` undoes it.

### Bash parsing and violation matchers

gate parses commands with tree-sitter-bash and never matches the raw text.
Before it matches a `[[violation]]` block (`command` = program and
subcommand prefix, `args_any`, `args_all`), it:

- unwraps wrappers (`timeout`, `env`, `nice`, `command`, `exec`, `eval`,
  `sh -c`, ...);
- skips git's global options (`-C`, `-c`, `--no-pager`);
- expands git aliases, read from git's config files;
- matches unique prefixes of long flags (`--forc` is `--force`, as git
  accepts it).

gate never runs a substitution. If an argument of a ruled program cannot be
known (`$(...)`, an unset variable), `fail_mode = "closed"` (the default)
denies the call and asks for the literal form. `fail_mode = "open"` lets it
through with a loud note.

For Edit, Write, MultiEdit and NotebookEdit, a `content` regex is checked
against the new text of files in the rule's `paths`. A Bash write (`sed -i`,
`>`, `tee`, `cp`) into such a file is denied, with a hint to use Edit or Write
so gate can check the content.

### Pipefail through CLAUDE_ENV_FILE

`npm test | tail -30` exits 0 when the tests fail, so Claude Code would report
no failure. `SessionStart` adds one line to `CLAUDE_ENV_FILE`, which Claude
Code sources before each Bash command:

```
set -o pipefail 2>/dev/null || true # gate: failing pipeline stages fail the call
```

gate does not rewrite commands. If it cannot write the line, it says so to
both Claude and the operator. Under pipefail, two exits are not recorded as
failures:

- 141, when a reader such as `head` closed the pipe early;
- 1, when the whole command is one pipeline with a grep-family stage, or a
  lone grep. That is grep finding no match.

### The probe rule: which failures count

Claude often probes the project: `cat CLAUDE.md 2>/dev/null` on a project
without one exits 1. Probes like that teach nothing, so they are not recorded.
From the parse:

- `test`, `[` and `[[` never count as failures.
- Read-only probes (`cat`, `ls`, `head`, `tail`, `wc`, `stat`, `file`) with
  stderr discarded (`2>/dev/null`, `&>/dev/null`) do not count.
- A `;` or newline list is judged by its last element only, as bash returns
  only that status.
- `&&`, `||` and pipelines check every element.
- A command that is not a read and hides its errors still counts.

Seen with the shipped binary:

| Command (exit) | Recorded |
|---|---|
| `cat CLAUDE.md 2>/dev/null` (1) | no |
| `[ -f missing ]` (1), `test -d nope && [[ -n "" ]]` (1) | no |
| `ls; cat x 2>/dev/null` (1), `make build; cat x 2>/dev/null` (2) | no |
| `yes \| head -1` (141), `grep -r TODO src \| wc -l` (1) | no |
| `ls x 2>/dev/null; make build` (2) | yes |
| `ls x 2>/dev/null && npm run build 2>/dev/null` (1) | yes |
| `make test 2>/dev/null` (2), `cat missing.txt` (1) | yes |
| `cargo test \| tail -30` (101), `make build && ls \| grep x` (1) | yes |

## 4. How the six jobs are addressed

The outputs below come from the shipped `solution/bin/darwin-arm64/gate`. It
was run on a throwaway git project with hook payloads captured from real
Claude Code sessions. Ids are shortened. `/plugin/bin/gate` stands for the
installed launcher's absolute path. More examples:
[reference.md](solution/docs/reference.md#examples).

### Remember what was agreed, with who, when and why

When the prompt has a rule cue, `Stop` asks Claude once:

```
gate: before you stop: Did the operator set a rule or make a decision this turn
that should hold beyond it? If so, save it: `/plugin/bin/gate persist --session
<id> <<'EOF'` with rule = "..." and why = "..." ...
```

Claude answers with `gate persist` (or `persist --none`). gate fills in the
provenance itself:

- `who`: from `git config user.name`, else `$USER`;
- `when`, and the session;
- `message`: the uuid of the operator's message in the transcript.

Claude cannot set the id, the status or a promotion: gate ignores those
fields on input. Claude's input, then the file gate wrote:

```toml
rule = "Never force-push to main"
why = "A force-push lost a teammate's commits last week"
[[violation]]
tool = "Bash"
command = ["git", "push"]
args_any = ["--force", "-f"]
hint = "Push to a branch and open a PR instead"
```

```toml
id = "01a2550f-83b5-7170-91e4-8007e48c0f6a"
rule = "Never force-push to main"
schema = 1
status = "active"
why = "A force-push lost a teammate's commits last week"

[provenance]
message = "4886ce8c-d48f-4e5c-b6b2-19d15132afa9"
session = "11111111-2222-4333-8444-555555555555"
source = "stop"
when = 2026-12-08T09:50:09Z
who = "Ada Example"

[scope]
anchors = []
paths = []
tools = []
triggers = []

[[violation]]
args_any = ["--force", "-f"]
command = ["git", "push"]
hint = "Push to a branch and open a PR instead"
tool = "Bash"
```

It has no scope, so it is project-wide, and CLAUDE.md shows it:
`- [e48c0f6a] (enforced) Never force-push to main — A force-push lost a teammate's commits last week (Ada Example, 2026-12-08)`.

The rule comes back in later sessions in one of three ways: as a CLAUDE.md
line (general or project-wide gated rules), as recalled context (scoped
rules), or as the reason of a denied call.

### End rules when their condition is met, and flag stale ones

| `[[end]]` | The rule ends when |
|---|---|
| `path = "src/legacy/**"`, `event = "deleted"` | nothing matches the glob any more |
| `path = "..."`, `event = "created"` | something matches it |
| `tool = "Bash"`, `command = ["cargo", "clippy"]`, `on = "success"` | that command succeeds |
| `git_merged = "redesign"` | the branch is merged into HEAD |
| `prose = "until the redesign lands"` | never by itself: listed at each SessionStart for Claude to ask about |

gate checks these at `SessionStart`, at `Stop`, and after successful Bash
commands. `gate persist` refuses an end condition that already holds.

When a rule is saved, the scope paths that exist are recorded as `anchors`.
If an anchor later matches nothing (the code moved), the rule is marked
`stale`. A met end condition wins over a missing anchor. After
`rm -rf src/legacy`, a rule scoped to `src/legacy/**` that ends when it is
deleted reports:

```
gate: rule [...3cef1bcbe768] Do not touch the legacy UI until the redesign lands is now ended: `src/legacy/**` no longer exists.
```

For hand-written CLAUDE.md lines, gate reports backticked paths that no longer
exist: ``gate: CLAUDE.md names paths that do not exist; the lines around them
may be stale: `docs/old.md` ``.

A soft or hard rule never ends by itself. gate records a proposal, and the
rule stays enforced until the operator confirms with `gate end <id>`.
`gate prune` deletes ended and stale rules.

### Apply a rule only where it belongs

| `[scope]` | Recalled when |
|---|---|
| `paths = ["src/ui/**/*.rs"]` | a tool reads or writes a matching file |
| `tools = ["Bash"]` | that tool is used |
| `triggers = ["release"]` | the prompt holds the word (case-insensitive, simple stemming: "releases" matches) |
| `commands = [["cargo", "test"]]` | a Bash command starts with that program and subcommand |

A recalled rule reaches Claude once per session, at the first call in scope:
`gate recall: [...] Release notes go in CHANGELOG.md, newest first (why: ...)`.
Prompts and files out of scope get nothing. Violation checks are scoped the
same way: a hex-colour rule on `src/ui/**/*.rs` denies an edit of
`src/ui/theme.rs` and lets the same edit of `src/other.rs` through.

**Scope paths are fitted to the real tree** when the rule is saved:

- A path narrows to the narrowest existing folder the operator named in that
  turn's message. With "in the integration tests always use the fixtures
  helper", `tests/**` becomes `tests/integration/**`, not `tests/unit`.
- A path that matches nothing is dropped, not widened.
- A path the operator wrote out (`src/ui`) is kept even before it exists.

```
gate: scope tests/** narrowed to tests/integration/**, the folder you named.
gate: scope docs/guides/** matches nothing in the project, so the rule is not scoped by it (no wider path is guessed).
```

Gap: gate fits only to folders that exist. If the operator names a kind
that has no folder of its own (say "integration tests" when they sit next to
the unit tests in `tests/`), gate cannot narrow, and the rule covers the whole
path Claude gave.

### Learn from failures

`PostToolUseFailure` records each failed call (the command and the first 5
lines of the error, redacted), except the noise the probe rule filters out.
Pipefail makes piped failures visible. At `Stop`, gate shows Claude the list:

```
gate: What does this failure teach us? These calls failed this turn:
- Bash: `npm test`
  Exit code 1
  npm ERR! use pnpm here; DB_PASSWORD=[REDACTED:secret-assignment]
If one shows something a future session in this project should know (a command
that does not work here, a flag it needs, a path that moved), save it as a rule
with source = "failure" ... If it teaches nothing lasting, just stop.
```

A lesson saved with `[scope] commands = [["cargo", "test"]]` comes back right
before `cargo test` runs again, and not before `cargo build`.

### Keep CLAUDE.md clean

- gate writes only its own block, between two marker lines, one line per rule.
  The block is re-rendered at every `SessionStart`, so a hand edit inside it
  is undone; the rule files are the source. The block is removed when it
  would list no rule.
- **Replace, don't add.** Before saving, Claude is told to read CLAUDE.md and
  the rules it has seen, and to list a rule the new one replaces in
  `supersedes`. gate deletes the replaced file and its line:
  `gate: rule 01a25505-e712-76d2-b86e-dd28a705157b was replaced and deleted.` A soft or
  hard rule is not replaced on Claude's word alone: it stays enforced until
  the operator confirms.
- **Hand-written lines.** gate never edits lines outside its block. It tells
  Claude what to do with one that a new rule repeats or contradicts: remove it
  when the rule shows in gate's block, otherwise change it, "so CLAUDE.md says
  it once". On the first `SessionStart`, gate also offers to turn hand-written
  lines into rules, which the operator accepts one by one.

```
## Managed rules section start. Managed by `gate`, do not edit by hand >>
- [3da5e0f8] Staging token is [REDACTED:secret-in-prose], port 3000, code ab12 — probe (Ada Example, 2026-12-08)
- [676b32f0] Use [REDACTED:dotenv] for staging; the [REDACTED:dotenv] box is old — probe2 (Ada Example, 2026-12-08)
- [e5f99b2e] (enforced) Never run make deploy from a laptop — Deploys go through CI only (Ada Example, 2026-12-08)
<< Managed rules section end
```

### Block rules that keep getting broken

The first breach of a soft rule is denied, with the rule, the reason and the
hint. The operator sees the same text:

```
gate: this call breaks project rules.

[...-3ec595dc0de1] Never force-push to main
  why: A force-push lost a teammate's commits last week
  hint: Push to a branch and open a PR instead
  This rule is soft: follow the hint. If the operator asked for exactly this
  call, run it again unchanged; gate lets the identical retry through and counts
  it as a violation (after 2 the rule becomes hard).
```

When the counter reaches 2 (by default, one breach the operator corrects):

```
gate: rule [...] Never force-push to main was broken 2 times and is now hard:
every call that breaks it will be denied. The operator can undo this with
`gate demote ...`.
```

The rule file gains `[promotion]` (`level = "hard"`, `at`, `violations = 2`).
These calls were all denied by that rule:

- `git push --force origin main` and `git push -f origin main`;
- `timeout 5 git push --force`;
- `git -C . push --forc origin main`;
- `eval "git push -f"`;
- `git push $(echo --force)`, under `fail_mode = "closed"`.

gate also protects itself:

- A command or edit that changes `.claude/gate/` is denied
  (`rm -rf .claude/gate`, `sed -i ... .claude/gate/config.toml`).
- `disableAllHooks` is denied; `enabledPlugins` asks the operator.
- Operator commands run by Claude (`demote`, `stale`, `prune`, `bypass`, and
  `end` on a gated rule) ask the operator.
- If the store is removed outside Claude (`git clean`, a checkout), gate
  restores the rules and their promotions from the shadow copy, and says so.

## 5. Persistence of rules

### Layout

Seen with `find` and `stat` after a session start, saved rules, denied calls,
a failure and a stop:

| Path | Mode | Commit? | Holds |
|---|---|---|---|
| `.claude/gate/config.toml` | 600 | yes | `fail_mode`, `promote_after`, optional `claude_md` path |
| `.claude/gate/rules/<id>.toml` | 600 | yes | one rule per file |
| `.claude/gate/.lock` | 600 | no (see below) | empty; the advisory lock for every write |
| `.claude/gate/state/` | 700 | no, ignored | local state, listed in [reference.md](solution/docs/reference.md#state-files): violation counters, pending soft denies (a salted hash, never the call), session records, recalled ids, this turn's failures, proposals, bypasses |
| `.gitignore` | kept | yes | gate appends `.claude/gate/state/` |
| `CLAUDE.md` or `.claude/CLAUDE.md` | kept | yes | gate's block only, wherever the project keeps CLAUDE.md, never both |
| `$CLAUDE_PLUGIN_DATA/gate/<sha256 of project path>/rules/*.toml` | 700/600 | outside the repo | shadow copy of every rule, redacted like the original |
| `$CLAUDE_PLUGIN_DATA/gate/<sha256 of project path>/repo` | 600 | outside the repo | the repo's root commit ids (`none` before the first commit) |

Notes:

- The store's directories are 700 and its files 600. gate re-applies the
  modes on every run, because git does not keep them.
- Every write is atomic (a temp file and a rename) under the lock, which waits
  up to 10 s and then fails loud.
- gate never runs `git add` or `git commit`.
- **What to commit:** `git add .claude/gate/rules .claude/gate/config.toml
  .gitignore CLAUDE.md`. Do not `git add .claude/gate/` whole: `.lock` is not
  ignored (a known limit; it is an empty file). `state/` is ignored twice, by
  the `.gitignore` line and by `state/.gitignore` containing `*`.

### The shadow copy and repo identity

Claude Code gives each plugin a data folder, `CLAUDE_PLUGIN_DATA`. gate keeps
a redacted copy of every rule there. If a rule file or a promotion disappears
outside gate, gate puts it back and says so:

```
gate: restored rule [...] "Never force-push to main": it was removed outside gate. Only `gate prune` removes rules.
```

The copy is keyed by the project's path. A different repo at the same path
must not inherit those rules, so the copy also records the repo's root
commits (`git rev-list --max-parents=0 --all --reflog`). Two sets that share a
root count as the same repo. When a new repo was created at the same path:

```
gate: found rules from another project at this path (repo 93954048); not restored. `gate prune` clears them.
```

If git cannot tell (an error or a timeout), gate trusts the copy and says so.
Without `CLAUDE_PLUGIN_DATA` there is no shadow copy, and gate says so at each
`SessionStart`.

### Secrets

Every string gate writes or prints passes through one redactor
([src/redact.rs](solution/gate/src/redact.rs)) and each secret becomes
`[REDACTED:<rule-id>]`. That covers rules, state, the shadow copy, CLAUDE.md,
and messages to Claude and the operator. If the redactor cannot load, gate
writes nothing and prints nothing that could hold a secret.

- **gitleaks' default rules**, v8.30.1. There are 222; 221 match text and one
  matches file paths only. They are compiled in from
  [rules/gitleaks.toml](solution/gate/rules/gitleaks.toml) under the MIT
  license ([GITLEAKS-LICENSE](solution/gate/rules/GITLEAKS-LICENSE)).
- **Credential contexts gitleaks misses**, at any length: a password in a
  URL, `mysql -p<pw>`, `--password X`, netrc lines, `Bearer`/`Basic`
  headers, `DB_PASSWORD=...` assignments, prose such as "the token is X", and
  private key blocks.
- **Values from `.env*` files**, redacted wherever they appear as whole
  tokens. gitleaks decides which values are secrets:
  - a value a gitleaks rule matches;
  - else any value of any length whose key holds a gitleaks keyword (access,
    api, auth, key, credential, creds, passwd, password, secret, token),
    except booleans, numbers, placeholders and gitleaks' allowlisted values;
  - else a value of 10+ characters with gitleaks' entropy.

  With `API_TOKEN=<4 chars>`, `PORT=3000` and `SHORT=<4 chars>` in `.env`, a
  rule text came out as `Use [REDACTED:dotenv] for staging` and
  `port 3000, code ab12`.
- **Values from the environment, `.npmrc` and `.pgpass`**: 8+ characters or
  random-looking. **Encoded forms** (URL-encoded, JSON-escaped, base64) of
  every known value are redacted too.

**persist refuses secret matchers.** A secret in a scope path, a trigger, a
command or a violation pattern would be stored redacted and never match.
gate refuses the rule and names the `.env` key, never the value:

```
gate: the rule's patterns hold the value of DB_PASSWORD from the project's .env
files, a secret; gate would store it redacted and the pattern would never match.
Nothing was saved. Write the rule without the secret (match the command or flag,
not the value).
```

Limits:

- A short value under a key that is not on gitleaks' list (`DB_PASS`,
  `MYSQL_PWD`, `SMTP_PASS`, ...) is not redacted by value. The assignment
  written out in text is still caught.
- `DB_PASSWORD=test` turns "cargo test" into "cargo [REDACTED:dotenv]".
- A token with too little entropy for gitleaks (a run of one letter) is not
  recognised.
- gate redacts only what gate writes. Claude Code's own transcripts are
  outside it.
- `gate doctor` reports "no secret found in the store" when the redactor finds
  none. That proves only that nothing the redactor recognises is there.

## 6. What the user can expect

### Install

Install through the marketplace with the commands at the top. Updates come
through `claude plugin update never-say-it-twice@never-say-it-twice`.

To try it from a clone, with none of your own setup:
`./try-plugin ~/some-project`.

The launcher `solution/bin/gate` runs `solution/bin/<os>-<arch>/gate`.
Binaries are shipped for darwin-arm64, darwin-x64, linux-x64 and linux-arm64
(static musl). CI builds them after the tests pass and commits them with
`SHA256SUMS`; check them with `cd solution/bin && shasum -a 256 -c SHA256SUMS`.

With no binary for your platform:

- in a project without rules, every hook exits 0 with `gate: FAILED: no
  binary for <os>-<arch>; rules are not enforced in this project (none exist
  yet). See the README.`;
- in a project with rules, every tool call is blocked (exit 2) until a binary
  is built.

To build one: [reference.md](solution/docs/reference.md#build-from-source).

### What you see in a session

- **At the start:** Claude gets gate's usage text. You see a message only
  when something needs you: a rule ended or went stale, a rule was restored,
  pipefail could not be turned on, or a rule file is broken.
- **While working:**
  - Recalled rules reach Claude silently, once per session.
  - A denied call is shown to you and to Claude, with the rule and its hint.
  - When Claude runs one of your commands (`demote`, `end` on a gated rule,
    ...), Claude Code asks you.
- **At the end of a turn:** gate may hold Claude back once, to save a rule
  you set or to ask what a failure teaches. Claude then runs `gate persist`.
  gate allows its own agent commands without a permission prompt only when
  each is one plain call through the plugin's launcher.

Operator commands (`gate --help`): `demote`, `stale`, `prune`, `bypass`,
`end`, `doctor`, and `--dry-run` on any of them. Details:
[reference.md](solution/docs/reference.md#commands).

### Known costs and limits

**Costs:**

- Every tool call runs the binary. One `PreToolUse` call on a small project
  (5-7 rules) took 70-150 ms on one Mac, depending on load (20-call runs;
  single calls reached 830 ms under heavy load). Not tuned.
- A turn with a rule cue or a failure ends with one extra round for Claude
  (the Stop question).
- Under pipefail, Claude sees `Exit code 141` for `cmd | head`, and
  `grep x f | wc -l` with no match exits 1.
- In a one-pipeline grep command, an exit 1 from a stage other than grep is
  not recorded (accepted).

**Limits:**

- gate depends on Claude to write good rules. A decision phrased without a
  cue word is not asked about, and a loose violation pattern enforces loosely.
- Patterns match tokens, not meaning. An `args_any = ["-i"]` rule for `sed`
  denies `sed -i` and `sed -i.bak` but lets `sed --in-place` through (seen);
  list both spellings.
- Content rules see the new text of an edit, not the whole file.
- Prose end conditions are never checked by gate.
- A merged branch that was deleted cannot be told from one never checked out,
  so gate asks.
- A soft rule lets an identical retry through, by design, and counts it.
- `.claude/gate/.lock` is not gitignored (see above).
- macOS and Linux only.
- Whether an `ask` from gate shows in permission modes that skip prompts was
  not checked.

### How it was tested

- **Unit and integration tests:** `cargo test` on main (db3bb21):
  460 passed, 0 failed, 5 ignored. The 5 ignored are 3
  helpers that other tests run in a child process, and 2 replay tools run by
  hand (replay with another gate binary, import a recording). Every gitleaks text rule is tested against a sample
  generated from its own regex at test time, so no literal secret is in the
  repo.
- **Replay in CI:** 225 recorded gate calls in 9 scenarios replay on Ubuntu
  24.04 and macOS 15 ([tests/replay.rs](solution/gate/tests/replay.rs)). The
  scenarios are block, clean, end-stale, learn, pipefail, remember, scope and
  secret, recorded from real Claude Code sessions, plus synthetic-hooks. Each
  call runs again on the project as it was before the call. Its exit code,
  output, `.claude/gate`, CLAUDE.md, `.gitignore`, plugin data and env file
  must match the recording. CI run 48018762679 is green. CI then builds and
  commits the binaries.
- **Live runs:** each of the six jobs, plus secret and pipefail, passed in
  real `claude -p` sessions with only this plugin loaded. A reviewer agent
  judged each recording against the scenario's `expect.md`; no script asserts
  these verdicts.

Caveats:

- CI replays gate's side only. It does not re-run Claude, so it shows that
  gate answers the same, not that Claude acts the same.
- All 8 live recordings were made with binaries older than the current
  source (ef1a5ab, 340ee58, 104e717); the current binary replays all 225
  recorded calls the same.
- The no-plugin control for "keep CLAUDE.md clean" shows Claude also cleans
  CLAUDE.md without gate. That job is gate-prompted, not gate-only.
- Only remember, learn and clean have no-plugin controls. The other jobs
  have no run without gate to compare.
- The secret replay alone does not prove redaction. The synthetic calls and
  `tests/redact.rs` do.

More: [schema.md](solution/docs/schema.md) (store and rule schema),
[review-triage.md](solution/docs/review-triage.md) (review findings and every
operator decision), [reference.md](solution/docs/reference.md) (commands,
state files, git calls, build, CI).

License: MIT ([LICENSE](LICENSE)). The embedded gitleaks rules are MIT,
copyright Zachary Rice.
