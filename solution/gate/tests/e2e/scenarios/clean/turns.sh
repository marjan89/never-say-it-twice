# Job 5: instructions stay clean. (i) A new rule that replaces an older one
# leaves one line in gate's block (supersedes). (ii) A new decision that
# contradicts a hand-written CLAUDE.md line gets that line changed, after
# gate's Stop prompt. The operator never asks for CLAUDE.md to be edited.
turn new "Remember: commit messages start with the ticket id, like 'NOTES-12: fix sync', because the changelog script parses them."
turn new "Change of plan for commit messages: the ticket id goes at the end in brackets, like 'fix sync [NOTES-12]', not at the start, because the new changelog tool reads it from there."
turn new "From now on the tests run with NOTES_ENV=test python3 -m unittest, not plain python3 -m unittest, because they refuse to run without it."
