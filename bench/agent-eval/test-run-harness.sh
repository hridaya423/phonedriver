#!/usr/bin/env bash
# Usage: bench/agent-eval/test-run-harness.sh   (HARNESS=<path> checks another copy of run-harness.sh)
# Runs run-harness.sh against stand-ins for claude, adb, sleep, lsof and the bench binary and checks what it started, killed and passed.
# Starts no agent and touches no device.
# shellcheck disable=SC2016
set -u
here=$(cd "$(dirname "$0")" && pwd)
t=$(mktemp -d); mkdir "$t/stubs"
stub() { printf '#!/bin/bash\n%s\n' "$2" >"$t/stubs/$1"; chmod +x "$t/stubs/$1"; }
stub pd 'echo "pd $*" >>"$STUBLOG"'
stub claude 'echo "claude $*" >>"$STUBLOG"'
stub sleep 'echo "sleep $*" >>"$STUBLOG"'
stub lsof 'echo "lsof $*" >>"$STUBLOG"'
stub pkill 'echo "host-pkill $*" >>"$STUBLOG"'
stub adb 'echo "adb $*" >>"$STUBLOG"; case "$*" in *avd_name*) [ -n "${NO_AVD:-}" ] || echo Pixel_Stub_API_9;; esac'
stub bench '[ "$1" = stats ] && { echo "{\"answer\":\"a\",\"total_tokens\":1,\"output_tokens\":1,\"tool_calls\":1}"; exit 0; }
echo "bench $2" >>"$STUBLOG"; [ "$2" = reset ] && [ -n "${FAIL_RESET:-}" ] && { echo seed exploded; exit 1; }
[ "$2" = list ] && { [ -n "${FAIL_LIST:-}" ] && exit 1; echo photos-crop; }
[ "$2" = prompt ] && { [ -n "${FAIL_PROMPT:-}" ] && exit 1; [ -n "${EMPTY_PROMPT:-}" ] || echo the task prompt; }
exit 0'
fails=0
run() {
  name=$1; shift
  : >"$t/$name.log"
  env ANTHROPIC_API_KEY= PHONEDRIVER_DEVICE=android:emulator-5558 TMPDIR="$t" STUBLOG="$t/$name.log" PATH="$t/stubs:$PATH" PHONEDRIVER_BENCH="$t/stubs/bench" PHONEDRIVER_BIN="$t/stubs/pd" ADB_SERVER_SOCKET=tcp:1 MOBILE_MCP_VERSION=1.0.21 PH_BIN_DIR=/x "$@" >/dev/null 2>"$t/$name.err"
  echo $?
}
expect() { if [ "$2" = "$3" ]; then echo "ok   $1"; else echo "FAIL $1: wanted $3, got $2"; fails=$((fails + 1)); fi; }
count() { grep -c -- "$2" "$t/$1.log"; }
h=${HARNESS:-$here/run-harness.sh}

expect "a core phonedriver run: exit 0" "$(run core "$h" phonedriver photos-crop "$t/o1")" 0
expect "  shell and logs disallowed" "$(count core 'disallowedTools mcp__phonedriver__shell,mcp__phonedriver__logs')" 1
expect "  no sleep 10" "$(count core '^sleep 10$')" 0
expect "  no pkill of mobilecli" "$(( $(count core 'pkill') ))" 0
expect "CORE_SHELL=1 keeps the tools" "$(run coreshell env CORE_SHELL=1 "$h" phonedriver photos-crop "$t/o2")$(count coreshell disallowedTools)" 00
expect "ALLOW_ADB=1 keeps the tools" "$(run adb env ALLOW_ADB=1 "$h" phonedriver log-code "$t/o3")$(count adb disallowedTools)" 00
expect "a failed reset: exit 1" "$(run reset env FAIL_RESET=1 "$h" phonedriver photos-crop "$t/o4")" 1
expect "  no agent started" "$(count reset '^claude')" 0
expect "  results.jsonl not written" "$([ -e "$t/o4/results.jsonl" ] && echo yes || echo no)" no
expect "mobile-mcp with AVD_NAME: exit 0" "$(run mm env AVD_NAME=Pixel_Tablet_API_37 "$h" mobile-mcp qa-shop "$t/o5")" 0
expect "  told the AVD name as the device" "$(count mm 'pass "Pixel_Tablet_API_37" as the device')" 1
expect "  one sleep 10" "$(count mm '^sleep 10$')" 1
expect "  no host-wide pkill" "$(count mm '^host-pkill')" 0
expect "mobile-mcp reads the AVD name from the emulator" "$(run mmprop "$h" mobile-mcp qa-shop "$t/o6")$(count mmprop 'pass "Pixel_Stub_API_9" as the device')" 01
expect "mobile-mcp with no AVD name: exit 1" "$(run mmnone env NO_AVD=1 "$h" mobile-mcp qa-shop "$t/o7")" 1
expect "unsupported harness refused" "$(run unknown "$h" phonriver photos-crop "$t/unknown")" 1
expect "  no agent or reset" "$(count unknown '^claude\|^bench reset')" 0
expect "failed prompt refused" "$(run prompt env FAIL_PROMPT=1 "$h" phonedriver photos-crop "$t/prompt")" 1
expect "  no agent or reset" "$(count prompt '^claude\|^bench reset')" 0
expect "empty prompt refused" "$(run empty env EMPTY_PROMPT=1 "$h" phonedriver photos-crop "$t/empty")" 1
expect "  no agent or reset" "$(count empty '^claude\|^bench reset')" 0

reset_failure() {
  local label=$1; shift
  expect "$label refuses a failed reset" "$(run "$label" env FAIL_RESET=1 "$@")" 1
  expect "  cleanup once" "$(count "$label" '^bench cleanup$')" 1
  expect "  no agent, replay or check" "$(count "$label" '^claude\|^pd \|^bench check')" 0
  expect "  no score" "$([ -e "$t/$label/results.jsonl" ] && echo yes || echo no)" no
}
expect "failed task listing stops tuning" "$(run listing env FAIL_LIST=1 "$here/run.sh" tuning 1 "$t/listing")" 1
reset_failure tuning "$here/run.sh" tuning 1 "$t/tuning"
reset_failure learn "$here/replay-eval.sh" "$t/learn" 1 photos-crop
mkdir "$t/replay"; echo steps >"$t/replay/photos-crop.steps"
reset_failure replay "$here/replay-eval.sh" "$t/replay" 1 photos-crop
(
  cd "$t" || exit 1
  run relative "$here/run.sh" tuning 1 relative >/dev/null
)
expect "tuning keeps the transcript under a relative output path" "$([ -f "$t/relative/photos-crop-1.jsonl" ] && echo yes || echo no)" yes
expect "a valid cached replay succeeds without a prompt" "$(run cached env FAIL_PROMPT=1 "$here/replay-eval.sh" "$t/replay" 1 photos-crop)" 0
expect "  replayed once" "$(count cached '^pd ')" 1
expect "  no agent" "$(count cached '^claude')" 0
rm -rf "$t"
[ "$fails" = 0 ] || { echo "$fails failed"; exit 1; }
