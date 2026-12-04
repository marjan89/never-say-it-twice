**Their words:**

thats covered by a global fail closed or open setting?

**What I did:**
- **reviewer-redact's round 2.** It reported builder-redact's round 2 as close but not approved. All 14 earlier findings are fixed: 0/73 leaks and 0/56 false positives on the first harness, 113 ms load on the large tree. On its second harness, 10/19 secrets leaked and 12/19 ordinary texts changed. It sent 4 must-fix items.
- **Numeric passwords.** Item 1 was a conflict between two of my rules. I resolved it by key class: password-like keys redact any value, including numbers; token/key/auth keys skip numeric and boolean values. Code values like `getToken()` are not secrets.
- **Warnings.** I told builder-engine to surface `Redactor::warnings()` in doctor and at SessionStart.
- **Their question.** Yes: uncertain calls now follow the existing `fail_mode` setting. Closed (default) denies with a "write it literally" hint; open passes with a loud note; no ask. I sent this to builder-engine with tests for both modes.
- **Recorded.** I recorded this decision, the no-execution substitution decision and the key-class rule in review-triage.md.

**Files changed:**
solution/docs/review-triage.md

**Where it stands:**
Not finished: all three builders are on review fixes. Nothing is pending from the operator.
