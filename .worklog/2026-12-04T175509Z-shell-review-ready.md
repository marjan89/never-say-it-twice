**Their words:**

(none since the last entry; builder-shell signalled review ready)

**What I did:**
Nothing beyond reading the report. builder-shell merged main into its branch and asked reviewer-shell to review 3de7852. It reports, on the merged result:
- shell 25 of 25, matcher 18 of 18, src unit tests 28 of 28, schema 37 of 37;
- the approved fingerprint test change is in its own commit (2cdb661);
- recursion/size limits are in, with tests that force them;
- the pnpm/yarn built-in exception is in.

I have not run these myself yet. I will before merging, once reviewer-shell approves.

**Files changed:**
none (besides this entry)

**Where it stands:**
Not finished: reviewer-shell is reviewing builder-shell; the other builders are working.
