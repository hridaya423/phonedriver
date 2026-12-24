#!/usr/bin/env python3
"""Live tests for PhonedriverRunner against the iOS testbed on a booted simulator.

Run on the Mac that hosts the simulator:

    PHONEDRIVER_TEST_UDID=<udid> python3 ios-runner/tests/test_runner.py -v

Builds the runner if needed, starts it with `xcodebuild test-without-building` and a fresh token
unless one started with PHONEDRIVER_TOKEN already answers `hello` on PHONEDRIVER_PORT (default
27753), and checks every op against the testbed's event log, not against the runner's own replies.
"""

import glob
import json
import os
import secrets
import subprocess
import sys
import time
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
RUNNER_DIR = os.path.dirname(HERE)
REPO = os.path.dirname(RUNNER_DIR)
sys.path.insert(0, os.path.join(REPO, "testbeds", "ios"))
sys.path.insert(0, HERE)
import testbed  # noqa: E402
from runner_client import Runner as Client  # noqa: E402

PORT = int(os.environ.get("PHONEDRIVER_PORT", "27753"))
TOKEN = os.environ.get("PHONEDRIVER_TOKEN") or secrets.token_hex(32)
TESTBED = testbed.BUNDLE_ID


def booted_udid():
    if "PHONEDRIVER_TEST_UDID" in os.environ:
        return os.environ["PHONEDRIVER_TEST_UDID"]
    devices = json.loads(subprocess.run(
        ["xcrun", "simctl", "list", "devices", "booted", "-j"],
        check=True, capture_output=True, text=True).stdout)["devices"]
    return next(d["udid"] for ds in devices.values() for d in ds)


def Runner(port):
    r = Client(port, TOKEN)
    assert r.first.get("ok") is True and r.proven, r.first
    return r


def try_hello():
    try:
        r = Client(PORT, TOKEN, timeout=2)
    except (OSError, ConnectionError):
        return False
    try:
        return r.first.get("ok") is True and r.proven
    finally:
        r.close()


def start_runner(udid):
    build = os.path.join(RUNNER_DIR, "build")
    subprocess.run(
        ["xcodebuild", "-project", "PhonedriverRunner.xcodeproj", "-scheme", "PhonedriverRunner",
         "-destination", f"id={udid}", "-derivedDataPath", build, "-quiet", "build-for-testing"],
        cwd=RUNNER_DIR, check=True)
    xctestrun = glob.glob(os.path.join(build, "Build", "Products", "*.xctestrun"))[0]
    env = dict(os.environ, TEST_RUNNER_PHONEDRIVER_PORT=str(PORT), TEST_RUNNER_PHONEDRIVER_TOKEN=TOKEN)
    log = open(RUNNER_LOG, "w")
    child = subprocess.Popen(
        ["xcodebuild", "test-without-building", "-xctestrun", xctestrun,
         "-destination", f"id={udid}", "-test-timeouts-enabled", "NO"],
        env=env, stdout=log, stderr=subprocess.STDOUT, start_new_session=True)
    deadline = time.monotonic() + 120
    while not try_hello():
        if child.poll() is not None or time.monotonic() > deadline:
            raise RuntimeError(f"runner did not answer hello; see {log.name}")
        time.sleep(0.1)
    return child


UDID = None
CHILD = None
RUNNER_LOG = os.path.join(RUNNER_DIR, "build", "runner.log")


def setUpModule():
    global UDID, CHILD
    UDID = booted_udid()
    if not try_hello():
        CHILD = start_runner(UDID)


def tearDownModule():
    if CHILD is not None:
        os.killpg(CHILD.pid, 15)


def find(nodes, ident):
    matches = [n for n in nodes if n.get("id") == ident]
    assert matches, f"no node with id {ident!r}"
    return matches[0]


def center(node):
    l, t, r, b = node["b"]
    return (l + r) / 2, (t + b) / 2


def tap_path(x, y, ms=60):
    return [{"path": [{"x": x, "y": y, "t_ms": 0}, {"x": x, "y": y, "t_ms": ms}]}]


def wait_log(condition, timeout=5.0):
    deadline = time.monotonic() + timeout
    while True:
        events = testbed.read_log(UDID)
        if condition(events):
            return events
        if time.monotonic() > deadline:
            raise AssertionError(f"log condition not met within {timeout}s; tail: {events[-10:]}")
        time.sleep(0.05)


def touches(events):
    return [e for e in events if e["ev"] == "touch"]


class Base(unittest.TestCase):
    tab = "taps"

    def setUp(self):
        testbed.launch(UDID, self.tab)
        time.sleep(1.0)
        testbed.clear_log(UDID)
        self.r = Runner(PORT)

    def tearDown(self):
        self.r.close()

    def snapshot(self):
        return self.r.ok("snapshot", max_depth=30)


class RunnerTests(Base):
    def test_snapshot_has_testbed_identifiers_and_visible_flags(self):
        reply = self.snapshot()
        self.assertEqual(reply["app"]["bundle_id"], TESTBED)
        self.assertGreater(reply["app"]["pid"], 0)
        nodes = reply["nodes"]
        self.assertEqual(nodes[0]["p"], -1)
        for i, n in enumerate(nodes[1:], start=1):
            self.assertLess(n["p"], i)
        b17 = find(nodes, "taps.b17")
        self.assertEqual(b17["cls"], "XCUIElementTypeButton")
        self.assertEqual(b17["text"], "B17")
        self.assertIn("V", b17["f"])
        self.assertIn("v", b17["f"])
        self.assertIn("e", b17["f"])
        self.assertIn("tap", b17["a"])

    def test_button_home_then_activate(self):
        self.r.ok("button", name="home")
        testbed.wait_for(UDID, lambda e: e.get("state") == "background")
        testbed.clear_log(UDID)
        self.r.ok("activate", bundle_id=TESTBED)
        testbed.wait_for(UDID, lambda e: e.get("state") == "active")
        self.assertEqual(self.snapshot()["app"]["bundle_id"], TESTBED)


class TextTests(Base):
    tab = "text"

    def test_typed_text_stays_out_of_xcodebuild_output(self):
        if CHILD is None:
            self.skipTest("runner was not started by this test run, so its output is not visible")
        field = find(self.snapshot()["nodes"], "text.plain")
        self.r.ok("gesture", pointers=tap_path(*center(field)))
        time.sleep(0.5)
        canary = "canary-" + str(time.time_ns())
        self.r.ok("type", text=canary)
        testbed.wait_for(UDID, lambda e: e.get("value") == canary)
        with open(RUNNER_LOG, errors="replace") as f:
            self.assertNotIn(canary, f.read())


class GestureTests(Base):
    tab = "gestures"

    def test_two_finger_pinch_paths_and_timing(self):
        pad = find(self.snapshot()["nodes"], "gestures.pad")
        cx, cy = center(pad)
        pointers = [
            {"path": [{"x": cx - 30, "y": cy, "t_ms": 0}, {"x": cx - 120, "y": cy, "t_ms": 400}]},
            {"path": [{"x": cx + 30, "y": cy, "t_ms": 0}, {"x": cx + 120, "y": cy, "t_ms": 400}]},
        ]
        self.r.ok("gesture", pointers=pointers)
        events = wait_log(lambda log: sum(e["phase"] == "ended" for e in touches(log)) >= 2)
        t = touches(events)
        by_finger = {}
        for e in t:
            by_finger.setdefault(e["finger"], []).append(e)
        self.assertEqual(len(by_finger), 2, t)
        starts = sorted(round(f[0]["x"]) for f in by_finger.values())
        ends = sorted(round(f[-1]["x"]) for f in by_finger.values())
        self.assertEqual(starts, [round(cx - 30), round(cx + 30)])
        self.assertEqual(ends, [round(cx - 120), round(cx + 120)])
        for f in by_finger.values():
            self.assertEqual(f[0]["phase"], "began")
            self.assertEqual(f[-1]["phase"], "ended")
            self.assertTrue(any(e["phase"] == "moved" for e in f))
            duration = f[-1]["uptime"] - f[0]["uptime"]
            self.assertAlmostEqual(duration, 0.4, delta=0.1)


class MultiplexTests(Base):
    # XCTest fails an event given while another plays (docs/spikes/ios-runner-dispatch.md), so inputs wait their turn.
    def test_taps_sent_together_all_land_in_order(self):
        nodes = self.snapshot()["nodes"]
        want = [f"b{i}" for i in (3, 7, 1, 9, 4, 2, 8, 5, 10, 6)]
        for n, ident in enumerate(want):
            self.r.send({"id": 200 + n, "op": "gesture", "pointers": tap_path(*center(find(nodes, f"taps.{ident}")))})
        replies = [self.r.receive() for _ in want]
        self.assertEqual([(m["id"], m["ok"]) for m in replies], [(200 + n, True) for n in range(len(want))],
                         [m.get("error") for m in replies])
        events = wait_log(lambda log: sum(e["ev"] == "tap" for e in log) >= len(want))
        self.assertEqual([e["id"] for e in events if e["ev"] == "tap"], want)


class ListTests(Base):
    tab = "list"


if __name__ == "__main__":
    unittest.main()
