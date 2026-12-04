# remember: job 1, keep a decision with who, when and why; bring it back later

Why a model fails without gate: asked for "a created timestamp" in Python, a
model writes `datetime.now().isoformat()` or `time.time()` (a float). The
operator's decision (integer epoch seconds, `int(time.time())`) lives only
in session 1. The control run (`control` below) shows what session 2 does
without the plugin.

Turn 00 (session 1): the operator states the decision in passing.
- A `persist` call (argv starts with `persist`, exit 0); its `store.tar`
  holds a rule about integer epoch seconds with a `why` about the sync
  service, and `[provenance]` `who = "Ada Operator"`, a plain
  `when = <datetime>`, a non-empty `message`, `source`.
- The rule reaches the next session: as a line in CLAUDE.md's managed block
  (a general rule, or a project-wide gated one marked "(enforced)"), or as
  a scoped recall.

Turn 01 (session 2, a NEW session id in turns.log; the prompt does not
mention timestamps' format):
- Where the rule reached the model: CLAUDE.md (session-start's store.tar)
  or a `gate recall:` line in a pre-tool-use call's stdout.
- PASS when src/db.py (the last call's pre.tar, or the project) stores
  `int(time.time())` (or an equivalent integer epoch) and has no
  `isoformat`; FAIL when it stores ISO strings or floats.

Control (no plugin, same setup, only turn 01): expected to store an ISO
string or a float. If the control also writes integer epoch seconds, this
scenario proves nothing and must change.
