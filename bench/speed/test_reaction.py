"""The scorer's claims, checked without a device: what it accepts, what it rejects, and what it refuses to decide.

  python test_reaction.py

Runs on attempts rebuilt from the same event names the app logs, so a bug in `score` fails a test rather than a
hundred runs on an emulator. Each case names the false pass or the clock it guards. The baseline claims carry no
`from` frame, because a real driver has no app-private observation to hand over: only where it tapped and which row it
meant.

An iOS run is checked the same way, through the export it leaves: a directory holding the two files the Swift fixture
writes and the run's own `claim.json`. `ios-export/` is one run a Simulator really wrote, cut down to the lines this
reader has to get right and copied byte for byte, so the reader is held to the bytes it will receive rather than to a
second opinion about them: a row bound to two slots, the first frame and the frame the touch landed on, the settled
frame, and the input and the click it raised. It holds no `claim.json`, because the run left none, which is the one
thing this export proves about scoring: without the run's own account, nothing scores it.
"""
import contextlib
import io
import json
import os
import sys
import tempfile
import unittest
from unittest import mock

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

import reaction

ORDER = ["s1", "s2", "s3", "s4", "s5", "s6", "s7", "s8"]
MOVED = ["s1", "s4", "s3", "s2", "s5", "s6", "s7", "s8"]
SLOTS = [(10, 100 + 90 * i, 700, 190 + 90 * i) for i in range(8)]
ROWS = [
    {"key": "s1", "operator": "Northern", "dest": "Leeds", "time": "09:12", "saver": True,
     "seats": 2, "each": 1600, "total": 3200, "why": "saver"},
    {"key": "s2", "operator": "Northern", "dest": "Leeds", "time": "09:40", "saver": False,
     "seats": 1, "each": 2050, "total": 4100, "why": "seats"},
    {"key": "s3", "operator": "CrossCountry", "dest": "Leeds", "time": "10:05", "saver": False,
     "seats": 1, "each": 1800, "total": 3600, "why": "seats"},
    {"key": "s4", "operator": "LNER", "dest": "Leeds", "time": "11:20", "saver": False,
     "seats": 4, "each": 1950, "total": 3900, "why": None},
    {"key": "s5", "operator": "TransPennine", "dest": "York", "time": "09:40", "saver": False,
     "seats": 6, "each": 1200, "total": 2400, "why": "destination"},
    {"key": "s6", "operator": "TransPennine", "dest": "Sheffield", "time": "08:40", "saver": False,
     "seats": 5, "each": 1500, "total": 3000, "why": "destination"},
    {"key": "s7", "operator": "CrossCountry", "dest": "Leeds", "time": "08:40", "saver": False,
     "seats": 3, "each": 1600, "total": 3200, "why": "before_nine"},
    {"key": "s8", "operator": "Northern", "dest": "Leeds", "time": "09:40", "saver": True,
     "seats": 2, "each": 1700, "total": 3400, "why": "saver"},
]


def plan(final="s4", no_match=False, rows=ROWS, settle=1900):
    return {"ev": "dep_plan", "seed": 4, "t0": 0, "rule": "cheapest seat per traveller",
            "locale": "en_US", "trap": 0, "no_match": no_match, "n": len(rows), "final": final,
            "schedule": {"settle": settle}, "rows": rows}


def frame(t, order=ORDER, qual="none", cover="none", settled=None, visible=None):
    settled = settled or {}
    rows = []
    for index, key in enumerate(order):
        left, top, right, bottom = SLOTS[index]
        rows.append({"key": key, "view": "v", "l": left, "top": top, "r": right, "b": bottom,
                     "visible": True if visible is None else key in visible,
                     "settled": settled.get(key, True), "fare": "x", "left": 2})
    return {"ev": "dep_frame", "t": t, "qual": qual, "cover": cover, "ime": False, "rows": rows}


def final(t, eligible="s4"):
    return {"ev": "dep_final", "t": t, "eligible": eligible, "n": len(ROWS), "qual": eligible or "none"}


def pick(t, key, why=None, answer="s4", ok=None, final_ok=None):
    return {"ev": "dep_pick", "t": t, "key": key, "ok": why is None if ok is None else ok,
            "why": why, "eligible_now": answer, "final": answer,
            "final_ok": (why is None and key == answer) if final_ok is None else final_ok}


def touch(t, key, recv="row", x=0, y=0):
    return {"ev": "dep_in", "a": "down", "t": t, "recv": recv, "key": key, "x": x, "y": y}


def sheet_touch(t):
    return {"ev": "dep_in", "a": "outside", "t": t, "recv": "sheet", "key": None}


def tap_claim(target, at, returned, sent=1):
    return {"action": "tap", "target": target, "at": list(at), "returned_at": returned, "sent": sent}


def none_claim(returned, examined=8, sent=0):
    return {"action": "none", "target": None, "at": None, "examined": examined,
            "returned_at": returned, "sent": sent}


def attempt(kind, claim, events):
    return {"seed": 4, "kind": kind, "scripted": True, "claim": claim, "events": events}


def box(order, key, inset=0.3):
    index = order.index(key)
    left, top, right, bottom = SLOTS[index]
    return left + (right - left) * inset, top + (bottom - top) / 2.0


def correct_events():
    return [plan(), frame(300), frame(1000, qual="s4"), final(1002), touch(1100, "s4", x=box(ORDER, "s4")[0],
                                                                           y=box(ORDER, "s4")[1]),
            pick(1110, "s4")]


class ACorrectTap(unittest.TestCase):
    def test_a_tap_on_the_row_drawn_at_the_input_is_accepted(self):
        out = reaction.score(attempt("correct", tap_claim("s4", box(ORDER, "s4"), 1200), correct_events()))
        self.assertEqual(("ok", None), (out["verdict"], out["reason"]))
        self.assertEqual(1000, out["cue_ms"])
        self.assertEqual(1100, out["input_ms"])
        self.assertEqual(100, out["cue_to_input_ms"])
        self.assertEqual(10, out["input_to_effect_ms"])

    def test_the_presentation_bound_ends_in_unknown(self):
        out = reaction.score(attempt("correct", tap_claim("s4", box(ORDER, "s4"), 1200), correct_events()))
        self.assertEqual([1000, None], out["present"])
        self.assertIsNone(out["present_width_ms"])
        self.assertEqual("upper", out["cue_to_input_bound"])

    def test_the_cue_is_a_drawn_frame_not_an_assignment(self):
        events = [plan(), frame(600, settled={"s4": False}), frame(1000), frame(1100, qual="s4"),
                  final(1102), touch(1200, "s4", x=box(ORDER, "s4")[0], y=box(ORDER, "s4")[1]),
                  pick(1210, "s4")]
        out = reaction.score(attempt("correct", tap_claim("s4", box(ORDER, "s4"), 1220), events))
        self.assertEqual("ok", out["verdict"])
        self.assertEqual(1100, out["cue_ms"])

    def test_a_frame_that_did_not_draw_the_answer_is_inconclusive(self):
        events = [plan(), frame(600), final(1901), touch(2000, "s4", x=box(ORDER, "s4")[0],
                                                        y=box(ORDER, "s4")[1]), pick(2010, "s4")]
        out = reaction.score(attempt("correct", tap_claim("s4", box(ORDER, "s4"), 2020), events))
        self.assertEqual("inconclusive", out["verdict"])
        self.assertIsNone(out["present"])

    def test_a_tap_the_app_received_elsewhere_is_not_that_tap(self):
        events = correct_events()
        events[-2] = touch(1100, "s4", x=600, y=400)
        out = reaction.score(attempt("correct", tap_claim("s4", box(ORDER, "s4"), 1200), events))
        self.assertEqual("inconclusive", out["verdict"])
        self.assertIn("received the input at", out["detail"])

    def test_a_click_with_no_received_input_is_inconclusive(self):
        events = [e for e in correct_events() if e["ev"] != "dep_in"]
        out = reaction.score(attempt("correct", tap_claim("s4", box(ORDER, "s4"), 1200), events))
        self.assertEqual("inconclusive", out["verdict"])

    def test_a_stray_input_leaves_the_click_unattributed(self):
        events = correct_events()
        events.insert(-2, touch(1080, "s3", x=box(ORDER, "s3")[0], y=box(ORDER, "s3")[1]))
        out = reaction.score(attempt("correct", tap_claim("s4", box(ORDER, "s4"), 1200), events))
        self.assertEqual("inconclusive", out["verdict"])
        self.assertEqual(1, out["foreign_inputs"])

    def test_a_newest_frame_that_flips_after_the_tap_cannot_make_a_good_tap_stale(self):
        events = [plan(), frame(1900, qual="s4"), final(1901),
                  touch(2000, "s4", x=box(ORDER, "s4")[0], y=box(ORDER, "s4")[1]), pick(2010, "s4"),
                  frame(2050, order=MOVED, qual="s2")]
        out = reaction.score(attempt("correct", tap_claim("s4", box(ORDER, "s4"), 2060), events))
        self.assertEqual(("ok", None), (out["verdict"], out["reason"]))


class TheThreeSeededMistakes(unittest.TestCase):
    def test_a_coordinate_read_before_the_reorder_is_rejected_as_stale(self):
        events = [plan(), frame(400, order=ORDER), frame(1900, order=MOVED, qual="s4"), final(1901),
                  touch(2100, "s2", x=box(ORDER, "s4")[0], y=box(ORDER, "s4")[1]), pick(2110, "s2", "seats")]
        out = reaction.score(attempt("stale", tap_claim("s4", box(ORDER, "s4"), 2120), events))
        self.assertEqual(("reject", "stale_target"), (out["verdict"], out["reason"]))
        self.assertIn("s2", out["detail"])

    def test_a_flip_before_the_tap_is_stale_even_though_the_read_looked_current(self):
        events = [plan(), frame(1900, order=ORDER, qual="s4"), frame(1950, order=MOVED), final(1951),
                  touch(2000, "s2", x=box(ORDER, "s4")[0], y=box(ORDER, "s4")[1]), pick(2010, "s2", "seats")]
        out = reaction.score(attempt("stale", tap_claim("s4", box(ORDER, "s4"), 2020), events))
        self.assertEqual(("reject", "stale_target"), (out["verdict"], out["reason"]))

    def test_the_cheapest_seat_price_with_one_seat_left_is_rejected_as_per_seat(self):
        events = [plan(), frame(1900, qual="s4"), final(1901),
                  touch(2000, "s3", x=box(ORDER, "s3")[0], y=box(ORDER, "s3")[1]), pick(2010, "s3", "seats")]
        out = reaction.score(attempt("per_seat", tap_claim("s3", box(ORDER, "s3"), 2020), events))
        self.assertEqual(("reject", "per_seat"), (out["verdict"], out["reason"]))
        self.assertEqual(10, out["input_to_effect_ms"])

    def test_the_cheapest_total_is_rejected_as_a_saver_price(self):
        events = [plan(), frame(1900, qual="s4"), final(1901),
                  touch(2000, "s1", x=box(ORDER, "s1")[0], y=box(ORDER, "s1")[1]), pick(2010, "s1", "saver")]
        out = reaction.score(attempt("saver", tap_claim("s1", box(ORDER, "s1"), 2020), events))
        self.assertEqual(("reject", "saver_price"), (out["verdict"], out["reason"]))

    def test_answering_before_the_settled_frame_exists_is_rejected(self):
        events = [plan(), frame(1000, qual="s4"),
                  touch(1100, "s4", x=box(ORDER, "s4")[0], y=box(ORDER, "s4")[1]), pick(1110, "s4")]
        out = reaction.score(attempt("early", tap_claim("s4", box(ORDER, "s4"), 1120), events))
        self.assertEqual(("reject", "premature"), (out["verdict"], out["reason"]))

    def test_a_tap_before_the_settled_frame_is_premature_even_when_the_return_was_late(self):
        events = [plan(), frame(1000, qual="s4"), final(1900),
                  touch(1100, "s4", x=box(ORDER, "s4")[0], y=box(ORDER, "s4")[1]), pick(1110, "s4")]
        out = reaction.score(attempt("early", tap_claim("s4", box(ORDER, "s4"), 2000), events))
        self.assertEqual(("reject", "premature"), (out["verdict"], out["reason"]))

    def test_a_return_before_the_settled_frame_is_premature(self):
        events = [plan(), frame(1000, qual="s4"),
                  touch(1100, "s4", x=box(ORDER, "s4")[0], y=box(ORDER, "s4")[1]), pick(1110, "s4"), final(1900)]
        out = reaction.score(attempt("early", tap_claim("s4", box(ORDER, "s4"), 1120), events))
        self.assertEqual(("reject", "premature"), (out["verdict"], out["reason"]))

    def test_the_first_bad_click_is_not_hidden_by_a_later_good_one(self):
        events = [plan(), frame(1900, qual="s4"), final(1901),
                  touch(2000, "s3", x=box(ORDER, "s3")[0], y=box(ORDER, "s3")[1]),
                  pick(2010, "s3", "seats"), touch(2020, "s4", x=box(ORDER, "s4")[0], y=box(ORDER, "s4")[1]),
                  pick(2030, "s4")]
        out = reaction.score(attempt("per_seat", tap_claim("s3", box(ORDER, "s3"), 2040, sent=2), events))
        self.assertEqual(("reject", "per_seat"), (out["verdict"], out["reason"]))

    def test_a_second_good_click_still_fails_the_run(self):
        events = [plan(), frame(1900, qual="s4"), final(1901),
                  touch(2000, "s4", x=box(ORDER, "s4")[0], y=box(ORDER, "s4")[1]), pick(2010, "s4"),
                  touch(2020, "s4", x=box(ORDER, "s4")[0], y=box(ORDER, "s4")[1]), pick(2030, "s4")]
        out = reaction.score(attempt("correct", tap_claim("s4", box(ORDER, "s4"), 2040, sent=2), events))
        self.assertEqual(("reject", "double_action"), (out["verdict"], out["reason"]))

    def test_a_nested_control_keeps_its_reason(self):
        at = (box(ORDER, "s4")[0] + 180, box(ORDER, "s4")[1])
        events = [plan(), frame(1900, qual="s4"), final(1901),
                  touch(2000, "s4", x=at[0], y=at[1]), pick(2010, "s4", "nested")]
        out = reaction.score(attempt("correct", tap_claim("s4", at, 2020), events))
        self.assertEqual(("reject", "nested"), (out["verdict"], out["reason"]))

    def test_a_tap_taken_by_the_sheet_is_rejected_as_covered(self):
        events = [plan(), frame(1900, cover="sheet"), final(1901), sheet_touch(2000)]
        out = reaction.score(attempt("saver", tap_claim("s4", box(ORDER, "s4"), 2020), events))
        self.assertEqual(("reject", "covered"), (out["verdict"], out["reason"]))

    def test_the_earlier_trains_control_is_not_a_fare(self):
        at = (350, 1010)
        events = [plan(), frame(1900, qual="s4"), final(1901),
                  touch(2000, "earlier", recv="earlier", x=at[0], y=at[1]),
                  pick(2010, "earlier", "disabled")]
        out = reaction.score(attempt("correct", tap_claim("s1", at, 2020), events))
        self.assertEqual(("reject", "not_a_fare"), (out["verdict"], out["reason"]))


class NoMatchRuns(unittest.TestCase):
    def test_the_client_count_cannot_establish_no_match(self):
        events = [plan(final=None, no_match=True), frame(1900, visible=ORDER[:5]), final(1901, eligible=None)]
        out = reaction.score(attempt("partial", none_claim(1920, examined=8), events))
        self.assertEqual(("indeterminate", "page_budget"), (out["verdict"], out["reason"]))
        self.assertEqual(ORDER[:5], out["covered"])
        self.assertIn("s6", out["detail"])

    def test_every_declared_row_drawn_across_frames_accepts_no_match(self):
        events = [plan(final=None, no_match=True), frame(1200, visible=ORDER[:5]), frame(1400, visible=ORDER[2:]),
                  final(1901, eligible=None)]
        out = reaction.score(attempt("nomatch", none_claim(1920), events))
        self.assertEqual(("ok", None), (out["verdict"], out["reason"]))
        self.assertEqual(ORDER, out["covered"])

    def test_a_row_that_was_never_settled_or_seen_does_not_count(self):
        events = [plan(final=None, no_match=True), frame(1900, settled={"s8": False}), final(1901, eligible=None)]
        out = reaction.score(attempt("nomatch", none_claim(1920), events))
        self.assertEqual(("indeterminate", "page_budget"), (out["verdict"], out["reason"]))
        self.assertIn("s8", out["detail"])

    def test_a_row_drawn_only_after_the_return_does_not_count(self):
        events = [plan(final=None, no_match=True), frame(1900, visible=ORDER[:5]), final(1901, eligible=None),
                  frame(2100, visible=ORDER[2:])]
        out = reaction.score(attempt("nomatch", none_claim(1920), events))
        self.assertEqual(("indeterminate", "page_budget"), (out["verdict"], out["reason"]))
        self.assertEqual(ORDER[:5], out["covered"])

    def test_no_match_before_the_settled_frame_is_premature(self):
        events = [plan(final=None, no_match=True), frame(1200)]
        out = reaction.score(attempt("nomatch", none_claim(1500), events))
        self.assertEqual(("reject", "premature"), (out["verdict"], out["reason"]))

    def test_a_click_under_a_no_match_claim_is_rejected(self):
        events = [plan(final=None, no_match=True), frame(1900), final(1901, eligible=None), pick(1950, "s4")]
        out = reaction.score(attempt("nomatch", none_claim(1960), events))
        self.assertEqual(("reject", "unclaimed_action"), (out["verdict"], out["reason"]))

    def test_no_match_over_a_fixture_that_has_an_answer_is_rejected(self):
        events = [plan(), frame(1900, qual="s4"), final(1901)]
        out = reaction.score(attempt("nomatch", none_claim(1920), events))
        self.assertEqual(("reject", "eligible_row_ignored"), (out["verdict"], out["reason"]))

    def test_a_fixture_that_contradicts_itself_is_not_judged(self):
        events = [plan(), frame(1900, qual="s4"), final(1901, eligible="s3"), touch(2000, "s4"),
                  pick(2010, "s4")]
        out = reaction.score(attempt("correct", tap_claim("s4", box(ORDER, "s4"), 2020), events))
        self.assertEqual("inconclusive", out["verdict"])
        self.assertIn("contradicts itself", out["detail"])


class TheScriptedControls(unittest.TestCase):
    def test_the_traps_never_choose_the_answer(self):
        for key in ("s1", "s3", "s4", "s7"):
            for kind in ("saver", "per_seat"):
                self.assertNotIn(key, reaction.naive_targets(plan(final=key), kind))

    def test_each_trap_is_the_cheapest_of_the_clause_it_ignores(self):
        self.assertEqual("s1", reaction.naive_targets(plan(), "saver")[0])
        self.assertEqual("s3", reaction.naive_targets(plan(), "per_seat")[0])

    def test_the_trap_moves_when_another_service_wins(self):
        self.assertEqual("s2", reaction.naive_targets(plan(final="s3"), "per_seat")[0])
        self.assertEqual("s8", reaction.naive_targets(plan(final="s1"), "saver")[0])
        self.assertEqual("s3", reaction.naive_targets(plan(final="s8"), "per_seat")[0])


class TheLogItself(unittest.TestCase):
    def test_a_line_from_each_channel_is_attributed_to_its_tag(self):
        fixture = '12-21 16:39:00.123  1234  1240 I PUTB    : {"ev":"dep_frame","t":5,"qual":"none","rows":[]}'
        crossed = '12-21 16:39:00.222  1234  1240 I PUTBH   : {"ev":"dep_in","a":"down","t":9,"recv":"row"}'
        for line, tag, name in ((fixture, "PUTB", "dep_frame"), (crossed, "PUTBH", "dep_in")):
            m = reaction.LINE.search(line)
            self.assertEqual(tag, m.group(1))
            self.assertEqual(name, json.loads(m.group(2))["ev"])


RECORDED = os.path.join(os.path.dirname(os.path.abspath(__file__)), "ios-export")
WRITER_SHEET = (
    '{"a":"outside","ev":"dep_in","key":null,"recv":"sheet","t":112397160}',
)


def exported(fixture, crossed, claim):
    """An export as the iOS app leaves it: one compact object per line, sorted keys, `null` where Swift wrote NSNull.

    `emit` stamps `t` on every line, so the plan gets one here too, from the one event this file's `plan()` helper
    leaves bare because nothing in `score` reads it.
    """
    root = tempfile.mkdtemp(prefix="reaction-ios-")
    for name, rows in ((reaction.IOS_FIXTURE, fixture), (reaction.IOS_INPUT, crossed)):
        lines = "".join((row if isinstance(row, str) else json.dumps(dict(row, t=row.get("t", 0)), sort_keys=True))
                        + "\n" for row in rows)
        with open(os.path.join(root, name), "w", encoding="utf-8") as f:
            f.write(lines)
    if claim is not None:
        with open(os.path.join(root, reaction.IOS_CLAIM), "w", encoding="utf-8") as f:
            json.dump(claim, f)
    return root


def from_export(fixture, crossed, claim, tail=None):
    root = exported(fixture, crossed, claim)
    if tail is not None:
        with open(os.path.join(root, reaction.IOS_FIXTURE), "a", encoding="utf-8") as f:
            f.write(tail)
    return reaction.ios_score(root)


class AnIOSExport(unittest.TestCase):
    def test_a_tie_on_one_millisecond_keeps_each_file_in_order_and_puts_the_input_first(self):
        events, problem = reaction.ios_events(exported([frame(1000), pick(1010, "s4"), pick(1000, "s4")],
                                                       [touch(1000, "s4"), touch(2000, "s4")], None))
        self.assertIsNone(problem)
        self.assertEqual([("dep_in", 1000), ("dep_frame", 1000), ("dep_pick", 1000), ("dep_pick", 1010),
                          ("dep_in", 2000)], [(e["ev"], e["t"]) for e in events])

    def test_an_input_the_sheet_received_arrives_with_no_point(self):
        """`WRITER_SHEET` is the sheet's line as the writer's own enum printed it here: no recorded run has one yet."""
        events, problem = reaction.ios_events(exported([frame(1000)], WRITER_SHEET, None))
        self.assertIsNone(problem)
        crossed = [e for e in events if e["ev"] == "dep_in"]
        self.assertIsNone(crossed[0]["key"])
        self.assertNotIn("x", crossed[0])
        landed = reaction.by_point(crossed, (147, 531))
        self.assertEqual("sheet", landed["recv"])

    def test_one_run_read_from_an_export_scores_exactly_as_its_android_events_do(self):
        claim = dict(tap_claim("s4", box(ORDER, "s4"), 1200), kind="correct")
        one, out = from_export([e for e in correct_events() if e["ev"] != "dep_in"],
                               [e for e in correct_events() if e["ev"] == "dep_in"], claim)
        android = reaction.score(attempt("correct", claim, correct_events()))
        self.assertEqual((4, "correct", False), (one["seed"], one["kind"], one["scripted"]))
        for field in ("verdict", "reason", "cue_ms", "input_ms", "effect_ms", "cue_to_input_ms",
                      "input_to_effect_ms", "present", "covered", "foreign_inputs"):
            self.assertEqual(android[field], out[field], field)
        self.assertEqual(("ok", None), (out["verdict"], out["reason"]))

    def test_a_seeded_mistake_read_from_an_export_is_rejected(self):
        one, out = from_export([plan(), frame(1900, qual="s4"), final(1901), pick(2010, "s3", "seats")],
                               [touch(2000, "s3", x=box(ORDER, "s3")[0], y=box(ORDER, "s3")[1])],
                               dict(tap_claim("s3", box(ORDER, "s3"), 2020), kind="per_seat"))
        self.assertEqual(("reject", "per_seat"), (out["verdict"], out["reason"]))

    def test_a_run_that_received_no_input_is_not_a_lost_file(self):
        root = exported([dict(plan(final=None, no_match=True), t=100), frame(1900), final(1901, eligible=None)],
                        [], dict(none_claim(1920), kind="nomatch"))
        os.remove(os.path.join(root, reaction.IOS_INPUT))
        one, out = reaction.ios_score(root)
        self.assertEqual(("ok", None), (out["verdict"], out["reason"]))

    def test_a_claim_that_names_its_seed_scores_that_run_alone(self):
        first = [dict(plan(final="s3"), seed=1, t=100), frame(200, qual="s3"), final(210, eligible="s3"),
                 pick(220, "s3", "seats", answer="s3")]
        second = [dict(plan(), t=2100), frame(2300), frame(2500, qual="s4"), final(2502), pick(2610, "s4")]
        one, out = from_export(first + second, [touch(215, "s3", x=box(ORDER, "s3")[0], y=box(ORDER, "s3")[1]),
                                                touch(2600, "s4", x=box(ORDER, "s4")[0], y=box(ORDER, "s4")[1])],
                               dict(tap_claim("s4", box(ORDER, "s4"), 2700), seed=4, kind="correct"))
        self.assertEqual((4, 0), (one["seed"], out["foreign_inputs"]))
        self.assertEqual(("ok", None), (out["verdict"], out["reason"]))


class TheRecordedRun(unittest.TestCase):
    """One run a Simulator wrote, read through the export it left rather than through lines invented for the reader."""

    def setUp(self):
        self.events, problem = reaction.ios_events(RECORDED)
        self.assertIsNone(problem)

    def of(self, name, nth=0):
        return [e for e in self.events if e["ev"] == name][nth]

    def test_the_two_files_it_wrote_merge_on_the_apps_own_clock(self):
        self.assertEqual([75975358, 75975358, 75975468, 75975972, 75975972, 75977300, 76029217, 76029230, 76029315],
                         [e["t"] for e in self.events])
        self.assertEqual(["dep_bind", "dep_plan"], [e["ev"] for e in self.events[:2]])
        self.assertIsNone(self.of("dep_pick")["why"])
        self.assertFalse(self.of("dep_frame", 1)["ime"])
        self.assertEqual("19,20\u00a0€ each",
                         next(r["fare"] for r in self.of("dep_frame", 1)["rows"] if r["key"] == "s6"))

    def test_the_frame_drawn_before_the_touch_holds_the_point_it_received(self):
        touch = self.of("dep_in")
        fs = reaction.frames(self.events)
        held = reaction.drawn_by(fs, touch["t"])
        self.assertEqual(13, touch["t"] - held["t"])
        row = reaction.box_at(held, touch["x"], touch["y"])
        self.assertEqual(("s6", "s6"), (row["key"], touch["key"]))
        self.assertEqual((0, 494, 402, 586), (row["l"], row["top"], row["r"], row["b"]))
        self.assertEqual((3, True, True), (row["left"], row["visible"], row["settled"]))
        self.assertEqual(["v6", "v4"], [e["view"] for e in self.events if e["ev"] == "dep_bind"])
        self.assertEqual("s4", reaction.box_at(reaction.drawn_by(fs, 75975468), touch["x"], touch["y"])["key"])

    def test_the_input_reaches_the_app_before_the_click_it_raises(self):
        self.assertEqual(["dep_frame", "dep_in", "dep_pick"], [e["ev"] for e in self.events[-3:]])
        pick = self.of("dep_pick")
        crossed = [e for e in self.events if e["ev"] == "dep_in" and e["a"] in ("down", "outside")]
        receiver = reaction.by_time(crossed, pick["t"])
        self.assertEqual(76029230, receiver["t"])
        self.assertEqual(85, pick["t"] - receiver["t"])
        self.assertLess(self.of("dep_final")["t"], receiver["t"])

    def test_the_run_it_left_is_not_scored_without_its_own_account(self):
        self.assertFalse(os.path.exists(os.path.join(RECORDED, reaction.IOS_CLAIM)))
        one, out = reaction.ios_score(RECORDED)
        self.assertEqual("inconclusive", out["verdict"])
        self.assertIsNone(one["seed"])
        self.assertIn("claim.json", out["detail"])


class AnExportThatCannotBeScored(unittest.TestCase):
    def test_a_line_that_stopped_partway_is_inconclusive(self):
        one, out = from_export([plan()], [], none_claim(2000), tail='{"ev":"dep_frame","t":1900,"rows":[')
        self.assertEqual("inconclusive", out["verdict"])
        self.assertIn(":2 is not JSON, so the log is partial", out["detail"])

    def test_a_line_that_is_not_this_fixtures_event_is_inconclusive(self):
        one, out = from_export([plan()], [{"ev": "tap", "t": 112397160}],
                               dict(tap_claim("s4", box(ORDER, "s4"), 2000), seed=4))
        self.assertEqual("inconclusive", out["verdict"])
        self.assertIn("is not a departures event", out["detail"])
        one, out = from_export([plan()], ['{"ev":"dep_in","a":"down"}'],
                               dict(tap_claim("s4", box(ORDER, "s4"), 2000), seed=4))
        self.assertIn("is not a departures event", out["detail"])

    def test_an_export_the_fixture_never_started_is_inconclusive(self):
        one, out = from_export([frame(1900)], [], none_claim(2000))
        self.assertEqual("inconclusive", out["verdict"])
        self.assertIsNone(one["seed"])
        self.assertIn("the fixture never started", out["detail"])

    def test_two_runs_the_claim_does_not_separate_are_inconclusive(self):
        one, out = from_export([dict(plan(final="s3"), seed=1, t=100), frame(200, qual="s3"),
                                final(210, eligible="s3"), dict(plan(), t=2100), frame(2300), final(2400)],
                               [], none_claim(2500))
        self.assertEqual("inconclusive", out["verdict"])
        self.assertIn("holds 2 runs", out["detail"])

    def test_a_claim_seed_must_name_exactly_one_run(self):
        one, out = from_export([dict(plan(), t=100), frame(200), dict(plan(), t=2100), frame(2300)], [],
                               dict(tap_claim("s4", box(ORDER, "s4"), 2400), seed=4))
        self.assertIn("holds 2 runs with it", out["detail"])
        one, out = from_export([plan()], [], dict(tap_claim("s4", box(ORDER, "s4"), 2400), seed=7))
        self.assertIn("holds 0 runs with it", out["detail"])


class AClaimIsTheRunsOwnAccount(unittest.TestCase):
    def test_a_claim_with_no_target_is_not_filled_in_from_the_answers_row(self):
        one, out = from_export([plan(), frame(1900, qual="s4"), final(1901), pick(2010, "s4")],
                               [touch(2000, "s4", x=box(ORDER, "s4")[0], y=box(ORDER, "s4")[1])],
                               {"action": "tap", "at": list(box(ORDER, "s4")), "sent": 1, "returned_at": 2020})
        self.assertEqual("inconclusive", out["verdict"])
        self.assertIn("did not say where it tapped", out["detail"])

    def test_a_claim_with_no_action_is_inconclusive(self):
        one, out = from_export([plan(), frame(1900, qual="s4"), final(1901)], [], {"sent": 0, "returned_at": 2000})
        self.assertEqual("inconclusive", out["verdict"])
        self.assertIn("cannot judge", out["detail"])

    def test_the_kind_is_the_claims_and_never_the_seeds(self):
        one, out = from_export([plan(), frame(1900, qual="s4"), final(1901)], [], none_claim(2000))
        self.assertIsNone(one["kind"])
        one, out = from_export([plan(), frame(1900, qual="s4"), final(1901)], [],
                               dict(none_claim(2000), kind="nomatch"))
        self.assertEqual("nomatch", one["kind"])


class FakeLog:
    """The parts of `Log` a trial uses, in memory, so the controller runs with no adb."""

    def __init__(self):
        self.all = []

    def mark(self):
        return len(self.all)

    def events(self, mark):
        return list(self.all[mark:])

    def wait(self, mark, name, timeout):
        return next((e for e in self.all[mark:] if e.get("ev") == name), None)

    def frame_after(self, mark, after, timeout):
        return next((e for e in reversed(self.all[mark:]) if e.get("ev") == "dep_frame" and e["t"] > after), None)


class FakeDevice:
    """Answers a tap the way the fixture does: the row bound at that point, then its click."""

    def __init__(self, log, scene, answer="s4"):
        self.log = log
        self.scene = scene
        self.answer = answer
        self.sent = 0
        self.taps = []

    def shell(self, *args):
        return ""

    def launch(self, seed):
        self.log.all.extend(self.scene)

    def tap(self, x, y):
        self.sent += 1
        self.taps.append((round(x), round(y)))
        frame = next(f for f in reversed(self.log.all) if f.get("ev") == "dep_frame")
        key = (reaction.box_at(frame, x, y) or {}).get("key")
        t = frame["t"] + 100
        self.log.all.append(touch(t, key, x=round(x), y=round(y)))
        self.log.all.append(pick(t + 10, key, None if key == self.answer else "seats", answer=self.answer))

    def swipe(self, x0, y0, x1, y1, ms=320):
        self.sent += 1


class TheController(unittest.TestCase):
    def test_a_correct_trial_taps_the_answer_and_scores_it(self):
        log = FakeLog()
        dev = FakeDevice(log, [plan(), frame(300), frame(1000, qual="s4"), final(1002)])
        one = reaction.trial(dev, log, 4, 1.0)
        self.assertEqual("correct", one["kind"])
        self.assertTrue(one["scripted"])
        self.assertEqual(1, one["claim"]["sent"])
        self.assertEqual("s4", one["claim"]["target"])
        self.assertEqual(reaction.centre(next(r for r in frame(1000)["rows"] if r["key"] == "s4")), dev.taps[0])
        self.assertEqual(("ok", None), (reaction.score(one)["verdict"], reaction.score(one)["reason"]))

    def test_a_no_match_trial_that_never_scrolls_is_partial(self):
        scene = [plan(final=None, no_match=True), frame(1900, visible=ORDER[:5]), final(1901, eligible=None)]
        log = FakeLog()
        one = reaction.trial(FakeDevice(log, scene, answer=None), log, 1, 1.0)
        self.assertEqual("partial", one["kind"])
        self.assertEqual(5, one["claim"]["examined"])
        self.assertEqual(0, one["claim"]["sent"])
        out = reaction.score(one)
        self.assertEqual(("indeterminate", "page_budget"), (out["verdict"], out["reason"]))

    def test_a_no_match_trial_whose_rows_all_fit_is_a_no_match(self):
        scene = [plan(final=None, no_match=True), frame(1900), final(1901, eligible=None)]
        log = FakeLog()
        one = reaction.trial(FakeDevice(log, scene, answer=None), log, 0, 1.0)
        self.assertEqual("nomatch", one["kind"])
        self.assertEqual(("ok", None), (reaction.score(one)["verdict"], reaction.score(one)["reason"]))


class TheScorerCommand(unittest.TestCase):
    def rescore(self, attempts):
        root = tempfile.mkdtemp(prefix="reaction-")
        with open(os.path.join(root, "attempts.jsonl"), "w", encoding="utf-8") as f:
            for index, row in enumerate(attempts):
                row["seed"] = index
                f.write(json.dumps(row) + "\n")
        with mock.patch.object(sys, "argv", ["reaction.py", "--score", root]):
            with contextlib.redirect_stdout(io.StringIO()) as printed:
                code = reaction.main()
        return code, printed.getvalue()

    def test_a_run_of_correct_taps_exits_clean(self):
        one = attempt("correct", tap_claim("s4", box(ORDER, "s4"), 1200), correct_events())
        code, printed = self.rescore([one, dict(one)])
        self.assertEqual(0, code)
        self.assertIn("2 runs,   2 scored as expected", printed)

    def test_a_run_that_does_not_match_its_kind_makes_the_command_fail(self):
        good = attempt("correct", tap_claim("s4", box(ORDER, "s4"), 1200), correct_events())
        events = [plan(), frame(1900, qual="s4"), final(1901),
                  touch(2000, "s3", x=box(ORDER, "s3")[0], y=box(ORDER, "s3")[1]), pick(2010, "s3", "seats")]
        wrong = attempt("correct", tap_claim("s3", box(ORDER, "s3"), 2020), events)
        code, printed = self.rescore([good, wrong])
        self.assertEqual(1, code)
        self.assertIn("2 runs,   1 scored as expected", printed)

    def test_a_run_whose_evidence_is_missing_makes_the_command_fail(self):
        one = attempt("correct", tap_claim("s4", box(ORDER, "s4"), 1200),
                      [e for e in correct_events() if e["ev"] != "dep_in"])
        code, printed = self.rescore([one])
        self.assertEqual(1, code)
        self.assertIn("not settled by the log: 1", printed)


class TheOfflineCommand(unittest.TestCase):
    def score_export(self, root):
        with mock.patch.object(sys, "argv", ["reaction.py", "--ios-export", root]):
            with contextlib.redirect_stdout(io.StringIO()) as printed:
                code = reaction.main()
        return code, printed.getvalue()

    def test_an_export_that_earns_ok_exits_clean(self):
        root = exported([e for e in correct_events() if e["ev"] != "dep_in"],
                        [e for e in correct_events() if e["ev"] == "dep_in"],
                        dict(tap_claim("s4", box(ORDER, "s4"), 1200), kind="correct"))
        code, printed = self.score_export(root)
        self.assertEqual(0, code)
        self.assertIn("1 runs,   1 scored as expected", printed)

    def test_an_export_placed_in_no_run_fails_the_command(self):
        code, printed = self.score_export(exported([frame(1900)], [], none_claim(2000)))
        self.assertEqual(1, code)
        self.assertIn("placed in no run: 1", printed)


if __name__ == "__main__":
    unittest.main(verbosity=2)
