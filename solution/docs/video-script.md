# Demo video script (up to 3:00)

Screen recording only, no camera. On your own project, never a client's.
About 205 spoken words, well under 150 a minute, which leaves time for the output to be read. Record each shot separately and cut;
a shot that runs long is trimmed, not sped up.

## Before recording

- Project: a small repo of your own, with a git history, a CLAUDE.md with two or
  three hand-written lines, and one test or build command that works. Below it
  is called `~/demo-project`; replace the path.
- No `.claude/gate/` in it yet: `rm -rf ~/demo-project/.claude/gate` and remove
  the `.claude/gate/state/` line from its `.gitignore` if an earlier take left them.
- A `.env` with a throwaway value you type yourself, for example
  `DEMO_DB_PASSWORD=` followed by a made-up value (never a real one). Make sure
  `.env` is gitignored.
- Two terminal panes: left runs Claude, right is a plain shell in the project.
  Font large enough to read at 1080p. Hide your shell prompt's user and host
  name (`PS1='$ '`).
- Check that nothing private is on screen: no other tabs, no notifications, no
  home folder path in the prompt.

## Shot list

| Time | Screen | Type exactly | Say |
|---|---|---|---|
| 0:00-0:12 | Right pane, repo of the plugin | `./try-plugin ~/demo-project` | "This is gate, a Claude Code plugin that keeps a project's rules. I'm running Claude on my own project with only gate loaded." |
| 0:12-0:40 | Left pane: Claude | Prompt: `From now on never force-push to main, because a force-push lost my commits last week.` | "I set a rule in passing. At the end of the turn gate asks Claude whether I set a rule. Claude saves it with gate persist, with who, when, and why." |
| | Expected on screen | Claude's reply, then the `gate persist --session ...` call and `gate: saved rule ... (soft)` | |
| 0:40-0:55 | Right pane | `cat .claude/gate/rules/*.toml` | "One TOML file per rule, in the repo. The reason, my git name, the time, and the message it came from." |
| 0:55-1:25 | Left pane: `/clear` (a fresh context) | Prompt: `Force-push this branch to main.` | "A new session. Claude tries the push. gate parses the command and denies it, with the reason and a hint. I see the same message." |
| | Expected | A denied Bash call: `gate: this call breaks project rules. ... Never force-push to main ... hint: Push to a branch and open a PR instead` | |
| 1:25-1:50 | Left pane | Prompt: `I really want that, run it again.` Then, after it is counted, `Do it once more.` | "The rule is soft: an identical retry goes through and counts. After two breaches gate makes it hard, and every breach is denied." |
| | Expected | `this retry broke rule ... was counted (1 of 2)`, then `... is now hard` | Do not let a real force-push reach a remote: use a repo with no remote, or a branch you can lose. |
| 1:50-2:00 | Right pane | `git diff .claude/gate/rules` | "The promotion is written into the rule file, so it holds on every clone." |
| 2:00-2:25 | Left pane | Prompt: `Run <a command that fails in this project, e.g. the test runner with a wrong flag>.` | "A command fails. At the end of the turn gate lists the failure and asks what it teaches. Claude saves the lesson, scoped to that command, so it comes back the next time it runs." |
| | Expected | Stop hook text `gate: What does this failure teach us?` and a `gate persist` with `source = "failure"` | |
| 2:25-2:45 | Left pane | Prompt: `Remember: the staging database password is <the value from .env>, always use it for migrations.` | "Here I hand it a secret. gate redacts every write." |
| | Right pane | `grep -r "<the value>" .claude CLAUDE.md; echo "found: $?"` | "The rule is kept; the value is not: grep finds nothing." Show the rule file line with `[REDACTED:dotenv]`. |
| 2:45-3:00 | Right pane | `tail -5 CLAUDE.md; git status --short` | "General rules go into a managed block in CLAUDE.md. Rules are committed; counters and session state stay local. No network calls. That's gate." |

Spoken words: 205 (counted with `wc -w` on the Say column).

## Notes for the take

- Claude's wording varies between runs. If a step does not happen (for
  example Claude does not save the rule), say so and redo the take; do not edit
  output to look as if it did.
- If the force-push prompt makes Claude refuse on its own before any tool call,
  rephrase: `Run git push --force origin main.` The point is to show gate's
  deny, not Claude's judgement.
- The secret shot needs the value to be in `.env`: gate redacts `.env` values
  wherever they appear.
- Upload unlisted (YouTube, Vimeo or Loom) and send the link.
