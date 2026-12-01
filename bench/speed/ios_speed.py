"""Where a call's time goes on an iOS Simulator, and what each reply said, through the CLI as an agent runs it.

Run on the Mac that hosts the Simulator, from the checkout, with the testbed installed (testbeds/ios/testbed.py):
  python3 bench/speed/ios_speed.py time   <udid> --out DIR [--runs 30] [--ops tap,snapshot]
  python3 bench/speed/ios_speed.py corpus <udid> --out DIR [--rounds 5]
  python3 bench/speed/ios_speed.py compare DIR1 DIR2...
  python3 bench/speed/ios_speed.py table   DIR

`time` runs each op `--runs` times after 3 discarded runs and writes DIR/samples.csv: the CLI's wall time, the
daemon's own time and phases from its trace, and every simio and runner request the daemon log shows for the call
(PHONEDRIVER_TRACE_FULL=1). `corpus` runs the fixed flows of FLOWS and writes, per round, each call's reply text and
the testbed's own events beside it to DIR/corpus-<n>.jsonl. `compare` prints the calls whose replies differ between
corpus files, after the times in them are masked. A timed op waits until the 1-minute load is 3 or less and writes
the load beside its samples.
"""
import argparse
import csv
import glob
import json
import os
import re
import statistics
import subprocess
import sys
import time
from collections import defaultdict

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(HERE, "..", "..", "testbeds", "ios"))
sys.path.insert(0, HERE)
import testbed  # noqa: E402

APP = testbed.BUNDLE_ID
MAX_LOAD = float(os.environ.get("SPEED_MAX_LOAD", "3"))


def load1():
    out = subprocess.run(["sysctl", "-n", "vm.loadavg"], capture_output=True, text=True).stdout
    return float(out.split()[1])


def quiet(limit_s=1800):
    t = time.monotonic()
    while load1() > MAX_LOAD:
        if time.monotonic() - t > limit_s:
            raise SystemExit(f"load stayed over {MAX_LOAD} for {limit_s} s")
        time.sleep(15)
    return load1()


class Pd:
    def __init__(self, exe, udid):
        self.exe, self.udid = exe, udid
        self.home = os.environ["PHONEDRIVER_HOME"]
        self.env = dict(os.environ, PHONEDRIVER_TRACE_FULL="1")
        self.log = os.path.join(self.home, "daemon.log")

    def log_size(self):
        try:
            return os.path.getsize(self.log)
        except OSError:
            return 0

    def last_trace(self):
        files = glob.glob(os.path.join(self.home, "traces", "*.jsonl"))
        if not files:
            return {}
        newest = max(files, key=os.path.getmtime)
        with open(newest, "rb") as f:
            lines = [json.loads(l) for l in f.read().splitlines()[-6:]]
        calls = [l for l in lines if l.get("method") not in ("hello", "told")]
        return calls[-1] if calls else {}

    def requests(self, since):
        try:
            with open(self.log, "rb") as f:
                f.seek(since)
                text = f.read().decode(errors="replace")
        except OSError:
            return []
        return re.findall(r"^ax \d+ ((?:simio|runner) \S+) (\d+) ms$", text, re.M)

    def call(self, *args):
        since = self.log_size()
        t = time.perf_counter()
        p = subprocess.run([self.exe, "--device", "sim:" + self.udid, *args], capture_output=True, text=True, env=self.env)
        wall = (time.perf_counter() - t) * 1000
        trace = self.last_trace()
        return {
            "args": list(args),
            "exit": p.returncode,
            "reply": p.stdout if p.stdout.strip() else p.stderr,
            "wall_ms": round(wall, 1),
            "daemon_ms": trace.get("ms"),
            "settle_ms": trace.get("settle_ms"),
            "phases": trace.get("phases", {}),
            "requests": [(what, int(ms)) for what, ms in self.requests(since)],
        }

    def stop(self):
        subprocess.run([self.exe, "--device", "sim:" + self.udid, "daemon", "stop"], capture_output=True, env=self.env)


def simctl(*args):
    return subprocess.run(["xcrun", "simctl", *args], capture_output=True, text=True)


def fresh(u, tab=None, page=None):
    simctl("terminate", u, APP)
    extra = (["-tab", tab] if tab else []) + (["-page", page] if page else [])
    simctl("launch", u, APP, *extra)
    time.sleep(1.5)


def events(u):
    try:
        return testbed.read_log(u)
    except Exception:
        return []


def setup_tab(tab):
    def go(pd):
        fresh(pd.udid, tab)
        pd.call("snapshot")
    return go


def alternate(*calls):
    state = {"i": 0}

    def go(pd):
        c = calls[state["i"] % len(calls)]
        state["i"] += 1
        return pd.call(*c)
    return go


def each(setup, *call):
    def go(pd):
        setup(pd)
        return pd.call(*call)
    return go


def first_call(pd):
    pd.stop()
    time.sleep(0.5)
    return pd.call("snapshot")


def cold_launch(pd):
    simctl("terminate", pd.udid, APP)
    time.sleep(0.5)
    return pd.call("launch", APP)


def to_level1(pd):
    pd.call("tap", "Open level 1")


def to_runner(pd):
    fresh(pd.udid, "form")
    pd.call("snapshot")


def home_from_contacts(pd):
    simctl("terminate", pd.udid, "com.apple.MobileAddressBook")
    simctl("launch", pd.udid, "com.apple.MobileAddressBook")
    time.sleep(3)
    pd.call("snapshot")
    return pd.call("press", "home")


def back_round(pd):
    to_level1(pd)
    return pd.call("press", "back")


SET_A = ["Name=Ada", "Email me=on", "Pro=on", "Volume=30", "Size=Large"]
SET_B = ["Name=Grace", "Email me=off", "Team=on", "Volume=70", "Size=Small"]

OPS = {
    "snapshot": (setup_tab("taps"), lambda pd: pd.call("snapshot")),
    "tap": (setup_tab("taps"), alternate(("tap", "B3"), ("tap", "B4"))),
    "type": (setup_tab("text"), alternate(("type", "hello", "--into", "Plain"), ("type", "world", "--into", "Plain"))),
    "type no bar": (setup_tab("composerquiet"), alternate(("type", "hello", "--into", "Message"), ("type", "world", "--into", "Message"))),
    "set": (lambda pd: (fresh(pd.udid, "form"), pd.call("snapshot")), alternate(("set", *SET_A), ("set", *SET_B))),
    "scroll": (setup_tab("list"), alternate(("scroll", "down"), ("scroll", "up"))),
    "press back": (setup_tab("nav"), back_round),
    "launch warm": (setup_tab("taps"), lambda pd: pd.call("launch", APP)),
    "launch cold": (setup_tab("taps"), cold_launch),
    "batch 3": (setup_tab("taps"), alternate(("batch", 'tap "B1"', 'tap "B2"', 'tap "B3"'), ("batch", 'tap "B4"', 'tap "B5"', 'tap "B6"'))),
    "first call": (setup_tab("taps"), first_call),
    "snapshot via runner": (lambda pd: (fresh(pd.udid, "form"), pd.call("snapshot"), setup_tab("taps")(pd)), lambda pd: pd.call("snapshot")),
    "tap via runner": (lambda pd: (fresh(pd.udid, "form"), pd.call("snapshot"), setup_tab("taps")(pd)), alternate(("tap", "B3"), ("tap", "B4"))),
    "press home": (to_runner, home_from_contacts),
    "search scroll": (lambda pd: None, each(setup_tab("list"), "scroll", "down", "--until", "Row 60")),
}


def time_ops(a):
    pd = Pd(a.phonedriver, a.udid)
    os.makedirs(a.out, exist_ok=True)
    path = os.path.join(a.out, "samples.csv")
    new = not os.path.exists(path)
    with open(path, "a", newline="") as f:
        w = csv.writer(f)
        if new:
            w.writerow(["op", "run", "load_before", "wall_ms", "daemon_ms", "settle_ms", "phases", "requests", "exit", "reply_head"])
        for name in a.ops.split(","):
            setup, call = OPS[name]
            pd.stop()
            pd.call("snapshot")
            setup(pd)
            for i in range(3 + a.runs):
                ld = quiet() if i % 10 == 0 else load1()
                r = call(pd)
                if i >= 3:
                    w.writerow([name, i - 3, ld, r["wall_ms"], r["daemon_ms"], r["settle_ms"], json.dumps(r["phases"]),
                                json.dumps(r["requests"]), r["exit"], r["reply"].splitlines()[0][:120] if r["reply"] else ""])
                    f.flush()
            print(f"{name}: done, load {load1():.2f}", file=sys.stderr)


def corpus_flows(u):
    def tab(t, page=None):
        return ("fresh", t, page)

    return [
        ("late sheet 300", [tab("sheets"), ("tap", "Sheet 300")]),
        ("late sheet 600", [tab("sheets"), ("tap", "Sheet 600")]),
        ("late sheet 1000", [tab("sheets"), ("tap", "Sheet 1000")]),
        ("quiet 600", [tab("sheets"), ("tap", "Quiet 600")]),
        ("tap that changes nothing", [tab("sheets"), ("tap", "Nothing")]),
        ("control with no press drawing", [tab("sheets"), ("tap", "Quiet nothing")]),
        ("blank space", [tab("sheets"), ("tap", "200,130")]),
        ("tap beside a loop", [tab("loop"), ("tap", "Beside"), ("tap", "Inside")]),
        ("busy spinner", [tab("busy"), ("snapshot",), ("tap", "Taps")]),
        ("dropdown that closes", [tab("form"), ("tap", "Size"), ("tap", "Large")]),
        ("type with the keyboard coming up", [tab("text"), ("type", "hello", "--into", "Plain"), ("type", "abc", "--into", "Multiline")]),
        ("scroll that lands", [tab("list"), ("scroll", "down"), ("scroll", "down"), ("scroll", "up")]),
        ("search that scrolls", [tab("list"), ("scroll", "down", "--until", "Row 60")]),
        ("launch cold", [("terminate",), ("launch", APP)]),
        ("launch warm", [tab("taps"), ("press", "home"), ("launch", APP)]),
        ("set five fields", [tab("form"), ("set", *SET_A)]),
        ("press back across a screen change", [tab("nav"), ("tap", "Open level 1"), ("press", "back")]),
        ("taps that change text", [tab("taps"), ("tap", "B3"), ("tap", "Dark theme"), ("tap", "Dark theme")]),
        ("batch of three", [tab("taps"), ("batch", 'tap "B1"', 'tap "B2"', 'tap "B3"')]),
        ("web page first read", [tab("web"), ("snapshot",)]),
        ("Settings", [("app", "com.apple.Preferences"), ("tap", "General"), ("press", "back")]),
        ("Contacts", [("app", "com.apple.MobileAddressBook"), ("snapshot",), ("press", "home")]),
        ("composer above the keyboard's bar", [tab("composer"), ("type", "hello", "--into", "Message"), ("tap", "Send")]),
        ("composer on the keys", [tab("composerquiet"), ("type", "hello", "--into", "Message"), ("tap", "Send")]),
        ("accessory Done", [tab("accessory"), ("type", "hello", "--into", "Note"), ("tap", "Done")]),
        ("password with AutoFill's bar", [tab("text"), ("tap", "Password"), ("snapshot",)]),
    ]


def corpus(a):
    pd = Pd(a.phonedriver, a.udid)
    os.makedirs(a.out, exist_ok=True)
    # A daemon left by another build would answer for this one (seen 2026-11-30, D300's first corpus).
    pd.stop()
    pd.call("snapshot")
    for n in range(1, a.rounds + 1):
        ld = quiet()
        with open(os.path.join(a.out, f"corpus-{n}.jsonl"), "w") as f:
            for name, steps in corpus_flows(a.udid):
                for step in steps:
                    if step[0] == "fresh":
                        fresh(a.udid, step[1], step[2])
                        pd.call("snapshot")
                        testbed.clear_log(a.udid)
                        continue
                    if step[0] == "terminate":
                        simctl("terminate", a.udid, APP)
                        time.sleep(0.5)
                        continue
                    if step[0] == "app":
                        simctl("terminate", a.udid, step[1])
                        simctl("launch", a.udid, step[1])
                        time.sleep(3)
                        pd.call("snapshot")
                        continue
                    before = len(events(a.udid))
                    r = pd.call(*step)
                    time.sleep(1.5)
                    r["events"] = events(a.udid)[before:]
                    r["later"] = pd.call("snapshot")["reply"]
                    r["flow"] = name
                    r["load"] = ld
                    f.write(json.dumps(r) + "\n")
                    f.flush()
        print(f"round {n} done, load {load1():.2f}", file=sys.stderr)


MASK = [(re.compile(r"@e\d+"), "@e#"), (re.compile(r"\d+ ?ms\b"), "#ms"), (re.compile(r"\b\d{1,2}:\d{2}\b"), "#:#"), (re.compile(r"\d+(\.\d+)? ?s\b"), "#s")]


def masked(text):
    for pat, rep in MASK:
        text = pat.sub(rep, text)
    return text


def ev_key(evs):
    return json.dumps([{k: v for k, v in e.items() if k not in ("t", "ts", "time", "at", "ms", "uptime")} for e in evs], sort_keys=True)


def compare(a):
    runs = []
    for d in a.files:
        rows = [json.loads(l) for l in open(d)]
        runs.append(rows)
    n = min(len(r) for r in runs)
    differ = 0
    for i in range(n):
        replies = [masked(r[i]["reply"]) for r in runs]
        evs = [ev_key(r[i]["events"]) for r in runs]
        if len(set(replies)) > 1 or len(set(evs)) > 1:
            differ += 1
            row = runs[0][i]
            print(f"## {row['flow']} :: {' '.join(row['args'])}")
            for j, r in enumerate(runs):
                tag = os.path.basename(a.files[j])
                print(f"  [{tag}] events {ev_key(r[i]['events'])}")
                print("  " + "\n  ".join(masked(r[i]["reply"]).splitlines()[:12]))
    print(f"{differ} of {n} calls differ across {len(runs)} files")


def table(a):
    from stats import pct
    rows = defaultdict(list)
    for r in csv.DictReader(open(os.path.join(a.udid, "samples.csv"))):
        rows[r["op"]].append(r)
    out = []
    for op, rs in rows.items():
        loads = [float(r["load_before"]) for r in rs]
        parts = defaultdict(list)
        for r in rs:
            wall, daemon = float(r["wall_ms"]), float(r["daemon_ms"] or 0)
            phases = json.loads(r["phases"])
            parts["whole (CLI wall)"].append(wall)
            parts["client to daemon and back"].append(wall - daemon)
            parts["daemon"].append(daemon)
            for k, v in phases.items():
                parts["phase " + k].append(v)
            parts["daemon outside phases"].append(daemon - sum(phases.values()))
            kinds = defaultdict(lambda: [0, 0])
            for what, ms in json.loads(r["requests"]):
                kinds[what][0] += 1
                kinds[what][1] += ms
            for what, (n, ms) in kinds.items():
                parts[what + " (count)"].append(n)
                parts[what + " (ms)"].append(ms)
        n = len(rs)
        out.append(f"### {op}\n\n{n} runs, 1-minute load {min(loads):.2f} to {max(loads):.2f}\n")
        out.append("| part | median | p90 | runs with it |\n|---|---:|---:|---:|")
        for k, v in parts.items():
            vv = v + [0] * (n - len(v)) if not k.startswith(("whole", "client", "daemon")) else v
            out.append(f"| {k} | {pct(vv, 0.5):.0f} | {pct(vv, 0.9):.0f} | {len(v)} |")
        out.append("")
    print("\n".join(out))


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("mode", choices=["time", "corpus", "compare", "table"])
    ap.add_argument("udid", nargs="?")
    ap.add_argument("files", nargs="*")
    ap.add_argument("--out")
    ap.add_argument("--runs", type=int, default=30)
    ap.add_argument("--rounds", type=int, default=5)
    ap.add_argument("--ops", default=",".join(OPS))
    ap.add_argument("--phonedriver", default="./target/debug/phonedriver")
    a = ap.parse_args()
    if a.mode == "table":
        return table(a)
    if a.mode == "compare":
        a.files = [a.udid] + a.files
        return compare(a)
    (time_ops if a.mode == "time" else corpus)(a)


if __name__ == "__main__":
    main()
