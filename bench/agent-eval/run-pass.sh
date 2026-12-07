#!/usr/bin/env bash
# Usage: bench/agent-eval/run-pass.sh <phonedriver|mobile-mcp|phone-harness|adb> <out-dir>
# One pass of the nine jobs of docs/bench/jobs.md for one harness: the seven `jobs` tasks with the harness's own tools,
# then the two `jobs-mixed` tasks with adb allowed (ALLOW_ADB=1). The adb harness runs the two mixed tasks only.
# It refuses to start when ANTHROPIC_API_KEY is set, when the device does not answer, when the guest load is over
# MAX_LOAD (default 3), when no window has focus, or when <out-dir> already holds a pass.
# Needs the environment run-harness.sh and jobs/jobs.py list.
set -u
[ -z "${ANTHROPIC_API_KEY:-}" ] || { echo "ANTHROPIC_API_KEY is set" >&2; exit 1; }
harness=$1; out=$2
serial=${SERIAL:-emulator-5558}
here=$(cd "$(dirname "$0")" && pwd)
guest() { adb -s "$serial" shell "$1" 2>/dev/null | tr -d '\r'; }
load=$(guest "cat /proc/loadavg" | cut -d' ' -f1)
[ -n "$load" ] || { echo "$serial does not answer" >&2; exit 1; }
awk -v l="$load" -v m="${MAX_LOAD:-3}" 'BEGIN { exit !(l <= m) }' || { echo "guest load $load is over ${MAX_LOAD:-3}" >&2; exit 1; }
focus=$(guest "dumpsys window" | grep mCurrentFocus)
case $focus in ""|*"=null"*|*"Not Responding"*) echo "no usable window focus on $serial: $focus" >&2; exit 1;; esac
[ ! -e "$out/results.jsonl" ] || { echo "$out already holds a pass" >&2; exit 1; }
mkdir -p "$out"
echo "$(date -u +%FT%TZ) start $harness load $(guest "cat /proc/loadavg" | cut -d' ' -f1-3)" >"$out/pass.txt"
[ "$harness" = adb ] || "$here/run-jobs.sh" "$harness" "$out" qa-signup qa-shop relay-code chrome-prefs clock-settings messages-pin-archive photos-crop || exit 1
ALLOW_ADB=1 "$here/run-jobs.sh" "$harness" "$out" wakelock-restrict log-code || exit 1
echo "$(date -u +%FT%TZ) end load $(guest "cat /proc/loadavg" | cut -d' ' -f1-3)" >>"$out/pass.txt"
