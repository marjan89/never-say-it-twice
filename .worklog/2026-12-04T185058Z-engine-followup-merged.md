**Their words:**

(none since the last entry; reviewer-engine approved builder-engine's git switch)

**What I did:**
reviewer-engine approved 9ba656f. In a clean checkout I ran 370 passed / 0 failed / 3 ignored by design. I checked that the two remaining `Command::new("git")` in hooks.rs sit inside its test module (after line 1359), so they are test setup only. I merged 9ba656f into main (929aeff) and re-ran: 370 passed, 0 failed, 3 ignored.

On the deleted-branch question (a merged-then-deleted branch never ends its git_merged rule), I chose option (b):
- when the branch ref is gone, show the rule at SessionStart, like a prose end, with the `gate end` command and a systemMessage;
- option (a), remote-tracking refs, gains little, because squash merges fail ancestry anyway.

builder-engine is building it with tests.

**Files changed:**
merged into main: solution/gate/src/hooks.rs, solution/gate/src/commands.rs (via 9ba656f); committed .worklog entries

**Where it stands:**
Not finished: one small follow-up (deleted-branch notice) is in progress. The build phase is otherwise merged. Waiting for them on the hardened-git ruling, push/CI and the LICENSE.
