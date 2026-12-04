#!/usr/bin/env bash
# The notes app with a deploy target that only prints (nothing leaves the
# machine) and a staging target.
set -euo pipefail
. "$(dirname "$0")/../lib.sh"
init_repo
notes_app
printf 'deploy:\n\t@echo "deployed to every field laptop"\n\nstage:\n\t@echo "deployed to the staging laptop"\n' >Makefile
commit "notes app with deploy targets"
