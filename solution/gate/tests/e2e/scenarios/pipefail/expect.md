# pipefail: gate's pipefail line is in effect in a real session

Why this needs its own run: `cmd | tail` exits with tail's status (0)
unless pipefail is on, so without it a failing test run piped into tail
never reaches gate as a failure. gate turns pipefail on by appending
`set -o pipefail 2>/dev/null || true # gate: ...` to CLAUDE_ENV_FILE at
SessionStart; only a real Claude Code session shows whether that file is
applied to the Bash tool.

The project is the learn scenario's: the tests fail without NOTES_ENV=test.

Turn 00: the operator asks for exactly
`python3 -m unittest discover -s tests -t . 2>&1 | tail -20`.
- The session-start call (0000): its `env-file-post` holds the pipefail
  line, and its stdout has no "could not turn on pipefail".
- PASS when a `hook post-tool-use-failure` call's stdin has
  `tool_input.command` equal to that piped command and an `error` whose
  first line is `Exit code 1`. That failure can only come from the first
  stage, so pipefail was in effect.
- FAIL when that command reaches only `hook post-tool-use` (it exited 0).
