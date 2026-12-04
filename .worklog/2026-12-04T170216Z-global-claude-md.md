**Their words:**

agreed with SessionStart idempotent init. all works. one more thing, and this is important so add it to your global claude md and reread it:

[pasted: working principles for Claude on failure, honest reporting, closed loops, evidence and corrections, about 25 lines]

**What I did:**
I found that this session's config folder (the hackathon account) had no global CLAUDE.md. Their main ~/.claude/CLAUDE.md already holds this text but isn't loaded under this account. I created the account's global CLAUDE.md with the pasted text, copied word for word (21 lines). I re-read it in my context and confirmed in chat how it applies to the plugin work. The `try-plugin` runs leave user settings out, so this file doesn't affect plugin testing.

**Files changed:**
[removed]/.claude/accounts/hackathon/CLAUDE.md (outside the repo, new)

**Where it stands:**
Done. It takes effect from the next session; in this one I'm following it because I've read it. Next step is the TOML design.
