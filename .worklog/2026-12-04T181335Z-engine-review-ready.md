**Their words:**

(none since the last entry; builder-engine reported the store, hooks and commands ready for review)

**What I did:**
builder-engine sent REVIEW READY for 670a661. It covers the store, hooks, commands, requirements (A) and (B), per-field redaction, panic mapping, and D1-D5/D7 with tests. It reports, with its local redactor stub: schema 37/37, lifecycle 28/28, enforce 30/30, commands 25/25, store 26/26, decisions 17/17, unit 52/52. I haven't run these myself.

I reviewed its four own decisions. I accepted three:
- gate end/stale confirm D3 proposals;
- optional bypass --session;
- a config override for CLAUDE.md placement.

I changed the CLAUDE.md id. It should be short (job 5), but the last 8 hex digits, not the first: in uuid v7 the first digits are the timestamp, so rules saved together would collide. Commands accept the full id or a unique suffix, and an ambiguous suffix is a loud error. I approved the matching test change plus a collision test, and told it about the coming Substituter interface.

**Files changed:**
none (besides this entry)

**Where it stands:**
Not finished:
- reviewer-engine is reviewing builder-engine;
- builder-redact is fixing round-1 findings;
- builder-shell is on round 3.

Still waiting for the operator's deny-vs-ask answer.
