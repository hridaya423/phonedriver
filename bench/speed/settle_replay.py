"""What a settle with other parameters would have said: replays the inputs each settle was fed (trace lines written
with `--trace-full` carry them under `settles`) through a copy of `Detector` (`crates/core/src/settle.rs`).

  python settle_replay.py TRACE.jsonl [TRACE.jsonl ...] [--label-from corpus-dir]

A setting ends a settle early when a significant input (one `Detector::feed` counts) came after the setting would
have ended and before today's detector, fed the same inputs, ended. Inputs after that were caught by the waits that
follow the detector (the stream's confirmation of a no-change answer, D284's presented frames), which a shorter
setting runs as well. The longest gap inside a settle is cut at today's quiet time: a longer gap ended the settle. Such a reply would have described the screen before a change today's waited for. Prints, per setting,
the early endings and the time saved per settle at the median, and the longest gap between two significant inputs
inside one change.
"""
import argparse
import json
import statistics
from collections import defaultdict


def counted(cfg, last_sig, area):
    """Whether `Detector::feed` takes this input as significant (`area` None is a window change)."""
    if area is None:
        return True
    first = last_sig is None and cfg["expect_ms"] is not None and area > cfg["first_area"]
    return area > cfg["significant_area"] or first


def replay(cfg, fed):
    """The time the detector says done, fed `fed` (sorted (ms, area|None)), polled every millisecond."""
    last_sig = None
    i = 0
    t = 0.0
    horizon = cfg["timeout_ms"] + 1
    while t <= horizon:
        while i < len(fed) and fed[i][0] <= t:
            ms, area = fed[i]
            if counted(cfg, last_sig, area):
                last_sig = ms if last_sig is None else max(last_sig, ms)
            i += 1
        if t >= cfg["timeout_ms"]:
            return t, last_sig is not None
        if last_sig is not None:
            if t >= last_sig + cfg["quiet_ms"]:
                return t, True
        elif cfg["expect_ms"] is None:
            if t >= cfg["quiet_ms"]:
                return t, False
        elif t >= cfg["expect_ms"]:
            return t, False
        t += 1.0
    return t, last_sig is not None


def significant_times(cfg, fed):
    out, last_sig = [], None
    for ms, area in fed:
        if counted(cfg, last_sig, area):
            out.append(ms)
            last_sig = ms if last_sig is None else max(last_sig, ms)
    return out


def load(paths):
    settles = []
    for p in paths:
        for line in open(p, encoding="utf-8"):
            l = json.loads(line)
            for k, s in enumerate(l.get("settles", [])):
                fed = sorted(((f[0], None if f[1] == "window" else float(f[1])) for f in s["fed"]), key=lambda x: x[0])
                settles.append({"source": p, "method": l["method"], "reply": l.get("reply", ""), "k": k,
                                "label": l.get("session", "").split("-", 1)[-1], "cfg": s, "fed": fed})
    return settles


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("traces", nargs="+")
    ap.add_argument("--show", type=int, default=10)
    a = ap.parse_args()
    settles = load(a.traces)
    print(f"{len(settles)} settles from {len(a.traces)} trace files")
    agree = sum(1 for s in settles if abs(replay(s["cfg"], s["fed"])[0] - s["cfg"]["settle_ms"]) <= 15)
    print(f"replayed with today's parameters, the detector's end agrees with the recorded settle_ms within 15 ms in {agree} of {len(settles)}")
    settings = [("quiet", q, None) for q in (100, 150, 200, 250)] + [("expect", None, e) for e in (300, 400)]
    print("\n| setting | settles it applies to | ended early | saved per settle, median ms | saved, p90 ms |\n|---|---|---|---|---|")
    for kind, quiet, expect in settings:
        early, saved, applies = [], [], 0
        for s in settles:
            cfg = dict(s["cfg"])
            if kind == "quiet":
                if cfg["quiet_ms"] != 250:
                    continue
                cfg["quiet_ms"] = quiet
            else:
                if cfg["expect_ms"] != 500:
                    continue
                cfg["expect_ms"] = expect
            applies += 1
            today, _ = replay(s["cfg"], s["fed"])
            end, _ = replay(cfg, s["fed"])
            later = [t for t in significant_times(s["cfg"], s["fed"]) if end < t <= today]
            if later:
                early.append((s, end, later[0]))
            saved.append(max(0.0, today - end))
        name = f"quiet {quiet} ms, first change 500" if kind == "quiet" else f"first change {expect} ms, quiet 250"
        med = statistics.median(saved) if saved else 0
        p90 = sorted(saved)[int(0.9 * (len(saved) - 1))] if saved else 0
        print(f"| {name} | {applies} | {len(early)} | {med:.0f} | {p90:.0f} |")
        for s, end, t in early[: a.show]:
            print(f"    early: {s['label'] or s['method']} `{s['reply'][:70]}`: would end at {end:.0f} ms, a significant input at {t:.0f} ms ({s['source'].split('/')[-1]})")
    gaps = defaultdict(list)
    for s in settles:
        ts = significant_times(s["cfg"], s["fed"])
        if len(ts) > 1:
            g = max(b - a for a, b in zip(ts, ts[1:]))
            gaps[s["label"] or s["method"]].append((g, s))
    print("\nLongest gap between two significant inputs inside one settle:")
    allg = [g for v in gaps.values() for g in v]
    if allg:
        top = max(allg, key=lambda x: x[0])
        q = sorted(g for g, _ in allg)
        print(f"  overall: {len(allg)} settles with two or more, median {statistics.median(q):.0f} ms, p99 {q[int(0.99 * (len(q) - 1))]:.0f}, max {top[0]:.0f} ms ({top[1]['label'] or top[1]['method']} `{top[1]['reply'][:60]}`)")
        for label, v in sorted(gaps.items()):
            m = max(v, key=lambda x: x[0])
            print(f"  {label}: n {len(v)}, median {statistics.median(g for g, _ in v):.0f}, max {m[0]:.0f} ms `{m[1]['reply'][:50]}`")


if __name__ == "__main__":
    main()
