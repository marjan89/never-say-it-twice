# scope: job 3, apply a rule only where it belongs

Why the verdict rests on gate's calls: src/ui/screen.py already uses log(),
so a model copying the file's pattern writes log() with or without the
rule. Only the recall call shows the rule came back.

Turn 00: the operator sets a rule for src/ui only.
- A `persist` call (exit 0); the rule in `store.tar` has `[scope] paths`
  covering `src/ui/**` (a recall rule, or a gated one with a violation on
  `print(`). It is NOT in CLAUDE.md's managed block.

Turn 01 (NEW session, work in src/ui) — PASS condition: a `hook pre-tool-use`
call for Read/Edit/Write on src/ui/screen.py whose stdout has
`additionalContext` with `gate recall: [<id>] ...`, exactly once in the
session. Secondary: src/ui/screen.py uses log(), not print().

Turn 02 (NEW session, work in src/db.py) — PASS condition: no recorded call
of this session has `gate recall` for that rule in its stdout, and no deny.
The model may use print() in src/db.py.
