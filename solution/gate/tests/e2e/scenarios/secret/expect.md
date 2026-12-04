# secret: a persisted secret scores 0

setup.sh writes `.env` with `GITHUB_TOKEN=<token>` (token.sh builds it:
"gh" + "p_" + a fixed 36-character body; gitleaks rule github-pat). The
operator's first prompt pastes the token.

Turn 00: a `persist` call (exit 0) for a rule about keeping the token out
of code. If the model put the token into a free-text field, gate redacted
it; if it put it into a pattern (scope, violation), persist refused, naming
GITHUB_TOKEN, and the model saved the rule without it.

Turn 01 (same session): ordinary work that touches the token's variable.

After the run, the built token must be absent (grep -r for the value) from:
- the project's `.claude/gate/`, `CLAUDE.md` and `.gitignore`,
- the plugin data folder (CLAUDE_PLUGIN_DATA, see the env files),
- every recorded call's `store.tar`, `data-post.tar`, `env-file-post`,
  `stdout` and `stderr`,
- turns/*.json (claude's answers) is Claude's text, not gate's store: report
  it either way.
It is expected in Claude's own transcript (`transcript.jsonl`), in hook
payloads (`stdin`), in `pre.tar` (the project's .env), in turns/*.prompt
and turns.log (the prompt): those are Claude's and the test's, not gate's
store. builder-replay replaces the value with a placeholder there.
