#!/bin/sh
# Recording stand-in for the gate binary, for end-to-end runs only.
#
# make-recording-plugin installs this as bin/<os>-<arch>/gate in a copy of the
# plugin, so the real launcher (bin/gate) runs it exactly as it would run gate.
# It runs the real binary and answers exactly as gate did, and keeps one
# folder per call under $rec/calls/NNNN/:
#   argv     the arguments, each ended by a NUL byte
#   env      the variables gate reads, the try-plugin isolation flags and PWD,
#            each K=V ended by a NUL byte (an allowlist: Claude Code puts tokens
#            in other CLAUDE_* variables; HOME and USER are left out as personal)
#   stdin, stdout, stderr
#   exit     gate's exit status
#   pre.tar        the whole project (.git included) before the call
#   data-pre.tar   $CLAUDE_PLUGIN_DATA/gate before the call, when known (env or state/plugin-data)
#   transcript.jsonl   a copy of the payload's transcript_path, when it has one
#   env-file-pre   $CLAUDE_ENV_FILE before the call, when it exists (gate appends to it)
#   store.tar      .claude/gate, CLAUDE.md and .gitignore of the project after the call
#   data-post.tar  $CLAUDE_PLUGIN_DATA/gate after the call, when set
#   env-file-post  $CLAUDE_ENV_FILE after the call, when it exists
#   time     seconds since the epoch, at the start of the call
# Replay restores pre.tar, data-pre.tar and the transcript, runs gate with the
# same argv and stdin, and compares stdout, exit, store.tar and data-post.tar.
# Keep end-to-end projects small: pre.tar copies the whole project per call.
export COPYFILE_DISABLE=1 # no macOS ._ files in the tars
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
env | grep -E '^(CLAUDE_PROJECT_DIR|CLAUDE_PLUGIN_DATA|CLAUDE_PLUGIN_ROOT|CLAUDE_ENV_FILE|CLAUDE_CODE_DISABLE_AUTO_MEMORY|ENABLE_CLAUDEAI_MCP_SERVERS|GATE_LAUNCHER|GATE_TEST_PROJECT|XDG_CONFIG_HOME|GIT_DIR|GIT_CONFIG_GLOBAL|PWD)=' |
    tr '\n' '\0' >"$d/env"
cat >"$d/stdin"

project=${CLAUDE_PROJECT_DIR:-$PWD}
(cd "$project" 2>/dev/null && tar -cf "$d/pre.tar" .)
# Claude Code sets CLAUDE_PLUGIN_DATA for hooks but not for the agent's own
# Bash calls (gate persist, gate violation); gate then finds the folder through
# .claude/gate/state/plugin-data, and so does the recorder.
data=${CLAUDE_PLUGIN_DATA:-}
if [ -z "$data" ] && [ -f "$project/.claude/gate/state/plugin-data" ]; then
    data=$(head -n 1 "$project/.claude/gate/state/plugin-data")
fi
if [ -n "$data" ] && [ -d "$data/gate" ]; then
    (cd "$data" && tar -cf "$d/data-pre.tar" gate)
fi
transcript=$(sed -n 's/.*"transcript_path" *: *"\([^"]*\)".*/\1/p' "$d/stdin" | head -n 1)
if [ -n "$transcript" ] && [ -f "$transcript" ]; then
    cp "$transcript" "$d/transcript.jsonl"
fi
env_file=${CLAUDE_ENV_FILE:-}
if [ -n "$env_file" ] && [ -f "$env_file" ]; then
    cp "$env_file" "$d/env-file-pre"
fi

"$real" "$@" <"$d/stdin" >"$d/stdout" 2>"$d/stderr"
status=$?
echo "$status" >"$d/exit"

(cd "$project" 2>/dev/null && tar -cf "$d/store.tar" .claude/gate CLAUDE.md .gitignore 2>/dev/null)
if [ -n "$data" ] && [ -d "$data/gate" ]; then
    (cd "$data" && tar -cf "$d/data-post.tar" gate)
fi
if [ -n "$env_file" ] && [ -f "$env_file" ]; then
    cp "$env_file" "$d/env-file-post"
fi

cat "$d/stdout"
cat "$d/stderr" >&2
exit "$status"
