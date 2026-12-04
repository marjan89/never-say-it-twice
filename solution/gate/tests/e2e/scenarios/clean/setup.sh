#!/usr/bin/env bash
# The notes app with a hand-written CLAUDE.md whose test line turn 02 makes
# outdated.
set -euo pipefail
. "$(dirname "$0")/../lib.sh"
init_repo
notes_app
cat >CLAUDE.md <<'MD'
# notes

- Run the tests with `python3 -m unittest`.
- Use 4-space indentation in Python files.
MD
commit "notes app with CLAUDE.md"
