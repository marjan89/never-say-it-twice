**Their words:**

keep the password key lsit as it is now, for pipefail: exit 141 from head/tail is normal, so is exit 1 from grep with no match

**What I did:**
- **Key list.** I kept it as it is now: gitleaks' upstream keywords, with the whole-value stopword rule. I told builder-redact2 to commit it and reviewer-redact2 its target (probe-keys 26 of 26).
- **Pipefail.** I added to builder-live's spec: exit 1 in a pipeline that has a grep-family stage (grep, egrep, fgrep, rg, git grep) is not a failure, like exit 141. Red tests are listed.
  - Stated cost: with pipefail gate can't tell which stage returned 1, so a real exit 1 from another stage in such a pipeline goes unrecorded.
- **Probe.** reviewer-redact2 updated its probe to the gitleaks-only key list: REDIS_PASS and PRIVATE plain, by the ruling.

**Files changed:**
none (besides this entry); outside the repo: scratchpad team/STATE.md

**Where it stands:**
Not finished. builder-live is on pipefail and visibility, builder-redact2 is committing for re-review, and the final recording round follows.
