**Their words:**

(none since the last entry; builder-docs reported a second finding)

**What I did:**
- **The finding.** builder-docs reported that a rule scoped to src/legacy/** with an end condition "src/legacy/** deleted" goes stale instead of ending when the folder is deleted.
- **Confirmed.** I confirmed it in the code: check_ends checks the auto-filled anchors first and stops at the first missing one (src/hooks.rs:519-528).
- **Assigned.** I gave the fix to builder-live: a met end condition wins over staleness, with a red test through the real persist path. I told builder-docs to document the fixed behaviour and re-verify it on builder-live's commit.

**Files changed:**
none (besides this entry); outside the repo: scratchpad team/STATE.md

**Where it stands:**
Not finished. Two src bugs are assigned to builder-live: the datetime format, and end versus stale.
