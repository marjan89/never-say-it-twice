**Their words:**

(none since the last entry; reviewer-engine approved builder-engine; builder-redact and reviewer-redact reported on the git helper)

**What I did:**
- **Engine approved and verified.** reviewer-engine approved builder-engine at 7981c5e and reports 356/356 with all its findings fixed. I verified it in a clean checkout merged with main: 356/356 across 11 test targets, launcher 25/25, plugin validate passing. builder-engine noted two harness changes made without asking. Both widen what counts as gate's own commands, and the reviewer re-probed fake heredocs against them, so I accepted them.
- **Merge.** I committed the hardened-git ruling and work log, then merged 7981c5e into main (6dba004). On main: 358 of 358 tests pass, launcher 25/25. All three builders' parts are now on main.
- **Git helper.** builder-redact's hardened helper (21758dd) is in review. reviewer-redact found one must-fix: inherited GIT_DIR/GIT_WORK_TREE can point git at another repo, silently skipping the project's .env. I told builder-engine to wait for the helper, then switch its git calls and never use `git status` (filter drivers can run).

**Files changed:**
merged into main: solution/gate/src/{main,lib,schema,store,state,hooks,guard,commands,claude_md,git,substitute,transcript}.rs, solution/gate/tests/*, solution/docs/schema.md; committed .worklog entries and solution/docs/review-triage.md

**Where it stands:**
Not finished: the build phase is merged; one follow-up (hardened git helper, then the engine switch) is in review. Waiting for them on the hardened-git ruling, push/CI and the LICENSE.
