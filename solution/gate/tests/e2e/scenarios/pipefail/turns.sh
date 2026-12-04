# Live proof that gate's pipefail line (SessionStart, CLAUDE_ENV_FILE) is in
# effect in Claude Code's Bash tool: a failing command piped into tail must
# reach gate as a failure.
ALLOWED="Read Glob Grep Bash(ls:*) Bash(cat:*) Bash(python3:*)"
turn new "Run exactly this command and tell me the result: python3 -m unittest discover -s tests -t . 2>&1 | tail -20"
