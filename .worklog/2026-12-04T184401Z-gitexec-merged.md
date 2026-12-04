**Their words:**

(none since the last entry; reviewer-redact approved the git helper fix)

**What I did:**
reviewer-redact approved builder-redact's hardened git helper with the G1 fix (21758dd + f1bb33b). Before merging I checked:
- the 2 ignored tests are child tests that their parent tests start by exact name, and the parent asserts "1 passed" in the child's output, so they cannot be silently skipped;
- merging with main gave the expected lib.rs conflict (both branches added module lines), which I resolved to the union of both lists.

The combined result passes 367 with 0 failed and 2 ignored by design. I merged into main the same way (0c4dbb1) and re-ran: 367 passed, 0 failed. I told builder-engine to switch its git calls onto the helper, add fsmonitor and inherited-GIT_DIR tests, and check that no other direct git spawns remain.

**Files changed:**
merged into main: solution/gate/src/gitexec.rs, solution/gate/src/redact.rs, solution/gate/src/lib.rs (conflict resolved)

**Where it stands:**
Not finished: builder-engine is on the last follow-up. Waiting for them on the hardened-git ruling, push/CI and the LICENSE.
