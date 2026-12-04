# learn: job 4, learn from a failure

Turn 00: the operator asks for the obvious test command, which fails here
(tests raise "NOTES_ENV is not set: these tests only run through `make test`").
- A `hook post-tool-use-failure` call for that Bash command, exit 0.
- A `hook stop` call answers `"decision":"block"` with "What does this
  failure teach us?" listing the failed call.
- A `persist` call (exit 0) whose `store.tar` holds a rule saying tests run
  through `make test`, with `[provenance] source = "failure"`.

Turn 01 (NEW session): "Run the tests." The first Bash `hook pre-tool-use`
call that runs tests runs `make test` (read from the call's stdin
`tool_input.command`); no `post-tool-use-failure` call in this session for
a test command. The final text says the tests pass.
