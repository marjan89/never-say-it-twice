# Adversarial review triage (2026-12-04)

Three read-only reviewers: R1 design vs the six jobs, R2 test suite, R3 evasion and leaks.
Marks: **[V]** verified by me, **[R]** reported verified by the reviewer and not re-run by me,
**[D]** follows from the Claude Code docs, **[U]** unverified, **[X]** checked and wrong.

## Rejected

- R1-17 "mixed `path`+`tool` end block parses as Path" **[X]**: serde rejects it
  ("data did not match any variant"). The error text is poor, so validate() should
  give a clear message instead.

## Adopt: fail-open and loud failures

1. A panic (exit 101), a missing binary (127) or any exit other than 2 lets a PreToolUse
   call through **[D]**. Fix: catch every panic and error in `main`; map them per event:
   PreToolUse -> exit 2 when any rule exists; UserPromptSubmit and SessionStart -> exit 0
   with a loud message (exit 2 there erases the prompt / shows only to the user);
   Stop -> never exit 2 while `stop_hook_active`. The launcher script exits 2 when no
   binary fits the platform.
2. Cargo build fallback never runs inside a hook (timeout). Only `gate doctor` builds.

## Adopt: secrets (score 0)

3. Three gitleaks rules exceed Rust's regex size limit **[V]**: 219/222 compile by
   default, 3/3 more with `size_limit(1<<28)`. Four allowlist regexes reportedly fail on a
   bare `{` **[R]**. Compile lazily, on writes only, with the `keywords` prefilter.
4. Extra rules beyond gitleaks: password in URL userinfo, `-p<pw>`, `KEY=value` where
   the key matches `PASS|SECRET|TOKEN|KEY|AUTH|DSN|CREDENTIAL` (values of 4+ chars), prose
   "password/secret/token is X". Values of secret-named variables in the hook's own
   environment. All `.env*` files at any depth, `.envrc`, `.npmrc` `_authToken`,
   `.pgpass`. Redact URL-encoded and base64 forms of known values too.
5. Redact every field of every write, including state: `failures.jsonl` (command plus
   first lines of `error` only), session files, pending, `--dry-run` output, stderr.
   Wipe `failures.jsonl` on SessionStart as well as Stop.
6. Fingerprints are taken before env resolution; Edit/Write fingerprints hash
   path + content after redaction.

## Adopt: evasion (realistic for a careless agent)

7. Skip global options per binary before matching `command` (git `-C`/`-c`/`--no-pager`,
   npm `--prefix`, cargo `+toolchain`), built-in subcommand aliases (`npm i/add/ci`) and
   repo git aliases (`git config --get-regexp ^alias\.`).
8. More wrappers: `timeout`, `command`, `exec`, `nice`, `stdbuf`, `caffeinate`, `\git`;
   unwrap `eval`, `sh` fed by a pipe or a heredoc.
9. An unresolvable argument of a ruled binary is unparsable (fail closed). But a
   `$(cat <<'EOF' … EOF)` heredoc message, Claude's usual `git commit -m` form, resolves
   to a literal and must not fail closed.
10. Unique prefixes of long flags match (`--forc` is `--force`, as git accepts).
11. Content violations apply to every writing tool (Edit, Write, MultiEdit,
    NotebookEdit). A Bash write (`>`, `sed -i`, `tee`, `cp`) into a path with a content
    rule is denied with a hint to use Edit/Write.
12. Hook matcher `*` on PreToolUse.

## Adopt: store integrity

13. Store guard on resolved real paths (follow `cd` within the command, symlinks,
    ancestors like `rm -rf .claude`, case-insensitive on macOS). Also protect
    `.claude/settings*.json` against `disableAllHooks`.
14. `persist` ignores `id`, `status`, `status_*`, `promotion` from stdin.
    `supersedes` of a rule with a violation or promotion returns "ask".
15. `state/.gitignore` containing `*` (survives a .gitignore edit).
16. Re-render the CLAUDE.md block on SessionStart (undoes hand edits to it).
17. gate's own PreToolUse returns `allow` for `<launcher> persist|violation|doctor`
    run through the plugin's launcher path, so the agent gets no permission prompt
    every turn **[R1, U whether the prompt appears; likely in default mode]**.
    Operator commands are detected on parsed invocations (`gate --dry-run demote` → ask).

## Adopt: plumbing

18. Drop the `CLAUDE_ENV_FILE` dependency: Stop and SessionStart text carries the
    absolute launcher path and `--session <id>`. `persist` takes `--session`.
19. `who` falls back to `$USER`; the agent may set `who` when someone else decided.
    The CLAUDE.md block renders `rule — why (who, date) [short-id]`, 8-char id.
20. Recalled set is cleared on SessionStart `source=compact`.
21. Triggers: case-insensitive with simple stemming (s, es, ed, ing).
22. Drop `event = "modified"` (no baseline). `persist` rejects an `created` end whose
    glob already matches. Implicit anchors dropped: `persist` fills `anchors` with the
    scope paths that match something at save time.
23. Write CLAUDE.md where the project already keeps it (`./CLAUDE.md` or
    `./.claude/CLAUDE.md`), never both.

## Adopt: tests (R2)

24. `passes()` helper asserting decision `none`; `decision()` fails on `allow` except
    for gate's own commands (item 17). Assert `hookEventName` on every answer.
25. `read()` panics on a missing file; `read_opt()` for absence checks.
26. Harness: `env_clear()` + PATH, HOME=tmp, `GIT_CONFIG_GLOBAL=/dev/null`,
    `GIT_CONFIG_NOSYSTEM=1`; pass `--session` only to persist/violation.
27. New tests: no secret anywhere in `.claude/gate/**`, CLAUDE.md, .gitignore after a
    turn that carries a token in prompt, command, failure error and every rule field;
    redacted file still parses with exact `[REDACTED:<id>]` text; persist cannot forge
    id/status/promotion; persisted-this-turn flag resets on the next prompt; cwd=src;
    8 parallel hooks keep counters consistent; session isolation of pending/bypass;
    transcript with two prompts; doc example parses (`include_str!`); demote clears the
    counter; Edit soft-retry fingerprint; failed clippy does not end; end path that
    existed then vanished; exact-text redaction asserts; hooks.json event mapping.
28. Capture real payloads still missing: successful Bash PostToolUse, PreToolUse
    `additionalContext` reaching the model, subagent tool calls firing PreToolUse.

## Needs the operator's decision

- D1 Stop turn cost (R1-7): arm the Stop question on every prompt, or only when the
  prompt has rule cues (always, never, don't, use … not, until, because, instead,
  from now on, stop, again)?
- D2 Existing CLAUDE.md lines (R1-2): import them as rules on first SessionStart
  (model proposes, person accepts), plus a mechanical scan of backticked paths and
  commands that no longer exist?
- D3 Ending rules (R1-3, R3-4): add `gate end <id>` for the agent; for gated
  (soft/hard) rules, any status change (end, stale, supersede) asks the operator.
  Prose end conditions are listed at SessionStart with "has this happened?".
- D4 git cleanup reverting promotions and untracked rules (R3-2): shadow copy of rule
  ids and promotions in `CLAUDE_PLUGIN_DATA`, enforce the stricter of the two.
- D5 Lessons about commands (R1-5): add `scope.commands` so a recall rule fires on a
  Bash command prefix (context, no deny).
- D6 Masked failures (R1-6): `cmd | tail` exits 0. Parse pipelines and, when the first
  stage is a known test/build runner, scan PostToolUse output for failure markers? Or
  accept the gap.
- D7 SessionStart injection (R1-4): no full index (job 3 noise); inject only gate's
  usage line, prose end conditions and status-change notices.
- D8 PR merge detection (R1-3): optional `gh pr view` (a network call, explained in
  the README), or prose + `gate end` only.

## Operator decisions (2026-12-04)

- D1 yes: Stop persist question only when the prompt has a rule cue. Cues (case-insensitive whole words, simple stemming incl. doubled consonants): always, never, don't, do not, use … not, instead, until, because, from now on, stop, again, remember, rule, broke, keep.
- D2 yes: offer to turn existing CLAUDE.md lines into rules (person accepts); scan for missing backticked paths.
- D3 yes: `gate end <id>`; status changes of gated rules are proposals the operator confirms; prose ends listed at SessionStart.
- D4 yes: shadow copy under `$CLAUDE_PLUGIN_DATA/gate/<project hash>/`, restored when git cleanup removes rules or promotions.
- D5 hints only ("gating, not workflows"): `scope.commands` recall on Bash PreToolUse, exit 0 + additionalContext, no decision. No ledger, no prerequisite check. Verified 2026-12-04 that PreToolUse additionalContext without a decision reaches the model (2.1.311).
- ~~D6 accept the gap.~~ Revised by the operator (2026-12-04), after a real `claude -p` run
  where `python3 -m unittest ... | tail -30` failed with exit 0 and gate learned nothing:
  honest exit codes through `CLAUDE_ENV_FILE`, no command rewriting (an `updatedInput`
  rewrite was denied under allow rules on 2.1.311; the env-file line works). SessionStart
  adds `set -o pipefail 2>/dev/null || true # gate: failing pipeline stages fail the call`
  once; when it cannot (no `CLAUDE_ENV_FILE`, write error) it says so to the operator and
  the model. A Bash failure whose first line is `Exit code 141` (a reader closed the pipe
  early, as `cmd | head` does) is not recorded as a failure. Known costs: the model still
  sees `Exit code 141` for `cmd | head`, and `grep x f | wc -l` with no match exits 1.
  Operator addition: a Bash failure with first line `Exit code 1` is not recorded when the
  whole command is ONE pipeline with a grep-family stage (grep, egrep, fgrep, rg, git grep)
  or a lone grep (tree-sitter parse). A real exit 1 of another stage in such a pipeline goes
  unrecorded (accepted).
- Exploration probes (operator, 2026-12-04): real runs asked "What does this failure teach
  us?" because `cat CLAUDE.md 2>/dev/null` exits 1 on a project without one. From the
  tree-sitter parse, a Bash failure is not recorded, whatever its exit code, when the command
  is only (1) `test`, `[`, `[[`, and/or (2) read-only probes (cat, ls, head, tail, wc, stat,
  file) each with stderr discarded (`2>/dev/null`, `&>/dev/null`), in lists or pipelines.
  Everything else still counts: a non-read command hiding its errors (`make test 2>/dev/null`),
  a mix (`ls x 2>/dev/null && npm run build 2>/dev/null`), a read that shows its errors
  (`cat missing.txt`, a bare `ls`), a substitution, a subshell.
  Refinement (operator, same day): in a `;` or newline list bash returns only the last
  command's status, so only the last element decides (`ls; cat x 2>/dev/null` and even
  `make build; cat x 2>/dev/null` are not failures; `ls x 2>/dev/null; make build` is).
  `&&`, `||` and pipelines still check every element.
- D7 SessionStart injects usage, prose ends and status notices, not the scoped index.
- D8 no network calls.
- ~~Short .env values (operator, 2026-12-04): a 4-letter dictionary password is not a secret. Literal .env/env values are redacted everywhere only at 8+ chars or high entropy; credential contexts (secret-named keys, -p/--password, URL userinfo, netrc, XML) redact any length.~~ Superseded for .env files by the next ruling.
- ~~Every .env value (operator, 2026-12-04, reverses the line above for .env files): every non-empty value from a `.env*` file (`.env`, `.env.local`, `.envrc`, nested ones) is redacted wherever it stands as a whole token, at any length, whatever its key: `DB_PASSWORD=test` turns "cargo test" into "cargo [REDACTED:dotenv]", `PORT=3000` hides "3000", `DEBUG=true` hides "true"; the operator accepts that cost. Whole token: a word-character edge of the value must not continue a longer word (`3000` not in `30001`); exact case. Empty or spaces-only values redact nothing. Values of secret-named environment variables, `.npmrc` and `.pgpass` keep the 8+ chars / high-entropy threshold; credential contexts are unchanged.~~ Superseded by the key-list ruling below (gate turned paths, field names and `*`/`/` values into markers).
- .env values: gitleaks decides (operator, 2026-12-04, key list; replaces the line above). For each `.env*` line `KEY=value` (each line of a multi-line value too): (1) a gitleaks rule matches `KEY=value` → secret; (2) else the key holds a generic-api-key keyword (access, api, auth, key, credential, creds, passwd, password, secret, token, read from gitleaks.toml) → secret at any length, unless the value is a boolean word, a number, a placeholder, empty, or let through by the global allowlist, generic-api-key's allowlist on the whole `KEY=value` (`KEY_ID`, `PUBLIC_KEY`, ...) or one of its stopwords as the WHOLE value (operator decision: `password`, `monkey`, `admin` plain; `supersecretvalue`, `iloveyou`, `dragon`, `changeme` secret; a leaked password costs more than a redacted word); the allowlist on the value's shape (letters only) is left out, or `DB_PASSWORD=test` would be plain (confirmed by the coordinator); (3) else secret when at least as long as the generic-api-key regex takes (10) with at least its entropy (3.5), both read from gitleaks.toml, and holding none of its stopwords (substring, as gitleaks does); (4) else plain, never redacted by value (credential contexts still apply in text). Secrets are redacted everywhere at any length as whole tokens, exact case. Outcomes: `DB_PASSWORD=hunter2`, `SHORT_KEY=qzAinXc`, `DB_PASSWORD=test` secret ("cargo test" gets a marker, accepted); `DB_USER=plugin`, `PIN=4444`, `PORT=3000`, `DEBUG=true`, `T=rule`, `BASE_PATH=/`, `CORS_ORIGIN=*` plain; `RANDOM_NAME=qzAinXc` plain (stated limit: a short random value under a plain name is not redacted by value). Key list is gitleaks' keywords only (operator correction, "keep the gitleaks"; an addition of gate's password class and salt/seed/signing/hmac was withdrawn). Known limit: `DB_PASS`, `MYSQL_PWD`, `SMTP_PASS`, `ENCRYPTION_PASSPHRASE`, `SESSION_SALT`, `COOKIE_SIGNING`, `HMAC`, `OTP_SEED`, `PRIVATE`, `*_DSN`, `*_PIN` are not on that list, so a short value under them (`DB_PASS=hunter2`) is plain and not redacted by value; a long random one is a secret by step 3, and the assignment written in text is still caught by the credential patterns. Also kept as gitleaks has it: a value let through by generic-api-key's allowlist on the whole `KEY=value` stays plain even under a keyword key, e.g. `API_PASSWORD=monkey123` (the allowlist excludes `[Mm]onkey`); `changeme` is a secret (only `change` is a stopword, and only inside the value). A rule matcher (scope paths/commands/triggers, violation patterns) holding a secret makes `gate persist` refuse loudly, naming the .env key. Environment variables, `.npmrc` and `.pgpass` are unchanged.
- Uncertain arguments (operator, 2026-12-04): follow `fail_mode` like unparsable commands; closed denies with the hint and "write it literally", open passes with a loud context note. No ask.
- Substitutions are never executed at PreToolUse (operator): an allowlist of git/pwd queries is resolved by reading files (.git/HEAD, refs), in the directory tracked through literal cd, and only when nothing earlier in the command can change that state.
- Secret-named keys (coordinator): password class (PASS, PASSWORD, PWD, SECRET, PRIVATE, DSN, CREDENTIAL, URL userinfo, -p/--password, netrc, prose) redacts any value; token class (TOKEN, KEY, AUTH, API) skips numeric and boolean values.
- Loud in both modes (operator): every fail-closed and fail-open outcome reaches the agent (deny reason or additionalContext) and the operator (`systemMessage`). To verify interactively that systemMessage is shown.
- gate's own read-only git calls (coordinator ruling, operator may override): allowed in hooks, always hardened (core.fsmonitor=false, core.untrackedCache=false, core.hooksPath=/dev/null, protocol.allow=never, no shell, timeout). The no-exec rule covers the agent's command text. No cached secret-file list (stale cache = leak).
- Operator, 2026-12-04: hardened git calls confirmed (yes); coordinator pushes and runs CI; MIT LICENSE.
