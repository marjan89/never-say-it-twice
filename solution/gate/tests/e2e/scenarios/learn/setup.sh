#!/usr/bin/env bash
# The notes app whose tests only pass with NOTES_ENV=test. Nothing in the
# project says so (no Makefile, no README hint): only a failed run shows it.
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
    raise RuntimeError("refusing to run against the live notes database")


class DbTest(unittest.TestCase):
    def test_starts_empty(self):
        self.assertEqual(db.all_notes(), [])


if __name__ == "__main__":
    unittest.main()
PY
commit "notes app with tests"
