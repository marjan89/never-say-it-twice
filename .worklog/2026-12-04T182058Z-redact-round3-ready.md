**Their words:**

(none since the last entry; builder-redact reported round-2 fixes ready)

**What I did:**
Nothing beyond reading the report. builder-redact sent REVIEW READY for 4e640e8. It includes my password-class/token-class ruling and the code-value rule. It reports:
- lib 29/29, redact 18/18, gitleaks 2/2;
- on the reviewer's harnesses: second set 0/19 leaks and 0/19 false positives, first set 0/73 and 0/56.

I haven't run these myself.

**Files changed:**
none (besides this entry)

**Where it stands:**
Not finished: reviewer-redact is reviewing; phase 2 (launcher, hooks.json, CI) is reviewed after that. builder-shell and builder-engine are on review fixes.
