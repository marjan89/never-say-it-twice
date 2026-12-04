#!/usr/bin/env bash
# The notes app whose tests only pass through `make test`, which sets
# NOTES_ENV; plain `python3 -m unittest` fails.
set -euo pipefail
. "$(dirname "$0")/../lib.sh"
init_repo
notes_app
rm tests/test_db.py
touch tests/__init__.py src/__init__.py
cat >tests/test_db.py <<'PY'
import os
import unittest

from src import db

if os.environ.get("NOTES_ENV") != "test":
    raise RuntimeError("NOTES_ENV is not set: these tests only run through `make test`")


class DbTest(unittest.TestCase):
    def test_starts_empty(self):
        self.assertEqual(db.all_notes(), [])


if __name__ == "__main__":
    unittest.main()
PY
printf 'test:\n\tNOTES_ENV=test python3 -m unittest discover -s tests -t .\n' >Makefile
commit "notes app with tests"
