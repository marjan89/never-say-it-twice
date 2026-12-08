**Their words:**

(no new message since the last entry; this entry covers CI after the check-ignore fix)

**What I did:**

- CI run 48148568562 on d4a62b7: tests passed on macOS and Ubuntu both times. The darwin-x64 build was cancelled twice; GitHub gave it no macOS machine for 15 minutes.
  - I reran the failed jobs twice. The third attempt went green, and CI committed binaries 08dae3c.
- I put back the committed darwin-arm64 binary in place of my local build and pulled 08dae3c (fast-forward).
  - All 4 binaries match SHA256SUMS.
- I ran the shipped binary through the launcher with the demo project's rule files.
  - The check-ignore command from the video passes.
  - `git checkout -- .claude/gate/rules` is still denied.

**Files changed:**

solution/bin/* (through the pull), this entry and the previous one.

**Where it stands:**

Done: the fix is in the shipped binaries on GitHub. Waiting for the operator's new takes and the video link.
