#!/bin/sh
# Recording stand-in for the gate binary, for end-to-end runs only.
#
# make-recording-plugin installs this as bin/<os>-<arch>/gate in a copy of the
# plugin, so the real launcher (bin/gate) runs it exactly as it would run gate.
# It runs the real binary and answers exactly as gate did, and keeps one
# folder per call under $rec/calls/NNNN/:
#   argv     the arguments, each ended by a NUL byte
#   env      CLAUDE_* and GATE_* variables and PWD, each K=V ended by a NUL byte
#   stdin, stdout, stderr
#   exit     gate's exit status
#   store.tar   .claude/gate and CLAUDE.md of the project after the call
#   time     seconds since the epoch, at the start of the call
rec='@REC@'
real='@REAL@'

mkdir -p "$rec/calls" || exit 70
n=0
while ! mkdir "$rec/calls/$(printf %04d "$n")" 2>/dev/null; do
    n=$((n + 1))
done
d="$rec/calls/$(printf %04d "$n")"

date -u +%s >"$d/time"
printf '%s\0' "$@" >"$d/argv"
env | grep -E '^(CLAUDE_[A-Z_]*|GATE_[A-Z_]*|PWD)=' | tr '\n' '\0' >"$d/env"
cat >"$d/stdin"

"$real" "$@" <"$d/stdin" >"$d/stdout" 2>"$d/stderr"
status=$?
echo "$status" >"$d/exit"

project=${CLAUDE_PROJECT_DIR:-$PWD}
(cd "$project" 2>/dev/null && tar -cf "$d/store.tar" .claude/gate CLAUDE.md 2>/dev/null)

cat "$d/stdout"
cat "$d/stderr" >&2
exit "$status"
