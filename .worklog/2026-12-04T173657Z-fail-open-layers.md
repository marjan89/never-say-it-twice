**Their words:**

(none since the last entry; reviewer-shell reported ready)

**What I did:**
reviewer-shell said it is ready, and its probe plan raised a fail-open risk: deep recursion can overflow the stack. That aborts the process, and Claude Code doesn't block on that. I added two requirements and sent them out:
- **To builder-shell:** bounded recursion and input size, returning a ParseError, with tests that force each limit.
- **To builder-redact:** the launcher maps any exit other than 0/2, or a death by signal, to exit 2 with a loud message.

I told builder-engine how the defences layer, and that it must not exit non-zero on the non-blocking events. All four reviewers' and builders' readiness so far: 3 reviewers waiting, no builder reports yet.

**Files changed:**
none (besides this entry)

**Where it stands:**
Not finished: the builders are working. Still waiting for the operator to answer D1-D8.
