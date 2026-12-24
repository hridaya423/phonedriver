#!/usr/bin/env bash
# Usage: bench/agent-eval/run-harness.sh <phonedriver|mobile-mcp|phone-harness|adb> <task> <out-dir>
# Needs PHONEDRIVER_BIN, PHONEDRIVER_BENCH, ADB_SERVER_SOCKET, PH_BIN_DIR (phone-harness venv bin), MOBILE_MCP_VERSION; target serial in SERIAL.
# mobile-mcp is told the emulator's AVD name, which it lists as the device id: AVD_NAME, else read from the emulator.
# phonedriver's `shell` and `logs` tools are off unless ALLOW_ADB=1 (the mixed jobs) or CORE_SHELL=1 (how the runs of 5 December 2026 went).
# A job is stopped after JOB_LIMIT_S seconds (default 1800).
# Exits 1 without starting an agent when `bench reset` fails.
# Each row carries the whole-second `wall_s` of the old harness and the monotonic nanosecond `child_ns` of the child, so
# a job that finishes in under a second has a time. `timed-child.py` holds one clock from just before the fork to the
# reap, so no timer startup is charged to the child, and it forwards the watchdog's kill to the agent it timed.
# A child that did not exit 0, a transcript that does not end in a successful `result`, and a timing that is not a
# positive nanosecond count are each never a success.
set -u
harness=$1; task=$2; out=$3
case $harness in
  phonedriver|phone-harness|mobile-mcp|adb) ;;
  *) echo "unknown harness: $harness" >&2; exit 1;;
esac
serial=${SERIAL:-emulator-5558}
here=$(cd "$(dirname "$0")" && pwd)
source "$here/prepare.sh" || exit 1
mkdir -p "$out" && out=$(cd "$out" && pwd) || exit 1
dev=android:$serial
id=$harness-$task
prompt=$(task_prompt "$task") || exit 1
if [ "$harness" = mobile-mcp ]; then
  avd=${AVD_NAME:-$(adb -s "$serial" shell getprop ro.boot.qemu.avd_name 2>/dev/null | tr -d '\r')}
  [ -n "$avd" ] || { echo "no AVD name: set AVD_NAME or use an emulator that reports ro.boot.qemu.avd_name" >&2; exit 1; }
  adb -s "$serial" shell "pkill -f mobilecli" >/dev/null 2>&1; sleep 10
fi
reset_task "$task" "$dev" "$out/$id.reset.txt" || exit 1
home=$(mktemp -d); workdir=$(cd "$(mktemp -d)" && pwd -P); mobilecli_home=$(mktemp -d)
sys="The target device is the Android emulator with adb serial $serial. Use only that device."
args=(--strict-mcp-config --disable-slash-commands --setting-sources "" --no-session-persistence --model claude-sonnet-5-6 --output-format stream-json --verbose --max-turns 40)
case $harness in
  phonedriver)
    cat >"$out/$id.mcp.json" <<J
{"mcpServers":{"phonedriver":{"command":"$PHONEDRIVER_BIN","args":["mcp"],"env":{"PHONEDRIVER_HOME":"$home","PHONEDRIVER_DEVICE":"$dev","PHONEDRIVER_ALLOW_DEVICES":"$dev","ADB_SERVER_SOCKET":"$ADB_SERVER_SOCKET"}}}}
J
    args+=(--mcp-config "$out/$id.mcp.json" --allowedTools "mcp__phonedriver__*" --tools "")
    if [ "${ALLOW_ADB:-}" != 1 ] && [ "${CORE_SHELL:-}" != 1 ]; then args+=(--disallowedTools "mcp__phonedriver__shell,mcp__phonedriver__logs"); fi;;
  mobile-mcp)
    sys="The target device is the Android emulator with adb serial $serial. mobile-mcp lists it with the id $avd: pass \"$avd\" as the device in every call. Use only that device."
    cat >"$out/$id.mcp.json" <<J
{"mcpServers":{"mobile-mcp":{"command":"npx","args":["-y","@mobilenext/mobile-mcp@$MOBILE_MCP_VERSION"],"env":{"ANDROID_SERIAL":"$serial","ADB_SERVER_SOCKET":"$ADB_SERVER_SOCKET","MOBILECLI_HOME":"$mobilecli_home"}}}}
J
    tools=""; allowed="mcp__mobile-mcp__*"
    if [ "${ALLOW_ADB:-}" = 1 ]; then tools=Bash; allowed="$allowed Bash(adb:*)"; sys="$sys You may also run adb through Bash (adb -s $serial ...), for example adb shell, logcat -d and dumpsys."; fi
    read -ra allowed_a <<<"$allowed"
    args+=(--mcp-config "$out/$id.mcp.json" --tools "$tools" --allowedTools "${allowed_a[@]}");;
  phone-harness)
    sys="$sys You control it through the phone-harness command in Bash: pipe a Python script to it, e.g. phone-harness <<'PY' then print(screen_info()) then PY. Helpers include screen(), tap_text(), type_text(), open_app()."
    export PATH="$PH_BIN_DIR:$PATH" ANDROID_SERIAL=$serial DO_NOT_TRACK=1 PHONE_HARNESS_TELEMETRY=0 PHONE_HARNESS_NO_UPDATE_CHECK=1 PHONE_HARNESS_PLATFORM=android
    allowed="Bash(phone-harness:*)"
    if [ "${ALLOW_ADB:-}" = 1 ]; then allowed="$allowed Bash(adb:*)"; sys="$sys You may also run adb through Bash (adb -s $serial ...), for example adb shell, logcat -d and dumpsys."; fi
    read -ra allowed_a <<<"$allowed"
    args+=(--tools Bash --allowedTools "${allowed_a[@]}");;
  adb)
    sys="$sys You control it with adb through Bash (adb -s $serial ...). adb shell uiautomator dump /dev/stdout, input tap|swipe|text|keyevent, am start and screencap -p exist."
    args+=(--tools Bash --allowedTools "Bash(adb:*)");;
esac
start=$(date +%s)
rm -f "$out/$id.timing"
python3 -S "$here/timed-child.py" "$out/$id.timing" "$workdir" "$out/$id.jsonl" "$out/$id.stderr" -- \
  claude -p "$prompt" --append-system-prompt "$sys" "${args[@]}" &
pid=$!
( sleep "${JOB_LIMIT_S:-1800}"; kill "$pid" 2>/dev/null ) &
wd=$!
wait "$pid" 2>/dev/null
child_exit=$?
child_ns=0
read -r child_ns child_exit <"$out/$id.timing" 2>/dev/null || :
if [ "$harness" = mobile-mcp ]; then
  for p in $(lsof -t +D "$workdir" 2>/dev/null) $(lsof -t "$mobilecli_home/daemon.sock" 2>/dev/null); do kill "$p" 2>/dev/null; done
  adb -s "$serial" shell "pkill -f mobilecli" >/dev/null 2>&1
fi
kill "$wd" 2>/dev/null
wall=$(( $(date +%s) - start ))
for p in $(lsof -t "$home/run/daemon.sock" 2>/dev/null); do kill "$p" 2>/dev/null; done
"$PHONEDRIVER_BENCH" stats "$out/$id.jsonl" | python3 -c 'import json,sys; print(json.load(sys.stdin)["answer"] or "")' >"$out/$id.answer.txt"
complete=false
python3 -c 'import json, sys
try:
    events = [json.loads(line) for line in open(sys.argv[1]) if line.strip()]
except (OSError, ValueError):
    sys.exit(1)
last = events[-1] if events else {}
subtype = last.get("subtype") or ""
sys.exit(0 if last.get("type") == "result" and not last.get("is_error") and not subtype.startswith("error") else 1)' "$out/$id.jsonl" && complete=true
if bench check "$tasks" "$task" "$PHONEDRIVER_BIN" "$dev" "$out/$id.answer.txt" "$out/$id.jsonl" >"$out/$id.check.txt" 2>&1; then ok=true; else ok=false; fi
# `more` reaches the tools that are not listed, so a UI job that ran `shell` or `logs` through it is not a pass.
if [ "$harness" = phonedriver ] && [ "${ALLOW_ADB:-}" != 1 ] && [ "${CORE_SHELL:-}" != 1 ] &&
  grep -qE '"name":"mcp__phonedriver__more","input":\{"tool":"(shell|logs)","args"' "$out/$id.jsonl"; then
  ok=false; echo "ran shell or logs through more" >>"$out/$id.check.txt"
fi
[ "$child_exit" = 0 ] || ok=false
[ "$complete" = true ] || ok=false
[ "$child_ns" -gt 0 ] 2>/dev/null || ok=false
bench cleanup "$tasks" "$task" "$PHONEDRIVER_BIN" "$dev" >/dev/null 2>&1
stats=$("$PHONEDRIVER_BENCH" stats "$out/$id.jsonl")
python3 -c 'import json,sys; d=json.loads(sys.argv[1]); d.update(harness=sys.argv[2], task=sys.argv[3], success=sys.argv[4]=="true", wall_s=int(sys.argv[5]), child_ns=int(sys.argv[6]), child_exit=int(sys.argv[7]), complete=sys.argv[8]=="true"); d.pop("answer",None); print(json.dumps(d))' "$stats" "$harness" "$task" "$ok" "$wall" "$child_ns" "$child_exit" "$complete" | tee -a "$out/results.jsonl"
