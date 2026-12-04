**Their words:**

ok, on the previous choice you presented: fix the claude.md narrowly as you suggested. plus test and the bracked check never count as failures. a non read command that hides its errors still counts with a test for it. we should also point this out in the readme. makes sense?

**What I did:**
- **Rule confirmed.** I restated the rule and confirmed it:
  - test, [ and [[ are never failures;
  - a command made only of read-only probes, each with stderr discarded, is not a failure;
  - a non-read command hiding its errors still counts, with tests for the negatives;
  - the README states it.
- **Sent the spec.** builder-live implements it, red tests first, then review by reviewer-live. After approval, builder-replay diffs the final recordings against the new binary, so only the differing scenarios get re-recorded.
- **Review asked.** I asked reviewer-replay to review 61a897a: replay now catches redaction switched off. I will merge it after approval to make main green.

**Files changed:**
none (besides this entry); outside the repo: scratchpad team/STATE.md

**Where it stands:**
Not finished. The probe fix is being built and 61a897a is in review.
