**Their words:**

start commiting btw.
1. good
2. yes, but record promotions. counters are ephemeral state, promotions are persistent state
3. .claude/gate

**What I did:**
I updated solution/docs/schema.md:
- added a `[promotion]` table that gate writes into the rule file when it promotes a rule to hard, and that `gate demote` removes;
- changed the level table so hard comes from `[promotion]`;
- marked the three open points as settled (path globs, ephemeral counters with persistent promotions, store under .claude/gate/).

Then I committed the work so far on main: the marketplace owner name, the schema draft and the work-log entries. I did not push.

**Files changed:**
solution/docs/schema.md, .claude-plugin/marketplace.json (already changed before this session), .worklog/ entries

**Where it stands:**
Schema settled. Next: set up the Rust crate and write the red tests.
