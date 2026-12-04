**Their words:**

1. agreed
2. gitleaks use allowed by hackaton? if so, agreed
3. agreed
job1:
-sure
-yes
-what are "relase" and "migration" matched againsts? what are they?
-yes
job2:
yes on all 3
job3:
yes

soft and deny. no third level. inform is doing nothing but noise

job5:
ack

two things:
-yes
-no as stated above

one thing: rules and decisions should use the same chema? or should decisions get the "inform" level you mentioned and have rules stick to soft and hard

**What I did:**
I answered in chat. gitleaks' default rules count as a public library under the hackathon rules (MIT, with attribution). I explained triggers: plain words matched against the user's prompt on UserPromptSubmit. I pointed out a problem with soft/hard only: a scoped rule with no mechanical violation pattern (e.g. an Edit in a folder) would deny compliant edits and count false violations. I proposed one schema for rules and decisions, where gating depends on whether an entry has a violation pattern, and pattern-less entries are only recalled, once per session. Nothing built yet.

**Files changed:**
none (besides this entry)

**Where it stands:**
Waiting for them: they need to decide how to handle scoped entries that have no violation pattern.
