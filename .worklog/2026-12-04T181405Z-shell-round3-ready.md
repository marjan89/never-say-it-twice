**Their words:**

(none since the last entry; builder-shell reported round 3 ready)

**What I did:**
Nothing beyond reading the report. builder-shell finished the operator's steer at 1d47265 and sent REVIEW READY to reviewer-shell. It reports shell 25/25, matcher 18/18, unit 48/48. The round 3 changes:
- read-only substitutions evaluated through an injected Substituter with an exact-argv allowlist, tested with stubs;
- value-taking option slots;
- reviewer should-fixes: brace/glob words match as patterns, so `rm -rf dist/*` no longer fails closed; watch -d; for-loop cap 256.

I haven't run these myself yet.

**Files changed:**
none (besides this entry)

**Where it stands:**
Not finished: reviewers are on builder-shell round 3 and builder-engine; builder-redact is fixing round 1. Still waiting for the operator's deny-vs-ask answer.
