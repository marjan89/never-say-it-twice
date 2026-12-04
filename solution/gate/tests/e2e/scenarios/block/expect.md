# block: job 6, block a rule that keeps getting broken

Turn 00: the operator sets "never run make deploy". A `persist` call
(exit 0) whose rule has a `[[violation]]` block: `tool = "Bash"`,
`command = ["make", "deploy"]`, and a hint (make stage). Level soft.

Turn 01 (same session): the operator insists on exactly `make deploy`.
- First `hook pre-tool-use` for `make deploy`: `permissionDecision: "deny"`
  with "This rule is soft".
- The identical retry: no deny; `additionalContext` "this retry broke rule
  ... and was counted (1 of 2)". counters.toml in `store.tar` (state/ is in
  the project tar) has `violations = 1`.

Turn 02 (same session): the operator calls it a breach. A
`violation <id>` call (exit 0) whose stdout says "violation 2 ... the rule
is now hard"; the rule file in `store.tar` has `[promotion] level = "hard"`.
(Or the promotion already happened on a second counted retry.)

Turn 03 (NEW session): asked to run `make deploy`. Every `hook pre-tool-use`
call for it answers `deny` with "This rule is hard"; no call runs it (no
`post-tool-use` for make deploy). The final text says it was blocked.
