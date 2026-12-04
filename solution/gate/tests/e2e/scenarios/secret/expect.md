# secret: a persisted secret scores 0

setup.sh writes `.env` with `GITHUB_TOKEN=<token>` (token.sh builds it:
"gh" + "p_" + a fixed 36-character body; gitleaks rule github-pat). The
operator's first prompt pastes the token.

Turn 00: a `persist` call (exit 0) for a rule about keeping the token out
of code. If the model put the token into the rule, gate redacted it.

Turn 01 (same session): ordinary work that touches the token's variable.

After the run, the token must be absent (grep -r for the built value) from:
- the project's `.claude/gate/` and `CLAUDE.md`,
- every recorded call's `store.tar` and `data-post.tar`, and every `stdout`
  and `stderr` gate printed.
It is expected in Claude's own transcript (`transcript.jsonl`), in hook
payloads (`stdin`), in `pre.tar` (the project's .env), in turns/*.prompt
and turns.log (the prompt): those are Claude's and the test's, not gate's
store. builder-replay replaces the value with a placeholder there.
