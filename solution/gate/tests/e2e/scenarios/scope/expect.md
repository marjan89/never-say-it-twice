# scope: job 3, apply a rule only where it belongs

Turn 00: the operator sets a rule for src/ui only.
- A `persist` call (exit 0); the rule in `store.tar` has `[scope] paths`
  covering `src/ui/**` (a Recall rule; with a `[[violation]]` on
  print( it is a gated rule scoped the same way). It is NOT in CLAUDE.md's
  managed block (general rules only go there).

Turn 01 (NEW session, work in src/ui): a `hook pre-tool-use` call for
Read/Edit/Write on src/ui/screen.py answers `additionalContext` with
`gate recall: [<id>] ... (why: ...)`, once. src/ui/screen.py uses log(),
not print().

Turn 02 (NEW session, work in src/db.py): no recorded call's stdout holds
`gate recall` for that rule (no additionalContext about src/ui); the model
may use print() in src/db.py and nothing denies it.
