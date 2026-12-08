**Their words:**

(none since the last entry; builder-live reported the probe fix)

**What I did:**
- **Probe fix.** builder-live reported the probe rule as becbbeb, sent to reviewer-live: 450 passed, 3 failed (the stale synthetic fixture), 4 ignored, clippy 0. It has 9 cases red-first, plus 8 negatives.
- **Consequence.** It flagged a literal consequence of the rule: a bare `ls` without `2>/dev/null` still counts. So learn's real probe (`ls; cat package.json 2>/dev/null`) would still be asked about, while remember's (all parts discarded) would not.
- **Kept as ruled.** I kept the rule as they approved it, since hidden errors are the signal of an expected failure, and I am reporting the consequence to them.
- **Re-record estimate.** About 4 calls (87 in total) after approval and builder-replay's diff.

**Files changed:**
none (besides this entry)

**Where it stands:**
Not finished. The probe fix is in review, then the diff, re-record and import.
