**Their words:**

(none since the last entry; builder-replay and builder-live reported)

**What I did:**
- **builder-replay.** It imported builder-live's 64e2425 recordings and showed 168 of 168 calls replaying the same against that binary. I told it these fixtures will be replaced by the full re-record the operator chose. It must not send that commit for merge, and REPLAY_GATE stays a loud local-only override.
- **builder-live.** It committed reviewer-live's three fixes and the clean text change, then asked to change one test whose stand-in check ("hand-written" absent) now always fires because of the approved sentence. I approved matching the offer's own words instead, in its own commit.

**Files changed:**
none (besides this entry)

**Where it stands:**
Not finished. builder-live sends its range for review; the full re-record waits for approval.
