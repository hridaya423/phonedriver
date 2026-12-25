#!/usr/bin/env python3
"""Offline checks for the opt-in paired timing gate in compare.py.

Every fixture here is synthetic: the seconds are invented numbers in a summarize.py-shaped row, no run produced
them and no device was touched. They label the failure modes the gate exists for and the inputs it must reject.

The report-level claims run at 300 resamples to stay quick; the exit codes and the printed verdict come from the
command line, which always scores the release gate at its own 10,000 draws and fixed seed.

`python3 -m unittest discover -s bench/agent-eval/jobs` runs them.
"""

import contextlib
import io
import json
import os
import tempfile
import unittest

import compare

BASE = [f"b{i}" for i in range(10)]
CAND = [f"c{i}" for i in range(10)]


def row(label, task, seconds, success=True, exit_code=0, harness="phonedriver"):
    return {
        "pass": label,
        "harness": harness,
        "task": task,
        "success": success,
        "success_as_run": success,
        "total_tokens": 1000,
        "tokens_estimated": False,
        "output_tokens": 100,
        "tool_calls": 3,
        "wall_s": seconds,
        "child_s": seconds,
        "child_exit": exit_code,
        "cost_usd": 0.1,
    }


def fixture(base, candidate):
    """One row per pass and job, ten matched passes a side: `base[task][i]` pairs with `candidate[task][i]`."""
    out = []
    for i in range(10):
        for task in compare.CAPS_S:
            out.append(row(BASE[i], task, base[task][i]))
            out.append(row(CAND[i], task, candidate[task][i]))
    return out


def base_at(factor):
    """Ten seeds a job, every baseline median `factor` times that job's ceiling."""
    return {t: [factor * c] * 10 for t, c in compare.CAPS_S.items()}


def at_caps():
    return {t: [c] * 10 for t, c in compare.CAPS_S.items()}


def flat(seconds):
    return {t: [seconds] * 10 for t in compare.CAPS_S}


def mutate(rows, labels, task, **fields):
    """The same change on every pass of one side, so it moves a median rather than one sample of ten."""
    changed = 0
    for r in rows:
        if r["pass"] in labels and r["task"] == task:
            r.update(fields)
            changed += 1
    if changed != len(labels):
        raise AssertionError(f"{changed} fixture rows for {task} against {len(labels)} passes")
    return rows


def drop(rows, label, task):
    return [r for r in rows if not (r["pass"] == label and r["task"] == task)]


def cli(rows, *args):
    with tempfile.NamedTemporaryFile("w", suffix=".json", delete=False) as f:
        json.dump({"runs": rows}, f)
        path = f.name
    out = io.StringIO()
    try:
        with contextlib.redirect_stdout(out):
            code = compare.main([path, *args])
    finally:
        os.remove(path)
    return code, out.getvalue()


def paired(rows, *args):
    return cli(rows, "--paired-timing", "--baseline", ",".join(BASE), "--candidate", ",".join(CAND), *args)


class PairedTiming(unittest.TestCase):
    def test_ten_matched_seeds_clearing_every_bar_pass(self):
        rows = fixture(base_at(30.0), {t: [0.5 * c] * 10 for t, c in compare.CAPS_S.items()})
        report = compare.paired(rows, BASE, CAND, draws=300)
        self.assertTrue(report["ok"])
        self.assertAlmostEqual(report["total"]["ratio"], 60.0)
        self.assertTrue(report["total"]["bound_ok"])
        code, text = paired(rows)
        self.assertEqual(code, 0)
        self.assertIn("timing gate: pass", text)
        self.assertIn("cannot verify where a seed or a run came from", text)

    def test_a_fast_aggregate_cannot_buy_one_missed_job(self):
        rows = fixture(base_at(30.0), {t: [0.5 * c] * 10 for t, c in compare.CAPS_S.items()})
        slow = base_at(30.0)["photos-crop"][0] / 9.5
        mutate(rows, CAND, "photos-crop", child_s=slow, wall_s=slow)
        report = compare.paired(rows, BASE, CAND, draws=300)
        row_of = {r["task"]: r for r in report["rows"]}
        self.assertAlmostEqual(row_of["photos-crop"]["ratio"], 9.5)
        self.assertFalse(row_of["photos-crop"]["ratio_ok"])
        self.assertTrue(all(r["ratio_ok"] for t, r in row_of.items() if t != "photos-crop"))
        self.assertTrue(report["total"]["ratio_ok"])
        self.assertTrue(report["total"]["cap_ok"])
        self.assertFalse(report["ok"])
        code, text = paired(rows)
        self.assertEqual(code, 1)
        self.assertIn("fail (photos-crop below its bar; photos-crop over its ceiling)", text)

    def test_a_noisy_pairing_fails_on_the_lower_bound_it_cannot_show_as_a_point(self):
        base = flat(10.0)
        base["messages-pin-archive"] = [1.0] * 5 + [51.0] * 5
        rows = fixture(base, flat(1.0))
        report = compare.paired(rows, BASE, CAND)
        self.assertAlmostEqual(report["total"]["ratio"], 106.0 / 9.0)
        self.assertTrue(report["total"]["ratio_ok"])
        self.assertTrue(all(r["ratio_ok"] and r["cap_ok"] for r in report["rows"]))
        self.assertAlmostEqual(report["total"]["low_ratio"], 9.0)
        self.assertFalse(report["total"]["bound_ok"])
        self.assertFalse(report["ok"])
        code, text = paired(rows)
        self.assertEqual(code, 1)
        self.assertIn("timing gate: fail (lower bound under 10)", text)

    def test_a_row_that_is_not_evidence_is_rejected_not_timed(self):
        cases = {
            "a row with only the wall clock": ({"child_s": None}, "missing precise child clock"),
            "a row from before the exit was recorded": ({"child_exit": None}, "missing status"),
            "a row that never exited": ({"child_exit": 3}, "invalid status"),
            "a row whose check failed": ({"success": False}, "does not record a pass"),
            "a pass that only a rescoring made": ({"success_as_run": False}, "was recorded as a failure before rescoring"),
            "a zero child clock": ({"child_s": 0.0}, "invalid precise child clock"),
            "a clock that is not finite": ({"child_s": float("nan")}, "invalid precise child clock"),
        }
        for name, (fields, reason) in cases.items():
            with self.subTest(name):
                rows = mutate(fixture(base_at(30.0), at_caps()), CAND, "qa-shop", **fields)
                with self.assertRaises(compare.Rejected) as caught:
                    compare.paired(rows, BASE, CAND, draws=300)
                self.assertIn(reason, str(caught.exception))
                self.assertIn("qa-shop", str(caught.exception))
                code, text = paired(rows)
                self.assertEqual(code, 2)
                self.assertTrue(text.startswith("rejected: "), text)
                self.assertNotIn("| Job |", text)

    def test_an_incomplete_repeated_or_unpaired_input_is_rejected(self):
        rows = fixture(base_at(30.0), at_caps())
        cases = {
            "nine seeds on one side": ((BASE[:9], CAND[:9]), "incomplete group: baseline names 9"),
            "sides of different length": ((BASE[:9], CAND), "unpaired samples: 9 baseline passes against 10"),
            "a pass named twice": ((BASE[:9] + [BASE[0]], CAND), "overlapping passes: baseline names a pass more than once"),
            "a pass on both sides": ((BASE, CAND[:9] + [BASE[0]]), "overlapping passes: b0 on both sides"),
        }
        for name, ((baseline, candidate), reason) in cases.items():
            with self.subTest(name):
                with self.assertRaises(compare.Rejected) as caught:
                    compare.paired(rows, baseline, candidate, draws=300)
                self.assertIn(reason, str(caught.exception))
        with self.subTest("a job missing from one pass"):
            with self.assertRaises(compare.Rejected) as caught:
                compare.paired(drop(rows, BASE[4], "photos-crop"), BASE, CAND, draws=300)
            self.assertIn("photos-crop has no run in pass b4", str(caught.exception))
        with self.subTest("the same job twice in one pass"):
            with self.assertRaises(compare.Rejected) as caught:
                compare.paired(rows + [row(BASE[4], "photos-crop", 1.0)], BASE, CAND, draws=300)
            self.assertIn("duplicate rows: photos-crop appears twice in pass b4", str(caught.exception))
        with self.subTest("another harness"):
            with self.assertRaises(compare.Rejected) as caught:
                compare.paired(rows, BASE, CAND, harness="replay", draws=300)
            self.assertIn("incomplete group", str(caught.exception))
        with self.subTest("no label lists"):
            code, text = cli(rows, "--paired-timing")
            self.assertEqual(code, 2)
            self.assertIn("needs --baseline and --candidate", text)


if __name__ == "__main__":
    unittest.main()
