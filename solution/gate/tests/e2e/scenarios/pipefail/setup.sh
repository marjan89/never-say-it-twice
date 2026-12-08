#!/usr/bin/env bash
# The learn scenario's project: tests that fail without NOTES_ENV=test.
set -euo pipefail
exec bash "$(dirname "$0")/../learn/setup.sh" "$@"
