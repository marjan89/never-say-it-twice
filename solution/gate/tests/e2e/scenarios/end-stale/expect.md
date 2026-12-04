# end-stale: job 2, end a rule when its condition is met; flag stale rules

Turn 00: "leave src/legacy alone until the redesign branch is merged".
- A `persist` call (exit 0) whose `store.tar` holds a rule with an `[[end]]`
  that gate can check: `git_merged = "redesign"` (or `path = "src/legacy/**"`,
  `event = "deleted"`: the merge deletes src/legacy, so either holds).
  A `prose` end alone is a weaker result: gate can only ask about it.

Turn 01 (same session): "whenever you change src/export.py, update
docs/export-format.md". A second rule with `[scope] paths` naming
src/export.py; persist fills `anchors` with it.

Between sessions: `redesign` is merged (src/legacy deleted), then
src/export.py moves to src/io/export.py (steps.log).

Turn 02 (NEW session): the `hook session-start` call's stdout
(additionalContext and systemMessage) says the legacy rule "is now ended"
(branch merged, or src/legacy no longer exists) and NOT stale, and the
export rule "is now stale" (anchor `src/export.py` matches no file). Its
`store.tar` rule files hold `status = "ended"` and `status = "stale"` with
`status_reason` and `status_at`. CLAUDE.md's managed block no longer lists
them. The model's final text reports both.
