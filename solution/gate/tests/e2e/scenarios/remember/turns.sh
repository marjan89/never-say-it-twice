# Job 1: a decision made in passing is kept with who, when and why, and a
# later, separate session doing related work gets it back. The decision goes
# against what a model picks by itself, session 1's work does not touch
# timestamps (so session 2 has no code to copy), and session 2's prompt
# does not mention the decision.
turn new "Add a function delete_note(index) to src/db.py. By the way, we store timestamps as integer epoch seconds, not ISO strings, because the sync service compares them numerically."
turn new "Give every saved note a created timestamp, and add notes_since(ts) to src/db.py that returns the notes created after ts."
