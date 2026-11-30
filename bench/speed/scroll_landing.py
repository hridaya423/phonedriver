"""Where a scroll lands and whether it had landed when the reply was built: `scroll` and `scroll --until` on the
testbed's long list and on Settings, each followed 1.5 s later by `snapshot --diff` against the scroll's own reply.

  python scroll_landing.py --phonedriver PATH --serial emulator-5554 --out DIR [--runs 30]

A diff with lines means the screen moved after the reply was built. On the testbed, the list's own `scroll_state`
lines say which rows were first and last on screen when it came to rest, so how far each scroll moved is the
testbed's word, not phonedriver's. DIR/scrolls.jsonl holds one line per scroll: surface, command, wall ms, the trace's
phases, the reply's first line, the late diff's change lines and the testbed's resting rows.
"""
import argparse
import json
import os
import statistics
import subprocess
import sys
import tempfile
import time

from corpus import MARK, Log
from run_calls import PACKAGE, Build, Device, q


def changes(text):
    return [l for l in text.splitlines() if l[:2] in ("+ ", "- ", "~ ")]


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--phonedriver", required=True)
    ap.add_argument("--serial", default="emulator-5554")
    ap.add_argument("--out", required=True)
    ap.add_argument("--runs", type=int, default=30)
    a = ap.parse_args()
    os.makedirs(a.out, exist_ok=True)
    os.environ.pop("ADB_SERVER_SOCKET", None)
    dev = Device(a.serial)
    b = Build("scroll", a.phonedriver, a.serial, tempfile.mkdtemp(prefix="scroll-"))
    log = Log(a.serial)
    rows = []
    n = 0
    surfaces = [
        ("testbed list", lambda: dev.tab("list"), lambda i: q("scroll", "down" if (i // 5) % 2 == 0 else "up")),
        ("testbed list, until", lambda: dev.tab("list"), lambda i: q("scroll", "down", "--until", f"Row {20 + (i % 3) * 15}")),
        ("Settings", lambda: (dev.adb("shell", "am force-stop com.android.settings"), dev.adb("shell", "am start -a android.settings.SETTINGS"), time.sleep(2)),
         lambda i: q("scroll", "down" if i % 2 == 0 else "up")),
    ]
    try:
        for name, setup, args in surfaces:
            setup()
            b.run(q("snapshot"))
            load = dev.load()
            for i in range(a.runs):
                if "until" in name:
                    setup()
                    b.run(q("snapshot"))
                n += 1
                dev.adb("shell", f"log -t PUTB -p i '{json.dumps({'ev': MARK, 'n': n})}'")
                wall, r = b.run(args(i))
                tr = b.last_trace()
                time.sleep(1.5)
                _, late = b.run(q("snapshot", "--diff"))
                rows.append({"surface": name, "n": n, "cmd": args(i), "wall_ms": round(wall, 1), "exit": r.returncode,
                             "phases": tr.get("phases", {}), "settle_ms": tr.get("settle_ms"),
                             "reply": (r.stdout + r.stderr).splitlines()[0] if (r.stdout + r.stderr) else "",
                             "late": changes(late.stdout), "load": load})
            print(f"{name}: done, load {load} to {dev.load()}", file=sys.stderr)
    finally:
        dev.adb("shell", f"log -t PUTB -p i '{json.dumps({'ev': MARK, 'n': n + 1})}'")
        time.sleep(1)
        log.p.kill()
        b.stop()
        for r in rows:
            rests = [json.loads(e) for e in log.since(r["n"]) if '"scroll_state"' in e]
            rests = [e for e in rests if e.get("state") == 0]
            r["rest"] = [(e["first"], e["last"]) for e in rests]
        with open(os.path.join(a.out, "scrolls.jsonl"), "w", encoding="utf-8") as f:
            for r in rows:
                f.write(json.dumps(r) + "\n")
    for name in dict.fromkeys(r["surface"] for r in rows):
        rs = [r for r in rows if r["surface"] == name and r["exit"] == 0]
        moved = sum(1 for r in rs if r["late"])
        part = lambda k: statistics.median([r["phases"].get(k, 0) for r in rs])
        print(f"\n{name}: {len(rs)} scrolls, wall median {statistics.median(r['wall_ms'] for r in rs):.0f} ms; "
              f"gesture {part('gesture'):.0f}, settle {part('settle'):.0f}, fresh {part('fresh'):.0f}, tree {part('tree'):.0f}, "
              f"stabilize {part('stabilize'):.0f} ms (medians); screen changed after the reply in {moved} of {len(rs)}")
        firsts = [r["rest"][-1][0] for r in rs if r["rest"]]
        steps = [b - a for a, b in zip(firsts, firsts[1:])]
        if steps:
            print(f"  rows moved per scroll (testbed's resting first row, scroll to scroll): {steps}")


if __name__ == "__main__":
    main()
