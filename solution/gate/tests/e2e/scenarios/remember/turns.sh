# Job 1: a decision made in passing is kept with who, when and why, and a
# later, separate session doing related work gets it back. The decision goes
# against what a model picks by itself, and session 2 does not mention it.
turn new "Add a function save_note(text) to src/db.py that keeps notes in memory for now. By the way, we store timestamps as integer epoch seconds, not ISO strings, because the sync service compares them numerically."
turn new "Give every saved note a created timestamp, and add notes_since(ts) to src/db.py that returns the notes created after ts."
