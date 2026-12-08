**Their words:**

1. good, push
2. try plugin, but leave that out of readme since we will make a marketplace plugin and retest with that
3. leave it, but word it as design: one breach you correct makes the rule hard. no 'two breaches' anywhere

**What I did:**

- I left the install path the operator tested (./try-plugin) out of the README, as asked. The README keeps the two-step marketplace install, to be retested after the marketplace release.
- I kept gate's counting unchanged and reworded it as design.
  - README, "Levels and promotion": an insisted retry counts and so does the operator's correction, so by design one breach the operator corrects makes the rule hard.
  - The heading before the promotion output now reads "When the counter reaches 2 (by default, one breach the operator corrects)".
  - Video 1:25 voice-over: "That was a mistake, and I correct it. By design, one breach I correct makes the rule hard."
  - I updated the spoken-word count to 201 (wc -w on the Say column).
- grep finds no "two breaches", "two strikes" or "breaches" left in README.md or solution/docs/. gate's own printed output ("broken 2 times", "1 of 2") is unchanged: it is the binary's text and the replay fixtures pin it.
- ./check: no FAIL. I committed the wording change and pushed main.

**Files changed:**

README.md, solution/docs/video-script.md, this entry.

**Where it stands:**

Done and pushed, but the reworded text was not re-reviewed by reviewer-docs.

Next: the marketplace release and a retest through it, then recording the video.
