**Their words:**

both fails need to be loud tho regardless of default setting

**What I did:**
I told builder-engine that every fail-closed and fail-open outcome must reach both channels:
- the agent: the deny reason, or additionalContext;
- the operator: the top-level `systemMessage` in the hook JSON, naming the rule, the reason and the mode.

That covers unparsable, unresolvable, limit, uncertain, store/lock errors, soft denies and promotions, with tests asserting systemMessage in both modes. I recorded it in review-triage.md.

I have not yet verified that Claude Code shows systemMessage to the user. It needs an interactive check, since -p output may not show it.

**Files changed:**
solution/docs/review-triage.md

**Where it stands:**
Not finished: the builders are on review fixes. I still need to verify interactively that systemMessage is displayed.
