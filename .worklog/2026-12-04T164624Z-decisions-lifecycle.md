**Their words:**

ok, and decisions are always recall?

**What I did:**
I answered in chat: no. Decisions follow the same lifecycle as rules, and `kind` is only a label. Most decisions stay recall or general, but one that a tool call can break (e.g. "we use sqlx, not diesel") can get a pattern and be gated. I also proposed that every entry, general ones too, have a TOML file as the single source of who/when/why, with the CLAUDE.md managed block generated from the general entries. Nothing built yet.

**Files changed:**
none (besides this entry)

**Where it stands:**
Waiting for them: they need to confirm decision handling and the single-store idea before I draft the schema.
