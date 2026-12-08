**Their words:**

do you want me to remove that .claude from projects while you are working on this?

**What I did:**
I answered that removing it is not needed. It holds only settings.local.json, and Claude Code reads settings from the project folder only; the ancestor check now refuses only on memory files. I named the one gap: that parent settings are not loaded comes from the docs, and I have not verified it in a run. Moving the folder aside for the e2e round would remove that doubt if they don't need it. I did not touch it.

**Files changed:**
none (besides this entry)

**Where it stands:**
Waiting for them on the .claude question. The checks on merged main are still running.
