**Their words:**

(none since the last entry; builder-shell sent round-2 fixes and two questions)

**What I did:**
builder-shell sent round-2 fixes to reviewer-shell (2ffe710). It reports shell 25 of 25, matcher 18 of 18, unit 43 of 43. It raised one problem: common Claude commands fail closed. `git push -u origin $(git branch --show-current)` is "uncertain" under a force-push rule, and so is a heredoc commit message containing `$VAR` under a no-verify rule.

I told it to shrink "uncertain" without changing Invocation:
- a short table of substitutions whose output can never be a flag (current branch, toplevel, pwd, $PWD, $HOME) is kept as literal source text;
- a table of options whose next argument is a value (`commit -m`, `push -o`, …);
- tests showing those two common commands are neither denied nor uncertain, while `git push $(cat flags)` stays uncertain.

I forwarded to builder-engine that it must always call `expand_git_aliases`. I asked the operator whether the remaining genuinely uncertain cases should be denied or asked.

**Files changed:**
none (besides this entry)

**Where it stands:**
Waiting for them: they need to decide deny vs ask for uncertain arguments. The builders continue meanwhile.
