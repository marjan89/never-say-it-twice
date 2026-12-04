**Their words:**

(none since the last entry; builder-redact reported the fsmonitor hole confirmed)

**What I did:**
builder-redact wrote a test showing that Redactor::new currently runs a repo's own `core.fsmonitor` program; the test fails against current code. It was waiting on builder-engine for a shared git helper. To remove the wait, I gave builder-redact ownership of `src/git.rs`: a hardened `git::run(dir, args, timeout)` with its own tests, then switch git_secret_files() to it and send for review. I told builder-engine not to build its own, and to switch its git calls (merge-base) to the helper once it is merged, with its own fsmonitor test.

**Files changed:**
none (besides this entry)

**Where it stands:**
Not finished: builder-redact is building the git helper; reviewer-engine is reviewing builder-engine 7981c5e. Waiting for them on the hardened-git ruling, push/CI and the LICENSE.
