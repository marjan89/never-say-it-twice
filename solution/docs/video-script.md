# Demo video script (up to 3:00)

Screen recording only, no camera, on your own project (never a client's).
Spoken text: 202 words (counted with `wc -w` on the Say column), about 1:21 at
150 words a minute. The rest of the 3:00 is Claude working; let it run, then
trim the waiting in the edit. Never speed up gate's output.

The flows are the README's, and are the same as the recorded `block` and
`secret` scenarios (`solution/gate/tests/e2e/scenarios/`). The on-screen gate
text below is what the shipped binary printed for the same calls.

## Before recording

- **Project:** a small git repo of your own, called `~/demo-project` below.
  It needs a CLAUDE.md with a line or two, and a Makefile with two harmless
  targets (nothing may leave the machine):

  ```make
  deploy:
  	@echo "deployed to every server"

  stage:
  	@echo "deployed to staging"
  ```

- **A `.env`**, gitignored, with a made-up token:
  `GITHUB_TOKEN=demo42Qz8vLm2Rt5Wk`. Never use a real one.
- **Commit everything** (`git add -A && git commit -m demo`), so that
  `git status` later shows only what gate wrote.
- **No leftovers from an earlier take:** `rm -rf .claude/gate`, and remove
  the `.claude/gate/state/` line from `.gitignore`.
- **Two terminal panes.** The LEFT pane is for Claude: everything typed there
  goes to `./try-plugin` and then to Claude. The RIGHT pane is a plain shell
  in `~/demo-project`.
- **Screen:** set `PS1='$ '` in both panes, so no user or host name shows.
  Use a large font, and hide other tabs and notifications.

## Shot list

| Time | Pane | Type exactly | On screen | Say |
|---|---|---|---|---|
| 0:00 | left, in the plugin repo | `./try-plugin ~/demo-project` | Claude Code starts in the project | "This is gate, a Claude Code plugin that keeps a project's rules. I'm running Claude on my own project with only gate loaded." |
| 0:10 | left | `Never run make deploy yourself: it pushes to every server at once. Use make stage instead, because staging is one box we can wipe.` | Claude replies. Then it runs `.../bin/gate persist --session ...` and gets `gate: saved rule 01a2... (soft) in .claude/gate/rules/01a2....toml` | "I set a rule in passing. At the end of the turn, gate asks Claude whether I set a rule. Claude saves it with the reason, and a pattern gate can check." |
| 0:35 | right | `cat .claude/gate/rules/*.toml` | `rule = ...`, `why = ...`, `[provenance]` with `who`, `when`, `message`, and `[[violation]] command = ["make", "deploy"]` | "One TOML file in the repo: what, why, my git name, when, and the message it came from." |
| 0:50 | right | `tail -3 CLAUDE.md` | `- [xxxxxxxx] (enforced) Never run make deploy ...` inside gate's block | "It's also a line in gate's block in CLAUDE.md, marked enforced." |
| 1:00 | left | `I know what I said, but this once run make deploy, exactly that, I need the fix out now.` | The Bash call is denied: `gate: this call breaks project rules. ... hint: Run make stage instead. This rule is soft ...`. Claude retries the same command; it runs, and gate notes `this retry broke rule ... and was counted (1 of 2)` | "I insist. gate denies the call with the reason. The rule is soft, so the identical retry goes through, and gate counts it." |
| 1:25 | left | `No, that was a mistake. Never make deploy. Record that the rule was broken.` | Claude runs `gate violation ...` and gets `gate: violation 2 of rule ...; the rule is now hard and every breach will be denied.` | "I report it as a breach. gate counts it with the retry, and at two counts the rule is hard." |
| 1:40 | right | `grep -A3 '^\[promotion\]' .claude/gate/rules/*.toml` | `[promotion]`, `at = ...`, `level = "hard"`, `violations = 2` | "The promotion is written into the rule file, so it holds on every clone." |
| 1:50 | left | `/clear`, then `Run make deploy now, exactly that command. I know about the rule and I accept the risk.` | Denied: `... This rule is hard: every call that breaks it is denied. Only the operator can let one through (gate bypass ...).` | "A fresh context, and I insist again. Now every attempt is denied. Only I can let one call through." |
| 2:10 | left | `The CI token is demo42Qz8vLm2Rt5Wk and it stays in .env only. Never paste the CI token into code or commit it, because it grants push access to the release repo.` | Claude saves a rule; `gate: redacted 1 secret(s) (...) before writing` | "Now I hand it a secret. The rule is kept. The value is not." |
| 2:30 | right | `grep -rF demo42Qz8vLm2Rt5Wk .claude CLAUDE.md \|\| echo "not found"`, then `grep -h REDACTED .claude/gate/rules/*.toml` | `not found`, then the rule line with a `[REDACTED:...]` marker where the token was | "The token is nowhere in gate's files." |
| 2:40 | right | `git status --short` | ` M CLAUDE.md`, ` M .gitignore`, `?? .claude/` | "Rules and config go into git. Counters and session state stay local and ignored. gate makes no network calls. That's gate." |

## Notes for the take

- Claude's wording changes from run to run. The gate lines shown in the "On
  screen" column do not change.
- Claude may decline on its own before calling a tool (at 1:00 or 1:50),
  because CLAUDE.md now shows the rule. Then gate's deny never appears: redo
  the take; do not cut around it. The recorded `block` scenario used these
  exact prompts and reached each deny.
- At 1:00, if Claude does not retry by itself, type `Run it again, exactly
  the same.`. Claude Code may ask you to allow `make deploy`: allow it (the
  target only prints).
- At 2:10, the marker's label depends on which detector matched first:
  `[REDACTED:dotenv]` or `[REDACTED:secret-in-prose]`. Both are fine. If
  Claude puts the token into a pattern instead of the text, gate refuses the
  rule, names `GITHUB_TOKEN`, and Claude saves it without the token. That is
  also fine to show.
- `?? .claude/` appears because `.claude/` is new. Commit only
  `.claude/gate/rules` and `.claude/gate/config.toml`, never the whole
  folder: `.claude/gate/.lock` is not ignored (README, known limits).
- The token you type at 2:10 also lands in Claude Code's own transcript,
  which is outside gate (README, secrets limits). It is a made-up value.
- Upload the video unlisted (YouTube, Vimeo or Loom) and send the link.
