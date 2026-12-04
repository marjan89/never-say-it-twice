#!/usr/bin/env bash
# The notes app with a legacy exporter, a format doc, and a `redesign` branch
# (not merged yet) that deletes src/legacy.
set -euo pipefail
. "$(dirname "$0")/../lib.sh"
init_repo
notes_app
mkdir -p src/legacy docs
cat >src/legacy/export_v1.py <<'PY'
def export(notes):
    return ";".join(notes)
PY
cat >src/export.py <<'PY'
def export(notes):
    return "\n".join(notes)
PY
cat >docs/export-format.md <<'MD'
# Export format

One note per line, UTF-8.
MD
commit "notes app with exporters"
git checkout -q -b redesign
git rm -q -r src/legacy
commit "redesign: drop the v1 exporter" 2026-11-30T10:00:00Z
git checkout -q main
