**Their words:**

ahve we mocked claude p?

**What I did:**
The push went through (dea90b7..2b61bc8): their updated hook dropped one term for this repo, and gitleaks was clean with the ignore file. The push triggered CI run 47406008757 ("build gate"), which I'm watching in the background.

To their question: no `claude -p` mock exists. The 372 tests feed the binary real captured hook payloads, which simulates Claude Code's hook calls and runs in CI. Real `claude -p` end-to-end runs have not been done yet; they are next.

**Files changed:**
none (besides this entry)

**Where it stands:**
Not finished: CI build running; end-to-end runs next.
