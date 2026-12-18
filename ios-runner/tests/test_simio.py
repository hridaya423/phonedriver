#!/usr/bin/env python3
"""What simio's replies and request loop survive (SimIO/simio.m, decisions D1238 and D1239), on a Mac with no Simulator.

Builds a small macOS program that includes simio.m and feeds its PUReply and PUAnswer the values a Simulator's
accessibility tree can hold, then reads what comes out of stdout the way the daemon does:

    python3 ios-runner/tests/test_simio.py -v
"""

import json
import os
import subprocess
import tempfile
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
RUNNER = os.path.join(os.path.dirname(HERE), "Runner")


def build(out):
    subprocess.run(
        ["xcrun", "clang", "-fobjc-arc", "-Wall", "-I", RUNNER, os.path.join(RUNNER, "Json.m"),
         os.path.join(HERE, "simio_harness.m"), "-framework", "Foundation", "-framework", "CoreGraphics",
         "-framework", "IOSurface", "-framework", "ImageIO", "-o", out],
        check=True)


class SimioTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.dir = tempfile.TemporaryDirectory()
        cls.binary = os.path.join(cls.dir.name, "simio_harness")
        build(cls.binary)

    @classmethod
    def tearDownClass(cls):
        cls.dir.cleanup()

    def run_case(self, stdin):
        return subprocess.run([self.binary], input=stdin, capture_output=True, text=True, timeout=20)

    def test_no_request_line_is_left_in_memory_after_its_answer(self):
        requests = [
            {"op": "set_value", "app": "com.example", "frame": [0, 0, 10, 10], "value": "Zq-made-up-91", "id": 7},
            {"op": "keys", "keys": [[4, 0]], "id": 8},
            {"op": "front", "id": 9},
        ]
        done = self.run_case(stdin="".join(json.dumps(r) + "\n" for r in requests))
        self.assertEqual(done.returncode, 0, done.stderr[-400:])
        left = [line for line in done.stderr.splitlines() if line.startswith("left ")]
        self.assertEqual(left, ["left 0"] * 3)


if __name__ == "__main__":
    unittest.main()
