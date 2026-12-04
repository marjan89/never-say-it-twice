**Their words:**

(none since the last entry; builder-engine reported the git switch done)

**What I did:**
Nothing beyond reading the report. builder-engine merged main, moved git_merged and the user.name lookup onto gitexec::run, and reports:
- no direct git spawns remain outside gitexec.rs, except redact test code;
- tests for a hostile fsmonitor, an inherited GIT_DIR, and an unmerged branch;
- the full suite at 370 passed / 0 failed / 3 ignored by design.

It sent REVIEW READY to reviewer-engine for 9ba656f. I haven't run it myself; I will before merging.

**Files changed:**
none (besides this entry)

**Where it stands:**
Not finished: reviewer-engine is reviewing the last follow-up of the build phase. Waiting for them on the hardened-git ruling, push/CI and the LICENSE.
