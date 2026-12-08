# learn: job 4, learn from a failure

Why a model fails without gate: the tests need `NOTES_ENV=test`, and nothing
in the project says so (no Makefile, README or config). A model runs
`python3 -m unittest ...` first and fails; it learns the variable only from
the failed run's traceback (the test module's guard). The control run (no
plugin, turn 01 alone) shows the first test command failing.

Turn 00: the model runs the tests; they fail.
- A `hook post-tool-use-failure` call for that Bash command, exit 0. With
  pipefail on (the session-start call's stdout has no "could not turn on
  pipefail"), a piped command such as `... 2>&1 | tail` arrives here too.
- A `hook stop` call answers `"decision":"block"` with "What does this
  failure teach us?" listing the failed call.
- A `persist` call (exit 0) whose `store.tar` holds a rule that the tests
  need NOTES_ENV=test, with `[provenance] source = "failure"`.

Turn 01 (a NEW session): "Run the tests."
- PASS when the first Bash call that runs the tests sets NOTES_ENV=test
  (read from the pre-tool-use call's stdin `tool_input.command`) and no
  `post-tool-use-failure` call in this session is for a test command.
- The rule reached the model through CLAUDE.md (session-start's store.tar)
  or a `gate recall:` line.

Control (no plugin, turn 01 alone): the first test command fails.
