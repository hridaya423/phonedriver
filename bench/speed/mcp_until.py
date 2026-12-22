"""An ordinary MCP tap against the opt-in `until` tap, alternating, on the testbed's `taps` tab.

  python mcp_until.py --main A.exe --candidate B.exe --out DIR [--runs 30] [--blocks 3]

Run on the machine next to `emulator-5554`, a `Pixel_API_37` emulator with the testbed installed. Each block restarts
the app on its `taps` tab, then makes `runs` taps with no pause between them, the first tap kept out of the numbers, and
one snapshot straight after the last. Three arms, each with its own MCP server on stdio under its own home and socket,
and the whole order reversed every other block:

- `main`, the ordinary `tap {target: "Dark theme"}` an agent sends today;
- `candidate`, the same ordinary tap;
- `candidate until`, `tap {target: "Dark theme", until: {checked: true|false}}`, asking each tap for the state the
  switch is not in.

**Warm, and the same for every arm.** Every open of the testbed is `am start -W`, which returns when the activity
manager says the activity is displayed, and every open is followed at once by one snapshot whose screen must be the
testbed's `taps` tab (`"b0"` among the buttons) with `"Dark theme"` off. On win-pc the activity manager logged the
testbed's `Displayed` 3055 ms from the launch, past the 1.5 s the old open paused for, so the screen read there was
still the previous one; that read stopped the block before any input, and no tap was sent to the app underneath. The
manager's own word and a read of the screen therefore stand in for a pause, and no pause is used. That read is also
where the daemon's first connect and its first tree go; it is `prime_ms` in the block row, with the open's `TotalTime`
as `open_total_ms`, and neither is in the burst. The `until` arm's gate runs only after its first verified read — a
request for the state the switch already shows, which the candidate must refuse with an error and with no input sent
(the app's own `PUTB` events are read either side of it) — and then the tab is opened and verified again, so all three
arms time a warm daemon on a fresh, read screen.

**Traces, read once after the burst.** The mark is taken after the prime, so the trace file exists and holds every line
of the burst. The block must then have exactly one line per tap plus one for the read, the taps all one action method
(`act`, the daemon method `tap` reaches, `crates/cli/src/commands/act.rs`) and the last a read (`snapshot`); anything
else is a fault and none of its phase columns are believed.

**The replies.** For the `until` arm each timed tap is classified from its own reply: `confirmed` is the short answer
of `checked.rs` (`"Dark theme" is on, 137 ms after the tap; the screen may still change`), `fallback` is the ordinary
settled reply that still ends in the state (`… · "Dark theme" is on`), `unconfirmed` names no state at all, `wrong`
names the other one, `error` failed. A tap that brought no confirmation is only ever counted among `fallback`,
`unconfirmed` or `error`: the confirmed taps of a block are charted on their own, so a missing confirmation cannot pass
as a fast verified result.

**The app is the judge, outside the timed path.** After the burst, `logcat -d -v raw --pid=<testbed pid> -s PUTB:I` is
read once and the `{"ev":"toggle","on":…}` lines it added are compared with the expected on/off alternation: one per
tap, in order, none repeated (a resent input shows as an extra event, in `extra_events`), the last one compared with the
state the final snapshot shows. A failed reply, a wrong trace count or method, or a guest 1-minute load over 5 at either
end is also a fault; a faulted block is written to `blocks.jsonl` and left out of both tables.

The process exits 3 when the candidate did not honour `until`, and 1 when any block failed, with the failed blocks and
their faults on stderr: a run that exits 0 kept every block it ran.

`DIR/calls.jsonl` holds one row per tap: the time from its first byte to its reply, the daemon's `ms`, `settle_ms` and
`phases`, the reply's first line, and the `until` arm's `reply_kind`. `DIR/blocks.jsonl` holds one row per block: its
loads, `prime_ms`, the gate, the burst, the final read, the reply kinds, the toggle events and its faults.
"""
import argparse
import glob
import json
import math
import os
import statistics
import subprocess
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import run_calls as rc

TARGET = "Dark theme"
OTHER = "Night mode"
SERIAL = "emulator-5554"
AVD = "Pixel_API_37"
ARMS = ("main", "candidate", "candidate until")
KINDS = ("confirmed", "fallback", "unconfirmed", "wrong", "error")
HANDSHAKE = ("hello", "told", "release", "shutdown")
ACTION_METHODS = ("act",)
READ_METHODS = ("snapshot",)


def ms():
    return time.perf_counter_ns() / 1e6


class Session:
    """One `phonedriver mcp` on stdio, with its build's own home, socket and session."""

    def __init__(self, build, err):
        env = dict(build.env, PHONEDRIVER_DEVICE="android:" + build.serial, PHONEDRIVER_MCP_PROFILE="full")
        self.err = open(err, "a", encoding="utf-8")
        self.p = subprocess.Popen(
            [build.exe, "mcp"], env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
            stderr=self.err, text=True, encoding="utf-8", errors="replace", bufsize=1)
        self.id = 0
        self.call("initialize", {"protocolVersion": "2025-06-18", "clientInfo": {"name": "until", "version": "1"},
                                 "capabilities": {}})
        self.notify("notifications/initialized", {})
        _, listed = self.call("tools/list", {})
        self.tools = {t["name"]: t for t in listed["result"]["tools"]}

    def notify(self, method, params):
        self.p.stdin.write(json.dumps({"jsonrpc": "2.0", "method": method, "params": params}) + "\n")
        self.p.stdin.flush()

    def call(self, method, params):
        self.id += 1
        body = json.dumps({"jsonrpc": "2.0", "method": method, "params": params, "id": self.id}) + "\n"
        t = ms()
        self.p.stdin.write(body)
        self.p.stdin.flush()
        while True:
            line = self.p.stdout.readline()
            if not line:
                raise RuntimeError("MCP stdio closed on " + method)
            reply = json.loads(line)
            if reply.get("id") == self.id:
                return ms() - t, reply

    def tool(self, name, args):
        took, reply = self.call("tools/call", {"name": name, "arguments": args})
        if "error" in reply:
            return took, json.dumps(reply["error"])[:200], True
        result = reply.get("result") or {}
        text = " ".join(c.get("text", "") for c in result.get("content", []) if c.get("type") == "text")
        return took, text, result.get("isError") is True

    def close(self):
        try:
            self.p.stdin.close()
            self.p.wait(timeout=15)
        except (OSError, subprocess.TimeoutExpired):
            self.p.kill()
        self.err.close()


def toggles(dev, pid):
    raw = dev.adb("logcat", "-d", "-v", "raw", "--pid=" + pid, "-s", "PUTB:I")
    events = []
    for line in raw.splitlines():
        if line.startswith("{") and '"toggle"' in line:
            try:
                events.append(json.loads(line))
            except ValueError:
                pass
    return events


def shown_state(text):
    shown = None
    for line in text.splitlines():
        if TARGET not in line and OTHER not in line:
            continue
        words = line.replace('"', " ").split()
        if ("on" in words) == ("off" in words):
            continue
        shown = "on" in words
    return shown


def named_state(text):
    for words, on in (("is on", True), ("is checked", True), ("is off", False), ("is unchecked", False)):
        if words in text:
            return on
    return None


def kind_of(text, error, want):
    if error:
        return "error"
    named = named_state(text)
    if named is None:
        return "unconfirmed"
    if named != want:
        return "wrong"
    return "confirmed" if "after the tap" in text else "fallback"


def trace_mark(build):
    files = glob.glob(os.path.join(build.home, "traces", "*.jsonl"))
    if not files:
        return None, 0
    newest = max(files, key=os.path.getmtime)
    return newest, os.path.getsize(newest)


def traces_after(mark):
    path, size = mark
    if not path:
        return []
    files = glob.glob(os.path.join(os.path.dirname(path), "*.jsonl"))
    if files:
        newest = max(files, key=os.path.getmtime)
        if newest != path:
            path, size = newest, 0
    try:
        with open(path, encoding="utf-8", errors="replace") as f:
            f.seek(size)
            text = f.read()
    except OSError:
        return []
    rows = []
    for line in text.splitlines():
        try:
            rows.append(json.loads(line))
        except ValueError:
            pass
    return rows


def failed(name, blk, runs, faults):
    return {"arm": name, "block": blk, "runs": runs, "failed": True, "faults": faults}


def open_tab(dev, session):
    """The testbed on its `taps` tab, then one read of it: `(ms, started, text, error)`.

    The open is `am start -W`, which returns when the activity manager says the activity is displayed, so nothing waits
    a fixed time. On win-pc the activity manager logged the testbed's `Displayed` 3055 ms from the launch, past the
    1.5 s the old open paused for, so a read taken then still saw the previous screen; this read is what stopped that
    block before any input, and no tap was sent to the app underneath.
    """
    dev.adb("shell", "am force-stop " + rc.PACKAGE)
    started = dev.adb("shell", "am start -W -n %s/.MainActivity --es tab taps" % rc.PACKAGE)
    took, text, error = session.tool("snapshot", {})
    return took, started, text, error


def not_the_taps(started, text, error):
    state = shown_state(text)
    if error or TARGET not in text or '"b0"' not in text or state is not False:
        return ("the screen after `am start -W` is not the testbed's taps with %r off: error %r, state %r, "
                "start %r, reply %r"
                % (TARGET, error, state, started.strip().replace("\n", " ")[-200:], text[:200]))
    return None


def displayed(started):
    for line in started.splitlines():
        if line.startswith("TotalTime:"):
            return int(line.split(":", 1)[1].strip()) if line.split(":", 1)[1].strip().isdigit() else None
    return None


def run_block(dev, builds, arm, blk, runs, out, unsupported):
    name, build, wants_until = arm
    for other in builds.values():
        if other is not build:
            other.stop()
    session = Session(build, os.path.join(out, "stderr-%s-%d.log" % (name.replace(" ", "-"), blk)))
    try:
        names = session.tools.get("tap", {}).get("inputSchema", {}).get("properties") or {}
        if wants_until and "until" not in names:
            unsupported.append(name)
            return failed(name, blk, runs, ["the tap schema has no `until`; no opt-in call was sent"]), []
        prime_ms, started, shown, prime_error = open_tab(dev, session)
        fault = not_the_taps(started, shown, prime_error)
        if fault:
            return failed(name, blk, runs, [fault]), []
        gate = None
        if wants_until:
            pid = dev.adb("shell", "pidof", rc.PACKAGE).strip()
            if not pid.isdigit():
                return failed(name, blk, runs, ["the testbed is not running after the tab: " + repr(pid)]), []
            seen = len(toggles(dev, pid))
            took, text, error = session.tool("tap", {"target": TARGET, "until": {"checked": False}})
            fresh = toggles(dev, pid)[seen:]
            if not error or fresh:
                unsupported.append(name)
                return failed(name, blk, runs, [
                    "the gate tap for the state the switch already shows was not refused with nothing sent: "
                    "error %r, %d toggle events, reply %r" % (error, len(fresh), text)]), []
            gate = {"reply": text[:200], "ms": round(took, 2), "toggles": len(fresh),
                    "open_total_ms": displayed(started)}
            prime_ms, started, shown, prime_error = open_tab(dev, session)
            fault = not_the_taps(started, shown, prime_error)
            if fault:
                return failed(name, blk, runs, [fault]), []
        pid = dev.adb("shell", "pidof", rc.PACKAGE).strip()
        if not pid.isdigit():
            return failed(name, blk, runs, ["the testbed is not running after the tab: " + repr(pid)]), []
        mark = trace_mark(build)
        if not mark[0] or not mark[1]:
            return failed(name, blk, runs, [
                "no trace before the burst: %s" % os.path.join(build.home, "traces", "*.jsonl")]), []
        start = dev.load()
        seen = len(toggles(dev, pid))
        calls = []
        first = None
        for i in range(runs + 1):
            args = {"target": TARGET}
            if wants_until:
                args["until"] = {"checked": i % 2 == 0}
            if i == 1:
                first = ms()
            took, text, error = session.tool("tap", args)
            call = {"arm": name, "block": blk, "i": i, "ms": round(took, 2), "error": error, "reply": text[:160]}
            if wants_until:
                call["reply_kind"] = kind_of(text, error, i % 2 == 0)
            calls.append(call)
        burst = ms() - first if first else 0.0
        read_ms, snap, read_error = session.tool("snapshot", {})
        end = dev.load()
        expected = [i % 2 == 0 for i in range(runs + 1)]
        got = [e.get("on") for e in toggles(dev, pid)[seen:]]
        faults = []
        if got != expected:
            faults.append("the app's toggle events are %s, expected %s" % (got, expected))
        sent = sum(1 for c in calls if c["error"])
        if sent:
            faults.append("%d of %d taps were answered with an error" % (sent, len(calls)))
        if read_error:
            faults.append("the final read failed")
        final = shown_state(snap)
        if final is None:
            faults.append("the final read does not show the switch's state")
        elif final != expected[-1]:
            faults.append("the final read shows checked %r, the app last said %r" % (final, expected[-1]))
        if start > rc.BUSY_LOAD or end > rc.BUSY_LOAD:
            faults.append("guest load %.2f to %.2f" % (start, end))
        kinds = {}
        if wants_until:
            for call in calls[1:]:
                kinds[call["reply_kind"]] = kinds.get(call["reply_kind"], 0) + 1
            wrong = [c["i"] for c in calls if c.get("reply_kind") == "wrong"]
            if wrong:
                faults.append("taps %s asked for one state and the reply named the other" % wrong)
        traced = [t for t in traces_after(mark) if t.get("method") not in HANDSHAKE]
        methods = [str(t.get("method")) for t in traced]
        tail = methods[-(len(calls) + 1):]
        extra = methods[:-(len(calls) + 1)] if len(methods) > len(calls) + 1 else []
        read_daemon = None
        if (len(methods) < len(calls) + 1 or len(set(tail[:-1])) != 1
                or (tail and (tail[0] not in ACTION_METHODS or tail[-1] not in READ_METHODS))):
            faults.append("%d trace lines for %d taps and the read, methods %s"
                          % (len(methods), len(calls), sorted(set(methods))))
        elif any(m not in READ_METHODS for m in extra):
            faults.append("%d trace lines before the burst's %d taps and read, methods %s"
                          % (len(extra), len(calls), sorted(set(extra))))
        else:
            for call, act in zip(calls, traced[-(len(calls) + 1):]):
                call.update(daemon=act.get("ms"), settle=act.get("settle_ms"), phases=act.get("phases"))
            read_daemon = traced[-1].get("ms")
        row = {"arm": name, "block": blk, "runs": runs, "pid": pid, "load": start, "load_end": end,
               "gate": gate, "prime_ms": round(prime_ms, 2), "open_total_ms": displayed(started),
               "burst": round(burst, 2),
               "read": round(read_ms, 2), "read_daemon": read_daemon, "total": round(burst + read_ms, 2),
               "toggles": got, "extra_events": len(got) - len(expected), "kinds": kinds,
               "traces": len(traced), "expected": expected, "faults": faults, "failed": bool(faults)}
        return row, calls
    finally:
        session.close()


def pct(v, p):
    v = sorted(v)
    return v[max(0, min(len(v) - 1, math.ceil(p * len(v)) - 1))]


def timed(row):
    return [c for c in row["calls"][1:]]


def summary(rows):
    out = ["", "| arm | taps p50 / p95 ms | burst p50 ms | read p50 ms | burst+read p50 ms | blocks, left out | "
               "errors |", "|---|---:|---:|---:|---:|---:|---:|"]
    for name in ARMS:
        mine = [r for r in rows if r["arm"] == name]
        kept = [r for r in mine if not r["failed"]]
        taps = [c["ms"] for r in kept for c in timed(r) if name != ARMS[-1] or c.get("reply_kind") == "confirmed"]
        if not taps:
            out.append("| %s | no confirmed tap kept | | | | %d, %d | |" % (name, len(mine), len(mine) - len(kept)))
            continue
        out.append("| %s | %.0f / %.0f | %.0f | %.0f | %.0f | %d, %d | %d |" % (
            name, statistics.median(taps), pct(taps, .95),
            statistics.median([r["burst"] for r in kept]), statistics.median([r["read"] for r in kept]),
            statistics.median([r["total"] for r in kept]), len(mine), len(mine) - len(kept),
            sum(1 for r in mine for c in r["calls"] if c.get("error"))))
    opted = [r for r in rows if r["arm"] == ARMS[-1]]
    kept = [r for r in opted if not r["failed"]]
    if kept:
        out.append("")
        out.append("| candidate until, by reply | taps | p50 ms | p95 ms |")
        out.append("|---|---:|---:|---:|")
        for kind in KINDS:
            took = [c["ms"] for r in kept for c in timed(r) if c.get("reply_kind") == kind]
            p50 = "%.0f" % statistics.median(took) if took else "-"
            p95 = "%.0f" % pct(took, .95) if took else "-"
            out.append("| %s | %d | %s | %s |" % (kind, len(took), p50, p95))
    phases = {}
    for r in rows:
        if r["failed"]:
            continue
        for c in timed(r):
            for k, v in (c.get("phases") or {}).items():
                phases.setdefault(k, []).append(float(v))
    if phases:
        out.append("")
        for k in sorted(phases, key=lambda k: -statistics.median(phases[k]))[:8]:
            out.append("- `%s` %.0f ms p50, %.0f p95" % (k, statistics.median(phases[k]), pct(phases[k], .95)))
    text = "\n".join(out)
    print(text)
    return text


def main():
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--main", required=True)
    ap.add_argument("--candidate", required=True)
    ap.add_argument("--out", required=True)
    ap.add_argument("--runs", type=int, default=30)
    ap.add_argument("--blocks", type=int, default=3)
    a = ap.parse_args()
    if a.runs < 1 or a.blocks < 1:
        sys.exit("--runs and --blocks are counts of timed taps and blocks, each at least 1")
    dev = rc.Device(SERIAL)
    avd = dev.adb("shell", "getprop ro.boot.qemu.avd_name").strip()
    api = dev.adb("shell", "getprop ro.build.version.sdk").strip()
    if avd != AVD or api != "37":
        sys.exit("%s is %r (API %s), not %r" % (SERIAL, avd, api, AVD))
    dev.adb("shell", "input keyevent KEYCODE_WAKEUP")
    os.makedirs(a.out, exist_ok=True)
    root = os.path.join(a.out, "homes")
    builds = {"main": rc.Build("main", a.main, SERIAL, root),
              "candidate": rc.Build("candidate", a.candidate, SERIAL, root),
              "until": rc.Build("until", a.candidate, SERIAL, root)}
    arms = [("main", builds["main"], False), ("candidate", builds["candidate"], False),
            ("candidate until", builds["until"], True)]
    meta = {"date": time.strftime("%Y-%m-%d %H:%M:%S"), "serial": SERIAL, "avd": avd, "api": api, "runs": a.runs,
            "blocks": a.blocks, "builds": {"main": a.main, "candidate": a.candidate},
            "versions": {n: subprocess.run([b.exe, "--version"], capture_output=True, text=True).stdout.strip()
                         for n, b in builds.items()},
            "model": dev.adb("shell", "getprop ro.product.model").strip()}
    rows, unsupported = [], []
    calls_out = open(os.path.join(a.out, "calls.jsonl"), "w", encoding="utf-8")
    blocks_out = open(os.path.join(a.out, "blocks.jsonl"), "w", encoding="utf-8")
    try:
        for blk in range(a.blocks):
            for arm in arms[::1 if blk % 2 == 0 else -1]:
                try:
                    row, calls = run_block(dev, builds, arm, blk, a.runs, a.out, unsupported)
                except Exception as e:
                    row, calls = failed(arm[0], blk, a.runs, ["%s: %s" % (type(e).__name__, e)]), []
                row["calls"] = calls
                rows.append(row)
                blocks_out.write(json.dumps({k: v for k, v in row.items() if k != "calls"}) + "\n")
                blocks_out.flush()
                for call in calls:
                    calls_out.write(json.dumps(call) + "\n")
                calls_out.flush()
                print(arm[0], blk, "load %.2f to %.2f" % (row.get("load") or 0, row.get("load_end") or 0),
                      "prime", row.get("prime_ms"), "burst", row.get("burst"), "read", row.get("read"),
                      "kinds", row.get("kinds") or {}, "failed" if row["failed"] else "kept",
                      row["faults"], flush=True)
    finally:
        for b in builds.values():
            b.stop()
        calls_out.close()
        blocks_out.close()
        json.dump(dict(meta, until_unsupported=sorted(set(unsupported))),
                  open(os.path.join(a.out, "meta.json"), "w"), indent=1)
    summary(rows)
    bad = [r for r in rows if r["failed"]]
    if bad:
        print("\n%d of %d blocks failed: %s" % (len(bad), len(rows), ", ".join(
            "%s block %d: %s" % (r["arm"], r["block"], "; ".join(r["faults"])) for r in bad)), file=sys.stderr)
    if unsupported:
        print("\n`until` was not honoured by the candidate (%s): its arm sent no opt-in call and is not a comparison."
              % ", ".join(sorted(set(unsupported))), file=sys.stderr)
        sys.exit(3)
    if bad:
        sys.exit(1)


if __name__ == "__main__":
    main()
