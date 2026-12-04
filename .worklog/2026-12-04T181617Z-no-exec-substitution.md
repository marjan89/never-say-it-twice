**Their words:**

ah, it's a nested command. and we are intercepting at pre tool use hook. we cant execute nested as it might produce a sideeffect. can we expand recursively with treesitter? nested commands $()?

**What I did:**
I explained that tree-sitter already walks nested `$(…)` and checks the inner command against rules, but parsing can't produce a substitution's output. For the allowlisted queries, though, the value can be read from files without executing anything:
- the branch from .git/HEAD, including worktree .git files;
- the toplevel from the folder holding .git;
- the commit from refs or packed-refs;
- pwd from the tracked folder.

I sent two steers. To builder-engine: its Substituter reads files only and never spawns a process, with temp-repo tests. To builder-shell: substitute only when every earlier invocation in the command is a tracked cd or on a short read-only list, so a `git checkout main && git push … $(git branch --show-current)` never resolves, with tests.

**Files changed:**
none (besides this entry)

**Where it stands:**
Not finished: builder-shell and builder-engine are implementing; reviewers are on all three. Still waiting for the operator's deny-vs-ask answer.
