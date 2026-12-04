**Their words:**

(none since the last entry; builder-docs re-confirmed its findings)

**What I did:**
- **Findings re-confirmed.** builder-docs re-ran both bug findings on the CI-built binary from main, and both hold:
  - persisted datetimes are written as `$__toml_private_datetime` tables (4 lines in one run);
  - a rule whose end path equals its scope path goes stale instead of ending when the folder is deleted.
- **Void test count.** It also reported that its earlier test count from the shared target (375 passed / 8 failed) ran another worktree's tests and should be ignored. It is re-running in its own target. Both fixes are with builder-live. I sent no reply.

**Files changed:**
none (besides this entry)

**Where it stands:**
Not finished. Waiting on the builders.
