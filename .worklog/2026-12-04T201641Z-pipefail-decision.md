**Their words:**

(answer to my question on masked pipeline failures) no output guessing. Make the exit code honest instead. in PreToolUse, when a bash command contains a pipeline, return updatedInput with the command prefixed by "set -o pipefail". now a failing stage fails the whole call and PostToolUseFailure sees it. then treat closing early as success. hook docs first that updatedInput works for bash

**What I did:**
- **builder-live's run 1 of a-f**, as it reported:
  - The model-side results are void. A CLAUDE.md in /private/tmp that isn't ours was loaded into every scenario.
  - Gate-side, jobs a, b, c and e worked.
  - Job d failed because `| tail` hid the failing exit code.
  - Job f failed because the model saved a general rule with no violation pattern.
  - It fixed two gate bugs: commands now find the plugin data folder, and failed gate commands no longer trigger the failure question.
- **Decisions on that.** I approved moving the projects under $TMPDIR with a loud check for parent CLAUDE.md files, and its three usage-text improvements.
- **Masked failures.** I asked them about job d. They chose `set -o pipefail` through PreToolUse updatedInput. I am checking the hooks docs first, through a docs agent, that updatedInput works for Bash without auto-approving the call.
- **Main.** I merged builder-replay's approved replay tests into main (6fd9823) and ran the full suite myself: 390 passed, 0 failed, 4 ignored, clippy clean.
- **Replay fixtures on hold.** builder-replay had imported the contaminated a-f recordings (fa6a563). I put that on hold so the other project's CLAUDE.md text never gets committed.
- **Redaction decisions for builder-redact2:**
  - approved the test value change word42 → wqrd42;
  - under password-like keys, stopwords count only as exact matches, so supersecretvalue stays secret;
  - the letters-only allowlist stays out.

**Files changed:**
merge of builder-replay's work into main; .worklog entry; outside the repo: scratchpad team/STATE.md

**Where it stands:**
Not finished. The pipefail change waits on the docs check. The clean re-record of a-f, the redaction re-review and the shadow fix are in progress.
