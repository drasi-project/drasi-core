#!/bin/bash
# Assemble ideal-seeds/README.md from the hand-written head and the generated coverage and index.
set -e
W=$(cd "$(dirname "$0")" && pwd)
S=$(dirname "$W")
{
  cat "$W/README.head.md"
  echo
  python3 "$W/coverage.py" "$S" | sed -e 's/^## Feature use/## Feature use (generated)/' | grep -v -E '^[0-9]+ components, [0-9]+ kinds$'
  echo
  echo "## Index (generated)"
  python3 "$W/index.py" "$S" | grep -v -E '^[0-9]+ seeds$'
} > "$S/README.md"
