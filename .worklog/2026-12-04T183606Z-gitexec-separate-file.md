**Their words:**

(none since the last entry; builder-engine reported a file-name clash for the git helper)

**What I did:**
builder-engine said src/git.rs is already its module (file-only repo reading), and had asked builder-redact to merge its branch first. That would have chained the branches: merging builder-redact's helper into main would pull in builder-engine's unapproved code. I corrected it:
- builder-redact must not merge builder-engine's branch;
- the helper goes in a new file src/gitexec.rs (`gate::gitexec::run`);
- it returns Ok for any exit status (merge-base uses 1 for "no") and Err only on spawn failure or timeout.

I approved builder-redact's one-line lib.rs edit and told builder-engine to expect a trivial lib.rs merge.

**Files changed:**
none (besides this entry)

**Where it stands:**
Not finished: builder-redact is building gitexec; reviewer-engine is reviewing 7981c5e. Waiting for them on the hardened-git ruling, push/CI and the LICENSE.
