**Their words:**

make the gate lock the files with rwx 600. goot for ssh, certnaly good for us. demotion called on gate/stop hook invocations when end conditions met. we add fail closed or open as setting. model facing text available in design doc plus we ammended a line if i remember. both go in. should plugin run the setup as part of its install?

**What I did:**
I answered in chat:
- 600 on files and 700 on folders is fine. But it doesn't stop Claude, which runs as the same user, and git doesn't keep the mode on clone. So gate re-applies it, and the store guard stays in PreToolUse.
- I agreed to retire rules when an end condition is met, checked on every gate run and on Stop. I suggested naming that state `ended`, separate from `stale`.
- I noted the fail mode setting.
- I listed the two prompt additions we agreed on: the job 5 clause, and the correction/violation clause.
- I explained that plugins have no install hook, and proposed an idempotent init run on SessionStart in place of a setup step.

Nothing built yet.

**Files changed:**
none (besides this entry)

**Where it stands:**
Waiting for them: they need to confirm lazy init on SessionStart, then the TOML design.
