**Their words:**

(none since the last entry; reviewer-shell reported on round 5)

**What I did:**
Nothing beyond reading the report; reviewer-shell sent the fix to builder-shell directly. It requested changes on builder-shell 4bf81f7. B2/L1/L2 are verified; lib 54/54, shell 28/28, matcher 18/18; the tests/ change only adds tests.

There is a new blocking regression B3, caused by the B2 fix. Heredoc bodies are re-parsed as one double-quoted string, so quotes inside `$(…)` or backticks get escaped. `$(git push "-f")` in a heredoc then yields the argument `"-f"` with quotes and silently misses the force-push rule; another form gives a syntax error. The fix: escape only outside substitution spans, or parse each span directly.

**Files changed:**
none (besides this entry)

**Where it stands:**
Not finished: builder-shell is fixing B3; phase 2 review and the builder-engine integration are in flight.
