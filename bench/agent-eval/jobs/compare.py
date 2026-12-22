#!/usr/bin/env python3
"""Usage: compare.py <jobs.json> --base p4,p5 --new p6,p7,p8 [--harness phonedriver]
       compare.py <jobs.json> --paired-timing --baseline b1,...,b10 --candidate c1,...,c10
                  [--harness phonedriver] [--seed 20261221] [--draws 10000]

Compares two groups of passes of the same jobs, read from the `runs` of a summarize.py output. For each job it prints
the median tokens and time of each group and a verdict: `lower` or `higher` when no run of one group falls inside
the range of the other, `noise` when the ranges overlap. The time is the monotonic whole child clock (`child_s`, as
`clock: child`) when every run on both sides carries one, and the historical whole second `wall_s` otherwise, so the
two sides of a comparison that spans the change are the same column. Two or three passes per group cannot show a small
change; they show whether a change is larger than the run-to-run spread.

`--paired-timing` is the 0.2.5 release gate (plan final gate step 5, design release thresholds) and is opt-in and
strict. The two label lists are ordered, and index i of one is the same seed as index i of the other; that pairing is
the caller's claim and nothing here can check where a seed came from. It requires ten matched, distinct passes per
side; all nine jobs in every pass; and, for every run, a recorded pass (its check literally true, and nothing the
harness scored as a failure before a rescoring), an integer child exit of 0, and a precise child clock. A duplicate
row, an overlapping or repeated label, a short side, a legacy row with only `wall_s`, or any of those missing facts
is a rejection (exit 2), never a partial verdict. It then requires, per job, median baseline seconds divided by
median candidate seconds >= 10 and the candidate median within the job's ceiling; the sum of the nine candidate
medians within 28.2 s; and the 95% lower bound of a paired within-job bootstrap of the ratio of the sums of per-job
medians, 10,000 resamples from a fixed seed, >= 10. The point estimate of that ratio must also clear 10.

Every verdict here is exact. A clock enters as the child's `child_ns` in quarter-nanosecond steps, fine enough for
the half nanosecond an even count's median lands on, and the medians, ratios, ceilings and interval are whole-number
arithmetic on those steps. A candidate median exactly on its ceiling passes, half a nanosecond over fails, and no
float error can turn a miss into a pass or the reverse. The numbers printed are rounded for reading. The verdicts are
not.

`--draws` and `--seed` exist only to name the release values. Any other value is rejected rather than scored, because
100 resamples or a handpicked seed is a different gate from the published one; `paired` takes them for tests and
exploration. Exit 0 passes the gate, 1 misses it, 2 rejects the input.

Passing this gate says nine jobs ran faster with their checks intact. It does not certify safety, authorization,
zero wrong or unauthorized input, or the provenance of a seed: those are separate gates and separate evidence.
"""

import json
import math
import random
import statistics
import sys
from collections import defaultdict
from fractions import Fraction

from summarize import seconds_text, token_median, token_text

CAPS_S = {
    "qa-signup": 5.1,
    "qa-shop": 2.8,
    "relay-code": 2.6,
    "chrome-prefs": 3.6,
    "clock-settings": 3.3,
    "messages-pin-archive": 1.6,
    "photos-crop": 4.7,
    "wakelock-restrict": 2.6,
    "log-code": 1.9,
}
TOTAL_CAP_S = 28.2
MATCHED = 10
DRAWS = 10000
SEED = 20261221
MIN_RATIO = 10
QUARTER_NS = 4 * 10**9


def clock_q(seconds):
    """A measured clock in quarter nanoseconds: `child_ns / 1e9` read back at the clock's own precision."""
    return round(Fraction(seconds) * QUARTER_NS)


def ceiling_q(seconds):
    """A published ceiling, read as the decimal it is written as, in quarter nanoseconds."""
    return round(Fraction(str(seconds)) * QUARTER_NS)


def median2(values):
    """Twice the median in quarter nanoseconds: an even count averages its middle pair without a fraction."""
    values = sorted(values)
    half = len(values) // 2
    return values[half] * 2 if len(values) % 2 else values[half - 1] + values[half]


def as_seconds(doubled):
    """A doubled quarter-nanosecond quantity as seconds, for reading."""
    return doubled / (2 * QUARTER_NS)


def verdict(base, new):
    if max(new) < min(base):
        return "lower"
    if min(new) > max(base):
        return "higher"
    return "noise"


def rows(runs, base, new, harness):
    groups = defaultdict(lambda: {"base": [], "new": []})
    for r in runs:
        if r["harness"] != harness:
            continue
        side = "base" if r["pass"] in base else "new" if r["pass"] in new else None
        if side:
            groups[r["task"]][side].append(r)
    out = []
    for task, g in sorted(groups.items()):
        if not g["base"] or not g["new"]:
            continue
        row = {"task": task}
        for side in ("base", "new"):
            row[f"{side}_passed"] = f"{sum(r['success'] for r in g[side])}/{len(g[side])}"
        b = [r["total_tokens"] for r in g["base"]]
        n = [r["total_tokens"] for r in g["new"]]
        before, after = token_median(b), token_median(n)
        row["base_tokens"], row["new_tokens"] = before, after
        row["tokens_change_pct"] = round(100 * (after - before) / before, 1) if before and after is not None else None
        row["tokens_verdict"] = "unavailable" if None in (before, after) else verdict(b, n)
        child = all(r.get("child_s") is not None for r in g["base"] + g["new"])
        column = "child_s" if child else "wall_s"
        b = [r[column] for r in g["base"]]
        n = [r[column] for r in g["new"]]
        row["clock"] = "child" if child else "wall"
        row["base_time_s"], row["new_time_s"] = statistics.median(b), statistics.median(n)
        row["time_change_pct"] = round(100 * (row["new_time_s"] - row["base_time_s"]) / row["base_time_s"], 1) if row["base_time_s"] else None
        row["time_verdict"] = verdict(b, n)
        out.append(row)
    return out


def markdown(table):
    lines = [
        "| Job | Passed before | Passed now | Tokens before | Tokens now | Change | Verdict | Time before s | Time now s | Change | Verdict | Clock |",
        "|---|---|---|---|---|---|---|---|---|---|---|---|",
    ]
    for r in table:
        change = r["tokens_change_pct"]
        percent = "n/a" if change is None else f"{change:+.1f}%"
        time_change = r["time_change_pct"]
        time_percent = "n/a" if time_change is None else f"{time_change:+.1f}%"
        lines.append(
            f"| {r['task']} | {r['base_passed']} | {r['new_passed']} | {token_text(r['base_tokens'])} | {token_text(r['new_tokens'])} | "
            f"{percent} | {r['tokens_verdict']} | {seconds_text(r['base_time_s'])} | {seconds_text(r['new_time_s'])} | "
            f"{time_percent} | {r['time_verdict']} | {r['clock']} |"
        )
    return "\n".join(lines)


class Rejected(Exception):
    """The input cannot answer the gate: something the gate needs is missing, repeated or contradictory."""


def labelled(runs, harness, baseline, candidate):
    """One row per (pass, task) of the two label lists; a second row for the same pair is a rejection."""
    if len(baseline) != len(candidate):
        raise Rejected(f"unpaired samples: {len(baseline)} baseline passes against {len(candidate)} candidate passes")
    for side, labels in (("baseline", baseline), ("candidate", candidate)):
        if len(labels) != MATCHED:
            raise Rejected(f"incomplete group: {side} names {len(labels)} passes, the gate needs {MATCHED} matched seeds")
        if len(set(labels)) != len(labels):
            raise Rejected(f"overlapping passes: {side} names a pass more than once")
    both = sorted(set(baseline) & set(candidate))
    if both:
        raise Rejected(f"overlapping passes: {', '.join(both)} on both sides")
    found = {}
    for r in runs:
        if r.get("harness") != harness:
            continue
        if r.get("pass") not in baseline and r.get("pass") not in candidate:
            continue
        key = (r["pass"], r["task"])
        if key in found:
            raise Rejected(f"duplicate rows: {r['task']} appears twice in pass {r['pass']}")
        found[key] = r
    return found


def timed(found, label, task):
    """A run's child clock in quarter nanoseconds, after the facts that make it admissible as timed evidence."""
    r = found.get((label, task))
    if r is None:
        raise Rejected(f"incomplete group: {task} has no run in pass {label}")
    exit_code = r.get("child_exit")
    if exit_code is None:
        raise Rejected(f"missing status: {task} in pass {label} records no child exit")
    if type(exit_code) is not int or exit_code != 0:
        raise Rejected(f"invalid status: {task} in pass {label} exited {exit_code!r}")
    if r.get("success") is not True:
        raise Rejected(f"failed check: {task} in pass {label} does not record a pass")
    if r.get("success_as_run", True) is not True:
        raise Rejected(f"failed check: {task} in pass {label} was recorded as a failure before rescoring")
    clock = r.get("child_s")
    if clock is None:
        raise Rejected(f"missing precise child clock: {task} in pass {label} has only the whole second wall clock")
    if isinstance(clock, bool) or not isinstance(clock, (int, float)) or not math.isfinite(clock) or clock <= 0:
        raise Rejected(f"invalid precise child clock: {task} in pass {label} reports {clock!r}")
    return clock_q(clock)


def bound(base, candidate, seed, draws):
    """The 2.5% and 97.5% points of the ratio of the sums of per-job medians, resampling seeds within each job,
    paired; each point is a (doubled baseline, doubled candidate) pair in quarter nanoseconds."""
    rng = random.Random(seed)
    n = len(next(iter(base.values())))
    points = []
    for _ in range(draws):
        before = after = 0
        for task in base:
            pick = [rng.randrange(n) for _ in range(n)]
            before += median2([base[task][i] for i in pick])
            after += median2([candidate[task][i] for i in pick])
        points.append((before, after))
    points.sort(key=lambda point: Fraction(*point))
    return points[int(0.025 * draws)], points[int(0.975 * draws)]


def paired(runs, baseline, candidate, harness="phonedriver", seed=SEED, draws=DRAWS):
    if isinstance(draws, bool) or not isinstance(draws, int) or draws < 2:
        raise Rejected(f"invalid draws: {draws!r} is not a whole number of at least 2 resamples")
    if isinstance(seed, bool) or not isinstance(seed, int):
        raise Rejected(f"invalid seed: {seed!r} is not an integer")
    found = labelled(runs, harness, baseline, candidate)
    table, doubled = [], []
    base_q, candidate_q = {}, {}
    for task, cap in CAPS_S.items():
        base_q[task] = [timed(found, label, task) for label in baseline]
        candidate_q[task] = [timed(found, label, task) for label in candidate]
        before, after = median2(base_q[task]), median2(candidate_q[task])
        doubled.append((before, after))
        table.append(
            {
                "task": task,
                "cap_s": cap,
                "base_s": as_seconds(before),
                "candidate_s": as_seconds(after),
                "candidate_tail_s": as_seconds(2 * max(candidate_q[task])),
                "ratio": before / after,
                "cap_ok": after <= 2 * ceiling_q(cap),
                "ratio_ok": before >= MIN_RATIO * after,
            }
        )
    total_before = sum(before for before, _ in doubled)
    total_after = sum(after for _, after in doubled)
    low, high = bound(base_q, candidate_q, seed, draws)
    total = {
        "base_s": as_seconds(total_before),
        "candidate_s": as_seconds(total_after),
        "cap_s": TOTAL_CAP_S,
        "ratio": total_before / total_after,
        "cap_ok": total_after <= 2 * ceiling_q(TOTAL_CAP_S),
        "ratio_ok": total_before >= MIN_RATIO * total_after,
        "low_ratio": low[0] / low[1],
        "high_ratio": high[0] / high[1],
        "bound_ok": low[0] >= MIN_RATIO * low[1],
    }
    ok = all(r["cap_ok"] and r["ratio_ok"] for r in table) and all(total[k] for k in ("cap_ok", "ratio_ok", "bound_ok"))
    return {"rows": table, "total": total, "worst": min(table, key=lambda r: r["ratio"]), "ok": ok, "seed": seed, "draws": draws}


def paired_text(report):
    total, worst = report["total"], report["worst"]
    lines = ["| Job | Base median s | Candidate median s | Ratio | Ceiling s | Raw tail s | Verdict |", "|---|---|---|---|---|---|---|"]
    for r in report["rows"]:
        missed = [name for name, ok in (("ratio", r["ratio_ok"]), ("ceiling", r["cap_ok"])) if not ok]
        lines.append(
            f"| {r['task']} | {seconds_text(round(r['base_s'], 3))} | {seconds_text(round(r['candidate_s'], 3))} | "
            f"{r['ratio']:.2f} | {r['cap_s']:g} | {seconds_text(round(r['candidate_tail_s'], 3))} | "
            f"{'pass' if not missed else 'fail (' + ', '.join(missed) + ')'} |"
        )
    lines.append(
        f"| total | {seconds_text(round(total['base_s'], 3))} | {seconds_text(round(total['candidate_s'], 3))} | "
        f"{total['ratio']:.2f} | {total['cap_s']:g} | | {'pass' if total['cap_ok'] and total['ratio_ok'] else 'fail'} |"
    )
    lines.append("")
    lines.append(
        f"ratio of sums of medians {total['ratio']:.3f}, paired within-job 95% interval "
        f"{total['low_ratio']:.3f} to {total['high_ratio']:.3f} over {report['draws']} draws from seed "
        f"{report['seed']}: lower bound {'clears' if total['bound_ok'] else 'misses'} {MIN_RATIO}"
    )
    lines.append(
        f"worst job {worst['task']} at {worst['ratio']:.2f}x, ceiling {worst['cap_s']:g} s, "
        f"raw tail {seconds_text(round(worst['candidate_tail_s'], 3))} s"
    )
    below = [r["task"] for r in report["rows"] if not r["ratio_ok"]]
    over = [r["task"] for r in report["rows"] if not r["cap_ok"]]
    reasons = ([", ".join(below) + " below its bar"] if below else []) + ([", ".join(over) + " over its ceiling"] if over else [])
    if not total["cap_ok"]:
        reasons.append("sum of medians over 28.2 s")
    if not total["bound_ok"]:
        reasons.append("lower bound under 10")
    lines.append("timing gate: " + ("pass" if report["ok"] else "fail" + (f" ({'; '.join(reasons)})" if reasons else "")))
    lines.append(
        "A pass here is nine jobs faster with their checks intact, timed by each child on one host. It does not "
        "certify safety, authorization or correct input, and it cannot verify where a seed or a run came from."
    )
    return "\n".join(lines)


def opt(args, name, default=None):
    """The text after `name`; a name that is absent, or last with nothing after it, gives the default."""
    if name not in args:
        return default
    at = args.index(name) + 1
    return args[at] if at < len(args) else default


def release(args, name, fixed):
    """The gate's own value for a knob that names the release rather than tuning it."""
    text = opt(args, name)
    if text is None:
        return fixed
    try:
        value = int(text)
    except ValueError:
        raise Rejected(f"invalid {name}: {text!r} is not an integer") from None
    if value != fixed:
        raise Rejected(f"{name} is {fixed} for the release gate; {value} is a different gate")
    return value


def main(argv):
    args = argv
    with open(args[0]) as handle:
        data = json.load(handle)
    if "--paired-timing" not in args:
        print(markdown(rows(data["runs"], opt(args, "--base").split(","), opt(args, "--new").split(","), opt(args, "--harness", "phonedriver"))))
        return 0
    try:
        baseline, candidate = opt(args, "--baseline"), opt(args, "--candidate")
        if not baseline or not candidate:
            raise Rejected("--paired-timing needs --baseline and --candidate, ordered so one index is one seed")
        report = paired(
            data["runs"],
            baseline.split(","),
            candidate.split(","),
            opt(args, "--harness", "phonedriver"),
            release(args, "--seed", SEED),
            release(args, "--draws", DRAWS),
        )
    except Rejected as rejected:
        print(f"rejected: {rejected}")
        return 2
    print(paired_text(report))
    return 0 if report["ok"] else 1


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
