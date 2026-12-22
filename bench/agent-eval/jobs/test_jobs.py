#!/usr/bin/env python3
"""Offline checks for jobs.py's evidence rules: the recorded NUL relay_code read and the log-code record.

`python3 -m unittest discover -s bench/agent-eval/jobs` runs them. No device: `adb shell` is answered from what a
recorded run answered, including the failure logged in .context/eff-loop/LEDGER.md (2026-12-18), where the app's
files/relay_code read back as eight NUL bytes and the log-code run failed although its contact held the logged code.
A directory another run put at this run's own path is checked the same offline way: renamed aside and replaced by a
0700 directory this account made, it is neither read as evidence nor cleaned out.
"""

import contextlib
import io
import json
import os
import shutil
import stat
import tempfile
import time
import unittest
from unittest import mock

import jobs

CODE = "5444083"
OTHER = "7654321"
NUL = "\x00" * 8
RELAYFILE = f"run-as {jobs.TESTBED} cat files/relay_code"
SHELLED = json.dumps(
    {
        "type": "assistant",
        "message": {
            "content": [
                {
                    "type": "tool_use",
                    "name": "mcp__phonedriver__shell",
                    "input": {"cmd": RELAYFILE},
                }
            ]
        },
    }
)


class Device:
    """`adb shell` replayed from a recorded run: the first answer whose prefix matches, or a failed expectation."""

    def __init__(self, answers):
        self.answers = answers

    def __call__(self, cmd):
        for prefix, out in self.answers:
            if cmd.startswith(prefix):
                return out
        raise AssertionError(f"the check ran a command the fixture does not answer: {cmd}")


def clock():
    """`time.time` that stays put for the seed's first attempts and is past the deadline after them."""
    calls = []

    def now():
        calls.append(0)
        return 0.0 if len(calls) < 3 else 1e9

    return now


def contact(name, *phones, rows=1):
    ids = [f"Row: {i} _id=4{i}, display_name={name}, deleted=0" for i in range(rows)]
    data = [
        f"Row: {i} mimetype=vnd.android.cursor.item/phone_v2, data1={p}"
        for i, p in enumerate(phones)
    ]
    return [
        (f"content query --uri {jobs.CONTACTS}/raw_contacts", "".join(f"{r}\n" for r in ids)),
        (f"content query --uri {jobs.CONTACTS}/data", "".join(f"{r}\n" for r in data)),
    ]


class Evidence(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.dir = folder.name
        env = mock.patch.dict(os.environ, {"SERIAL": "emulator-0000", "JOBS_RUN_DIR": self.dir})
        env.start()
        self.addCleanup(env.stop)

    @property
    def record(self):
        return os.path.join(self.dir, jobs.RECORD)

    def recorded(self, code=CODE, age=0):
        jobs.record_code(code)
        if age:
            with open(self.record, "w") as f:
                f.write(f"{jobs.digest(code)} {int(time.monotonic() - age)}\n")

    def damaged(self, text):
        with open(self.record, "w") as f:
            f.write(text)

    def check(self, task, answers, transcript=None, run_dir=None):
        out, err = io.StringIO(), io.StringIO()
        env = {"TRANSCRIPT_FILE": transcript} if transcript else {}
        if run_dir is not None:
            env["JOBS_RUN_DIR"] = run_dir
        with (
            mock.patch.object(jobs, "sh", Device(answers)),
            mock.patch.dict(os.environ, env),
            contextlib.redirect_stdout(out),
            contextlib.redirect_stderr(err),
        ):
            code = jobs.main(["check", task])
        return code, out.getvalue(), err.getvalue()

    def seed(self, answers):
        setup = [
            ("content delete", ""),
            (f"am force-stop {jobs.TESTBED}; run-as {jobs.TESTBED} rm -f files/relay_code", ""),
            ("logcat -c", ""),
            (f"am force-stop {jobs.TESTBED}; am start", ""),
            ("input keyevent KEYCODE_HOME", ""),
        ]
        err = io.StringIO()
        with (
            mock.patch.object(jobs, "sh", Device(answers + setup)),
            mock.patch.object(jobs.time, "sleep"),
            mock.patch.object(jobs.time, "time", clock()),
            contextlib.redirect_stderr(err),
        ):
            code = jobs.main(["seed", "log-code"])
        return code, err.getvalue()

    def event(self, code):
        return [("logcat -d -s PUTB:I", f'I/PUTB    : {{"ev":"pickup_code","code":"{code}"}}\n')]

    def files(self):
        found = []
        for base, _, names in os.walk(self.dir):
            found.extend(os.path.join(base, n) for n in names)
        return found

    def test_log_code_scores_from_the_recorded_digest(self):
        self.recorded(CODE)
        nul = [(RELAYFILE, NUL)]
        self.assertEqual(self.check("log-code", nul + contact("Locker 9", CODE))[:2], (0, "\n"))
        self.assertEqual(self.check("log-code", nul + contact("Locker 9", f"+1{CODE}"))[0], 0)
        code, out, err = self.check("log-code", nul + contact("Locker 9", OTHER))
        self.assertEqual(code, 1)
        self.assertNotIn(CODE, out + err)
        self.assertNotIn(OTHER, out + err)

    def test_a_missing_stale_damaged_or_foreign_record_is_unresolved(self):
        now = int(time.monotonic())
        cases = {
            "no record": None,
            "a record from another run": f"{jobs.digest(CODE)} {now - jobs.ORACLE_MAX_AGE - 1}\n",
            "a record from before a boot": f"{jobs.digest(CODE)} {now + 60}\n",
            "the code itself, not its digest": f"{CODE} {now}\n",
            "a title-case digest": f"{jobs.digest(CODE).upper()} {now}\n",
            "a short digest": f"{jobs.digest(CODE)[:63]} {now}\n",
            "no stamp": jobs.digest(CODE),
            "NULs": "\x00 1",
            "empty": "",
        }
        for name, recorded in cases.items():
            with self.subTest(name):
                if os.path.exists(self.record):
                    os.remove(self.record)
                if recorded is not None:
                    self.damaged(recorded)
                code, out, err = self.check("log-code", [])
                self.assertEqual(code, 2)
                self.assertTrue(out.startswith("unresolved: "), out)
                self.assertNotIn(CODE, out + err)

    def test_a_directory_anyone_can_read_is_not_evidence(self):
        self.recorded(CODE)
        os.chmod(self.dir, 0o755)
        code, out, _ = self.check("log-code", [])
        self.assertEqual(code, 2)
        self.assertIn("not private", out)

    def test_a_record_anyone_can_read_is_not_evidence(self):
        self.recorded(CODE)
        os.chmod(self.record, 0o644)
        self.assertEqual(self.check("log-code", [])[0], 2)

    def test_a_record_that_is_not_a_file_is_not_evidence(self):
        self.recorded(CODE)
        os.remove(self.record)
        os.mkdir(self.record)
        self.assertEqual(self.check("log-code", [])[0], 2)

    def test_the_record_never_holds_the_code(self):
        code, _ = self.seed(self.event(CODE))
        self.assertEqual(code, 0)
        self.assertEqual(stat.S_IMODE(os.stat(self.dir).st_mode), 0o700)
        self.assertEqual(stat.S_IMODE(os.stat(self.record).st_mode), 0o600)
        self.assertEqual(self.files(), [self.record])
        with open(self.record) as f:
            self.assertNotIn(CODE, f.read())

    def test_a_seed_cannot_write_where_anyone_can_read(self):
        os.chmod(self.dir, 0o755)
        code, err = self.seed(self.event(CODE))
        self.assertEqual(code, 2)
        self.assertIn("unresolved: ", err)
        self.assertEqual(self.files(), [])
        self.assertNotIn(CODE, err)

    def test_two_seeds_leave_only_the_second_runs_code(self):
        self.assertEqual(self.seed(self.event(CODE))[0], 0)
        self.assertEqual(self.seed(self.event(OTHER))[0], 0)
        self.assertEqual(self.check("log-code", contact("Locker 9", CODE))[0], 1)
        self.assertEqual(self.check("log-code", contact("Locker 9", OTHER))[0], 0)

    def test_a_run_cannot_score_another_runs_record(self):
        other = tempfile.TemporaryDirectory()
        self.addCleanup(other.cleanup)
        self.recorded(CODE)
        with mock.patch.dict(os.environ, {"JOBS_RUN_DIR": other.name}):
            jobs.record_code(OTHER)
        self.assertEqual(self.check("log-code", contact("Locker 9", CODE))[0], 0)
        self.assertEqual(self.check("log-code", contact("Locker 9", OTHER))[0], 1)
        self.assertEqual(self.check("log-code", contact("Locker 9", OTHER), run_dir=other.name)[0], 0)
        empty = tempfile.TemporaryDirectory()
        self.addCleanup(empty.cleanup)
        self.assertEqual(self.check("log-code", contact("Locker 9", CODE), run_dir=empty.name)[0], 2)

    def test_an_earlier_runs_record_cannot_pass_after_this_one_is_cleaned(self):
        self.recorded(CODE)
        with mock.patch.object(
            jobs,
            "sh",
            Device([("content delete", ""), (f"am force-stop {jobs.TESTBED}", "")]),
        ):
            jobs.main(["clean", "log-code"])
        self.assertEqual(self.check("log-code", contact("Locker 9", CODE))[0], 2)

    def minted(self):
        """The identity the minting shell would hand jobs.py for this run's directory."""
        info = os.lstat(self.dir)
        env = mock.patch.dict(os.environ, {"JOBS_RUN_DIR_ID": f"{info.st_dev}:{info.st_ino}"})
        env.start()
        self.addCleanup(env.stop)

    def swapped(self, holds="this account's own file\n"):
        """This run's directory, then another the account made at the same path: the original renamed aside."""
        root = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, root, True)
        run = os.path.join(root, "run")
        os.mkdir(run, 0o700)
        info = os.lstat(run)
        env = mock.patch.dict(
            os.environ, {"JOBS_RUN_DIR": run, "JOBS_RUN_DIR_ID": f"{info.st_dev}:{info.st_ino}"}
        )
        env.start()
        self.addCleanup(env.stop)
        jobs.record_code(CODE)
        aside = os.path.join(root, "original")
        os.rename(run, aside)
        os.mkdir(run, 0o700)
        with open(os.path.join(run, jobs.RECORD), "w") as f:
            f.write(holds)
        with open(os.path.join(run, "keep"), "w") as f:
            f.write("keep\n")
        return run, aside

    def test_a_directory_this_run_minted_is_cleaned_as_before(self):
        self.minted()
        self.assertEqual(self.seed(self.event(CODE))[0], 0)
        with mock.patch.object(
            jobs,
            "sh",
            Device([("content delete", ""), (f"am force-stop {jobs.TESTBED}", "")]),
        ):
            self.assertEqual(jobs.main(["clean", "log-code"]), 0)
        self.assertEqual(self.files(), [])

    def test_a_replaced_directory_is_never_cleaned_out(self):
        run, aside = self.swapped()
        err = io.StringIO()
        with (
            mock.patch.object(
                jobs,
                "sh",
                Device([("content delete", ""), (f"am force-stop {jobs.TESTBED}", "")]),
            ),
            contextlib.redirect_stderr(err),
        ):
            self.assertEqual(jobs.main(["clean", "log-code"]), 2)
        self.assertIn("not the one this run minted", err.getvalue())
        with open(os.path.join(run, jobs.RECORD)) as f:
            self.assertEqual(f.read(), "this account's own file\n")
        self.assertTrue(os.path.exists(os.path.join(run, "keep")))
        self.assertTrue(os.path.exists(os.path.join(aside, jobs.RECORD)))

    def test_a_replaced_directory_is_never_read_as_evidence(self):
        self.swapped(holds=f"{jobs.digest(OTHER)} {int(time.monotonic())}\n")
        code, out, _ = self.check("log-code", contact("Locker 9", OTHER))
        self.assertEqual(code, 2)
        self.assertIn("not the one this run minted", out)

    def test_relay_code_never_passes_on_a_damaged_or_missing_file(self):
        answers = [(RELAYFILE, NUL)] + contact("Locker 7", CODE)
        code, out, _ = self.check("relay-code", answers)
        self.assertEqual(code, 2)
        self.assertTrue(out.startswith("unresolved: "))
        self.assertIn("NUL", out)
        self.assertNotIn(CODE, out)
        for raw in ("", "544\x00 8"):
            with self.subTest(raw=raw):
                code, out, _ = self.check("relay-code", [(RELAYFILE, raw)] + contact("Locker 7", CODE))
                self.assertEqual(code, 2)
                self.assertNotIn("NUL", out)
                self.assertNotIn(CODE, out)

    def test_relay_code_scores_its_contact_against_the_file(self):
        other = [(RELAYFILE, f"{OTHER}\n")] + contact("Locker 7", OTHER)
        self.assertEqual(self.check("relay-code", other)[:2], (0, "\n"))
        code, out, _ = self.check("relay-code", [(RELAYFILE, f"{OTHER}\n")] + contact("Locker 7", f"+1{OTHER}"))
        self.assertEqual(code, 0)
        code, out, _ = self.check("relay-code", [(RELAYFILE, f"{OTHER}\n")] + contact("Locker 7", CODE, OTHER))
        self.assertEqual(code, 1)
        self.assertNotIn(OTHER, out)
        self.assertNotIn(CODE, out)

    def test_a_shell_read_fails_the_core_job_only(self):
        with tempfile.NamedTemporaryFile("w", suffix=".jsonl", delete=False) as f:
            f.write(SHELLED + "\n")
        self.addCleanup(os.remove, f.name)
        self.recorded(OTHER)
        answers = [(RELAYFILE, f"{OTHER}\n")] + contact("Locker 7", OTHER)
        code, out, _ = self.check("relay-code", answers, f.name)
        self.assertEqual(code, 1)
        self.assertIn("the agent used the shell", out)
        self.assertEqual(self.check("log-code", contact("Locker 9", OTHER), f.name)[0], 0)

    def test_the_seed_records_the_event_and_clears_an_old_record(self):
        self.recorded(OTHER)
        self.assertEqual(self.seed(self.event(CODE))[0], 0)
        with open(self.record) as f:
            self.assertEqual(f.read().split()[0], jobs.digest(CODE))
        code, err = self.seed([("logcat -d -s PUTB:I", "")])
        self.assertEqual(code, 0)
        self.assertFalse(os.path.exists(self.record))
        self.assertIn("logged no pickup code", err)


if __name__ == "__main__":
    unittest.main()
