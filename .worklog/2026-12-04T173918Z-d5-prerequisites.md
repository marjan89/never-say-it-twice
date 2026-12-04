**Their words:**

d5. ledger of commands to check a prerequisite? how much does that complicate things? and is it enough? otherwise a hint with preToolUse which return 0 for allowed and prints a hint

**What I did:**
I answered in chat with three options for D5:
1. A ledger of successful commands. Medium cost (new state, session semantics), and not enough on its own: it can't see prerequisites run outside Claude or in earlier sessions, so it blocks falsely.
2. A hint on PreToolUse: exit 0, additionalContext, no permissionDecision. Small cost, because it reuses the matcher.
3. A prerequisite checked against evidence on disk (a path that must exist, or be newer than another). Small-to-medium cost and deterministic.

I recommended the hint now plus the evidence-path check, with no ledger. I pointed out that it is still unverified whether additionalContext on PreToolUse reaches the model (triage item 28).

**Files changed:**
none (besides this entry)

**Where it stands:**
Waiting for them: they need to decide D5, and D1-D4 and D6-D8 are still open.
