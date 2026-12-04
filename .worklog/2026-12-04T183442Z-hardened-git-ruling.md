**Their words:**

(none since the last entry; builder-engine reported REVIEW READY and asked for a ruling)

**What I did:**
builder-engine sent REVIEW READY for 7981c5e. It merged main and dropped its stub, and reports the full suite at 356 of 356 across 11 test targets. All review findings and my rulings are in. I haven't run it myself.

It raised a conflict. My relay of the operator's steer ("PreToolUse runs no programs") contradicts Redactor::new running `git ls-files`, and Stop/SessionStart running `git merge-base`. I had generalized the operator's steer, which was about not executing the agent's nested commands. My ruling, flagged to the operator for override: gate's own fixed read-only git calls are allowed in hooks, but always hardened (fsmonitor off, untracked cache off, hooks path /dev/null, protocol off, no shell, timeout), through one helper, with a test that a hostile core.fsmonitor script never runs.

I rejected the cached file list builder-engine proposed: a .env created mid-session would be missed, which risks a leak. I sent the matching follow-up to builder-redact and recorded the ruling in review-triage.md.

**Files changed:**
solution/docs/review-triage.md

**Where it stands:**
Waiting for them: they can confirm or override the ruling. reviewer-engine is reviewing 7981c5e; builder-engine and builder-redact are adding the hardened git helper.
