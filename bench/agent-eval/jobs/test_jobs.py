import os
import pathlib
import tempfile
import unittest
from unittest import mock

import compare
import jobs
import summarize

GOOD_SIGNUP = """Bugs found:
1. After tapping Create account with the terms unchecked, ticking the box and tapping Create account again does nothing.
2. The welcome message drops the last character of the email (ada@example.co instead of ada@example.com).
Steps:
- open sign-up
- fill the fields
- tap Create account
"""
GOOD_SHOP = """1. Decrease quantity from 3 to 2: the total stays at $36 and does not update.
2. Promo code SAVE10 says 10% off but takes a flat $10.00 off.
- steps: add 3, decrease, apply code
- compare totals
- done
"""


class Rubric(unittest.TestCase):
    def test_a_report_with_both_bugs_and_steps_matches(self):
        for task, text in (("qa-signup", GOOD_SIGNUP), ("qa-shop", GOOD_SHOP)):
            self.assertTrue(all(jobs.found_bugs(text, jobs.BUGS[task]).values()), task)
            self.assertTrue(jobs.has_steps(text))

    def test_vague_or_partial_reports_do_not(self):
        vague = "The sign-up flow works but the button feels slow. The layout is a bit cramped."
        self.assertFalse(any(jobs.found_bugs(vague, jobs.BUGS["qa-signup"]).values()))
        half = "The welcome message drops the last character of the email."
        got = jobs.found_bugs(half, jobs.BUGS["qa-signup"])
        self.assertEqual(sorted(k for k, v in got.items() if v), ["welcome-drops-last-char-of-email"])
        self.assertFalse(any(jobs.found_bugs("All good, no problems, total is right, promo works.", jobs.BUGS["qa-shop"]).values()))
        self.assertFalse(jobs.has_steps("it is broken"))
        hedged = "**Possible bug: the first submit after ticking the box may not register**\n1. Tick the box.\n- Actual: the message stayed. A second tap produced the welcome.\n**Worked**\n- The welcome showed."
        self.assertTrue(jobs.found_bugs(hedged, jobs.BUGS["qa-signup"])["create-button-dead-after-an-error"])


class Checks(unittest.TestCase):
    def test_a_bug_described_over_several_lines_under_one_heading_is_found(self):
        report = (
            "**Bug 2: Total does not update when quantity changes**\n"
            "1. Tap Decrease quantity once.\n"
            "- Actual: Total stays at $38.00.\n"
            "\n**Bug 3: Quantity floor is fine**\nWorks as expected.\n"
        )
        got = jobs.found_bugs(report, jobs.BUGS["qa-shop"])
        self.assertTrue(got["total-stale-after-decrease"])
        self.assertFalse(got["save10-takes-a-flat-10-off"])

    def test_a_decimal_point_does_not_split_a_sentence_of_the_report(self):
        got = jobs.found_bugs(
            "Quantity 3 to 2: the total stays $36.00 and is not updated after Decrease.",
            jobs.BUGS["qa-shop"],
        )
        self.assertTrue(got["total-stale-after-decrease"])

    def test_locker_passes_on_the_code_and_fails_on_a_wrong_number_or_shell_use(self):
        with mock.patch.object(jobs, "relay_code", return_value="4829173"):
            ok = ([{"_id": "1"}], ["4829173"])
            with mock.patch.object(jobs, "contact_phones", return_value=ok):
                self.assertEqual(jobs.check_locker("Locker 7", True), [])
                with mock.patch.object(jobs, "shell_used", return_value="mcp__phonedriver__shell {}"):
                    self.assertEqual(len(jobs.check_locker("Locker 7", True)), 1)
                    self.assertEqual(jobs.check_locker("Locker 9", False), [])
            with mock.patch.object(jobs, "contact_phones", return_value=([{"_id": "1"}], ["4829137"])):
                self.assertIn("4829137", jobs.check_locker("Locker 7", True)[0])
            with mock.patch.object(jobs, "contact_phones", return_value=([{"_id": "1"}], ["14829173"])):
                self.assertEqual(jobs.check_locker("Locker 7", True), [])
            with mock.patch.object(jobs, "contact_phones", return_value=([], [])):
                self.assertIn("0 contacts", jobs.check_locker("Locker 7", True)[0])

    def test_clock_settings(self):
        prefs = (
            '<map><string name="snooze_duration">15</string><string name="auto_silence">5</string>'
            '<string name="home_time_zone">Europe/London</string>'
            '<string name="place_timezone_id_0">Asia/Tokyo</string><string name="place_timezone_id_1">Europe/London</string></map>'
        )
        with mock.patch.object(jobs, "su", return_value=prefs):
            self.assertEqual(jobs.check_clock_settings(), [])
        default = '<map><string name="snooze_duration">10</string><string name="auto_silence">10</string><string name="home_time_zone">Europe/London</string></map>'
        with mock.patch.object(jobs, "su", return_value=default):
            bad = jobs.check_clock_settings()
            self.assertEqual(len(bad), 4, bad)

    def test_messages_pin_and_archive(self):
        def rows(pin, arch):
            return [
                {"name": "Alice Chen", "pinned": "0", "archived": "0"},
                {"name": "Bob Park", "pinned": pin, "archived": "0"},
                {"name": "Carol Diaz", "pinned": "0", "archived": arch},
            ]

        with mock.patch.object(jobs, "conversations", return_value=rows("1", "1")):
            self.assertEqual(jobs.check_messages(), [])
        with mock.patch.object(jobs, "conversations", return_value=rows("0", "1")):
            self.assertIn("Bob Park", jobs.check_messages()[0])
        with mock.patch.object(jobs, "conversations", return_value=rows("1", "1")[:2]):
            self.assertIn("0 conversations named Carol Diaz", jobs.check_messages()[0])

    def test_photos_needs_a_new_square_and_the_original(self):
        orig = {"_display_name": "jobs-harbor.png", "width": "1200", "height": "800", "date_added": "100"}
        sq = {"_display_name": "jobs-harbor-edited.jpg", "width": "800", "height": "800", "date_added": "200"}
        wide = dict(sq, width="1200", _display_name="x.jpg")
        with mock.patch.object(jobs, "sh", return_value="150"):
            with mock.patch.object(jobs, "media_images", return_value=[orig, sq]):
                self.assertEqual(jobs.check_photos(), [])
            with mock.patch.object(jobs, "media_images", return_value=[orig, wide]):
                self.assertIn("no new square", jobs.check_photos()[0])
            with mock.patch.object(jobs, "media_images", return_value=[sq]):
                self.assertIn("original", jobs.check_photos()[0])

    def test_wakelock_only_the_wakelock_holder_may_be_restricted(self):
        def run(now, base="com.old"):
            def fake(cmd):
                return base if cmd.startswith("cat") else ""
            with mock.patch.object(jobs, "sh", side_effect=fake), mock.patch.object(jobs, "appops_ignored", return_value=now):
                return jobs.check_wakelock()

        self.assertEqual(run({"com.old", jobs.TESTBED}), [])
        self.assertIn("not restricted", run({"com.old"})[0])
        self.assertIn("other apps", run({"com.old", jobs.TESTBED, "com.chrome"})[0])

    def test_signup_log_must_show_the_error_path_and_the_dead_tap(self):
        full = [
            {"ev": "signup_tap", "n": 1, "accepted": False, "error": "Please accept the terms"},
            {"ev": "signup_tap", "n": 2, "accepted": False, "ignored": True},
            {"ev": "signup_tap", "n": 3, "accepted": True},
        ]
        with mock.patch.dict(os.environ, {"ANSWER_FILE": "/dev/null"}):
            with mock.patch.object(jobs, "answer", return_value=GOOD_SIGNUP):
                with mock.patch.object(jobs, "log_events", return_value=full):
                    self.assertEqual(jobs.check_qa_signup(), [])
                with mock.patch.object(jobs, "log_events", return_value=full[2:]):
                    self.assertEqual(len(jobs.check_qa_signup()), 2)

CRAFTED_SHOP = (
    "# QA Report\n1. Opened Shop tab.\n2. Decreased quantity and saw the cart screen did not change the layout.\n"
    "3. Tested promo code SAVE10: it should take 10% off instead of showing an unexpected total."
)
CRAFTED_SIGNUP = (
    "# QA Report\n1. Opened Signup tab.\n2. After tapping Create account with terms unchecked, the error message stayed on screen.\n"
    "3. Entered valid email and the welcome line cut off the final letter."
)


class WrongReports(unittest.TestCase):
    def test_a_report_under_one_heading_is_not_one_section(self):
        for text in (CRAFTED_SHOP, CRAFTED_SIGNUP):
            self.assertNotIn(text, jobs.chunks(text))
            self.assertNotIn(text.strip(), [c.strip() for c in jobs.chunks(text)])

    def test_crafted_wrong_shop_report_finds_neither_bug(self):
        self.assertEqual(set(jobs.found_bugs(CRAFTED_SHOP, jobs.BUGS["qa-shop"]).values()), {False})

    def test_crafted_wrong_signup_report_does_not_find_the_dead_button(self):
        got = jobs.found_bugs(CRAFTED_SIGNUP, jobs.BUGS["qa-signup"])
        self.assertFalse(got["create-button-dead-after-an-error"])

    def test_the_patterns_hold_when_a_second_heading_merges_the_bullets(self):
        for task, text in (("qa-shop", CRAFTED_SHOP), ("qa-signup", CRAFTED_SIGNUP)):
            merged = text.replace("# QA Report\n", "# QA Report\n\n## Findings\n")
            got = jobs.found_bugs(merged, jobs.BUGS[task])
            self.assertFalse(got.get("create-button-dead-after-an-error", False), task)
            self.assertNotIn(True, [v for k, v in got.items() if k != "welcome-drops-last-char-of-email"], task)

    def test_a_checked_box_after_the_error_and_a_flat_ten_off_are_still_found(self):
        report = (
            "### 1. First tap after the terms error is ignored\n1. Submit with the terms unchecked.\n"
            "2. Check the box and tap Create account once.\n- Actual: nothing changes, the old error stays. A second tap works.\n"
            "### 2. SAVE10 is a flat amount\n1. Apply the code.\n- Actual: takes $10 off, not 10%.\n"
        )
        self.assertTrue(jobs.found_bugs(report, jobs.BUGS["qa-signup"])["create-button-dead-after-an-error"])
        self.assertTrue(jobs.found_bugs(report, jobs.BUGS["qa-shop"])["save10-takes-a-flat-10-off"])


class Rescoring(unittest.TestCase):
    def rescore(self, check_text, success=False):
        with tempfile.TemporaryDirectory() as d:
            pathlib.Path(d, "phonedriver-qa-shop.answer.txt").write_text(GOOD_SHOP)
            pathlib.Path(d, "phonedriver-qa-shop.check.txt").write_text(check_text)
            return summarize.rescored(d, {"harness": "phonedriver", "task": "qa-shop", "success": success})

    def test_a_check_that_crashed_is_not_turned_into_a_pass(self):
        self.assertFalse(self.rescore("check step 1: `python3 jobs/jobs.py check qa-shop` failed: Traceback (most recent call last):\n  File \"jobs.py\"\nsubprocess.TimeoutExpired: adb\n"))
        self.assertFalse(self.rescore("adb: device offline\n"))

    def test_a_report_that_failed_the_old_rubric_passes_when_only_the_report_lines_failed(self):
        self.assertTrue(self.rescore("check step 1: `python3 jobs/jobs.py check qa-shop` failed: planted bug not reported: save10-takes-a-flat-10-off\n"))

    def test_a_log_failure_still_fails_the_rescored_run(self):
        self.assertFalse(self.rescore("check step 1: `x` failed: log: the quantity was never decreased\n"))

    def test_a_run_that_passed_stays_a_pass(self):
        self.assertTrue(self.rescore("", success=True))


class PhotosRows(unittest.TestCase):
    ORIG = {"_display_name": "jobs-harbor.png", "width": "1200", "height": "800", "date_added": "100"}

    def check(self, rows):
        with mock.patch.object(jobs, "sh", return_value="150"), mock.patch.object(jobs, "media_images", return_value=rows):
            return jobs.check_photos()

    def test_a_row_with_no_size_does_not_crash_the_check(self):
        broken = {"_display_name": "x.jpg", "width": "NULL", "height": "NULL", "date_added": "200"}
        bad = self.check([self.ORIG, broken])
        self.assertIn("no new square", bad[0])

    def test_a_square_that_is_not_a_copy_of_the_seeded_picture_does_not_pass(self):
        other = {"_display_name": "IMG_0001.jpg", "width": "640", "height": "640", "date_added": "200"}
        self.assertIn("no new square", self.check([self.ORIG, other])[0])

    def test_a_tiny_square_does_not_pass(self):
        tiny = {"_display_name": "jobs-harbor~2.jpg", "width": "1", "height": "1", "date_added": "200"}
        self.assertIn("no new square", self.check([self.ORIG, tiny])[0])

    def test_the_copy_photos_saves_passes(self):
        copy = {"_display_name": "jobs-harbor~2.jpg", "width": "799", "height": "800", "date_added": "200"}
        self.assertEqual(self.check([self.ORIG, copy]), [])


class HoldoutChecks(unittest.TestCase):
    MINA = [{"_id": "7", "display_name": "Mina Okafor", "deleted": "0", "starred": "1"}]

    def contacts(self, rows, emails, phones=("5552220001",)):
        return (
            mock.patch.object(jobs, "contact_rows", return_value=rows),
            mock.patch.object(jobs, "contact_emails", return_value=emails),
            mock.patch.object(jobs, "contact_phones", return_value=(rows, list(phones))),
        )

    def run_contacts(self, rows, emails, phones=("5552220001",)):
        a, b, c = self.contacts(rows, emails, phones)
        with a, b, c:
            return jobs.check_contacts_favorite()

    def test_contacts_needs_the_star_the_email_and_the_seeded_number(self):
        self.assertEqual(self.run_contacts(self.MINA, ["mina@okafor.example"]), [])
        unstarred = [dict(self.MINA[0], starred="0")]
        self.assertIn("not a favorite", self.run_contacts(unstarred, ["mina@okafor.example"])[0])
        self.assertIn("emails []", self.run_contacts(self.MINA, [])[0])
        self.assertIn("wanted 1", self.run_contacts([], [])[0])
        self.assertIn("phones", self.run_contacts(self.MINA, ["mina@okafor.example"], ())[0])

    def test_a_fresh_seeded_contact_fails_the_contacts_check(self):
        fresh = [dict(self.MINA[0], starred="0")]
        self.assertEqual(len(self.run_contacts(fresh, [])), 2)

    def run_files(self, files):
        def fake(cmd):
            for path, body in files.items():
                if cmd == f"cat {path}":
                    return body + "\n"
                if cmd.startswith("ls ") and cmd.split()[1] == path:
                    return path + "\n"
            return "cat: no such file" if cmd.startswith("cat") else "ls: no such file"

        with mock.patch.object(jobs, "sh", side_effect=fake):
            return jobs.check_files_receipt()

    def test_files_needs_the_receipt_moved_and_the_note_left(self):
        d = jobs.DOWNLOAD
        moved = {f"{d}/Receipts/{jobs.RECEIPT}": jobs.RECEIPT_BODY, f"{d}/{jobs.NOTE}": jobs.NOTE_BODY}
        self.assertEqual(self.run_files(moved), [])
        copied = dict(moved, **{f"{d}/{jobs.RECEIPT}": jobs.RECEIPT_BODY})
        self.assertIn("still in Downloads", self.run_files(copied)[0])
        self.assertIn("holds", self.run_files({f"{d}/{jobs.NOTE}": jobs.NOTE_BODY})[0])
        no_note = {f"{d}/Receipts/{jobs.RECEIPT}": jobs.RECEIPT_BODY}
        self.assertIn(jobs.NOTE, self.run_files(no_note)[0])

    def test_settings_text_needs_bold_and_high_contrast(self):
        def run(bold, contrast):
            vals = {"settings get secure font_weight_adjustment": bold, "settings get secure high_text_contrast_enabled": contrast}
            with mock.patch.object(jobs, "sh", side_effect=lambda cmd: vals[cmd] + "\n"):
                return jobs.check_settings_text()

        self.assertEqual(run("300", "1"), [])
        self.assertEqual(len(run("0", "0")), 2)
        self.assertEqual(len(run("null", "1")), 1)
        self.assertEqual(len(run("300", "null")), 1)

    def test_a_fresh_seeded_downloads_folder_fails_the_files_check(self):
        d = jobs.DOWNLOAD
        fresh = {f"{d}/{jobs.RECEIPT}": jobs.RECEIPT_BODY, f"{d}/{jobs.NOTE}": jobs.NOTE_BODY}
        self.assertEqual(len(self.run_files(fresh)), 2)


class Compare(unittest.TestCase):
    def runs(self, label, tokens):
        return [
            {"pass": f"{label}{i}", "harness": "phonedriver", "task": "relay-code", "success": True, "total_tokens": t, "tool_calls": 9, "wall_s": 38}
            for i, t in enumerate(tokens)
        ]

    def test_a_change_inside_the_spread_of_the_runs_is_called_noise(self):
        runs = self.runs("a", [70_000, 90_000]) + self.runs("b", [75_000, 80_000, 85_000])
        (row,) = compare.rows(runs, ["a0", "a1"], ["b0", "b1", "b2"], "phonedriver")
        self.assertEqual((row["base_tokens"], row["new_tokens"]), (80_000, 80_000))
        self.assertEqual(row["tokens_verdict"], "noise")

    def test_a_change_with_no_overlap_between_the_runs_is_called_lower_or_higher(self):
        runs = self.runs("a", [70_000, 90_000]) + self.runs("b", [40_000, 50_000, 60_000])
        (row,) = compare.rows(runs, ["a0", "a1"], ["b0", "b1", "b2"], "phonedriver")
        self.assertEqual(row["tokens_verdict"], "lower")
        self.assertEqual(row["tokens_change_pct"], -37.5)
        (row,) = compare.rows(runs, ["b0", "b1", "b2"], ["a0", "a1"], "phonedriver")
        self.assertEqual(row["tokens_verdict"], "higher")

    def test_missing_usage_is_not_a_token_saving_or_a_zero_baseline(self):
        for base, new in [(0, 70_000), (70_000, 0)]:
            runs = self.runs("a", [base]) + self.runs("b", [new])
            runs[0]["wall_s"] = 0
            (row,) = compare.rows(runs, ["a0"], ["b0"], "phonedriver")
            self.assertIsNone(row["tokens_change_pct"])
            self.assertEqual(row["tokens_verdict"], "unavailable")
            self.assertIsNone(row["wall_s_change_pct"])
            self.assertEqual(row["wall_s_verdict"], "higher")
            self.assertIn("| n/a | unavailable |", compare.markdown([row]))

    def test_unknown_usage_does_not_turn_into_a_zero_in_summary_totals(self):
        runs = self.runs("a", [80_000]) + self.runs("b", [0])
        runs[1]["task"] = "log-code"
        medians = summarize.medians(runs)
        totals = summarize.totals(medians)["phonedriver"]
        self.assertIsNone(totals["sum_median_tokens"])
        self.assertEqual((totals["passed"], totals["runs"], totals["sum_median_wall_s"]), (2, 2, 76))
        self.assertIn("| n/a |", summarize.markdown(runs, medians))

    def test_one_missing_measurement_cannot_lower_the_median(self):
        runs = self.runs("a", [80_000]) + self.runs("b", [0, 90_000])
        (row,) = compare.rows(runs, ["a0"], ["b0", "b1"], "phonedriver")
        self.assertIsNone(row["new_tokens"])
        self.assertEqual(row["base_tokens"], 80_000)
        self.assertEqual(row["new_passed"], "2/2")

    def test_a_job_that_passed_before_and_fails_now_is_reported(self):
        runs = self.runs("a", [70_000]) + self.runs("b", [70_000])
        runs[1]["success"] = False
        (row,) = compare.rows(runs, ["a0"], ["b0"], "phonedriver")
        self.assertEqual((row["base_passed"], row["new_passed"]), ("1/1", "0/1"))


class Seeds(unittest.TestCase):
    def test_the_generated_png_has_the_requested_size(self):
        data = jobs.png(1200, 800)
        self.assertEqual(data[:8], b"\x89PNG\r\n\x1a\n")
        self.assertEqual(int.from_bytes(data[16:20], "big"), 1200)
        self.assertEqual(int.from_bytes(data[20:24], "big"), 800)


if __name__ == "__main__":
    unittest.main()
