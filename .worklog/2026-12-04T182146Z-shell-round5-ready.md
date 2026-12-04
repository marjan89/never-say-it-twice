**Their words:**

(none since the last entry; builder-shell reported round 5 ready)

**What I did:**
Nothing beyond reading the report. builder-shell fixed the heredoc-backtick bug (B2) and the two low items at 4bf81f7, and sent REVIEW READY:
- backticks and $(…) in unquoted and <<- heredoc bodies are now walked;
- exported GIT_DIR/GIT_WORK_TREE/GIT_COMMON_DIR blocks substitution;
- `--message="$(…)"` and `-m"$(…)"` count as quoted values.

It reports shell 28/28 (including the 3 approved red tests), matcher 18/18, unit 54/54. I haven't run them myself.

**Files changed:**
none (besides this entry)

**Where it stands:**
Not finished: reviewer-shell is reviewing 4bf81f7; builder-redact and builder-engine are in review.
