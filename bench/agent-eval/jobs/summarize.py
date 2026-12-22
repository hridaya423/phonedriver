#!/usr/bin/env python3
"""Usage: summarize.py <label=run-dir>... > jobs.json

A run killed by the 10-minute watchdog has no result event; its tokens are then summed from the assistant messages
(`tokens_estimated`). With no usage to sum, the token median and any total that includes it are unavailable.

`wall_s` is the whole second the old harness read from `date +%s`; `child_s` is its monotonic nanosecond `child_ns`
over the whole child, so a job under a second has a time. A pass recorded before that column existed has no child
time, and its child median is unavailable rather than a wall value wearing the same name. A run whose child did not
exit 0 (`child_exit`) is a failed run whatever its transcript scored, and so is one the harness recorded as
incomplete (`complete`, a transcript that does not end in a successful `result`), which the bug-report rescoring
cannot turn into a pass. A pass from before `complete` existed keeps the verdict it was given. A `child_ns` of 0 is
a timing that never got written rather than a child that took no time: it has no child time and does not pass.

Reads each run dir's results.jsonl (one line per run, written by run-harness.sh) and prints per-run rows and, per
harness and task, the median tokens, tool calls and times over the labelled passes plus the number of passes that
met their independent check. `--md` prints the markdown tables instead.
"""

import json
import os
import pathlib
import statistics
import sys
from collections import defaultdict

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import jobs


def estimated_tokens(path):
    seen, total = set(), 0
    for line in open(path):
        try:
            v = json.loads(line)
        except ValueError:
            continue
        if v.get("type") != "assistant":
            continue
        m = v["message"]
        if m.get("id") in seen:
            continue
        seen.add(m.get("id"))
        u = m.get("usage", {})
        total += sum(u.get(k, 0) for k in ("input_tokens", "output_tokens", "cache_creation_input_tokens", "cache_read_input_tokens"))
    return total


def rescored(path, d):
    """The bug-report jobs under the current rubric (sections as well as sentences); the log checks stand as run.
    A check that did not run to its end (a traceback, an adb error, any line that is not one of its own reasons) keeps its verdict."""
    base = f"{path}/{d['harness']}-{d['task']}"
    try:
        report = pathlib.Path(f"{base}.answer.txt").read_text()
        reasons = jobs.check_reasons(pathlib.Path(f"{base}.check.txt").read_text())
    except OSError:
        return d["success"]
    if any(not known for _, known in reasons):
        return d["success"]
    log_failures = [r for r, _ in reasons if r.startswith("log:")]
    ok = all(jobs.found_bugs(report, jobs.BUGS[d["task"]]).values()) and jobs.has_steps(report)
    return ok and not log_failures


def load(args):
    runs = []
    for arg in args:
        label, path = arg.split("=", 1)
        for line in open(f"{path}/results.jsonl"):
            d = json.loads(line)
            estimated = d["total_tokens"] == 0
            if estimated:
                d["total_tokens"] = estimated_tokens(f"{path}/{d['harness']}-{d['task']}.jsonl")
            success = rescored(path, d) if d["task"] in jobs.BUGS else d["success"]
            crashed = d.get("child_exit") not in (None, 0)
            complete = d.get("complete", True)
            child_ns = d.get("child_ns")
            timed = child_ns is None or child_ns > 0
            runs.append(
                {
                    "pass": label,
                    "harness": d["harness"],
                    "task": d["task"],
                    "success": success and complete and not crashed and timed,
                    "success_as_run": d["success"],
                    "total_tokens": d["total_tokens"],
                    "tokens_estimated": estimated,
                    "output_tokens": d["output_tokens"],
                    "tool_calls": d["tool_calls"],
                    "wall_s": d["wall_s"],
                    "child_s": child_ns / 1e9 if timed and child_ns is not None else None,
                    "child_exit": d.get("child_exit"),
                    "cost_usd": d.get("cost_usd"),
                }
            )
    return runs


def token_median(counts):
    return statistics.median(counts) if all(counts) else None


def token_text(count):
    return "n/a" if count is None else f"{count:,.0f}"


def median_when_all(values):
    values = list(values)
    return statistics.median(values) if all(v is not None for v in values) else None


def seconds_text(value):
    return "n/a" if value is None else f"{value:.3f}".rstrip("0").rstrip(".")


def medians(runs):
    groups = defaultdict(list)
    for r in runs:
        groups[(r["harness"], r["task"])].append(r)
    out = []
    for (harness, task), rs in sorted(groups.items()):
        out.append(
            {
                "harness": harness,
                "task": task,
                "runs": len(rs),
                "passed": sum(r["success"] for r in rs),
                "median_tokens": token_median([r["total_tokens"] for r in rs]),
                "median_tool_calls": statistics.median(r["tool_calls"] for r in rs),
                "median_wall_s": statistics.median(r["wall_s"] for r in rs),
                "median_child_s": median_when_all(r["child_s"] for r in rs),
            }
        )
    return out


def totals(med):
    by = defaultdict(lambda: [0, 0, 0, 0, 0, 0.0])
    for m in med:
        t = by[m["harness"]]
        t[0] += m["passed"]
        t[1] += m["runs"]
        if m["median_tokens"] is None:
            t[2] = None
        elif t[2] is not None:
            t[2] += m["median_tokens"]
        t[3] += m["median_tool_calls"]
        t[4] += m["median_wall_s"]
        if m["median_child_s"] is None:
            t[5] = None
        elif t[5] is not None:
            t[5] += m["median_child_s"]
    return {
        h: {
            "passed": t[0],
            "runs": t[1],
            "sum_median_tokens": t[2],
            "sum_median_tool_calls": t[3],
            "sum_median_wall_s": t[4],
            "sum_median_child_s": t[5],
        }
        for h, t in by.items()
    }


def markdown(runs, med):
    lines = [
        "| Job | Harness | Passes | Median tokens | Median calls | Median wall s | Median child s |",
        "|---|---|---|---|---|---|---|",
    ]
    for m in med:
        lines.append(
            f"| {m['task']} | {m['harness']} | {m['passed']}/{m['runs']} | {token_text(m['median_tokens'])} | {m['median_tool_calls']:g} | {m['median_wall_s']:g} | {seconds_text(m['median_child_s'])} |"
        )
    return "\n".join(lines)


if __name__ == "__main__":
    args = [a for a in sys.argv[1:] if a != "--md"]
    runs = load(args)
    med = medians(runs)
    if "--md" in sys.argv:
        print(markdown(runs, med))
    else:
        print(json.dumps({"runs": runs, "medians": med, "totals": totals(med)}, indent=1))
