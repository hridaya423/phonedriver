"""The accuracy corpus: fixed flows on the testbed and two system apps, keeping every reply's text and the testbed's
own event log beside it, so two builds (or two runs of one) can be compared reply by reply.

  python corpus.py --phonedriver PATH --serial emulator-5554 --out DIR [--runs 5]
  python corpus.py --compare DIR [DIR ...]

Run on the machine next to the emulator, with the testbed installed (it needs the `sheets` tab). Before each step a
marker line goes into the testbed's log tag, so every `PUTB` line belongs to the step it followed, late ones too: a
step rests `--rest` seconds before the next marker. Times in replies (`523ms`, `1.2 s`) become `<t>`; `--compare`
leaves ref numbers out. DIR/run-N.jsonl
holds one line per step: flow, step, command, exit code, reply, events. Each run starts its own daemon and stops it
at the end, so every run begins the same way.
"""
import argparse
import glob
import json
import os
import re
import subprocess
import sys
import tempfile
import threading
import time
from collections import defaultdict

PACKAGE = "dev.phonedriver.testbed"
SETTINGS = "com.android.settings"
CLOCK = "com.google.android.deskclock"
MARK = "corpus_step"


def tab(name):
    return [("adb", f"am force-stop {PACKAGE}"), ("adb", f"am start -n {PACKAGE}/.MainActivity --es tab {name}"), ("sleep", 1.5), ("pd", ["snapshot"])]


def flows():
    sheet = lambda d: tab("sheets") + [("pd", ["tap", f"Sheet {d}"]), ("sleep", 1.5), ("pd", ["tap", "Close sheet"])]
    return {
        "sheet 0": sheet(0),
        "sheet 300": sheet(300),
        "sheet 600": sheet(600),
        "sheet 1000": sheet(1000),
        "beside a loop": tab("loop") + [("pd", ["tap", "Beside"])] * 3,
        "skeleton": tab("skeleton") + [("pd", ["tap", "Load"])],
        "shimmer": tab("shimmer") + [("pd", ["tap", "Load"])],
        "dropdown": tab("form") + [("pd", ["tap", "Plan"]), ("pd", ["tap", "Team"])],
        "tap that changes nothing": tab("nochange") + [("pd", ["tap", "Dead"]), ("pd", ["tap", "Glass"]), ("pd", ["tap", "Works"])],
        "no press drawing": tab("settle") + [("pd", ["tap", "Do nothing"]), ("pd", ["tap", "Animate"])],
        "slow open": tab("settle") + [("pd", ["tap", "Slow open"]), ("pd", ["press", "back"])],
        "late reveal": tab("wait") + [("pd", ["tap", "Reveal"]), ("sleep", 2.0), ("pd", ["snapshot"])],
        "typing, keyboard up": tab("text") + [("pd", ["type", "hello world", "--into", "plain"]), ("pd", ["type", "second", "--into", "multiline"]), ("pd", ["press", "hide-keyboard"])],
        "scroll that lands": tab("list") + [("pd", ["scroll", "down"]), ("pd", ["scroll", "down"]), ("pd", ["scroll", "up"])],
        "search that scrolls": tab("list") + [("pd", ["scroll", "down", "--until", "Row 40"]), ("pd", ["tap", "Row 40"])],
        "launch, cold": [("adb", f"am force-stop {PACKAGE}"), ("sleep", 1.0), ("pd", ["launch", PACKAGE])],
        "launch, warm": [("adb", "input keyevent KEYCODE_HOME"), ("sleep", 1.0), ("pd", ["launch", PACKAGE])],
        "set 5 fields": tab("form") + [
            ("pd", ["set", "Name=Ada", "Dark theme=on", "Accept terms=on", "Volume=40", "Plan=Pro"]),
            ("pd", ["set", "Name=Ada", "Dark theme=on", "Accept terms=on", "Volume=40", "Plan=Pro"]),
        ],
        "press back across screens": tab("settle") + [("pd", ["tap", "Open second"]), ("pd", ["press", "back"])],
        "batch of 3": tab("taps") + [("pd", ["batch", 'tap "Dark theme"', 'tap "Dark theme"', 'tap "Dark theme"'])],
        "settings": [("adb", f"am force-stop {SETTINGS}"), ("pd", ["launch", SETTINGS]), ("pd", ["scroll", "down"]),
                     ("pd", ["scroll", "up"]), ("pd", ["tap", "Network & internet"]), ("pd", ["press", "back"])],
        "clock": [("adb", f"am force-stop {CLOCK}"), ("pd", ["launch", CLOCK]), ("pd", ["tap", "Timers"]),
                  ("pd", ["tap", "Stopwatch"]), ("pd", ["tap", "Alarms"]), ("pd", ["tap", "World Clock"])],
    }


def more():
    """Flows for the settle study only (`--timelines`): deeper and wider, failures allowed."""
    tabs = ["Text", "List", "Gestures", "Busy", "Secure", "Dialogs", "Web", "Settle", "Wait", "Compose", "Checkout", "Form", "Signup", "Shop", "Loop", "Carousel", "Shimmer", "Taps"]
    return {
        "testbed tab bar": tab("taps") + [("pd", ["tap", t]) for t in tabs],
        "settings deep": [("adb", f"am force-stop {SETTINGS}"), ("pd", ["launch", SETTINGS]), ("pd", ["tap", "Network & internet"]),
                          ("pd", ["tap", "Internet"]), ("pd", ["press", "back"]), ("pd", ["press", "back"]), ("pd", ["tap", "Connected devices"]),
                          ("pd", ["press", "back"]), ("pd", ["tap", "Apps"]), ("pd", ["scroll", "down"]), ("pd", ["press", "back"]),
                          ("pd", ["tap", "Search Settings"]), ("pd", ["type", "wifi"]), ("pd", ["press", "back"]), ("pd", ["press", "back"])],
        "contacts": [("adb", "am force-stop com.google.android.contacts"), ("pd", ["launch", "com.google.android.contacts"]),
                     ("pd", ["tap", "Create contact"]), ("pd", ["press", "back"]), ("pd", ["press", "back"])],
        "files": [("adb", "am force-stop com.google.android.documentsui"), ("pd", ["launch", "com.google.android.documentsui"]),
                  ("pd", ["scroll", "down"]), ("pd", ["press", "back"])],
        "chrome": [("adb", "am force-stop com.android.chrome"), ("pd", ["launch", "com.android.chrome"]), ("pd", ["scroll", "down"]),
                   ("pd", ["press", "back"]), ("pd", ["press", "home"])],
    }


TIMES = re.compile(r"\d[\d,.]*\s?(ms|s)\b")
REFS = re.compile(r"@e\d+")


def norm(text):
    return TIMES.sub("<t>", text).strip()


class Log:
    def __init__(self, serial):
        self.lines = []
        self.p = subprocess.Popen(["adb", "-s", serial, "logcat", "-v", "raw", "-T", "1", "-s", "PUTB:I"],
                                  stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
        threading.Thread(target=self.read, daemon=True).start()

    def read(self):
        for raw in self.p.stdout:
            line = raw.decode(errors="replace").strip()
            if line.startswith("{"):
                self.lines.append(line)

    def since(self, n):
        out, mine = [], False
        for line in self.lines:
            ev = json.loads(line)
            if ev.get("ev") == MARK:
                mine = ev.get("n") == n
                continue
            if mine:
                out.append(line)
        return out


def run(a, k, out):
    env = dict(os.environ, PHONEDRIVER_HOME=a.home, PHONEDRIVER_SESSION=f"corpus-{k}")
    if a.timelines:
        env["PHONEDRIVER_TRACE_FULL"] = "1"
    adb = lambda cmd: subprocess.run(["adb", "-s", a.serial, "shell", cmd], capture_output=True)
    log = Log(a.serial)
    time.sleep(1)
    n = 0
    steps = []
    for flow, todo in (flows() | (more() if a.timelines else {})).items():
        if a.only and flow not in a.only.split(","):
            continue
        if a.timelines:
            env["PHONEDRIVER_SESSION"] = f"{k}-" + re.sub(r"[^a-z0-9]+", "-", flow)
        for kind, arg in todo:
            if kind == "adb":
                adb(arg)
            elif kind == "sleep":
                time.sleep(arg)
            else:
                n += 1
                adb(f"log -t PUTB -p i '{json.dumps({'ev': MARK, 'n': n})}'")
                r = subprocess.run([a.phonedriver, "--device", f"android:{a.serial}", *arg], env=env, capture_output=True, text=True, errors="replace")
                time.sleep(a.rest)
                steps.append({"flow": flow, "n": n, "cmd": arg, "exit": r.returncode, "reply": norm(r.stdout + r.stderr)})
        if a.timelines:
            subprocess.run([a.phonedriver, "--device", f"android:{a.serial}", "release"], env=env, capture_output=True)
    adb(f"log -t PUTB -p i '{json.dumps({'ev': MARK, 'n': n + 1})}'")
    time.sleep(1)
    log.p.kill()
    subprocess.run([a.phonedriver, "daemon", "stop"], env=env, capture_output=True)
    adb("pkill -f 'dev.phonedriver.agent.[M]ain'")
    time.sleep(2)
    with open(out, "w", encoding="utf-8") as f:
        for s in steps:
            s["events"] = [re.sub(r'"(t|at|ms|elapsed)":\s?[\d.]+', r'"\1":<t>', e) for e in log.since(s["n"])]
            f.write(json.dumps(s, ensure_ascii=False) + "\n")
    print(f"run {k}: {len(steps)} steps, {sum(1 for s in steps if s['exit'])} non-zero exits", file=sys.stderr)


def same(v):
    """What two runs must agree on: refs are numbered by when an element was first seen, so they are left out."""
    return REFS.sub("@e", v) if isinstance(v, str) else v


def compare(dirs):
    runs = []
    for d in dirs:
        for p in sorted(glob.glob(os.path.join(d, "run-*.jsonl"))):
            runs.append((p, [json.loads(l) for l in open(p, encoding="utf-8")]))
    base_path, base = runs[0]
    differ = defaultdict(list)
    for path, steps in runs[1:]:
        for b, s in zip(base, steps):
            for field in ("exit", "reply", "events"):
                if same(b[field]) != same(s[field]):
                    differ[(b["flow"], b["n"], " ".join(b["cmd"]), field)].append((path, s[field]))
    print(f"{len(runs)} runs against {base_path}; {len(differ)} (step, field) pairs differ in at least one run")
    for (flow, n, cmd, field), seen in differ.items():
        print(f"\n== {flow} / step {n} `{cmd}` / {field}: differs in {len(seen)} of {len(runs) - 1}")
        print(f"   base: {json.dumps(base[[s['n'] for s in base].index(n)][field], ensure_ascii=False)[:600]}")
        for path, v in seen:
            print(f"   {os.path.basename(os.path.dirname(path))}/{os.path.basename(path)}: {json.dumps(v, ensure_ascii=False)[:600]}")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--phonedriver")
    ap.add_argument("--serial", default="emulator-5554")
    ap.add_argument("--out")
    ap.add_argument("--runs", type=int, default=5)
    ap.add_argument("--rest", type=float, default=1.5)
    ap.add_argument("--only", default="")
    ap.add_argument("--compare", nargs="+")
    ap.add_argument("--timelines", help="keep the daemon's home here, its trace written with --trace-full and one session per flow (for settle_replay.py)")
    a = ap.parse_args()
    if a.compare:
        compare(a.compare)
        return
    os.makedirs(a.out, exist_ok=True)
    os.environ.pop("ADB_SERVER_SOCKET", None)
    a.home = a.timelines or tempfile.mkdtemp(prefix="corpus-")
    subprocess.run(["adb", "-s", a.serial, "shell", "input keyevent KEYCODE_WAKEUP"], capture_output=True)
    try:
        for k in range(1, a.runs + 1):
            run(a, k, os.path.join(a.out, f"run-{k}.jsonl"))
    finally:
        subprocess.run([a.phonedriver, "daemon", "stop"], env=dict(os.environ, PHONEDRIVER_HOME=a.home), capture_output=True)
        subprocess.run(["adb", "-s", a.serial, "shell", "input keyevent KEYCODE_HOME"], capture_output=True)


if __name__ == "__main__":
    main()
