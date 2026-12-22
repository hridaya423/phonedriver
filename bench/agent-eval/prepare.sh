#!/usr/bin/env bash
# Sourced by the bench runners. JOBS_RUN_DIR is the private directory of this reset's evidence, and only a task that
# records evidence gets one: the `log-code` reset, whose seed writes jobs/jobs.py's RECORD. That reset mints a fresh 0700
# directory with mktemp -d and keeps it for the whole reset, so the seed writes inside a directory this shell owns. The
# path is handed to the bench alone, never to the agent under evaluation, whose environment has any inherited value
# dropped below. At the next reset and when the shell exits, the one known record is deleted from that directory and the
# directory is removed with rmdir only when it is empty, and only while the path still holds the very directory mktemp
# made: this shell keeps its device and inode, and hands them to jobs.py as the same test. A directory that was replaced
# keeps its contents, whether a link stands there or another 0700 directory the same account made, which ownership
# alone cannot tell from the original.

tasks=${here:?}/tasks.yaml
jobs_record=log-code
jobs_dir=
jobs_id=
unset JOBS_RUN_DIR JOBS_RUN_DIR_ID

trap jobs_drop_dir EXIT

jobs_identity() {
  python3 -c 'import os, sys
info = os.lstat(sys.argv[1])
print(f"{info.st_dev}:{info.st_ino}")' "$1" 2>/dev/null
}

jobs_drop_dir() {
  if [ -n "$jobs_id" ] && [ "$(jobs_identity "$jobs_dir")" = "$jobs_id" ]; then
    rm -f "$jobs_dir/$jobs_record" 2>/dev/null
    rmdir "$jobs_dir" 2>/dev/null
  fi
  jobs_dir=
  jobs_id=
}

jobs_fresh_dir() {
  jobs_drop_dir
  [ "${1:-}" = "$jobs_record" ] || return 0
  jobs_dir=$(mktemp -d) || { echo "this run's evidence directory cannot be made" >&2; return 1; }
  jobs_id=$(jobs_identity "$jobs_dir")
  if [ -z "$jobs_id" ]; then
    rmdir "$jobs_dir" 2>/dev/null
    jobs_dir=
    echo "this run's evidence directory cannot be identified" >&2
    return 1
  fi
}

bench() {
  if [ -n "$jobs_dir" ]; then
    JOBS_RUN_DIR=$jobs_dir JOBS_RUN_DIR_ID=$jobs_id "$PHONEDRIVER_BENCH" eval "$@"
  else
    "$PHONEDRIVER_BENCH" eval "$@"
  fi
}

task_prompt() {
  local text
  if ! text=$(bench prompt "$tasks" "$1") || [[ ! $text =~ [^[:space:]] ]]; then
    echo "no prompt for $1" >&2
    return 1
  fi
  printf '%s\n' "$text"
}

reset_task() {
  jobs_fresh_dir "$1" || return 1
  if ! bench reset "$tasks" "$1" "$PHONEDRIVER_BIN" "$2" >"$3" 2>&1; then
    echo "reset failed for $1: $(cat "$3")" >&2
    bench cleanup "$tasks" "$1" "$PHONEDRIVER_BIN" "$2" >/dev/null 2>&1
    return 1
  fi
}
