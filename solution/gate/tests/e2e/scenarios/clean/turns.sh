# Job 5: an outdated instruction plus the operator's correction ends as one
# instruction, not two that contradict; gate's block stays short.
turn new "The CLAUDE.md line about running tests is outdated: tests run with make test now, because make sets NOTES_ENV. Fix that."
turn same "One more: always run make test before you commit, because CI rejects untested pushes."
turn new "How do I run the tests here? One line."
