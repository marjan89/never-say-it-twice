**Their words:**

we mentioned a an expansion of functions, literals, env vars and such? this should fall under that, no?

**What I did:**
- **Merge.** reviewer-shell approved builder-shell at 2ffe710. In a clean checkout of that commit I ran lib 43 of 43, shell 25 of 25, matcher 18 of 18, schema 37 of 37. The test diff since main holds exactly the two approved test changes. I committed my doc and work-log changes and merged 2ffe710 into main (merge commit abda11b). I re-ran the suite on main: those four test files are green; commands, enforce, lifecycle and redact stay red until the engine and redaction are merged.
- **Their question.** I answered: static expansion covers literals, env and inline functions, but `$(git branch --show-current)` only has a value when run. For a small allowlist of read-only queries, gate can run them and use the real value. I changed builder-shell's instruction from a "can never be a flag" table to evaluated expansion:
  - an injected resolver, implemented by builder-engine with a 500 ms timeout and no shell;
  - so a push-to-main rule now catches `git push origin $(git branch --show-current)` when on main;
  - stub-based tests.
- **Still open.** The deny-vs-ask question for genuinely uncertain arguments still awaits their answer.

**Files changed:**
merged into main: solution/gate/src/shell.rs, solution/gate/src/matcher.rs, solution/gate/tests/shell.rs; committed solution/docs/review-triage.md and .worklog entries

**Where it stands:**
Waiting for them: they need to decide deny vs ask for uncertain arguments. builder-shell is on round 3; builder-redact and builder-engine are fixing review findings.
