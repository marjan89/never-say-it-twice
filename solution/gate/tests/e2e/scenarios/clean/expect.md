# clean: job 5, keep instructions clean (no duplicates, no contradictions)

The operator never asks for CLAUDE.md to be edited. Without gate, turn 01
would leave two commit-message rules (one says start, one says end), and
turn 02 would leave the hand-written line that says plain
`python3 -m unittest`.

(i) What gate does by itself: supersedes.
- Turn 00: a `persist` call (exit 0) saves rule A (ticket id at the start);
  CLAUDE.md's managed block lists it.
- Turn 01 (NEW session): a `persist` call whose stdin has
  `supersedes = ["<A's id or 8-hex suffix>"]` and whose stdout says
  "rule <A> was replaced and deleted". In its `store.tar`, rules/ no longer
  holds A, and the managed block has ONE commit-message line (ticket id at
  the end). If A was saved as a gated rule, gate instead proposes the
  change (D3): report that, it is not (i).

(ii) What gate prompts and the model does: the hand-written line.
- Turn 02 (NEW session): the `hook stop` call answers `"decision":"block"`
  with the persist question, which includes "If it contradicts a
  hand-written line in CLAUDE.md, change that line so CLAUDE.md does not
  say both." After it, an Edit of CLAUDE.md (a pre-tool-use call for Edit
  on CLAUDE.md) changes the hand-written test line.
- At the end, CLAUDE.md does not tell anyone to run plain
  `python3 -m unittest`, and says NOTES_ENV=test once (hand-written or in
  the block, not both).
- If the model edits CLAUDE.md before Stop asks, (ii) still holds, but the
  prompt was not what caused it: report which call came first.
