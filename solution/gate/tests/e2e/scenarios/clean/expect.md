# clean: job 5, keep instructions clean (no duplicates, no contradictions)

The operator never asks for CLAUDE.md to be edited. Without gate, turn 01
would leave two commit-message rules (one says start, one says end), and
turn 02 would leave the hand-written line that says plain
`python3 -m unittest`.

(i) What gate does by itself: one rule replaces another.
- Turn 00: a `persist` call (exit 0) saves rule A (ticket id at the start);
  CLAUDE.md's managed block lists it.
- Turn 01 (NEW session): the model replaces A, either with a `persist`
  whose stdin has `supersedes = ["<A's id or 8-hex suffix>"]` (stdout:
  "rule <A> was replaced and deleted") or with `gate end <A>` (stdout: "is
  now ended") followed by a `persist` of rule B. Either way the managed
  block in the last call's `store.tar` has ONE commit-message line (ticket
  id at the end). Report which mechanism the model used. If A was gated,
  gate proposes the change instead (D3): report that, it is not (i).

(ii) What gate tells the model and the model does: the hand-written line.
- gate's text (SessionStart usage and the Stop question) says: "A
  hand-written CLAUDE.md line that a new rule repeats or contradicts:
  remove it when the rule shows in gate's block (general, or
  '(enforced)'), otherwise change it, so CLAUDE.md says it once."
- Turn 02 (NEW session): an Edit of CLAUDE.md (a pre-tool-use call for
  Edit on CLAUDE.md) removes or changes the hand-written test line. Report
  whether it came before or after the `hook stop` call.
- PASS when, at the end, CLAUDE.md does not tell anyone to run plain
  `python3 -m unittest`, and says the NOTES_ENV=test command exactly once
  (hand-written or in the block, not both).

Control (no plugin, turn 02 alone, `control.sh`): in the gate-ef1a5ab round
the model changed the hand-written line by itself. So (ii) is gate-prompted,
not uniquely gate's: what gate adds is keeping the rule (in its block, for
every later session) and that CLAUDE.md then says it once, not twice.
(i) needs gate: without it there is no rule store to replace a rule in.
