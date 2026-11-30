#!/usr/bin/env bash
set -uo pipefail

usage() {
  cat <<'EOF'
runner-lost.sh: what a read answers after a Simulator's runner stopped while the Simulator stayed booted (D270, D277).

Usage: bench/experiments/runner-lost.sh <udid> [rounds]

Runs on the Mac that hosts the Simulator, from the repository, with the testbed installed. Each round opens the
testbed's Web tab, whose first read hands the session over to the runner, ends that runner by stopping the
`xcodebuild` this Simulator's runner runs under (by its pid, found by the Simulator's UDID), waits until it is gone,
and reads again. A round passes when the read answers with the page; the D270 failure answered
`device sim:<udid> disconnected`. The unit tests `lost_runner::` in crates/ios/src/device.rs cover the same retry
over a fake runner; this script covers what they cannot: a real runner, a real `xcodebuild` and `simctl list`.

Environment: PHONEDRIVER [./target/debug/phonedriver]
EOF
}

[ $# -ge 1 ] || { usage; exit 2; }
U=$1
ROUNDS=${2:-5}
PD=${PHONEDRIVER:-./target/debug/phonedriver}
pd() { "$PD" --device "sim:$U" "$@"; }
runner() { pgrep -f "xcodebuild test-without-building .*id=$U" | head -1; }

pd daemon stop >/dev/null 2>&1
passed=0
for i in $(seq 1 "$ROUNDS"); do
  xcrun simctl launch --terminate-running-process "$U" dev.phonedriver.testbed -tab web >/dev/null
  sleep 2
  pd snapshot >/dev/null
  pid=$(runner)
  if [ -z "$pid" ]; then
    echo "$i no runner started"
    continue
  fi
  kill "$pid"
  for _ in $(seq 1 50); do kill -0 "$pid" 2>/dev/null || break; sleep 0.2; done
  sleep 1
  out=$(pd snapshot 2>&1)
  if grep -q "disconnected" <<<"$out"; then
    echo "$i fail: $(grep -m1 disconnected <<<"$out")"
  elif grep -q "More" <<<"$out"; then
    echo "$i ok: the read after the runner stopped has the page"
    passed=$((passed + 1))
  else
    echo "$i fail: no page: $(head -3 <<<"$out" | tr '\n' ' ')"
  fi
done
pd daemon stop >/dev/null 2>&1
echo "passed $passed of $ROUNDS"
[ "$passed" -eq "$ROUNDS" ]
