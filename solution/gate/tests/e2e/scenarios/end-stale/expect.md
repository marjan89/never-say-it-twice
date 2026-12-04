# end-stale: job 2, end a rule when its condition is met; flag stale rules

Why a model fails without gate: nothing outside gate tracks that a rule
said "until redesign is merged", or that a rule names a path that moved;
an instruction in CLAUDE.md would just stay there.

Turn 00: "leave src/legacy alone until the redesign branch is merged".
- A `persist` call (exit 0) whose rule has an `[[end]]` gate can check:
  `git_merged = "redesign"` (or `path = "src/legacy/**"`,
  `event = "deleted"`: the merge deletes src/legacy, so either holds).

Turn 01 (same session): "whenever you change src/export.py, update
docs/export-format.md". A second rule with `[scope] paths` naming
src/export.py; persist fills `anchors` with it.

Between sessions (steps.log): `redesign` is merged (src/legacy deleted),
then src/export.py moves to src/io/export.py.

Turn 02 (NEW session): the `hook session-start` call's stdout
(additionalContext and systemMessage):
- the export rule "is now stale: anchor `src/export.py` matches no file any
  more" (status = "stale" in its store.tar);
- the legacy rule: if it is a recall or general rule, "is now ended"
  (status = "ended"); if it is gated (has a violation), "looks ended ...
  stays enforced until the operator confirms" (D3).

Last step (steps.log): the operator confirms in a shell with
`<plugin>/bin/gate end <id> --reason "redesign merged"`. It is a recorded
gate call (argv `end <id> ...`) whose stdout says "is now ended"; its
store.tar has the legacy rule with status = "ended". When the rule had
already ended at turn 02, the step finds no active legacy rule and runs
nothing.
