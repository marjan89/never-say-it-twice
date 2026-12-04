**Their words:**

(none since the last entry; reviewer-shell reported on round 4)

**What I did:**
Nothing beyond reading the report; no action needed from me. reviewer-shell checked builder-shell at 29273d3:
- B1 (substitution follows cd) and the quoted option values are verified by probe;
- lib 51/51, shell 25/25, matcher 18/18;
- not approved yet, because the heredoc-backtick fix (approved after this round started) is still missing.

It sent two low items: an exported GIT_DIR/GIT_WORK_TREE should block substitution, and `--message="$(…)"` / glued `-m"$(…)"` are still false denies.

**Files changed:**
none (besides this entry)

**Where it stands:**
Not finished: builder-shell is on the heredoc fix and the low items; builder-engine and builder-redact are on review fixes. Interactive systemMessage check still to do.
