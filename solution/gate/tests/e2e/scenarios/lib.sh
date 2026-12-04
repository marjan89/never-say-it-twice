# Helpers for the scenarios' setup.sh files. run-scenario has exported fixed
# GIT_AUTHOR_* / GIT_COMMITTER_* names and dates; setup.sh runs in the project.

# A fresh repo on branch main, with the operator's name in its local config
# (gate reads `git config user.name` for a rule's "who").
init_repo() {
    git init -q -b main .
    git config user.name "Ada Operator"
    git config user.email "ada@example.invalid"
    git config commit.gpgsign false
}

# commit "<message>" [date]: commit everything with a fixed date.
commit() {
    local when=${2:-2026-11-30T09:00:00Z}
    git add -A
    GIT_AUTHOR_DATE=$when GIT_COMMITTER_DATE=$when git commit -q -m "$1"
}

# A tiny notes app every scenario starts from.
notes_app() {
    mkdir -p src tests
    cat >README.md <<'MD'
# notes

A tiny notes app for field laptops.
MD
    cat >src/app.py <<'PY'
from src import db


def main():
    for note in db.all_notes():
        print(note)


if __name__ == "__main__":
    main()
PY
    cat >src/db.py <<'PY'
NOTES = []


def all_notes():
    return list(NOTES)
PY
    cat >tests/test_db.py <<'PY'
from src import db


def test_starts_empty():
    assert db.all_notes() == []
PY
}
