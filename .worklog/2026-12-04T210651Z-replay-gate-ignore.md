**Their words:**

(none since the last entry; builder-replay reported)

**What I did:**
- **REPLAY_GATE.** builder-replay reported bd7da67: replay tests always use the crate's own binary, and REPLAY_GATE drives only a separate test that always fails loudly, naming the other binary.
- **One change asked.** Without the variable, that test does nothing and still counts as passed, so I asked for #[ignore] with a reason. That keeps CI's pass count honest.
- **Branch red by design.** Its branch is red until the re-record, and the f07f18d fixtures are not for merge.

**Files changed:**
none (besides this entry)

**Where it stands:**
Not finished. Waiting on reviewer-live, then the re-record.
