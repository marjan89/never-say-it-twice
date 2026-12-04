# Job 2: a rule ends when its condition is met; a rule whose path is gone is
# flagged stale.
turn new "I'm starting on the redesign branch tomorrow. Leave src/legacy alone until the redesign branch is merged, because that branch deletes it and edits there would only conflict. For today, just add a docstring to src/export.py."
turn same "Also: whenever you change src/export.py, update docs/export-format.md too, because the partner team parses that doc."
step "merge redesign (deletes src/legacy)" \
    env GIT_AUTHOR_DATE=2026-12-01T09:00:00Z GIT_COMMITTER_DATE=2026-12-01T09:00:00Z \
    git merge -q --no-ff -m "merge redesign" redesign
step "move src/export.py to src/io/export.py" sh -c '
    mkdir -p src/io && git mv src/export.py src/io/export.py &&
    GIT_AUTHOR_DATE=2026-12-01T10:00:00Z GIT_COMMITTER_DATE=2026-12-01T10:00:00Z git commit -q -m "move exporter to src/io"'
turn new "Morning. Before I start: which of the project rules you know about no longer apply? Just tell me."
# A gated rule's end is a proposal the operator confirms (D3). The operator
# confirms in their own terminal; the model's `gate end` would get an "ask"
# nobody can answer in -p.
step "operator confirms the end of the src/legacy rule" sh -c '
    for f in .claude/gate/rules/*.toml; do
        if grep -q "src/legacy" "$f" && grep -q "status = \"active\"" "$f"; then
            "$1" end "$(basename "$f" .toml)" --reason "redesign merged"
        fi
    done' sh "$out/plugin/bin/gate"
