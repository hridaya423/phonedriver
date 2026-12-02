#!/usr/bin/env bash
set -euo pipefail
case ${BASH_SOURCE[0]} in */*) cd "${BASH_SOURCE[0]%/*}" ;; esac
OUT=${OUT:-build/test}
rm -rf "$OUT" && mkdir -p "$OUT"
javac -encoding UTF-8 -d "$OUT" src/dev/phonedriver/agent/TreeDelta.java test/TreeDeltaTest.java
java -cp "$OUT" dev.phonedriver.agent.TreeDeltaTest "$@"
