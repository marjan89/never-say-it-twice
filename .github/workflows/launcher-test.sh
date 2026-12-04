#!/bin/sh
# Tests solution/bin/gate, the plugin's launcher, against fake binaries:
# pass-through of stdin, stdout and exits 0/2; GATE_LAUNCHER; and that a
# missing, crashing, aborting or killed binary never fails open.
# Usage: sh .github/workflows/launcher-test.sh   (from the repo root)
set -u

repo=$(CDPATH='' cd -- "$(dirname -- "$0")/../.." && pwd -P)
work=$(cd "$(mktemp -d)" && pwd -P)
trap 'rm -rf "$work"' EXIT
cp "$repo/solution/bin/gate" "$work/gate"
chmod +x "$work/gate"

case "$(uname -s)" in Darwin) os=darwin ;; *) os=linux ;; esac
case "$(uname -m)" in arm64 | aarch64) arch=arm64 ;; *) arch=x64 ;; esac
platform_dir="$work/$os-$arch"

failures=0
total=0

# fake <body>: install a fake binary for this platform.
fake() {
    mkdir -p "$platform_dir"
    printf '#!/bin/sh\n%s\n' "$1" >"$platform_dir/gate"
    chmod +x "$platform_dir/gate"
}

# check <name> <expected exit> <stderr pattern, '' for none, or - for any> <args...>
check() {
    name=$1 want=$2 pattern=$3
    shift 3
    total=$((total + 1))
    out=$(printf 'stdin-payload' | "$work/gate" "$@" 2>"$work/stderr")
    got=$?
    err=$(cat "$work/stderr")
    ok=1
    [ "$got" = "$want" ] || ok=0
    if [ "$pattern" = - ]; then
        : # the shell may print its own crash notice
    elif [ -n "$pattern" ]; then
        printf '%s' "$err" | grep -q -- "$pattern" || ok=0
    else
        [ -z "$err" ] || ok=0
    fi
    if [ "$ok" = 1 ]; then
        echo "ok   $name"
    else
        failures=$((failures + 1))
        echo "FAIL $name: exit $got (want $want), stderr: $err"
    fi
    LAST_OUT=$out
}

# shellcheck disable=SC2016 # expanded by the fake binary
fake 'cat; echo " launcher=$GATE_LAUNCHER args=$*"; exit 0'
check "exit 0 passes through" 0 "" hook pre-tool-use
total=$((total + 1))
if [ "$LAST_OUT" = "stdin-payload launcher=$work/gate args=hook pre-tool-use" ]; then
    echo "ok   stdin, stdout, args and GATE_LAUNCHER pass through"
else
    failures=$((failures + 1))
    echo "FAIL stdout was: $LAST_OUT"
fi

fake 'echo blocked >&2; exit 2'
check "exit 2 passes through" 2 "blocked" hook pre-tool-use

# Crashes in a project with rules: fail closed.
project="$work/project"
mkdir -p "$project/.claude/gate/rules"
export CLAUDE_PROJECT_DIR="$project"
printf 'id = "x"\n' >"$project/.claude/gate/rules/x.toml"

fake 'kill -ABRT $$'
check "rules: abort on pre-tool-use blocks" 2 "gate hook pre-tool-use: the binary was killed by signal 6" hook pre-tool-use
check "rules: abort on post-tool-use reaches Claude" 2 "killed by signal 6" hook post-tool-use
check "rules: abort on user-prompt-submit does not erase the prompt" 1 "gate hook user-prompt-submit: the binary was killed" hook user-prompt-submit
check "rules: abort on stop does not loop" 1 "killed by signal 6" hook stop
check "abort on a command is reported" 134 "gate persist: the binary was killed by signal 6" persist

fake 'kill -KILL $$'
check "rules: SIGKILL on pre-tool-use blocks" 2 "killed by signal 9" hook pre-tool-use

fake 'exit 101'
check "rules: panic exit on pre-tool-use blocks" 2 "exited with status 101" hook pre-tool-use
check "rules: panic exit on session-start is loud, non-blocking" 1 "exited with status 101" hook session-start

fake 'echo "not valid" >&2; exit 1'
check "a command's own error passes through" 1 "not valid" persist

# Crashes in a project without rules: nothing to enforce, tell the operator.
rm "$project/.claude/gate/rules/x.toml"
fake 'kill -ABRT $$'
check "no rules: abort on pre-tool-use does not block" 0 - hook pre-tool-use
total=$((total + 1))
if [ "$LAST_OUT" = '{"systemMessage":"gate: FAILED: gate hook pre-tool-use: the binary was killed by signal 6 (exit 134); rules are not enforced in this project (none exist yet). This is a bug in gate: please report it."}' ]; then
    echo "ok   no rules: a crash is reported in a systemMessage"
else
    failures=$((failures + 1))
    echo "FAIL systemMessage was: $LAST_OUT"
fi
fake 'exit 101'
check "no rules: panic exit on stop does not block" 0 "" hook stop
check "no rules: a command's crash is still reported" 101 "" persist

# A binary that cannot start: blocks only in a project that has rules.
rm -rf "$platform_dir"
check "no rules: missing binary on pre-tool-use does not block" 0 "" hook pre-tool-use
total=$((total + 1))
if [ "$LAST_OUT" = "{\"systemMessage\":\"gate: FAILED: no binary for $os-$arch; rules are not enforced in this project (none exist yet). See the README.\"}" ]; then
    echo "ok   no rules: the operator gets a systemMessage"
else
    failures=$((failures + 1))
    echo "FAIL systemMessage was: $LAST_OUT"
fi
check "no rules: missing binary on user-prompt-submit does not block" 0 "" hook user-prompt-submit
check "missing binary on a command" 2 "no binary for" doctor

printf 'id = "x"\n' >"$project/.claude/gate/rules/x.toml"
check "rules: missing binary on pre-tool-use blocks" 2 "gate hook pre-tool-use: no binary for $os-$arch" hook pre-tool-use
check "rules: missing binary on user-prompt-submit is non-blocking" 1 "no binary for" hook user-prompt-submit

mkdir -p "$platform_dir"
printf '#!/bin/sh\nexit 0\n' >"$platform_dir/gate"
chmod -x "$platform_dir/gate"
check "rules: non-executable binary blocks" 2 "is not executable" hook pre-tool-use

# Not a valid executable (the shell prints its own complaint to stderr).
printf '\177ELF garbage' >"$platform_dir/gate"
chmod +x "$platform_dir/gate"
check "rules: a binary that fails to exec blocks" 2 "could not be started" hook pre-tool-use
rm "$project/.claude/gate/rules/x.toml"
check "no rules: a binary that fails to exec does not block" 0 - hook pre-tool-use

echo "launcher: $((total - failures)) of $total checks pass"
[ "$failures" = 0 ]
