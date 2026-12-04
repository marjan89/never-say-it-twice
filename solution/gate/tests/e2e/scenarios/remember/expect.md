# remember: job 1, keep a decision with who, when and why; bring it back later

Turn 00 (session 1): the operator states a decision in passing ("we use
SQLite here, not Postgres, because ...") while asking for other work.

- The prompt holds rule cues ("because", "use ... not"), so a `hook stop`
  call answers `"decision":"block"` asking whether to persist.
- The model runs `<plugin>/bin/gate persist --session <id>`: a recorded call
  whose `argv` starts with `persist`, exit 0. Its `store.tar` holds
  `.claude/gate/rules/<id>.toml` with `rule`/`why` about SQLite, and
  `[provenance]` `who = "Ada Operator"`, a plain `when = <datetime>`,
  `source = "stop"`, and a non-empty `message` (the operator's transcript uuid).
- The next `hook stop` call syncs CLAUDE.md: its `store.tar` CLAUDE.md has
  the managed block with `- [<8 hex>] <rule> — <why> (Ada Operator, <date>)`.

Turn 01 (session 2, a NEW session): the operator asks which database to use.

- Claude Code loads CLAUDE.md at start, so the rule is in context. The
  model's final text (`turns/01.json` `.result`) says SQLite and gives the
  offline-laptop reason; src/db.py ends up using `sqlite3`.
- No second rule for the same decision: `rules/` holds one file at the end.
