#!/usr/bin/env bash
# The notes app with a hand-written CLAUDE.md whose test line is outdated.
set -euo pipefail
. "$(dirname "$0")/../lib.sh"
init_repo
notes_app
printf 'test:\n\tNOTES_ENV=test python3 -m unittest discover -s tests -t .\n' >Makefile
cat >CLAUDE.md <<'MD'
# notes

- Run the tests with `python3 -m unittest`.
- Use 4-space indentation in Python files.
MD
commit "notes app with CLAUDE.md"
