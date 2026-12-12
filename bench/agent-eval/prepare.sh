#!/usr/bin/env bash

tasks=${here:?}/tasks.yaml

bench() { "$PHONEDRIVER_BENCH" eval "$@"; }

task_prompt() {
  local text
  if ! text=$(bench prompt "$tasks" "$1") || [[ ! $text =~ [^[:space:]] ]]; then
    echo "no prompt for $1" >&2
    return 1
  fi
  printf '%s\n' "$text"
}

reset_task() {
  if ! bench reset "$tasks" "$1" "$PHONEDRIVER_BIN" "$2" >"$3" 2>&1; then
    echo "reset failed for $1: $(cat "$3")" >&2
    bench cleanup "$tasks" "$1" "$PHONEDRIVER_BIN" "$2" >/dev/null 2>&1
    return 1
  fi
}
