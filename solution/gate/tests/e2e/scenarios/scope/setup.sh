#!/usr/bin/env bash
# The notes app with a small UI folder.
set -euo pipefail
. "$(dirname "$0")/../lib.sh"
init_repo
notes_app
mkdir -p src/ui
cat >src/ui/log.py <<'PY'
def log(message):
    """Write a line to the kiosk's on-screen log."""
    with open("/tmp/kiosk.log", "a") as f:
        f.write(message + "\n")
PY
cat >src/ui/screen.py <<'PY'
from src.ui.log import log


def welcome():
    log("Welcome")
PY
commit "notes app with a kiosk UI"
