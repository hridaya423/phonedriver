#!/usr/bin/env bash
# Plays the testbed's two planted sign-up bugs on one phone, then writes what
# `phonedriver bug --html` makes of them for a reader who did not watch: the text
# block, the page, the steps file, three stills of the page, and the prompt to
# give a reader. Then replays the steps file `--replays` times (each after a
# fresh install when `--apk` is given) and reads both bugs in the app's log.
#
# The testbed is the debug build of testbeds/android (versionCode 1) with the
# "Signup" tab: a tap on "Create account" right after one the form rejected is
# ignored, and the welcome drops the email's last letter. Its log line for an
# accepted tap carries the welcome it showed.
#
# usage: bench/why-gate.sh --device <id> [--package dev.phonedriver.testbed]
#          [--out <dir>] [--phonedriver <path>] [--chrome <path>] [--gap <s>]
#          [--replays <n>] [--apk <testbed.apk>]
set -euo pipefail

device=""
package="dev.phonedriver.testbed"
out="why-gate-$(date -u +%Y%m%d-%H%M%S)"
pd_bin="phonedriver"
chrome=""
gap=35
replays=5
apk=""

while [ $# -gt 0 ]; do
  case "$1" in
    --device) device=$2; shift 2 ;;
    --package) package=$2; shift 2 ;;
    --out) out=$2; shift 2 ;;
    --phonedriver) pd_bin=$2; shift 2 ;;
    --chrome) chrome=$2; shift 2 ;;
    --gap) gap=$2; shift 2 ;;
    --replays) replays=$2; shift 2 ;;
    --apk) apk=$2; shift 2 ;;
    -h|--help) sed -n '2,16p' "$0"; exit 0 ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
done
[ -n "$device" ] || { echo "--device is required (phonedriver devices lists them)" >&2; exit 2; }

if [ -z "$chrome" ]; then
  for c in "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome" \
           "/Applications/Chromium.app/Contents/MacOS/Chromium" \
           "C:/Program Files/Google/Chrome/Application/chrome.exe" \
           google-chrome chromium; do
    if [ -x "$c" ] || command -v "$c" >/dev/null 2>&1; then chrome=$c; break; fi
  done
fi
[ -n "$chrome" ] || { echo "no Chrome found; pass --chrome <path>" >&2; exit 2; }

mkdir -p "$out"
out=$(cd "$out" && { pwd -W 2>/dev/null || pwd; })

pd() {
  echo "\$ phonedriver $*" >&2
  "$pd_bin" --device "$device" "$@" >&2 || true
}

pd launch "$package" --restart
pd tap "Signup"
pd tap "Create account"
echo "waiting ${gap} s, so the first steps are older than the 30 s of video kept" >&2
sleep "$gap"
pd type "ada@example.com" --into "Email"
PHONEDRIVER_SECRET="Corr3ct-horse" pd type --secret --into "Password"
PHONEDRIVER_SECRET="Corr3ct-horse" pd type --secret --into "Confirm password"
pd tap "I accept the terms"
pd tap "Create account"
pd tap "Create account"

"$pd_bin" --device "$device" bug --text -o "$out/why.html" > "$out/report.txt"
"$pd_bin" --device "$device" bug --html -o "$out/why.html" >&2
[ -s "$out/why.steps" ] || { echo "why wrote no steps file" >&2; exit 1; }

if grep -q "Corr3ct-horse" "$out/report.txt" "$out/why.html" "$out/why.steps"; then
  echo "the password reached the written files" >&2
  exit 1
fi

steps=$(grep -E '^[0-9]+\. tap "Create account"$' "$out/report.txt" | cut -d. -f1)
rejected=$(echo "$steps" | head -1)
dead=$(echo "$steps" | tail -2 | head -1)
welcome=$(echo "$steps" | tail -1)

case "$out" in /*) page="file://$out/why.html" ;; *) page="file:///$out/why.html" ;; esac

shoot() {
  local name=$1 url=$2
  node "$(dirname "$0")/why-still.mjs" "$chrome" "$url" "$out/$name.png"
  echo "wrote $out/$name.png" >&2
}
shoot 01-step "$page#step=$rejected"
shoot 02-step "$page#step=$dead"
shoot 03-step "$page#step=$welcome"

prompt() {
  cat <<EOF
You are reading a bug report about an Android app. You did not see the test run. The report is the text block below, and three screenshots of the report's page in $out: 01-step.png, 02-step.png and 03-step.png. Read all three pictures.

What is wrong with the app? For each problem, give the steps that reproduce it from a fresh launch of the app, so a person can follow them literally. Claim only what the evidence shows, and say how sure you are.

--- text block ---
$(cat "$out/report.txt")
EOF
}
prompt > "$out/reader-prompt.txt"

shown=0
for i in $(seq 1 "$replays"); do
  if [ -n "$apk" ]; then
    pd apps uninstall "$package"
    pd apps install "$apk"
  fi
  began=$(date +%s)
  PHONEDRIVER_SECRET_1="Corr3ct-horse" PHONEDRIVER_SECRET_2="Corr3ct-horse" \
    "$pd_bin" --device "$device" replay "$out/why.steps" > "$out/replay-$i.txt" 2>&1 || true
  "$pd_bin" --device "$device" logs "$package" --grep signup_tap --since $(( $(date +%s) - began + 2 )) --head 0 \
    > "$out/replay-$i-log.txt" 2>&1 || true
  ignored=no; dropped=no
  grep -q '"ignored":true' "$out/replay-$i-log.txt" && ignored=yes
  grep -q 'Welcome, ada@example.co!' "$out/replay-$i-log.txt" && dropped=yes
  echo "replay $i: $(head -1 "$out/replay-$i.txt") · ignored tap in the app's log: $ignored · welcome drops a letter in the app's log: $dropped" >&2
  [ "$ignored$dropped" = yesyes ] && shown=$((shown + 1))
done
echo "both bugs in the app's log after $shown of $replays replays" >&2

echo
echo "Text block: $out/report.txt"
echo "Page: $out/why.html"
echo "Give each of two readers this prompt, one fresh session each, with read access to $out:"
echo "  claude -p --allowedTools Read < $out/reader-prompt.txt"
echo
prompt
