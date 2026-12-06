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

    def run_case(self, *args, stdin=""):
        done = subprocess.run([self.binary, *args], input=stdin, capture_output=True, text=True, timeout=20)
        return done

    def one_reply(self, case):
        done = self.run_case(case)
        self.assertEqual(done.returncode, 0, done.stderr[-400:])
        lines = done.stdout.splitlines()
        self.assertEqual(len(lines), 1, done.stdout)
        return json.loads(lines[0])

    def test_a_frame_that_is_null_is_zero_area_and_the_reply_is_whole(self):
        reply = self.one_reply("null_rect")
        self.assertEqual(reply["id"], 3)
        self.assertEqual(reply["nodes"][0]["b"], [0, 0, 0, 0])

    def test_a_number_that_is_not_finite_is_zero(self):
        self.assertEqual(self.one_reply("nan")["nodes"][0]["a"], [0, 0])

    def test_a_value_cut_inside_an_emoji_ends_in_a_replacement_of_the_same_length(self):
        node = self.one_reply("surrogate")["nodes"][0]
        self.assertEqual(node["v"], "a" * 511 + "�")
        self.assertEqual(node["l"], "whole \U0001F600")

    def test_a_reply_that_is_nothing_is_an_error_line_not_an_empty_one(self):
        self.assertEqual(self.one_reply("nil"), {"ok": False, "error": "the reply could not be encoded"})

    def test_a_request_that_makes_a_handler_throw_is_answered_and_the_next_one_is_served(self):
        requests = [
            {"op": "touch", "path": [7], "id": 4},
            {"op": "nope", "id": 5},
            {"op": "keys", "keys": "abc", "id": 6},
        ]
        done = self.run_case("answers", stdin="".join(json.dumps(r) + "\n" for r in requests))
        self.assertEqual(done.returncode, 0, done.stderr[-400:])
        replies = [json.loads(line) for line in done.stdout.splitlines()]
        self.assertEqual([r["id"] for r in replies], [4, 5, 6])
        self.assertFalse(replies[0]["ok"])
        self.assertEqual(replies[1]["error"], "unknown op nope")


if __name__ == "__main__":
    unittest.main()
