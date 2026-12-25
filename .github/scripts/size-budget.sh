#!/usr/bin/env bash
set -euo pipefail
budget=36000000
size=$(stat -f %z "$1")
gz=$(gzip -9 -c "$1" | wc -c | tr -d ' ')
echo "release binary: $size bytes, $gz gzipped, budget $budget"
[ "$size" -le "$budget" ] || { echo "::error::the release binary is $size bytes, over the budget of $budget; see D1210 before raising it"; exit 1; }
