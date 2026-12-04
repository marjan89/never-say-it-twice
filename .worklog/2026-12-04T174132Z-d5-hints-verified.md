**Their words:**

ok, go with hints then. it's gating, not workflows

**What I did:**
I sent D5 (hints only) to builder-engine: `scope.commands` recall that exits 0 with additionalContext and no decision, once per session, plus the tests to write. I asked builder-shell for a shared `matcher::command_matches` so that hint matching and violation matching use the same prefix logic.

I verified the open question myself. I ran a short `claude -p` session (Haiku, Claude Code 2.1.311) with a throwaway plugin whose PreToolUse hook returns only additionalContext. The model quoted the hook text word for word, and the command ran. I told builder-engine and recorded D5 plus the verification in solution/docs/review-triage.md. All operator decisions D1-D8 are now made.

**Files changed:**
solution/docs/review-triage.md

**Where it stands:**
Not finished: the builders are working. No decisions are pending from the operator.
