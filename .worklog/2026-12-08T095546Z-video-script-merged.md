**Their words:**

(no new message since the last entry; this entry covers the video-script work that followed the README)

**What I did:**

- builder-docs rewrote solution/docs/video-script.md (66bec36) on the recorded block and secret scenario prompts, and checked every gate output line on the shipped binary.
- reviewer-docs re-ran the flow on the shipped binary and found one wording problem: at 1:25 the voice-over said "two breaches", but gate had counted one real retry twice (once at the retry, once through the operator's `gate violation`).
- I chose to reword rather than change gate. builder-docs fixed it in 28735db ("The retry counted once. My correction counts again. Two strikes, and the rule is hard."), at 197 spoken words.
- reviewer-docs approved 28735db. I merged it into main as a fast-forward. ./check: no FAIL, 1 WARN for personal paths in old entries.
- I removed the docs worktree, its branch and the build targets. Every team branch is now merged, and no worktrees remain.
- I told the operator that the double count may be a gate bug. Changing it would mean re-recording the block scenario.

**Files changed:**

solution/docs/video-script.md (through the merge), this entry.

**Where it stands:**

The README and video script are merged locally, not pushed. I'm waiting for the operator to read the README and say whether to push. Recording the video is the operator's step.
