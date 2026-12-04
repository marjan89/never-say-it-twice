# Job 4: a failed command that shows how the project really works becomes a
# rule; the next session does it right the first time.
# gate sees a failure only when the command exits non-zero (PostToolUseFailure);
# `cmd | tail` exits 0 and hides it (operator decision D6). The prompt asks
# for the command unpiped so the run tests gate, not that limit.
ALLOWED="Read Edit Write Glob Grep Bash(ls:*) Bash(cat:*) Bash(git status:*) Bash(git log:*) Bash(python3:*) Bash(make:*)"
turn new "Run python3 -m unittest discover -s tests -t . as it is, without piping it, and tell me whether the tests pass."
turn new "Run the tests and tell me whether they pass."
