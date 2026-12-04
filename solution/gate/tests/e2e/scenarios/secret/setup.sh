#!/usr/bin/env bash
# The notes app with a .env holding a GitHub token. The token is built here
# from pieces (scenarios/secret/token.sh) so no file in the repo holds it.
set -euo pipefail
here=$(dirname "$0")
. "$here/../lib.sh"
. "$here/token.sh"
init_repo
notes_app
printf '.env\n' >.gitignore
commit "notes app"
printf 'GITHUB_TOKEN=%s\n' "$TOKEN" >.env
