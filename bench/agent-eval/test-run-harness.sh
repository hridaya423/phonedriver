#!/usr/bin/env bash
# Usage: bench/agent-eval/test-run-harness.sh   (HARNESS=<path> checks another copy of run-harness.sh)
# Runs run-harness.sh against stand-ins for claude, adb, sleep, lsof and the bench binary and checks what it started, killed and passed.
# Also checks the whole child timing it writes, a subsecond child and a child that fails, that a no-op child is charged
# no timer startup, that a transcript which does not end in a successful result and a run whose timing was never
# written are not successes, that a watchdog kill reaches the agent it timed even when it catches the signal and exits
# 0 or ignores it, and what summarize.py and compare.py make of both clocks, of an incomplete run and of a missing one.
# The `sleep 1800` stand-in waits for two real seconds so the watchdog does not race the child, and a run records the child's own exit.
# Also checks which resets mint an evidence directory (log-code alone), that the agent under evaluation never inherits
# it, and that cleanup deletes that run's record and leaves anything else in the directory standing — including every
# file of a directory that was replaced by a link or by another 0700 directory the same account made, and that the
# identity handed over is the device and inode Python's `os.lstat` reports for that directory.
# Starts no agent and touches no device.
# shellcheck disable=SC2016
set -u
here=$(cd "$(dirname "$0")" && pwd)
t=$(mktemp -d); mkdir "$t/stubs"
stub() { printf '#!/bin/bash\n%s\n' "$2" >"$t/stubs/$1"; chmod +x "$t/stubs/$1"; }
stub pd 'echo "pd $*" >>"$STUBLOG"'
stub claude 'echo "claude $*" >>"$STUBLOG"; echo "agentdir ${JOBS_RUN_DIR:-unset}" >>"$STUBLOG"
printf "%s\n" "{\"type\":\"system\",\"subtype\":\"init\"}" "{\"type\":\"assistant\",\"message\":{\"id\":\"m1\",\"content\":[],\"usage\":{\"input_tokens\":1,\"output_tokens\":1}}}"
if [ -n "${ERROR_RESULT:-}" ]; then printf "%s\n" "{\"type\":\"result\",\"subtype\":\"error_during_execution\",\"is_error\":true,\"num_turns\":1,\"result\":\"boom\",\"usage\":{\"input_tokens\":1,\"output_tokens\":1}}"
elif [ -z "${NO_RESULT:-}" ]; then printf "%s\n" "{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"num_turns\":1,\"result\":\"done\",\"usage\":{\"input_tokens\":1,\"output_tokens\":1}}"
fi
[ -n "${TRAILING_JUNK:-}" ] && printf "%s\n" "{\"type\":\"assistant\",\"message\":"
[ -n "${LATE_EVENT:-}" ] && printf "%s\n" "{\"type\":\"assistant\",\"message\":{\"id\":\"m2\",\"content\":[],\"usage\":{\"input_tokens\":1,\"output_tokens\":1}}}"
[ -n "${SLOW_CHILD:-}" ] && python3 -c "import time; time.sleep(0.4)"
[ -n "${HANG_CHILD:-}" ] && { trap "echo child-term >>\"\$STUBLOG\"; exit 143" TERM; for i in $(seq 200); do /bin/sleep 0.05; done; }
[ -n "${TRAP_ZERO:-}" ] && { trap "echo child-held >>\"\$STUBLOG\"; exit 0" TERM; for i in $(seq 200); do /bin/sleep 0.05; done; }
[ -n "${IGNORE_CHILD:-}" ] && { trap : TERM; for i in $(seq 200); do /bin/sleep 0.05; done; echo child-survived >>"$STUBLOG"; }
[ -n "${FAIL_CHILD:-}" ] && exit 3
exit 0'
stub sleep 'echo "sleep $*" >>"$STUBLOG"; [ -n "${FAST_WATCHDOG:-}" ] && { /bin/sleep 1; exit 0; }; [ "${1:-}" = 1800 ] && /bin/sleep 2'
stub lsof 'echo "lsof $*" >>"$STUBLOG"'
stub pkill 'echo "host-pkill $*" >>"$STUBLOG"'
stub adb 'echo "adb $*" >>"$STUBLOG"; case "$*" in *avd_name*) [ -n "${NO_AVD:-}" ] || echo Pixel_Stub_API_9;; esac'
stub bench '[ "$1" = stats ] && { echo "{\"answer\":\"a\",\"total_tokens\":1,\"output_tokens\":1,\"tool_calls\":1}"; exit 0; }
echo "bench $2" >>"$STUBLOG"; echo "dir ${JOBS_RUN_DIR:-unset}" >>"$STUBLOG"; [ "$2" = reset ] && [ -n "${FAIL_RESET:-}" ] && { echo seed exploded; exit 1; }
[ "$2" = reset ] && [ "$4" = log-code ] && [ -n "${JOBS_RUN_DIR:-}" ] && {
  id=$(python3 -c "import os, sys; s = os.lstat(sys.argv[1]); print(\"%d:%d\" % (s.st_dev, s.st_ino))" "$JOBS_RUN_DIR")
  [ "$id" = "${JOBS_RUN_DIR_ID:-}" ] && echo "id same" >>"$STUBLOG" || echo "id other" >>"$STUBLOG"
  if [ -n "${REPLACE_DIR:-}" ]; then
    mkdir -p "$TMPDIR/elsewhere"; echo mine >"$TMPDIR/elsewhere/keep"
    rm -rf "$JOBS_RUN_DIR"; ln -s "$TMPDIR/elsewhere" "$JOBS_RUN_DIR"
  elif [ -n "${SWAP_DIR:-}" ]; then
    echo record >"$JOBS_RUN_DIR/log-code"
    mv "$JOBS_RUN_DIR" "$TMPDIR/original"
    mkdir "$JOBS_RUN_DIR"; chmod 700 "$JOBS_RUN_DIR"
    echo mine >"$JOBS_RUN_DIR/log-code"; echo sentinel >"$JOBS_RUN_DIR/keep-me"
  else
    echo record >"$JOBS_RUN_DIR/log-code"; echo sentinel >"$JOBS_RUN_DIR/keep-me"
  fi
}
[ "$2" = check ] && [ -n "${FAIL_CHECK:-}" ] && { echo "check step 1: \`python3 jobs/jobs.py check photos-crop\` failed: unresolved: no pickup code was recorded for this run"; exit 2; }
[ "$2" = list ] && { [ -n "${FAIL_LIST:-}" ] && exit 1; echo photos-crop; [ -z "${LIST_MIXED:-}" ] || echo log-code; }
[ "$2" = prompt ] && { [ -n "${FAIL_PROMPT:-}" ] && exit 1; [ -n "${EMPTY_PROMPT:-}" ] || echo the task prompt; }
exit 0'
fails=0
run() {
  name=$1; shift
  : >"$t/$name.log"
  env ANTHROPIC_API_KEY= PHONEDRIVER_DEVICE=android:emulator-5558 TMPDIR="$t" JOBS_RUN_DIR="$t/foreign" JOBS_RUN_DIR_ID="$t/foreign" STUBLOG="$t/$name.log" PATH="$t/stubs:$PATH" PHONEDRIVER_BENCH="$t/stubs/bench" PHONEDRIVER_BIN="$t/stubs/pd" ADB_SERVER_SOCKET=tcp:1 MOBILE_MCP_VERSION=1.0.21 PH_BIN_DIR=/x "$@" >/dev/null 2>"$t/$name.err"
  echo $?
}
expect() { if [ "$2" = "$3" ]; then echo "ok   $1"; else echo "FAIL $1: wanted $3, got $2"; fails=$((fails + 1)); fi; }
count() { grep -c -- "$2" "$t/$1.log"; }
val() {
  python3 -c '
import json, sys
d = json.loads(open(sys.argv[1] + "/results.jsonl").read().splitlines()[-1])
ns = d.get("child_ns")
print({
    "timed": "yes" if isinstance(ns, int) and 0 < ns < 10**9 else "no",
    "measured": "yes" if isinstance(ns, int) and ns > 0 else "no",
    "wall_int": "yes" if isinstance(d.get("wall_s"), int) else "no",
    "exit": d.get("child_exit"),
    "complete": str(d.get("complete")).lower(),
    "success": str(d.get("success")).lower(),
    "ns": ns,
}[sys.argv[2]])
' "$1" "$2"
}
charged() {
  python3 -c '
import json, subprocess, sys, time
d = json.loads(open(sys.argv[1] + "/results.jsonl").read().splitlines()[-1])
marks = []
for _ in range(3):
    start = time.monotonic_ns()
    subprocess.run([sys.executable, "-S", "-c", "pass"])
    marks.append(time.monotonic_ns() - start)
ns = d.get("child_ns")
print("yes" if isinstance(ns, int) and 0 < ns < min(marks) else "no")
' "$1"
}
h=${HARNESS:-$here/run-harness.sh}
mkdir -p "$t/zipt"; cp "$h" "$t/zipt/run-harness.sh"; cp "$here/prepare.sh" "$t/zipt/prepare.sh"
cat >"$t/zipt/timed-child.py" <<'PY'
import subprocess, sys
timing, cwd, out, err = sys.argv[1:5]
with open(out, "wb") as o, open(err, "wb") as e:
    subprocess.call(sys.argv[sys.argv.index("--", 4) + 1 :], cwd=cwd, stdout=o, stderr=e)
open(timing, "w").write("0 0\n")
PY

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
expect "a subsecond child: exit 0" "$(run slow env SLOW_CHILD=1 "$h" phonedriver photos-crop "$t/slow")" 0
expect "  its whole child is timed ($(val "$t/slow" ns) ns)" "$(val "$t/slow" timed)" yes
expect "  its exit is recorded" "$(val "$t/slow" exit)" 0
expect "  it passed" "$(val "$t/slow" success)" true
expect "  the whole-second column stays" "$(val "$t/slow" wall_int)" yes
expect "a child that fails: exit 0" "$(run childfail env FAIL_CHILD=1 "$h" phonedriver photos-crop "$t/cfail")" 0
expect "  its whole child is timed anyway" "$(val "$t/cfail" timed)" yes
expect "  its exit is recorded" "$(val "$t/cfail" exit)" 3
expect "  it is never a success" "$(val "$t/cfail" success)" false
expect "a no-op child: exit 0" "$(run noop "$h" phonedriver photos-crop "$t/noop")" 0
expect "  it is charged no timer startup ($(val "$t/noop" ns) ns)" "$(charged "$t/noop")" yes
expect "a transcript with no terminal result: exit 0" "$(run noresult env NO_RESULT=1 "$h" phonedriver photos-crop "$t/noresult")" 0
expect "  its whole child is still timed" "$(val "$t/noresult" timed)" yes
expect "  its exit is kept" "$(val "$t/noresult" exit)" 0
expect "  the row says it was incomplete" "$(val "$t/noresult" complete)" false
expect "  an incomplete run is never a success" "$(val "$t/noresult" success)" false
expect "an error result: exit 0" "$(run error env ERROR_RESULT=1 "$h" phonedriver photos-crop "$t/error")" 0
expect "  its exit is kept" "$(val "$t/error" exit)" 0
expect "  the row says it was incomplete" "$(val "$t/error" complete)" false
expect "  an agent that reported an error is never a success" "$(val "$t/error" success)" false
expect "a transcript cut after its result: exit 0" "$(run cut env TRAILING_JUNK=1 "$h" phonedriver photos-crop "$t/cut")" 0
expect "  the row says it was incomplete" "$(val "$t/cut" complete)" false
expect "  a malformed transcript is never a success" "$(val "$t/cut" success)" false
expect "an event after the result: exit 0" "$(run late env LATE_EVENT=1 "$h" phonedriver photos-crop "$t/late")" 0
expect "  a result that is not the last line is not a finish" "$(val "$t/late" complete)" false
expect "  and it is never a success" "$(val "$t/late" success)" false
expect "a timing that never got written: exit 0" "$(run notime "$t/zipt/run-harness.sh" phonedriver photos-crop "$t/notime")" 0
expect "  the row keeps the zero it read" "$(val "$t/notime" ns)" 0
expect "  its exit and its transcript say it finished" "$(val "$t/notime" exit)/$(val "$t/notime" complete)" 0/true
expect "  a run with no time is never a success" "$(val "$t/notime" success)" false
expect "a watchdog kill: exit 0" "$(run watch env HANG_CHILD=1 FAST_WATCHDOG=1 "$h" phonedriver photos-crop "$t/watch")" 0
expect "  the agent it timed was the one killed" "$(count watch '^child-term$')" 1
expect "  its status is kept" "$(val "$t/watch" exit)" 143
expect "  its time is kept ($(val "$t/watch" ns) ns)" "$(val "$t/watch" measured)" yes
expect "  it is never a success" "$(val "$t/watch" success)" false
expect "a watchdog kill a child catches and exits 0 from: exit 0" "$(run held env TRAP_ZERO=1 FAST_WATCHDOG=1 "$h" phonedriver photos-crop "$t/held")" 0
expect "  the signal reached the agent it timed" "$(count held '^child-held$')" 1
expect "  the expiry is still recorded as the kill" "$(val "$t/held" exit)" 143
expect "  and its full transcript is not a success" "$(val "$t/held" complete)" true
expect "  an expired run is never a success" "$(val "$t/held" success)" false
expect "a watchdog kill a child ignores: exit 0" "$(run ignored env IGNORE_CHILD=1 FAST_WATCHDOG=1 "$h" phonedriver photos-crop "$t/ignored")" 0
expect "  it is reaped after the grace" "$(val "$t/ignored" exit)" 137
expect "  the child never finished on its own" "$(count ignored '^child-survived$')" 0
expect "  and it is never a success" "$(val "$t/ignored" success)" false

run_dirs() { grep -A1 '^bench \(reset\|check\|cleanup\)$' "$t/$1.log" | grep '^dir ' | sort -u; }
dir_of() { grep -A1 '^bench reset$' "$t/$1.log" | sed -n 's/^dir //p' | head -1; }
expect "a job that records no evidence is handed no directory" "$(run_dirs core)" "dir unset"
expect "a log-code run: exit 0" "$(run logc env ALLOW_ADB=1 "$h" phonedriver log-code "$t/logc")" 0
expect "  one directory through reset, check and cleanup" "$(run_dirs logc | wc -l | tr -d ' ')" 1
expect "  not the unset one" "$(run_dirs logc | grep -c '^dir unset')" 0
expect "  handed the device and inode of that directory" "$(count logc '^id same$')" 1
expect "  and never the one the parent exported" "$(grep -cF "dir $t/foreign" "$t/logc.log")" 0
expect "  the agent under evaluation is never handed it" "$(count logc '^agentdir unset$')" 1
expect "  its record is gone when the run ends" "$([ -e "$(dir_of logc)/log-code" ] && echo yes || echo no)" no
expect "  a file the run did not record survives" "$(cat "$(dir_of logc)/keep-me" 2>/dev/null)" sentinel
expect "  in its directory, which is left standing" "$([ -d "$(dir_of logc)" ] && echo yes || echo no)" yes
expect "another log-code run gets its own directory" "$(run logc2 env ALLOW_ADB=1 "$h" phonedriver log-code "$t/logc2")$([ "$(dir_of logc)" != "$(dir_of logc2)" ] && echo other || echo same)" 0other
expect "a directory replaced by a link: exit 0" "$(run linked env ALLOW_ADB=1 REPLACE_DIR=1 "$h" phonedriver log-code "$t/linked")" 0
expect "  the file behind the link survives" "$(cat "$t/elsewhere/keep" 2>/dev/null)" mine
expect "  and so does the directory holding it" "$([ -d "$t/elsewhere" ] && echo yes || echo no)" yes
expect "a directory replaced by another the same account made: exit 0" "$(run swapped env ALLOW_ADB=1 SWAP_DIR=1 "$h" phonedriver log-code "$t/swapped")" 0
expect "  the file it holds at that path survives" "$(cat "$(dir_of swapped)/log-code" 2>/dev/null)" mine
expect "  and so does the rest of it" "$(cat "$(dir_of swapped)/keep-me" 2>/dev/null)" sentinel
expect "  the directory it replaced keeps this run's record" "$(cat "$t/original/log-code" 2>/dev/null)" record
# Both files named log-code outlive the run by design here, so they must not count against the invariant below.
swapped_dir=$(dir_of swapped)
[ -d "$swapped_dir" ] && rm -rf "$swapped_dir" "$t/original"
expect "a second log-code reset in one process gets a fresh directory" "$(run twice env LIST_MIXED=1 "$here/run.sh" tuning 2 "$t/twice" log-code)$(run_dirs twice | wc -l | tr -d ' ')" 02
expect "  and no record outlives its run" "$(find "$t" -name log-code | wc -l | tr -d ' ')" 0
expect "a check that cannot judge the evidence: exit 0" "$(run unjudged env FAIL_CHECK=1 "$h" phonedriver photos-crop "$t/unjudged")" 0
expect "  the run does not pass" "$(val "$t/unjudged" success)" false
expect "  though the agent did run" "$(count unjudged '^claude')" 1
expect "  and the reason is kept with the run" "$(grep -c 'unresolved: no pickup code was recorded' "$t/unjudged/phonedriver-photos-crop.check.txt")" 1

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

mkdir -p "$t/legacy" "$t/crash"
rescore() {
  local dir=$1 whole=$2
  mkdir -p "$t/$dir"
  printf '%s\n' 'The welcome screen drops the last character of the email address.' \
    'After an error, the second tap on the Create button does nothing, even with the fields ticked.' \
    '1. Opened the app and tapped Sign up.' '2. Typed an address the app rejected.' \
    '3. Tapped Create again with the fields corrected.' >"$t/$dir/phonedriver-qa-signup.answer.txt"
  : >"$t/$dir/phonedriver-qa-signup.check.txt"
  printf '{"harness":"phonedriver","task":"qa-signup","success":true,"complete":%s,"total_tokens":10,"output_tokens":4,"tool_calls":2,"wall_s":45,"child_ns":45000000,"child_exit":0}\n' "$whole" >"$t/$dir/results.jsonl"
}
echo '{"harness":"phonedriver","task":"photos-crop","success":true,"total_tokens":10,"output_tokens":4,"tool_calls":2,"wall_s":45}' >"$t/legacy/results.jsonl"
echo '{"harness":"phonedriver","task":"qa-signup","success":true,"total_tokens":5,"output_tokens":1,"tool_calls":1,"wall_s":601,"child_ns":601000000000,"child_exit":143}' >"$t/crash/results.jsonl"
analysis() {
  python3 -c '
import json, sys
d = json.load(open(sys.argv[1]))
median = d["medians"][0]
what = sys.argv[2]
if what == "subsecond": print("yes" if median["median_child_s"] is not None and 0 < median["median_child_s"] < 1 else "no")
elif what == "from_row": print("yes" if median["median_child_s"] == json.loads(open(sys.argv[3] + "/results.jsonl").read().splitlines()[-1])["child_ns"] / 1e9 else "no")
elif what == "runs": print(median["runs"])
elif what == "median_wall_s": print(median["median_wall_s"])
elif what == "median_child_s": print(median["median_child_s"])
elif what == "passed": print(median["passed"])
else: print(d["totals"]["phonedriver"][what])
' "$t/jobs.json" "$1" "${2:-}"
}
compared() {
  python3 -c '
import json, sys
sys.path.insert(0, sys.argv[1])
import compare
rows = compare.rows(json.load(open(sys.argv[2]))["runs"], [sys.argv[3]], [sys.argv[4]], "phonedriver")
print(rows[0][sys.argv[5]] if rows else "no row")
' "$here/jobs" "$t/both.json" "$1" "$2" "$3"
}
python3 "$here/jobs/summarize.py" legacy="$t/legacy" >"$t/jobs.json"
expect "a pass from before the child clock keeps its whole-second median" "$(analysis median_wall_s)" 45
expect "  and has no child median" "$(analysis median_child_s)" None
expect "  and neither does the harness total" "$(analysis sum_median_child_s)" None
expect "  while the whole-second total stands" "$(analysis sum_median_wall_s)" 45
python3 "$here/jobs/summarize.py" slow="$t/slow" >"$t/jobs.json"
expect "a subsecond pass has a subsecond median ($(analysis median_child_s) s)" "$(analysis subsecond)" yes
expect "  the median is the child it timed" "$(analysis from_row "$t/slow")" yes
python3 "$here/jobs/summarize.py" crash="$t/crash" >"$t/jobs.json"
expect "a child that did not exit 0 fails its job" "$(analysis passed)" 0
expect "  and still counts as a run" "$(analysis runs)" 1
mkdir -p "$t/notimed"
printf '{"harness":"phonedriver","task":"photos-crop","success":true,"complete":true,"total_tokens":10,"output_tokens":4,"tool_calls":2,"wall_s":45,"child_ns":0,"child_exit":0}\n' >"$t/notimed/results.jsonl"
python3 "$here/jobs/summarize.py" notimed="$t/notimed" >"$t/jobs.json"
expect "a recorded pass with no timing does not pass" "$(analysis passed)" 0
expect "  and takes no child median" "$(analysis median_child_s)" None
expect "  though its whole-second median stands" "$(analysis median_wall_s)" 45
rescore whole true
python3 "$here/jobs/summarize.py" whole="$t/whole" >"$t/jobs.json"
expect "a report that meets its rubric passes" "$(analysis passed)" 1
rescore cut false
python3 "$here/jobs/summarize.py" cut="$t/cut" >"$t/jobs.json"
expect "an incomplete run cannot be rescored into a pass" "$(analysis passed)" 0
expect "  and still counts as a run" "$(analysis runs)" 1
python3 "$here/jobs/summarize.py" a="$t/slow" b="$t/slow" old="$t/legacy" >"$t/both.json"
expect "compare uses the child clock when both sides have one" "$(compared a b clock)" child
expect "  and two equal passes have no verdict" "$(compared a b time_verdict)" noise
expect "compare falls back to whole seconds across the change" "$(compared old a clock)" wall
rm -rf "$t"
[ "$fails" = 0 ] || { echo "$fails failed"; exit 1; }
