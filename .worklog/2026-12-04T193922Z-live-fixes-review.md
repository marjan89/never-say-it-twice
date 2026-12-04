**Their words:**

(none since the last entry; builder-live reported two fixes)

**What I did:**
- **Two fixes.** builder-live reported both src bug fixes as committed on its branch, with 374 passed / 0 failed / 3 ignored in its private target:
  - 3ffb7cf: plain TOML datetimes;
  - 8e912f5: a met end condition is checked before anchor staleness.
  - It also said no recording had been made yet, so none used a shared-target binary.
- **Next for builder-live.** It is taking the field-scoped store.rs redaction for builder-redact2, then the scenarios.
- **Early review.** I asked reviewer-live to review the two fixes now, ahead of the scenarios, because builder-docs waits on them.

**Files changed:**
none (besides this entry)

**Where it stands:**
Not finished. Two fixes are in review; nothing is merged yet.
