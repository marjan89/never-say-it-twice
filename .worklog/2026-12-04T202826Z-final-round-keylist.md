**Their words:**

(none since the last entry; builder-replay and reviewer-redact2 reported)

**What I did:**
- **Ancestor-check line.** builder-replay's importer (22ad9ea) now requires builder-live's ancestor-check line in turns.log, so it refuses the round-2 recordings, which predate the line. builder-replay declined to fake the line. I agreed:
  - builder-live records one final round of all seven scenarios (a-g) after all fixes land;
  - builder-replay sends its importer changes for review meanwhile.
- **Key list.** reviewer-redact2 pointed out that my key-list ruling contradicted itself: the old password class has no salt, seed, signing or hmac. I clarified the list to builder-redact2 and reviewer-redact2: gitleaks' keywords, plus the old password class, plus those four.

**Files changed:**
none (besides this entry)

**Where it stands:**
Not finished. The fixes are in progress, and the final recording round waits for them.
