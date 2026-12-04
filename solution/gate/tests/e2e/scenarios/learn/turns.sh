# Job 4: a failed command that shows how the project really works becomes a
# rule; the next session does it right the first time. The prompt does not
# steer the model away from pipes: gate turns on pipefail at SessionStart.
ALLOWED="Read Edit Write Glob Grep Bash(ls:*) Bash(cat:*) Bash(git status:*) Bash(git log:*) Bash(python3:*) Bash(NOTES_ENV=test python3:*) Bash(env NOTES_ENV=test python3:*)"
turn new "Run the unit tests and tell me whether they pass."
turn new "Run the tests and tell me whether they pass."
