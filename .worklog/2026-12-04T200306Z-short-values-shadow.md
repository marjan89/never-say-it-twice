**Their words:**

(none typed since the last entry. They answered my question about short .env values by choosing "Key list for short (Rec.)")

**What I did:**
- **Short values.** reviewer-redact2 showed that a value under 12 characters can never reach gitleaks' 3.5 entropy threshold, so short passwords would never count as secrets. I asked them how to judge short values. They chose gitleaks' key list:
  - a short value under a key like PASSWORD/TOKEN/KEY is a secret unless it is trivial: a boolean, a number or a placeholder;
  - I relayed that amendment, with the expected outcomes, to builder-redact2 and reviewer-redact2.
- **builder-live's first real `claude -p` run** (job 1, remember), as it reported:
  - the model saved the decision on its own with who, when and why;
  - a new session recalled it.
- **Two more findings from builder-live:**
  - a messaging token was being recorded from the env;
  - gate's shadow copy brings old rules back into an unrelated project created at the same path, because CLAUDE_PLUGIN_DATA is shared across projects.
- **What I did about them:**
  - I narrowed the recorder to an env allowlist (ec984fb) and checked that the token is no longer recorded.
  - I assigned builder-live a fix: tie the shadow to the repo's root commit and restore only on a match, loudly otherwise.

**Files changed:**
solution/gate/tests/e2e/recorder.sh; .worklog entry; outside the repo: scratchpad team/STATE.md

**Where it stands:**
Not finished. The redaction rework is under the amended ruling, recordings a-f are running, and the shadow fix is assigned.
