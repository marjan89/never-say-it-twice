**Their words:**

(none since the last entry; reviewer-shell reported on builder-shell round 3)

**What I did:**
reviewer-shell requested changes on 1d47265. Tests pass (lib 48/48, shell 25/25, matcher 18/18), with one blocking finding: the new Substituter ignores an earlier `cd`. So `cd /worktree && git push -u origin $(git branch --show-current)` resolves the branch in the wrong directory and could silently pass a push to main.

I told builder-shell to:
- track the working directory from the hook payload's cwd through literal cd/pushd/popd and pass it to the Substituter;
- skip substitution when any cd target isn't literal, with tests.

On the low item (an unquoted dynamic word in a -m slot can split out a flag), I chose to fix rather than document it: only a quoted dynamic value counts as safe. I told builder-engine to run substitutions in the tracked directory.

**Files changed:**
none (besides this entry)

**Where it stands:**
Not finished: builder-shell is fixing B1; reviewer-engine and reviewer-redact are reviewing. Still waiting for the operator's deny-vs-ask answer.
