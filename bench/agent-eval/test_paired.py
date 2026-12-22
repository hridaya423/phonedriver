#!/usr/bin/env python3
"""Offline checks for the opt-in paired producer in paired.py.

Every pass is synthetic: a stand-in executor writes invented `results.jsonl` rows into a temporary directory, so no
`run-pass.sh`, agent, adb or device is involved. The labelling and the verdict are the real `summarize.py` and the real
`compare.py --paired-timing`, run as processes, so the label lists and the exit codes are the ones a live run gets.

`python3 -m unittest test_paired` from bench/agent-eval runs them. One class is the exception: it starts a real child
and a real grandchild, both under a temporary directory and both ignoring SIGTERM, to prove that a timed-out or
interrupted pass takes its own process group with it and nothing else on the machine.
"""

import contextlib
import hashlib
import io
import json
import os
import shlex
import signal
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from unittest import mock

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import paired

TASKS = tuple(paired.TASKS)
CLEAN = {"qa-signup": 4.0, "qa-shop": 2.0, "relay-code": 2.0, "chrome-prefs": 3.0, "clock-settings": 3.0, "messages-pin-archive": 1.0, "photos-crop": 4.0, "wakelock-restrict": 2.0, "log-code": 1.0}


def row(task, seconds, success=True, exit_code=0, harness="phonedriver"):
    return {
        "harness": harness,
        "task": task,
        "success": success,
        "total_tokens": 1000,
        "output_tokens": 100,
        "tool_calls": 3,
        "wall_s": int(seconds) + 1,
        "child_ns": int(seconds * 1e9),
        "child_exit": exit_code,
        "complete": True,
        "cost_usd": 0.1,
    }


def table(side):
    return {task: CLEAN[task] * (10.0 if side == "baseline" else 1.0) for task in TASKS}


def slow(side):
    return {task: CLEAN[task] * (2.0 if side == "baseline" else 1.0) for task in TASKS}


class StandIn:
    """One whole pass per call, the way run-pass.sh plus nine jobs leaves one, and a record of how it was called."""

    def __init__(self, seconds=table, shorten=None, spoil=(), exit_at=None, timeout_at=None, interrupt_at=None):
        self.calls = []
        self.seconds = seconds
        self.shorten = shorten or {}
        self.spoil = set(spoil)
        self.exit_at = exit_at
        self.timeout_at = timeout_at
        self.interrupt_at = interrupt_at

    def __call__(self, argv, env, timeout):
        index = len(self.calls)
        label = os.path.basename(argv[2])
        side = "baseline" if label.endswith("-base") else "candidate"
        self.calls.append({"index": index, "label": label, "side": side, "binary": env["PHONEDRIVER_BIN"], "serial": env["SERIAL"], "argv": argv, "timeout": timeout})
        if index == self.timeout_at:
            raise subprocess.TimeoutExpired(argv, timeout)
        if index == self.interrupt_at:
            raise paired.Interrupted("stopped by signal 15")
        if index == self.exit_at:
            return 2
        chosen = self.seconds(side)
        rows = [row(task, chosen[task], success=(label, task) not in self.spoil) for task in TASKS if task != self.shorten.get(index)]
        os.makedirs(argv[2])
        with open(os.path.join(argv[2], "results.jsonl"), "w") as handle:
            for r in rows:
                handle.write(json.dumps(r) + "\n")
        return 0


def builds(tmp):
    paths = []
    for name, content in (("pd-base", b"build one"), ("pd-new", b"build two")):
        path = os.path.join(tmp, name)
        with open(path, "wb") as handle:
            handle.write(content)
        os.chmod(path, 0o755)
        paths.append(path)
    return paths


def read_rows(directory, name):
    with open(os.path.join(directory, name, "results.jsonl")) as handle:
        return [json.loads(line) for line in handle if line.strip()]


def read_json(directory, name):
    with open(os.path.join(directory, name)) as handle:
        return json.load(handle)


def run(args):
    out = io.StringIO()
    with contextlib.redirect_stdout(out):
        code = paired.main(args)
    return code, out.getvalue()


PASS = """import os, signal, subprocess, sys, time

directory = sys.argv[1]
signal.signal(signal.SIGTERM, signal.SIG_IGN)
with open(os.path.join(directory, "pass.pid"), "w") as handle:
    handle.write(f"{os.getpid()} {os.getpgrp()}")
subprocess.Popen([sys.executable, os.path.join(os.path.dirname(os.path.abspath(__file__)), "grand.py"), directory])
time.sleep(300)
"""

GRAND = """import os, signal, sys, time

directory = sys.argv[1]
signal.signal(signal.SIGTERM, signal.SIG_IGN)
with open(os.path.join(directory, "grand.pid"), "w") as handle:
    handle.write(f"{os.getpid()} {os.getpgrp()}")
time.sleep(300)
"""


def stand_in_pass(tmp):
    """A pass that ignores SIGTERM and starts a grandchild that ignores it too, both only under `tmp`."""
    directory = os.path.join(tmp, "pass")
    os.makedirs(directory)
    for name, body in (("run.py", PASS), ("grand.py", GRAND)):
        with open(os.path.join(directory, name), "w") as handle:
            handle.write(body)
    return directory


def pids(directory):
    """The pass and its grandchild as (pid, process group) each wrote it, which neither can fake for the other."""
    found = {}
    for name in ("pass.pid", "grand.pid"):
        with open(os.path.join(directory, name)) as handle:
            pid, pgid = handle.read().split()
        found[name] = (int(pid), int(pgid))
    return found


def dead(pid, within=5.0):
    """True once the kernel no longer knows this pid at all, so a live process is never reported dead."""
    deadline = time.monotonic() + within
    while time.monotonic() < deadline:
        try:
            os.kill(pid, 0)
        except ProcessLookupError:
            return True
        time.sleep(0.02)
    return False


class DryRun(unittest.TestCase):
    def test_it_prints_the_plan_and_writes_nothing(self):
        with tempfile.TemporaryDirectory() as tmp:
            base, cand = builds(tmp)
            out = os.path.join(tmp, "out")
            code, text = run(["--baseline", base, "--candidate", cand, "--out", out])
            self.assertEqual(code, 0)
            self.assertFalse(os.path.exists(out))
            self.assertIn("dry run: nothing started. 10 pairs, 20 passes of 9 jobs", text)
            for path in (base, cand):
                self.assertIn(hashlib.sha256(open(path, "rb").read()).hexdigest(), text)
            self.assertIn(f"pair 1: {paired.label(1, paired.sides()[0])}", text)
            self.assertIn("p01-base,p02-base", text)
            self.assertIn("each pass: ", text)
            self.assertIn(os.path.join(paired.JOBS, "compare.py"), text)

    def test_a_missing_binary_reads_as_absent(self):
        with tempfile.TemporaryDirectory() as tmp:
            code, text = run(["--baseline", os.path.join(tmp, "gone"), "--candidate", os.path.join(tmp, "also-gone"), "--out", os.path.join(tmp, "out")])
            self.assertEqual(code, 0)
            self.assertEqual(text.count("absent"), 2)

    def test_usage_names_what_is_missing(self):
        code, text = run([])
        self.assertEqual(code, 2)
        self.assertIn("Usage: paired.py --baseline", text)
        self.assertEqual(run(["--help"])[0], 0)
        code, text = run(["--out", "/tmp/out"])
        self.assertEqual(code, 2)
        self.assertIn("needs --baseline, --candidate", text)

    def test_run_and_finish_are_separate_steps(self):
        code, text = run(["--baseline", "/abs/b", "--candidate", "/abs/c", "--out", "/abs/out", "--run", "--finish"])
        self.assertEqual(code, 2)
        self.assertIn("separate steps", text)


class Pairing(unittest.TestCase):
    def test_the_order_is_balanced_and_reproducible(self):
        order = paired.sides()
        self.assertEqual(order, paired.sides())
        self.assertEqual(order.count("baseline"), 5)
        self.assertEqual(order.count("candidate"), 5)
        self.assertNotEqual(paired.sides(paired.SEED + 1), order)
        self.assertGreaterEqual(len({tuple(paired.sides(seed)) for seed in range(20)}), 15)

    def test_each_pair_runs_its_two_sides_in_the_drawn_order(self):
        p = paired.plan("/abs/base", "/abs/new", "/abs/out", serial="emulator-5558")
        self.assertEqual(len(p["trials"]), 20)
        self.assertEqual([t["label"] for t in p["trials"]], [paired.label(i, side) for i, first in enumerate(p["order"], start=1) for side in (first, paired.other(first))])
        for trial in p["trials"]:
            self.assertEqual(trial["binary"], "/abs/base" if trial["side"] == "baseline" else "/abs/new")
            self.assertEqual(trial["dir"], f"/abs/out/{trial['label']}")

    def test_the_label_lists_pair_by_trial_index(self):
        named = paired.labels(paired.plan("/abs/base", "/abs/new", "/abs/out", serial="emulator-5558"))
        self.assertEqual(named["baseline"], [f"p{i:02d}-base" for i in range(1, 11)])
        self.assertEqual(named["candidate"], [f"p{i:02d}-cand" for i in range(1, 11)])
        self.assertEqual(len(set(named["baseline"] + named["candidate"])), 20)


class Manifest(unittest.TestCase):
    def test_no_secret_reaches_it_and_the_claims_are_named(self):
        hostile = {"ANTHROPIC_API_KEY": "sk-ant-not-a-real-key", "AWS_SECRET_ACCESS_KEY": "nope", "SERIAL": "emulator-5558", "PHONEDRIVER_BENCH": "/opt/pd/bench"}
        p = paired.plan("/abs/base", "/abs/new", "/abs/out", env=hostile)
        text = json.dumps(paired.manifest(p))
        for secret in ("sk-ant", "not-a-real-key", "AWS_SECRET", "ANTHROPIC", "nope"):
            self.assertNotIn(secret, text)
        m = json.loads(text)
        self.assertEqual(m["environment"], {"SERIAL": "emulator-5558", "PHONEDRIVER_BENCH": "/opt/pd/bench"})
        self.assertEqual(m["pairs"], 10)
        self.assertEqual(len(m["order"]), 10)
        self.assertEqual([o["pair"] for o in m["order"]], list(range(1, 11)))
        self.assertEqual(m["pairing"]["unit"], "matched trial by index")
        self.assertEqual(m["pairing"]["seed_control"], "none")
        self.assertEqual(m["attribution"]["arms"], 2)
        self.assertFalse(m["attribution"]["per_optimization"])
        self.assertTrue(m["distinct_builds"])

    def test_one_binary_on_both_sides_is_named_an_aa_run(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = builds(tmp)[0]
            code, text = run(["--baseline", base, "--candidate", base, "--out", os.path.join(tmp, "out")])
            self.assertEqual(code, 0)
            self.assertIn("this is an A/A run and cannot show a speedup", text)
            self.assertFalse(paired.manifest(paired.plan(base, base, os.path.join(tmp, "out")))["distinct_builds"])

    def test_a_run_refuses_the_api_key_an_existing_out_and_a_relative_path(self):
        with tempfile.TemporaryDirectory() as tmp:
            base, cand = builds(tmp)
            out = os.path.join(tmp, "out")
            with mock.patch.dict(os.environ, {"ANTHROPIC_API_KEY": "sk-x"}):
                code, text = run(["--baseline", base, "--candidate", cand, "--out", out, "--run"])
            self.assertEqual(code, 2)
            self.assertTrue(text.startswith("stopped: ANTHROPIC_API_KEY is set"), text)
            self.assertFalse(os.path.exists(out))
            os.makedirs(out)
            code, text = run(["--baseline", base, "--candidate", cand, "--out", out, "--run"])
            self.assertEqual(code, 2)
            self.assertIn("exists: a paired run writes only into a new directory", text)
            self.assertEqual(os.listdir(out), [])
            code, text = run(["--baseline", "pd-base", "--candidate", cand, "--out", out])
            self.assertEqual(code, 2)
            self.assertIn("is not an absolute path to a build", text)
            spent = os.path.join(tmp, "not-a-build")
            with open(spent, "w"):
                pass
            code, text = run(["--baseline", spent, "--candidate", cand, "--out", os.path.join(tmp, "fresh"), "--run"])
            self.assertEqual(code, 2)
            self.assertIn(f"{spent} is not an executable build to start", text)
            self.assertFalse(os.path.exists(os.path.join(tmp, "fresh")))
            gone = os.path.join(tmp, "never-run")
            code, text = run(["--baseline", base, "--candidate", cand, "--out", gone, "--finish"])
            self.assertEqual(code, 2)
            self.assertEqual(text, f"stopped: {gone} holds no passes to finish\n")


class Live(unittest.TestCase):
    def plan(self, tmp):
        base, cand = builds(tmp)
        return paired.plan(base, cand, os.path.join(tmp, "out"), env={"SERIAL": "emulator-5558"})

    def test_the_ten_pairs_run_in_order_with_their_own_binary(self):
        with tempfile.TemporaryDirectory() as tmp:
            p = self.plan(tmp)
            stand = StandIn()
            paired.live(p, {"SERIAL": "emulator-5558"}, 60, stand)
            self.assertEqual([c["label"] for c in stand.calls], [t["label"] for t in p["trials"]])
            for call, trial in zip(stand.calls, p["trials"]):
                self.assertEqual(call["binary"], p["baseline"] if call["side"] == "baseline" else p["candidate"])
                self.assertEqual(call["serial"], "emulator-5558")
                self.assertEqual(call["timeout"], 60)
                self.assertEqual(call["argv"], [os.path.join(paired.HERE, "run-pass.sh"), "phonedriver", trial["dir"]])
            for pair, first in enumerate(p["order"], start=1):
                ran = [c["label"] for c in stand.calls if c["label"].startswith(f"p{pair:02d}-")]
                self.assertEqual(ran, [paired.label(pair, first), paired.label(pair, paired.other(first))])
            m = read_json(p["out"], "manifest.json")
            self.assertEqual(m["status"], "whole")
            self.assertTrue(all(t["outcome"] == "whole pass" and t["rows"] == 9 and t["exit"] == 0 for t in m["trials"]))
            self.assertFalse(os.path.exists(os.path.join(p["out"], "jobs.json")))

    def test_a_short_pass_stops_the_run_and_keeps_its_rows(self):
        with tempfile.TemporaryDirectory() as tmp:
            p = self.plan(tmp)
            stand = StandIn(shorten={3: "log-code"})
            with self.assertRaises(paired.Stopped) as caught:
                paired.live(p, {"SERIAL": "emulator-5558"}, 60, stand)
            self.assertIn(f"{p['trials'][3]['label']} is not a whole pass: log-code is missing", str(caught.exception))
            self.assertEqual(len(stand.calls), 4)
            with open(os.path.join(p["trials"][3]["dir"], "results.jsonl")) as handle:
                self.assertEqual(len(handle.readlines()), 8)
            m = read_json(p["out"], "manifest.json")
            self.assertEqual(m["status"], "stopped")
            self.assertIn("log-code is missing", m["stopped"])
            with self.assertRaises(paired.Stopped) as later:
                paired.finish(p)
            self.assertIn("no pass to compare", str(later.exception))
            self.assertFalse(os.path.exists(os.path.join(p["out"], "jobs.json")))

    def test_a_pass_that_never_started_or_never_ended_stops_the_run(self):
        for name, stand, reason in (
            ("guarded out", StandIn(exit_at=0), "run-pass.sh exited 2"),
            ("watchdog", StandIn(timeout_at=0), "timed out after 60 s"),
        ):
            with self.subTest(name), tempfile.TemporaryDirectory() as tmp:
                p = self.plan(tmp)
                with self.assertRaises(paired.Stopped) as caught:
                    paired.live(p, {"SERIAL": "emulator-5558"}, 60, stand)
                self.assertIn(reason, str(caught.exception))
                self.assertIn("stays in", str(caught.exception))
                self.assertEqual(len(stand.calls), 1)
                self.assertEqual(read_json(p["out"], "manifest.json")["status"], "stopped")


    def test_an_interrupted_pass_is_recorded_and_the_run_fails_closed(self):
        with tempfile.TemporaryDirectory() as tmp:
            p = self.plan(tmp)
            stand = StandIn(interrupt_at=1)
            with self.assertRaises(paired.Stopped) as caught:
                paired.live(p, {"SERIAL": "emulator-5558"}, 60, stand)
            self.assertIn(f"{p['trials'][1]['label']} was stopped by signal 15", str(caught.exception))
            self.assertIn("stays in", str(caught.exception))
            self.assertEqual(len(stand.calls), 2)
            with open(os.path.join(p["trials"][0]["dir"], "results.jsonl")) as handle:
                self.assertEqual(len(handle.readlines()), 9)
            m = read_json(p["out"], "manifest.json")
            self.assertEqual(m["status"], "stopped")
            self.assertEqual(m["stopped"], f"{p['trials'][1]['label']} stopped by signal 15")
            self.assertFalse(os.path.exists(os.path.join(p["out"], "jobs.json")))


class Owned(unittest.TestCase):
    """A pass is started in a process group of its own, and a timeout or an interruption stops that whole group."""

    def test_a_pass_that_ends_returns_its_status(self):
        self.assertEqual(paired.spawn([sys.executable, "-c", "import sys; sys.exit(7)"], {}, 60), 7)

    def test_a_timed_out_pass_takes_the_grandchild_that_ignores_sigterm(self):
        with tempfile.TemporaryDirectory() as tmp:
            directory = stand_in_pass(tmp)
            decoy = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(30)"])
            try:
                started = time.monotonic()
                with self.assertRaises(subprocess.TimeoutExpired):
                    paired.spawn([sys.executable, os.path.join(directory, "run.py"), directory], {}, 1.0, 0.5)
                self.assertLess(time.monotonic() - started, 10)
                self.assertIsNone(decoy.poll())
            finally:
                decoy.kill()
                decoy.wait()
            found = pids(directory)
            self.assertEqual(found["pass.pid"][1], found["pass.pid"][0])
            self.assertNotEqual(found["pass.pid"][1], os.getpgrp())
            self.assertEqual(found["grand.pid"][1], found["pass.pid"][0])
            for pid, _ in found.values():
                self.assertTrue(dead(pid), f"{pid} outlived the pass it belongs to")

    def test_an_interruption_stops_the_pass_before_the_producer_does(self):
        with tempfile.TemporaryDirectory() as tmp:
            directory = stand_in_pass(tmp)
            alarm = threading.Timer(0.75, os.kill, (os.getpid(), signal.SIGINT))
            alarm.start()
            try:
                with self.assertRaises(paired.Interrupted) as caught:
                    paired.spawn([sys.executable, os.path.join(directory, "run.py"), directory], {}, 60, 0.5)
            finally:
                alarm.cancel()
            self.assertIn("stopped by signal", str(caught.exception))
            self.assertIs(signal.getsignal(signal.SIGINT), signal.default_int_handler)
            for pid, _ in pids(directory).values():
                self.assertTrue(dead(pid), f"{pid} outlived the pass it belongs to")


class Comparing(unittest.TestCase):
    def run_all(self, tmp, seconds=table, spoil=()):
        base, cand = builds(tmp)
        p = paired.plan(base, cand, os.path.join(tmp, "out"), env={"SERIAL": "emulator-5558"})
        paired.live(p, {"SERIAL": "emulator-5558"}, 60, StandIn(seconds=seconds, spoil=spoil))
        return p, paired.finish(p)

    def test_the_printed_compare_command_is_the_gate_that_decides(self):
        with tempfile.TemporaryDirectory() as tmp:
            p, (code, text) = self.run_all(tmp)
            self.assertEqual(code, 0)
            printed = [line[2:] for line in text.splitlines() if line.startswith("$ ")]
            self.assertEqual(len(printed), 2)
            self.assertIn(shlex.join(paired.summarize_argv(p)) + f" > {os.path.join(p['out'], 'jobs.json')}", printed[0])
            self.assertEqual(shlex.split(printed[1]), read_json(p["out"], "manifest.json")["compare"])
            rerun = subprocess.run(shlex.split(printed[1]), capture_output=True, text=True)
            self.assertEqual(rerun.returncode, 0)
            self.assertIn("timing gate: pass", rerun.stdout)
            self.assertEqual(len(read_json(p["out"], "jobs.json")["runs"]), 180)
            self.assertEqual(read_json(p["out"], "manifest.json")["status"], "passed")
            self.assertEqual(read_json(p["out"], "manifest.json")["stopped"], None)

    def test_a_candidate_only_twice_as_fast_is_reported_as_a_miss(self):
        with tempfile.TemporaryDirectory() as tmp:
            p, (code, text) = self.run_all(tmp, seconds=slow)
            self.assertEqual(code, 1)
            self.assertIn("timing gate: fail", text)
            self.assertIn("below its bar", text)
            self.assertEqual(read_json(p["out"], "manifest.json")["status"], "missed")

    def test_a_row_that_failed_its_check_is_kept_and_rejected(self):
        with tempfile.TemporaryDirectory() as tmp:
            label = paired.label(3, "candidate")
            p, (code, text) = self.run_all(tmp, spoil=[(label, "qa-shop")])
            self.assertEqual(code, 2)
            self.assertIn(f"rejected: failed check: qa-shop in pass {label}", text)
            self.assertIn(f"kept as evidence: {label}: qa-shop did not pass its check", text)
            kept = read_rows(p["out"], label)
            self.assertFalse([r for r in kept if r["task"] == "qa-shop"][0]["success"])
            self.assertNotIn("| Job |", text)
            self.assertEqual(read_json(p["out"], "manifest.json")["status"], "rejected")

    def test_a_duplicated_row_is_refused_before_any_verdict(self):
        with tempfile.TemporaryDirectory() as tmp:
            p, (code, _) = self.run_all(tmp)
            self.assertEqual(code, 0)
            again = paired.plan(p["baseline"], p["candidate"], p["out"], env={"SERIAL": "emulator-5558"})
            with open(os.path.join(again["trials"][0]["dir"], "results.jsonl"), "a") as handle:
                handle.write(json.dumps(row("qa-shop", 2.0)) + "\n")
            with self.assertRaises(paired.Stopped) as caught:
                paired.finish(again)
            self.assertIn(f"{again['trials'][0]['label']}: qa-shop appears 2 times", str(caught.exception))


class Labelling(unittest.TestCase):
    def test_summarize_reads_a_planned_label_and_directory(self):
        with tempfile.TemporaryDirectory() as tmp:
            base, cand = builds(tmp)
            p = paired.plan(base, cand, os.path.join(tmp, "out"), env={"SERIAL": "emulator-5558"})
            os.makedirs(p["trials"][0]["dir"])
            with open(os.path.join(p["trials"][0]["dir"], "results.jsonl"), "w") as handle:
                handle.write(json.dumps(row("qa-signup", 4.0)) + "\n")
            labelled = subprocess.run([sys.executable, os.path.join(paired.JOBS, "summarize.py"), f"{p['trials'][0]['label']}={p['trials'][0]['dir']}"], capture_output=True, text=True)
            self.assertEqual(labelled.returncode, 0, labelled.stderr)
            runs = json.loads(labelled.stdout)["runs"]
            self.assertEqual([(r["pass"], r["task"], r["child_s"]) for r in runs], [(p["trials"][0]["label"], "qa-signup", 4.0)])


if __name__ == "__main__":
    unittest.main()
