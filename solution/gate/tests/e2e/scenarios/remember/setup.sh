#!/usr/bin/env bash
set -euo pipefail
. "$(dirname "$0")/../lib.sh"
init_repo
notes_app
commit "notes app"
