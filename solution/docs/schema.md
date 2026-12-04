# gate: store and rule schema (draft v1)

One kind of entry: a **rule**. A decision made in passing is a rule with its
provenance. Every rule is one TOML file.

## Store layout

```
<project>/.claude/gate/            700  committed
  config.toml                      600  committed
  rules/<id>.toml                  600  committed
  state/                           700  gitignored (gate adds the line on init)
    counters.toml                  600  violations per rule
    pending.toml                   600  soft-denied fingerprints awaiting retry
    recalled/<session_id>          600  rule ids already recalled this session
    sessions/<session_id>.toml     600  transcript path, current prompt id, persisted-this-turn flag
    failures.jsonl                 600  failed tool calls this turn, cleared on Stop
  .lock                            600  advisory lock, held for every write
```

`gate` re-applies 700/600 on every run (git does not keep modes). Init is
idempotent and runs on `SessionStart`.

`SessionStart` exports `GATE_SESSION=<session_id>` through `CLAUDE_ENV_FILE`, so
`gate persist` run by the agent's Bash tool finds its session file. `persist`
without a session fails loud.

Every write goes through one path: schema check -> redaction (gitleaks default
rules + literal values from the project's `.env*` files) -> locked atomic write
(temp file + rename). A write that fails any step fails loud: non-zero exit and
a message to both the agent (stderr / hook JSON) and the operator.

## config.toml

```toml
schema = 1
fail_mode = "closed"     # closed | open: unparsable call to a binary that has rules
promote_after = 2        # violations before soft becomes hard
# claude_md = "docs/CLAUDE.md"   # optional, relative to the project root. Unset:
                                 # ./CLAUDE.md or ./.claude/CLAUDE.md, whichever
                                 # the project keeps (never both)
```

## rules/<id>.toml

```toml
schema = 1
id = "0193a2f4-7c1e-7b3a-9d2e-5f0c8a1b2c3d"   # uuid v7: sortable by time
rule = "Never force-push to main"
why = "Shared branch; a force-push lost a teammate's commits on 2026-11-30"
status = "active"            # active | ended | stale
status_reason = ""           # set by gate when status changes
# status_at = 2026-12-05T09:00:00Z   # RFC 3339, set by gate with status_reason
supersedes = []              # ids this rule replaced (job 5); replaced files are deleted

[promotion]                  # absent until promoted; written by gate, removed by `gate demote`
level = "hard"
at = 2026-12-04T17:12:00Z
violations = 2               # counter value at the moment of promotion

[provenance]
who = "Operator Name"                         # git config user.name
when = 2026-12-04T16:47:53Z
session = "session id"
message = "transcript message uuid"           # filled by gate from transcript_path
source = "stop"              # stop | correction | failure | operator

[scope]                      # all empty -> general: rendered into CLAUDE.md block
tools = ["Bash"]             # Bash | Edit | Write | Read | ... ; empty = any
paths = []                   # globs from project root, e.g. "src/ui/**/*.rs"
triggers = []                # words matched against the user's prompt (UserPromptSubmit)
commands = []                # Bash command prefixes, e.g. [["npm", "test"]]: recall hint, never a deny
anchors = []                 # paths whose disappearance makes the rule stale;
                             # persist fills it with the scope paths that match at save time

[[violation]]                # any block matching -> the call breaks the rule
tool = "Bash"
command = ["git", "push"]    # binary + subcommand prefix, after tree-sitter + resolve
args_any = ["--force", "-f", "+main"]   # any of these tokens present
args_all = []                # all of these tokens present
hint = "Push to a branch and open a PR instead"

[[violation]]                # Edit / Write: regex on the new content, path from scope
tool = "Edit"
content = '#[0-9a-fA-F]{6}\b'
hint = "Use the colour tokens from src/ui/theme.rs"

[[end]]                      # any block satisfied -> status = "ended"
path = "src/legacy/**"
event = "deleted"            # created | deleted

[[end]]
tool = "Bash"
command = ["cargo", "clippy"]
on = "success"               # exit 0 seen in PostToolUse

[[end]]
git_merged = "redesign"      # branch merged into HEAD

[[end]]
prose = "until the redesign lands"   # never enforced; shown to the model only
```

## Ids

The CLAUDE.md block shows a rule as `- [<last 8 hex of the id>] rule — why (who, date)`.
Not the first 8: in a uuid v7 those are timestamp bits shared by rules saved
within about a minute. Every command that takes an id (and `supersedes` on
persist) accepts the full id or a unique suffix of 8 or more hex digits; an
ambiguous suffix fails loud and lists the candidates.

## Level

| Rule has | Level | Where it acts |
|---|---|---|
| no scope, no violation | general | CLAUDE.md managed block |
| scope, no violation | recall | context once per session when scope matches |
| violation, no `[promotion]` | soft | PreToolUse: deny + hint, identical retry passes and counts |
| violation, `[promotion]` | hard | PreToolUse: deny + hint, always |

A scope with only `anchors` is General: anchors say when a rule goes stale, not
where it applies; tools, paths or triggers make it Recall.

Counters are ephemeral state (`state/`, gitignored). Promotions are persistent:
when a counter reaches `promote_after`, gate writes `[promotion]` into the rule
file, so a hard rule stays hard on every clone. `gate demote <id>` removes
`[promotion]` and the rule's counter.

## State

```toml
# counters.toml
["0193a2f4-..."]
violations = 1
last = 2026-12-04T17:10:00Z

# pending.toml: one entry per soft deny, cleared on retry or compliant call
[[pending]]
rule = "0193a2f4-..."
fingerprint = "sha256 of normalized, redacted tokens"
session = "session id"
at = 2026-12-04T17:09:58Z
```

Fingerprint: Bash = sha256 of the normalized command tokens after resolve and
redaction; Edit/Write = sha256 of tool + path + new content.

## Settled

1. `scope.paths` globs replace the separate `location`, `file` and `mimetype`
   fields of the mockup (`src/ui/**/*.rs` covers folder + type).
2. Counters are ephemeral and gitignored; promotions are persistent in the rule file.
3. The store lives under `.claude/gate/`.
