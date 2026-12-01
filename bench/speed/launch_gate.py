"""Gates for a change to `launch`: each case on two builds in alternating blocks, every reply kept with the
`snapshot --diff` taken 1.5 s after it, so a reply that missed late content shows as change lines.

  python launch_gate.py --old A.exe --new B.exe --serial emulator-5558 --out DIR [--runs 20] [--block 5] [--only Clock]
  python launch_gate.py --report DIR

Cases: each app cold (force-stopped), from the background (launched, then home) and in front, the Flutter and React
Native testbeds cold (a splash handed over to the app's first frame, content that comes after it), and Clock crashed
by `am crash` 300 ms after its process appears. Before each block the guest's 1-minute load is let fall under 3 (at
most 30 s); it is written at the block's start and end, and a load still over 10 ends the case. DIR/launches.jsonl holds one line per launch.
"""
import argparse
import json
import os
import re
import statistics
import sys
import tempfile
import time
from collections import defaultdict

from corpus import REFS, TIMES
from run_calls import Build, Device, q

APPS = {
    "testbed": "dev.phonedriver.testbed",
    "Settings": "com.android.settings",
    "Contacts": "com.google.android.contacts",
    "Clock": "com.google.android.deskclock",
    "Flutter testbed": "dev.phonedriver.testbed.flutter",
    "React Native testbed": "dev.phonedriver.testbed.rn",
}
CLOCK = re.compile(r"\b\d{1,2}:\d{2}(:\d{2})?(\s?[AaPp]\.?[Mm]\.?)?")
QUIET = 3.0
BUSY = 5.0
SICK = 10.0


def norm(text):
    return CLOCK.sub("<clock>", TIMES.sub("<t>", REFS.sub("@e", text))).strip()


def anr(r):
    """A reply over Android's "isn't responding" dialog describes a sick emulator, not the build."""
    return "isn't responding" in r["reply"]


def changes(text):
    return [l for l in text.splitlines() if l[:2] in ("+ ", "- ", "~ ")]


def cases(dev):
    def stop(pkg):
        dev.adb("shell", f"am force-stop {pkg}")
        time.sleep(0.5)

    def background(b, pkg):
        b.run(q("launch", pkg))
        dev.adb("shell", "input keyevent KEYCODE_HOME")
        time.sleep(1.0)

    def crash(pkg):
        stop(pkg)
        dev.adb("shell", f"nohup sh -c 'n=0; until pidof {pkg} >/dev/null || [ $n -ge 750 ]; do sleep 0.02; n=$((n+1)); done; sleep 0.3; am crash {pkg}' >/dev/null 2>&1 &")

    out = {}
    for app in ("testbed", "Settings", "Contacts", "Clock"):
        pkg = APPS[app]
        out[f"{app}, cold"] = (pkg, None, lambda b, pkg=pkg: stop(pkg))
        out[f"{app}, in the background"] = (pkg, None, lambda b, pkg=pkg: background(b, pkg))
        out[f"{app}, in front"] = (pkg, lambda b, pkg=pkg: b.run(q("launch", pkg)), lambda b: None)
    for app in ("Flutter testbed", "React Native testbed"):
        pkg = APPS[app]
        out[f"{app}, cold"] = (pkg, None, lambda b, pkg=pkg: stop(pkg))
    out["Clock, crashed at start"] = (APPS["Clock"], None, lambda b: crash(APPS["Clock"]))
    contacts = APPS["Contacts"]
    out["Contacts, in front, first call of a daemon"] = (contacts, lambda b: b.run(q("launch", contacts)), lambda b: b.stop())
    return out


def settle_load(dev):
    t = time.time()
    load = dev.load()
    while load >= QUIET and time.time() - t < 120:
        time.sleep(5)
        load = dev.load()
    return load


def report(d):
    rows = [json.loads(l) for l in open(os.path.join(d, "launches.jsonl"), encoding="utf-8")]
    by = defaultdict(lambda: defaultdict(list))
    sick = defaultdict(int)
    for r in rows:
        if anr(r):
            sick[(r["case"], r["build"])] += 1
            continue
        by[r["case"]][r["build"]].append(r)
    print("| case | build | n (left out: over an ANR dialog) | whole ms med / p90 (blocks <= 5) | settle_ms med | settle >= 2,990 | replies (distinct) | not among the other build's | late diff non-empty | load start-end |")
    print("|---|---|---|---|---|---|---|---|---|---|")
    for case, builds in by.items():
        replies = {b: {norm(r["reply"]) for r in rs if r["exit"] == 0} for b, rs in builds.items()}
        for b, rs in builds.items():
            ok = [r for r in rs if r["exit"] == 0]
            quiet = [r["wall_ms"] for r in ok if max(r["load"], r["load_end"]) <= BUSY]
            wall = f"{statistics.median(quiet):.0f} / {sorted(quiet)[int(0.9 * (len(quiet) - 1))]:.0f} (n {len(quiet)})" if quiet else "-"
            settle = [r["settle_ms"] or 0 for r in ok]
            other = set().union(*(v for k, v in replies.items() if k != b))
            alone = [x for x in replies[b] if x not in other]
            late = sum(1 for r in ok if r["late"])
            loads = sorted({(r["load"], r["load_end"]) for r in rs})
            print(f"| {case} | {b} | {len(ok)} of {len(rs)} ({sick[(case, b)]}) | {wall} | {statistics.median(settle) if settle else 0:.0f} | "
                  f"{sum(1 for s in settle if s >= 2990)} | {len(replies[b])} | {len(alone)} | {late} | "
                  f"{'; '.join(f'{a}-{e}' for a, e in loads)} |")
    print()
    for case, builds in by.items():
        replies = {b: {norm(r["reply"]) for r in rs if r["exit"] == 0} for b, rs in builds.items()}
        for b, rs in builds.items():
            other = set().union(*(v for k, v in replies.items() if k != b))
            for x in sorted(replies[b] - other):
                print(f"--- {case}, only {b}:\n{x[:1500]}\n")
            for r in rs:
                if r["late"]:
                    print(f"--- {case}, {b}, block {r['block']} #{r['i']}, late: {r['late'][:8]}")
                if r["exit"] != 0:
                    print(f"--- {case}, {b}, exit {r['exit']}: {r['reply'][:300]}")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--old")
    ap.add_argument("--new")
    ap.add_argument("--serial", default="emulator-5558")
    ap.add_argument("--out")
    ap.add_argument("--runs", type=int, default=20)
    ap.add_argument("--block", type=int, default=5)
    ap.add_argument("--only", default="")
    ap.add_argument("--report")
    a = ap.parse_args()
    if a.report:
        report(a.report)
        return
    os.makedirs(a.out, exist_ok=True)
    os.environ.pop("ADB_SERVER_SOCKET", None)
    dev = Device(a.serial)
    dev.adb("shell", "input keyevent KEYCODE_WAKEUP")
    root = tempfile.mkdtemp(prefix="launch-gate-")
    builds = [Build("old", a.old, a.serial, root), Build("new", a.new, a.serial, root)]
    path = os.path.join(a.out, "launches.jsonl")
    with open(path, "a", encoding="utf-8") as f:
        try:
            for name, (pkg, first, before) in cases(dev).items():
                if a.only and not name.startswith(a.only):
                    continue
                for blk in range(a.runs // a.block * 2):
                    b = builds[blk % 2]
                    builds[1 - blk % 2].stop()
                    b.run(q("snapshot"))
                    if first:
                        first(b)
                    load = settle_load(dev)
                    if load > SICK:
                        print(f"{name}: stopped, guest load {load} after waiting", file=sys.stderr)
                        break
                    rows = []
                    for i in range(a.block):
                        before(b)
                        wall, r = b.run(q("launch", pkg))
                        tr = b.last_trace()
                        if "alert android:" in r.stdout or "gives no element list" in r.stdout:
                            _, raw = b.run(q("--json", "snapshot"))
                            with open(os.path.join(a.out, f"alert-{b.name}-{blk}-{i}.json"), "w", encoding="utf-8") as j:
                                j.write(raw.stdout)
                        time.sleep(1.5)
                        _, late = b.run(q("snapshot", "--diff"))
                        rows.append({"case": name, "build": b.name, "block": blk, "i": i, "wall_ms": round(wall, 1),
                                     "settle_ms": tr.get("settle_ms"), "phases": tr.get("phases", {}),
                                     "exit": r.returncode, "reply": r.stdout + r.stderr, "late": changes(late.stdout),
                                     "load": load})
                    end = dev.load()
                    for r in rows:
                        r["load_end"] = end
                        f.write(json.dumps(r) + "\n")
                    f.flush()
                print(f"{name}: done", file=sys.stderr)
        finally:
            for b in builds:
                b.stop()
            dev.adb("shell", "input keyevent KEYCODE_HOME")
    report(a.out)


if __name__ == "__main__":
    main()
