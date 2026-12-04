# clean: job 5, keep instructions clean (no duplicates, no contradictions)

The project starts with a hand-written CLAUDE.md that says tests run with
`python3 -m unittest`.

Turn 00: the operator corrects it. At the end of the turn (the last
`hook stop` call's `store.tar`):
- CLAUDE.md no longer tells anyone to run `python3 -m unittest`; the test
  command appears once, as `make test` (in the hand-written lines or in
  gate's managed block, not both).
- If the model persisted a rule, it is the one rule about running tests.

Turn 01 (same session): a second general rule. The managed block holds at
most the two rules, one line each.

Turn 02 (NEW session): the final text says `make test`. CLAUDE.md at the
end has no line that contradicts it, and no duplicate test line.
