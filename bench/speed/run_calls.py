"""Where a call's time goes: the common calls made with the CLI against an Android device, each split into the parts
the daemon's own trace records (architecture 5, `phases`).

  python run_calls.py --phonedriver A.exe [--phonedriver B.exe] --serial emulator-5554 --out DIR [--runs 30] [--only tap,snapshot]
  python run_calls.py --table DIR

Run on the machine next to the emulator, with the testbed installed. Each call is the CLI an agent at a terminal runs,
against a daemon under a private home. With two builds, each op runs in blocks that alternate between them (A, B, A,
B), the daemon stopped and started at each switch and the first sample of each block discarded, so drift on the host
reaches both builds alike. DIR/calls.csv holds one row per sample: wall ms (CLI start to exit), the daemon's `ms`,
`settle_ms`, every phase, and the guest's 1-minute load before the block. A block whose guest load is over 5 at its start or end is
left out of the table.

`--launch-timing` has each daemon started with `PHONEDRIVER_LAUNCH_TIMING=1`, so a call that had to connect to the device
(the two "first call of a daemon" ops, and anything after `release`) leaves the parts of that connect in the daemon's log
and the table gains them under the phases: the agent's start, its jar's push, hello, the video stream and the first
picture, each in the time of the step that contains it, so no two rows of one connect are added together. A step that did
not run says so instead of reading 0 ms. A call whose device was already connected has no such line and gets no rows.
"""
import argparse
import csv
import glob
import math
import json
import os
import statistics
import subprocess
import sys
import tempfile
import time
from collections import defaultdict

PACKAGE = "dev.phonedriver.testbed"
BUSY_LOAD = 5.0
CONNECT_MARK = ": launch timing "


def ms_now():
    return time.perf_counter() * 1000


class Device:
    def __init__(self, serial):
        self.serial = serial

    def adb(self, *args):
        return subprocess.run(["adb", "-s", self.serial, *args], capture_output=True, text=True, errors="replace").stdout

    def tab(self, name):
        self.adb("shell", f"am force-stop {PACKAGE}")
        self.adb("shell", f"am start -n {PACKAGE}/.MainActivity --es tab {name}")
        time.sleep(1.5)

    def load(self):
        return float(self.adb("shell", "cat /proc/loadavg").split()[0])


class Build:
    """One phonedriver binary and the daemon it starts on demand, under its own home and socket."""

    def __init__(self, name, exe, serial, root):
        self.name, self.exe, self.serial = name, exe, serial
        self.home = os.path.join(root, name)
        os.makedirs(self.home, exist_ok=True)
        self.env = dict(os.environ, PHONEDRIVER_HOME=self.home, PHONEDRIVER_SESSION="speed")
        if os.name == "nt":
            self.env["PHONEDRIVER_SOCKET"] = rf"\\.\pipe\phonedriver-calls-{name}-{os.getpid()}"
        else:
            self.env["PHONEDRIVER_SOCKET"] = os.path.join(self.home, "s")
        self.log = os.path.join(self.home, "daemon.log")
        self.timing = False

    def run(self, args, session=None):
        env = dict(self.env, PHONEDRIVER_SESSION=session) if session else self.env
        if self.timing:
            env = dict(env, PHONEDRIVER_LAUNCH_TIMING="1")
        t = ms_now()
        r = subprocess.run([self.exe, "--device", f"android:{self.serial}", *args], env=env, capture_output=True, text=True, errors="replace")
        return ms_now() - t, r

    def stop(self):
        subprocess.run([self.exe, "daemon", "stop"], env=self.env, capture_output=True)
        time.sleep(0.5)

    def log_at(self):
        """Where the daemon's log ends now, so that what this call adds to it can be read back."""
        try:
            return os.path.getsize(self.log)
        except OSError:
            return 0

    def log_since(self, offset):
        try:
            if os.path.getsize(self.log) < offset:
                offset = 0
            with open(self.log, encoding="utf-8", errors="replace") as f:
                f.seek(offset)
                return f.read().splitlines()
        except OSError:
            return []

    def connect_since(self, offset):
        """The last connect the daemon wrote about after `offset`, or nothing: `{connect_ms, spans, not_measured}`."""
        found = {}
        for line in self.log_since(offset):
            at = line.find(CONNECT_MARK)
            if at < 0:
                continue
            try:
                found = json.loads(line[at + len(CONNECT_MARK):])
            except ValueError:
                continue
        return found

    def last_trace(self):
        files = glob.glob(os.path.join(self.home, "traces", "*.jsonl"))
        if not files:
            return {}
        newest = max(files, key=os.path.getmtime)
        with open(newest, encoding="utf-8") as f:
            lines = [json.loads(l) for l in f.read().strip().splitlines()]
        calls = [l for l in lines if l.get("method") not in ("hello", "told", "release", "shutdown")]
        return calls[-1] if calls else {}


def q(*words):
    return list(words)


def ops(dev):
    """name -> (tab or None, between(build, i) run before each sample, untimed, args(i) for the timed call, kw)."""
    noop = lambda b, i: None
    form_a = q("set", "Name=Ada", "Dark theme=on", "Accept terms=on", "Volume=40", "Plan=Pro")
    form_b = q("set", "Name=Bob", "Dark theme=off", "Accept terms=off", "Volume=60", "Plan=Team")

    def open_second(b, i):
        b.run(q("tap", "Open second"))
        time.sleep(0.5)

    def cold(b, i):
        dev.adb("shell", f"am force-stop {PACKAGE}")
        time.sleep(0.5)

    def warm(b, i):
        dev.adb("shell", "input keyevent KEYCODE_HOME")
        time.sleep(1.0)

    def fresh_list(b, i):
        dev.tab("list")
        b.run(q("snapshot"))

    def daemon_down(b, i):
        b.stop()

    def daemon_down_and_cold(b, i):
        b.stop()
        dev.adb("shell", f"am force-stop {PACKAGE}")
        time.sleep(0.5)

    launches = {}
    for app, pkg in (("testbed", PACKAGE), ("Settings", "com.android.settings"),
                     ("Contacts", "com.google.android.contacts"), ("Clock", "com.google.android.deskclock")):
        def stop(b, i, pkg=pkg):
            dev.adb("shell", f"am force-stop {pkg}")
            time.sleep(0.5)
        launches[f"launch {app}, cold"] = (None, stop, lambda i, pkg=pkg: q("launch", pkg), {})
        launches[f"launch {app}, in the background"] = (None, warm, lambda i, pkg=pkg: q("launch", pkg), {})
        launches[f"launch {app}, in front"] = (None, noop, lambda i, pkg=pkg: q("launch", pkg), {})
    return launches | {
        "snapshot": ("taps", noop, lambda i: q("snapshot"), {}),
        "tap": ("taps", noop, lambda i: q("tap", "Dark theme"), {}),
        "tap, no change": ("nochange", noop, lambda i: q("tap", "Dead"), {}),
        "type": ("text", noop, lambda i: q("type", f"hello {i}", "--into", "plain"), {}),
        "set 5 fields": ("form", noop, lambda i: form_a if i % 2 == 0 else form_b, {}),
        "scroll": ("list", noop, lambda i: q("scroll", "down" if i % 2 == 0 else "up"), {}),
        "press back": ("settle", open_second, lambda i: q("press", "back"), {}),
        "launch, cold": (None, cold, lambda i: q("launch", PACKAGE), {}),
        "launch, warm": (None, warm, lambda i: q("launch", PACKAGE), {}),
        "batch of 3": ("taps", noop, lambda i: q("batch", 'tap "Dark theme"', 'tap "Dark theme"', 'tap "Dark theme"'), {}),
        "first call of a session": ("taps", noop, lambda i: q("snapshot"), {"session": True}),
        "first call, daemon cold": ("taps", daemon_down, lambda i: q("snapshot"), {}),
        "launch, first call of a daemon": ("taps", daemon_down, lambda i: q("launch", PACKAGE), {}),
        "launch, cold, first call of a daemon": (None, daemon_down_and_cold, lambda i: q("launch", PACKAGE), {}),
        "scroll until a text shows": ("list", fresh_list, lambda i: q("scroll", "down", "--until", "Row 40"), {}),
    }


def sample(dev, builds, name, op, runs, blocks, rows, pause):
    tab, between, args, kw = op
    per = max(1, runs // blocks)
    for blk in range(blocks):
        for k in range(len(builds)):
            b = builds[(blk + k) % len(builds)]
            for other in builds:
                if other is not b:
                    other.stop()
            if tab:
                dev.tab(tab)
            b.run(q("snapshot"))
            if kw.get("session"):
                b.run(q("release"))
            load = dev.load()
            block_rows = []
            for i in range(per + 1):
                between(b, i)
                session = f"first-{b.name}-{blk}-{i}-{time.time_ns()}" if kw.get("session") else None
                at = b.log_at() if b.timing else 0
                wall, r = b.run(args(i), session)
                tr = b.last_trace()
                connect = b.connect_since(at) if b.timing else {}
                if session:
                    b.run(q("release"), session)
                if r.returncode != 0:
                    print(f"{name} [{b.name}] exit {r.returncode}: {(r.stdout + r.stderr)[-300:]}", file=sys.stderr)
                if i > 0:
                    block_rows.append({
                        "op": name, "build": b.name, "block": blk, "i": i,
                        "wall_ms": round(wall, 1), "daemon_ms": tr.get("ms"), "settle_ms": tr.get("settle_ms"),
                        "phases": json.dumps(tr.get("phases", {})), "load1": load, "exit": r.returncode,
                        "reply": (r.stdout.splitlines() or [""])[0][:120],
                        "connect_ms": connect.get("connect_ms"),
                        "connect_spans": json.dumps(connect.get("spans", [])) if connect else "",
                    })
                time.sleep(pause)
            end = dev.load()
            for r in block_rows:
                r["load_end"] = end
            rows.extend(block_rows)
    print(f"{name}: done", file=sys.stderr)


def pct(v, p):
    v = sorted(v)
    return v[max(0, min(len(v) - 1, math.ceil(p * len(v)) - 1))]


def connect_table(rs):
    """The parts of a connect, from the lines `--launch-timing` had the daemon write: only where a sample has one.

    Each part is inside the part its `within` names, so these rows are a tree and are never added together. A step that
    did not run is counted, never listed as 0 ms.
    """
    whole, took, skipped = [], defaultdict(list), defaultdict(int)
    for r in rs:
        if r.get("connect_ms") not in (None, ""):
            whole.append(float(r["connect_ms"]))
        for span in json.loads(r.get("connect_spans") or "[]"):
            if isinstance(span.get("ms"), (int, float)):
                took[(span.get("within"), span.get("name"))].append(float(span["ms"]))
            elif span.get("skipped"):
                skipped[(span.get("name"), span["skipped"])] += 1
    if not whole:
        return []
    out = ["", "connect, from the daemon log (`--launch-timing`): each part sits inside the part it names as `within`", "",
           "| part | median ms | p90 ms | samples |", "|---|---|---|---|",
           f"| the whole connect | {statistics.median(whole):.0f} | {pct(whole, .9):.0f} | {len(whole)} |"]
    for (within, name), v in took.items():
        out.append(f"| {within} · {name} | {statistics.median(v):.0f} | {pct(v, .9):.0f} | {len(v)} |")
    for (name, why), count in skipped.items():
        out.append(f"| {name}, not run | — {why} | | {count} |")
    return out


def table(d):
    rows = list(csv.DictReader(open(os.path.join(d, "calls.csv"), encoding="utf-8")))
    by = defaultdict(list)
    busy = defaultdict(int)
    for r in rows:
        if max(float(r["load1"]), float(r.get("load_end") or 0)) > BUSY_LOAD:
            busy[(r["op"], r["build"])] += 1
            continue
        by[(r["op"], r["build"])].append(r)
    out = []
    for (op, build), rs in by.items():
        phases = defaultdict(list)
        names = sorted({k for r in rs for k in json.loads(r["phases"])})
        for r in rs:
            p = json.loads(r["phases"])
            for k in names:
                phases[k].append(float(p.get(k, 0)))
            dm = float(r["daemon_ms"] or 0)
            phases["(daemon, not in a phase)"].append(dm - sum(float(v) for v in p.values()))
            phases["(client to daemon and back)"].append(float(r["wall_ms"]) - dm)
        wall = [float(r["wall_ms"]) for r in rs]
        dms = [float(r["daemon_ms"] or 0) for r in rs]
        loads = sorted({(r["load1"], r.get("load_end")) for r in rs})
        out.append(f"\n### {op}, {build} (n {len(rs)}, {busy[(op, build)]} left out with a guest load over {BUSY_LOAD:g}; block loads at start, end: {loads})\n")
        out.append("| part | median ms | p90 ms |\n|---|---|---|")
        for k, v in phases.items():
            out.append(f"| {k} | {statistics.median(v):.0f} | {pct(v, .9):.0f} |")
        out.append(f"| daemon total | {statistics.median(dms):.0f} | {pct(dms, .9):.0f} |")
        out.append(f"| **whole call** | **{statistics.median(wall):.0f}** | **{pct(wall, .9):.0f}** |")
        out.extend(connect_table(rs))
    text = "\n".join(out)
    print(text)
    return text


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--phonedriver", action="append", default=[])
    ap.add_argument("--name", action="append", default=[])
    ap.add_argument("--serial", default="emulator-5554")
    ap.add_argument("--out")
    ap.add_argument("--runs", type=int, default=30)
    ap.add_argument("--blocks", type=int, default=3)
    ap.add_argument("--pause", type=float, default=0.5)
    ap.add_argument("--only", default="")
    ap.add_argument("--launch-timing", action="store_true", help="have each daemon write the parts of its connect to its log, and table them")
    ap.add_argument("--table")
    a = ap.parse_args()
    if a.table:
        table(a.table)
        return
    os.makedirs(a.out, exist_ok=True)
    os.environ.pop("ADB_SERVER_SOCKET", None)
    dev = Device(a.serial)
    dev.adb("shell", "input keyevent KEYCODE_WAKEUP")
    root = tempfile.mkdtemp(prefix="calls-")
    names = a.name or [chr(ord("A") + k) for k in range(len(a.phonedriver))]
    builds = [Build(n, exe, a.serial, root) for n, exe in zip(names, a.phonedriver)]
    for b in builds:
        b.timing = a.launch_timing
    only = [s.strip() for s in a.only.split(",") if s.strip()]
    rows = []
    meta = {"date": time.strftime("%Y-%m-%d %H:%M:%S"), "serial": a.serial, "runs": a.runs, "blocks": a.blocks,
            "builds": {b.name: b.exe for b in builds},
            "versions": {b.name: subprocess.run([b.exe, "--version"], capture_output=True, text=True).stdout.strip() for b in builds},
            "model": dev.adb("shell", "getprop ro.product.model").strip(),
            "api": dev.adb("shell", "getprop ro.build.version.sdk").strip(),
            "launch_timing": a.launch_timing}
    try:
        for name, op in ops(dev).items():
            if only and not any(o == name or (o.endswith("*") and name.startswith(o[:-1])) for o in only):
                continue
            sample(dev, builds, name, op, a.runs, a.blocks, rows, a.pause)
    finally:
        for b in builds:
            b.stop()
        dev.adb("shell", "input keyevent KEYCODE_HOME")
        with open(os.path.join(a.out, "calls.csv"), "w", newline="", encoding="utf-8") as f:
            w = csv.DictWriter(f, fieldnames=["op", "build", "block", "i", "wall_ms", "daemon_ms", "settle_ms", "phases", "load1", "load_end", "exit", "reply", "connect_ms", "connect_spans"])
            w.writeheader()
            w.writerows(rows)
        json.dump(meta, open(os.path.join(a.out, "meta.json"), "w"), indent=1)
    table(a.out)


if __name__ == "__main__":
    main()
