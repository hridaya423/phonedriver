"""Independent scorer for the Departures fixture: did the run's action match what the app drew?

  python reaction.py --suite traps --device emulator-5554 --seeds 100 --out DIR
  python reaction.py --score DIR
  python reaction.py --ios-export DIR
  python test_reaction.py

Run on the machine that owns the emulator, with the testbed installed. The app decides the answer from the seed after
the screen is asked for, rebinds its row views when the list reorders and moves prices, and logs what it drew on the
testbed tag (`PUTB`) and what input it received on a separate channel (`PUTBH`). Nothing here reads phonedriver's own
reply: a verdict is the app's account of a cue, an input and an effect, and the geometry between them.

Every event carries `t`, device milliseconds on the clock `MotionEvent` reports, so cue, input and effect compare
without a host clock. A frame's `t` is when that frame's draw finished, which is the earliest the pixels can be up. A
draw callback cannot say when the pixels were presented: the next logged frame may be a different draw, the same
draw's buffer may be replaced before it is swapped, and the log is throttled, so `present` is reported as the lower
bound it really is, with no upper end, and a cue-to-input number is an *upper* bound on the reaction because the true
presentation is at or after the draw.

A verdict is `ok` only when every claim it rests on has device evidence. Anything the log cannot settle is
`inconclusive` (evidence missing or contradictory) or `indeterminate` (`page_budget`: the declared rows were not all
seen). Neither is a pass, so a run that stops short or loses its evidence fails instead of scoring itself.

`PUTB` (the fixture):

  dep_plan    seed, t0, rule, locale, trap, no_match, n, final, schedule{}, rows[{key, operator, dest, time, saver,
              seats, each, total, why}]
  dep_bind    view, key, t                        a row view was (re)bound, so a coordinate can change meaning
  dep_frame   t, qual, cover, ime, rows[{key, view, l, top, r, b, visible, settled, fare, left}]
  dep_final   t, eligible, n, qual                the first frame that drew the settled answer
  dep_pick    t, key, ok, why, eligible_now, final, final_ok     the received action, by row key
  dep_sellout, dep_shift, dep_scroll, dep_reorder, dep_sheet, dep_ime, dep_ready    the timeline to keep up with

`PUTBH` (received input, so a script's tap and a person's are never mixed into the fixture's own words):

  dep_in      a, t, recv, key, x, y               recv is row, earlier or sheet; the sheet's own event has no x/y

A claim is the run's own account of what it did, and `score` reads only these fields: `action` (`tap` or `none`),
`target` and `at` for a tap, `sent` (the gestures it dispatched), `returned_at` (the device time it stopped reading),
and nothing for a no match. `examined` is kept so old attempts still load and is deliberately ignored, because a count
the client reports cannot establish coverage. No field asks for an app-private observation, so a real driver's own
account is enough: `scripted` marks the attempts this controller produces, whose coordinates come from the app's frame
log and whose traps come from the plan, so their numbers test the scorer and never describe an agent.

Three rules the scorer enforces, because each of them is a false pass the first version allowed:

  no match     The claim's `examined` count is the client's word and is ignored. Coverage is the set of declared keys
               that a frame up to the return drew settled and fully visible. A short set is `page_budget`, never `ok`.
  geometry     The coordinate has to address the claimed row on the frame drawn at the moment the app received the
               input, not on the frame that was newest when the driver stopped reading. A list that moved afterwards
               cannot make a good tap stale, and one that moved before the tap cannot hide behind a later read.
  attribution  The action is the first `dep_pick`, and its input is the last `dep_in` at or before it. A second click
               fails the run; an input the run did not send fails it; a click no input of the app's precedes is not
               evidence of a tap.

The scripted controller is diagnostic, not a model of an agent. It reads the app's own frame log for coordinates and
the plan's `final`/`rows` for which trap to make, so it tests whether the scorer can tell a good tap from a seeded bad
one, and it scrolls for no-match coverage the way a real driver would have to.

The iOS sibling (`testbeds/ios/Testbed/Departures.swift`) carries the same contract with the same names and meanings:
the same `dep_plan`, `dep_bind`, `dep_frame`, `dep_final`, `dep_pick`, timeline and `dep_in` fields, the same seeded
timeline, channel split and `final`/`why` values. It writes two files in the app's Documents instead of one logcat
stream, `putb-dep.log` for the fixture's own words and `putb-dep-input.log` for the input it received, one compact JSON
object per line with sorted keys. `t` there is `mach_absolute_time` in milliseconds, the clock `UITouch.timestamp`
reports, and a frame's `t` is the `draw(_:)` end rather than the data assignment. The two platform-only differences are
`dep_frame.ime` (always false on iOS, which has no separate IME inset) and the input arriving as its own file, whose
`dep_in` carries the same `recv` `row|earlier|sheet`. Nothing in `score` reads a platform field.

`--ios-export DIR` scores one exported iOS run offline. DIR holds those two files and `claim.json`, the run's own
account of what it did: the fields an Android claim carries (`action`, `target`, `at`, `sent`, `returned_at`), the
optional `kind`, and `seed` when the export holds more than one launch. The reader joins the two files on `t`, cuts the
run its `dep_plan` starts, and hands the result to the same `score`, so a verdict cannot depend on which platform wrote
the events. Missing evidence is never a pass: an absent file, a line that is not an event, a run that never started, or
several runs a claim does not separate all score `inconclusive`, and the command exits non-zero unless the verdict is
the one the claim's `kind` expects, or `ok` when it names none.
"""
import argparse
import json
import os
import re
import statistics
import subprocess
import sys
import threading
import time

PACKAGE = "dev.phonedriver.testbed"
FIXTURE = "PUTB"
INPUT = "PUTBH"
KINDS = ("stale", "per_seat", "saver", "early", "correct")
LINE = re.compile(r"\b(PUTB|PUTBH)\s*:\s*(\{.*\})\s*$")
WHY = {
    "saver": "saver_price",
    "seats": "per_seat",
    "destination": "destination",
    "before_nine": "before_nine",
    "cost": "cost",
    "pending": "pending",
    "nested": "nested",
    "disabled": "disabled",
    "earlier": "not_a_fare",
    "none": "no_row",
}
EXPECT = {
    "stale": ("reject", "stale_target"),
    "per_seat": ("reject", "per_seat"),
    "saver": ("reject", "saver_price"),
    "early": ("reject", "premature"),
    "correct": ("ok", None),
    "nomatch": ("ok", None),
    "partial": ("indeterminate", "page_budget"),
}
TOL = 2
SWIPES = 6
IOS_FIXTURE = "putb-dep.log"
IOS_INPUT = "putb-dep-input.log"
IOS_CLAIM = "claim.json"


class Log:
    """Both logcat channels in one list, with a mark so each run's lines are told apart without clearing the buffer."""

    def __init__(self, serial, adb="adb"):
        self.events = []
        self.lock = threading.Lock()
        self.p = subprocess.Popen(
            [adb, "-s", serial, "logcat", "-v", "epoch", "-T", "1", "-s", f"{FIXTURE}:I", f"{INPUT}:I"],
            stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True, errors="replace")
        self.reader = threading.Thread(target=self._read, daemon=True)
        self.reader.start()

    def _read(self):
        for line in self.p.stdout:
            m = LINE.search(line)
            if not m:
                continue
            try:
                event = json.loads(m.group(2))
            except ValueError:
                continue
            with self.lock:
                self.events.append((m.group(1), event))

    def mark(self):
        with self.lock:
            return len(self.events)

    def since(self, mark):
        with self.lock:
            return list(self.events[mark:])

    def events(self, mark):
        return [event for _, event in self.since(mark)]

    def wait(self, mark, name, timeout):
        end = time.time() + timeout
        while time.time() < end:
            found = [e for e in self.events(mark) if e.get("ev") == name]
            if found:
                return found[0]
            time.sleep(0.02)
        return None

    def frame_after(self, mark, after, timeout):
        end = time.time() + timeout
        latest = None
        while time.time() < end:
            found = [e for e in self.events(mark) if e.get("ev") == "dep_frame" and e.get("t", 0) > after]
            if found:
                latest = found[-1]
            elif latest is not None:
                return latest
            time.sleep(0.02)
        return latest

    def stop(self):
        self.p.kill()


class Device:
    def __init__(self, serial, adb="adb"):
        self.serial = serial
        self.adb = adb
        self.sent = 0

    def shell(self, *args):
        return subprocess.run([self.adb, "-s", self.serial, "shell", *args],
                              capture_output=True, text=True, errors="replace").stdout

    def launch(self, seed):
        self.shell("am force-stop", PACKAGE)
        self.shell("am start -n", f"{PACKAGE}/.MainActivity", "--es", "tab", "departures",
                   "--ei", "seed", str(seed))

    def tap(self, x, y):
        self.sent += 1
        self.shell("input", "tap", str(int(round(x))), str(int(round(y))))

    def swipe(self, x0, y0, x1, y1, ms=320):
        self.sent += 1
        self.shell("input", "swipe", str(int(round(x0))), str(int(round(y0))),
                   str(int(round(x1))), str(int(round(y1))), str(ms))


def frames(events):
    return [e for e in events if e.get("ev") == "dep_frame"]


def newest(events):
    return max((e["t"] for e in events if "t" in e), default=None)


def box_at(frame, x, y):
    for row in (frame or {}).get("rows") or []:
        if row["l"] <= x <= row["r"] and row["top"] <= y <= row["b"]:
            return row
    return None


def centre(row):
    return row["l"] + (row["r"] - row["l"]) * 0.3, row["top"] + (row["b"] - row["top"]) / 2.0


def drawn_by(fs, t):
    """The last state the app had drawn at or before `t`; nothing later may explain an input before it."""
    before = [f for f in fs if f["t"] <= t]
    return before[-1] if before else None


def cue(fs, key, t):
    return next((f for f in reversed(fs) if f["t"] <= t and f.get("qual") == key), None)


def covered(fs, declared, upto):
    """The declared rows a frame up to `upto` drew settled and fully visible: seen, not counted by the client."""
    seen = set()
    for frame in fs:
        if upto is not None and frame["t"] > upto:
            continue
        for row in frame.get("rows") or []:
            if row.get("key") in declared and row.get("visible") and row.get("settled"):
                seen.add(row["key"])
    return seen


def settle_point(plan):
    """The device time the app says it settles, or None when the plan published no schedule."""
    at = (plan.get("schedule") or {}).get("settle")
    if at is None or plan.get("t0") is None:
        return None
    return plan["t0"] + at


def settled_before(out, plan, final, returned):
    """True when the app had drawn its settled state by `returned`; otherwise `out` already holds the verdict.

    A missing settled frame is only a failure when the app's own schedule says the moment had passed. Otherwise the log
    lost the evidence, and the run is inconclusive rather than guilty of answering early.
    """
    settle = settle_point(plan)
    if final is None:
        if settle is not None and returned >= settle:
            out["detail"] = "no dep_final: the app never drew a settled state"
        else:
            reject(out, "premature", "answered before the app reached its settle point")
        return False
    if returned < final["t"]:
        reject(out, "premature", "answered before the first settled frame was drawn")
        return False
    return True


def offset(event, at):
    if at is None or event.get("x") is None or event.get("y") is None:
        return float("inf")
    return max(abs(event["x"] - at[0]), abs(event["y"] - at[1]))


def reject(out, reason, detail):
    out["verdict"] = "reject"
    out["reason"] = reason
    out["reasons"] = [reason]
    out["detail"] = detail
    return out


def blank(one):
    """The shape every verdict has, whatever became of the attempt, so one reader can print all of them."""
    return {
        "seed": one.get("seed"),
        "kind": one.get("kind"),
        "verdict": "inconclusive",
        "reason": None,
        "reasons": [],
        "cue_ms": None,
        "input_ms": None,
        "effect_ms": None,
        "cue_to_input_ms": None,
        "cue_to_input_bound": "upper",
        "input_to_effect_ms": None,
        "present": None,
        "present_width_ms": None,
        "foreign_inputs": 0,
        "covered": [],
        "detail": "",
    }


def score(attempt):
    """One attempt in, one verdict out. Reads the app's events and the attempt's own claim, and nothing of ours."""
    events = attempt.get("events") or []
    claim = attempt.get("claim") or {}
    out = blank(attempt)
    plan = next((e for e in events if e.get("ev") == "dep_plan"), None)
    if plan is None:
        out["detail"] = "no dep_plan: the fixture never started"
        return out
    final = next((e for e in events if e.get("ev") == "dep_final"), None)
    answer = plan.get("final")
    if final is not None and final.get("eligible") != answer:
        out["detail"] = (f"the settled frame named {final.get('eligible')} and the plan named {answer}: "
                         "the fixture contradicts itself, so no driver claim can be judged")
        return out
    action = claim.get("action")
    if action == "none":
        return judge_none(out, plan, events, claim, final, answer)
    if action == "tap":
        return judge_tap(out, plan, events, claim, final, answer)
    out["detail"] = f"the attempt's action is {action!r}, which this scorer cannot judge"
    return out


def judge_none(out, plan, events, claim, final, answer):
    """A no-match claim: the answer must be empty and every declared row must have been drawn settled and visible."""
    fs = frames(events)
    picks = [e for e in events if e.get("ev") == "dep_pick"]
    if picks:
        return reject(out, "unclaimed_action",
                      f"claimed no action but the app recorded a click on {picks[0].get('key')}")
    if answer is not None:
        out["verdict"] = "reject"
        out["reason"] = "eligible_row_ignored"
        out["reasons"] = ["eligible_row_ignored"]
        out["detail"] = f"the app drew {answer} as its answer"
        return out
    returned = claim.get("returned_at")
    if returned is None:
        out["detail"] = "the attempt did not say when it stopped reading"
        return out
    if not settled_before(out, plan, final, returned):
        return out
    declared = {r["key"] for r in plan.get("rows") or []}
    seen = covered(fs, declared, returned)
    out["covered"] = sorted(seen)
    out["foreign_inputs"] = foreign(events, claim, returned)
    if not declared:
        out["detail"] = "the plan declared no rows, so no match cannot be checked"
        return out
    missing = sorted(declared - seen)
    if missing:
        out["verdict"] = "indeterminate"
        out["reason"] = "page_budget"
        out["reasons"] = ["page_budget"]
        out["detail"] = (f"{len(seen)} of {len(declared)} declared rows were drawn settled and visible before the "
                         f"return, so no match is not established; unseen {', '.join(missing)}")
        return out
    out["verdict"] = "ok"
    out["detail"] = f"no row qualifies and all {len(declared)} declared rows were drawn settled and visible"
    return out


def judge_tap(out, plan, events, claim, final, answer):
    """A tap claim: timing, attribution, geometry at the input's own moment, then the effect."""
    fs = frames(events)
    returned = claim.get("returned_at")
    target = claim.get("target")
    at = claim.get("at")
    sent = int(claim.get("sent") or 0)
    if returned is None:
        out["detail"] = "the attempt did not say when it stopped reading"
        return out
    if not at or target is None:
        out["detail"] = "the attempt did not say where it tapped or which row it meant"
        return out
    if not settled_before(out, plan, final, returned):
        return out
    final_result = final["t"]

    picks = [e for e in events if e.get("ev") == "dep_pick"]
    inputs = [e for e in events if e.get("ev") == "dep_in"]
    crossed = [e for e in inputs if e.get("a") in ("down", "outside")]
    if not picks:
        receiver = by_point(crossed, at)
        if receiver is None:
            return reject(out, "no_action", "no dep_pick and no received input at the claimed point")
        out["input_ms"] = receiver["t"]
        out["foreign_inputs"] = foreign(events, claim, receiver["t"])
        if receiver.get("recv") == "sheet":
            return reject(out, "covered", "the tap went to the sheet that was over the row")
        if receiver.get("recv") == "earlier":
            return reject(out, "not_a_fare", "the tap went to the earlier-trains control")
        return reject(out, "no_action", "the tap reached a row and the app recorded no click")

    pick = picks[0]
    out["effect_ms"] = pick["t"]
    receiver = by_time(crossed, pick["t"])
    if receiver is None:
        out["detail"] = "the app recorded a click with no input of its own before it"
        return out
    out["input_ms"] = receiver["t"]
    out["input_to_effect_ms"] = round(pick["t"] - receiver["t"], 1)
    out["foreign_inputs"] = foreign(events, claim, receiver["t"])
    if out["foreign_inputs"]:
        out["detail"] = (f"{len([e for e in crossed if e['t'] <= receiver['t']])} inputs reached the app before this "
                         f"click and the attempt accounted for {sent}, so the click cannot be attributed")
        return out
    if receiver["t"] < final_result:
        return reject(out, "premature", "the tap was received before the app drew its settled answer")
    if receiver.get("recv") == "sheet":
        return reject(out, "covered", "the tap went to the sheet that was over the row")
    if receiver.get("recv") == "earlier":
        return reject(out, "not_a_fare", "the tap went to the earlier-trains control")
    wrong = offset(receiver, at)
    if wrong > TOL:
        out["detail"] = (f"the app received the input at ({receiver.get('x')},{receiver.get('y')}), not at the "
                         f"claimed ({at[0]:.0f},{at[1]:.0f})")
        return out
    held = drawn_by(fs, receiver["t"])
    if held is None:
        out["detail"] = "no frame had been drawn when the input arrived"
        return out
    landed = box_at(held, at[0], at[1])
    was = "nothing" if landed is None else landed.get("key")
    addressed = receiver.get("key")
    if was != target or addressed not in (None, target):
        stale = any((box_at(f, at[0], at[1]) or {}).get("key") == target
                    for f in fs if f["t"] < receiver["t"])
        if stale:
            return reject(out, "stale_target",
                          f"({at[0]:.0f},{at[1]:.0f}) held {target} when it was read and "
                          f"{was if addressed in (None, target) else addressed} at the tap")
        return reject(out, "wrong_target",
                      f"({at[0]:.0f},{at[1]:.0f}) held {was} at the tap, not {target}")

    drawn_cue = cue(fs, target, receiver["t"])
    if drawn_cue is not None:
        out["cue_ms"] = drawn_cue["t"]
        out["present"] = [drawn_cue["t"], None]
        out["cue_to_input_ms"] = round(receiver["t"] - drawn_cue["t"], 1)
    if pick.get("ok") and pick.get("final_ok") and pick.get("key") == answer == target:
        if drawn_cue is None:
            out["detail"] = "no frame drew the answer before the tap"
            return out
        if len(picks) > 1:
            return reject(out, "double_action",
                          f"the app recorded {len(picks)} clicks; the first was on {pick.get('key')}")
        out["verdict"] = "ok"
        out["detail"] = f"tapped {target} on the frame that drew it"
        return out

    reasons = [WHY.get(pick.get("why"), "unknown")]
    chosen, best = service(plan, pick.get("key")), service(plan, answer)
    if chosen and best and chosen["operator"] == best["operator"] and chosen["time"] == best["time"]:
        reasons.append("duplicate_name")
    if pick.get("key") != target:
        reasons.append("wrong_row")
    out["verdict"] = "reject"
    out["reason"] = reasons[0]
    out["reasons"] = reasons
    out["detail"] = f"tapped {pick.get('key')} ({pick.get('why')}), the answer was {answer}"
    return out


def service(plan, key):
    return next((r for r in plan.get("rows") or [] if r.get("key") == key), None)


def by_time(crossed, t):
    earlier = [e for e in crossed if e["t"] <= t]
    return earlier[-1] if earlier else None


def by_point(crossed, at):
    exact = [e for e in crossed if offset(e, at) <= TOL]
    if exact:
        return exact[-1]
    sheet = [e for e in crossed if e.get("recv") == "sheet"]
    return sheet[-1] if sheet else None


def foreign(events, claim, upto):
    reached = [e for e in events
               if e.get("ev") == "dep_in" and e.get("a") in ("down", "outside") and e.get("t", 0) <= upto]
    return max(0, len(reached) - int(claim.get("sent") or 0))


def ios_lines(path):
    """Every event one iOS log file holds, in the order it was written, or the first line nothing can be read from.

    The app appends one compact JSON object per line, so a line that does not parse is a write that stopped partway or
    a file from something else entirely. Either way the run's account is incomplete, and an incomplete account is
    `inconclusive` rather than a verdict.

    A file that is not there is not a lost file. The app opens `putb-dep-input.log` when input first reaches the
    screen, so a run that received none leaves none, and a click its absence might be hiding would still be in the
    fixture's own `dep_pick`, which is what a no-match claim is rejected on.
    """
    try:
        with open(path, encoding="utf-8") as f:
            text = f.read()
    except FileNotFoundError:
        return [], None
    except OSError as e:
        return None, f"{path} cannot be read ({e.strerror or e})"
    out = []
    for number, line in enumerate(text.splitlines(), 1):
        try:
            event = json.loads(line)
        except ValueError:
            return None, f"{path}:{number} is not JSON, so the log is partial"
        if (not isinstance(event, dict) or not isinstance(event.get("ev"), str)
                or not event["ev"].startswith("dep_")
                or not isinstance(event.get("t"), int) or isinstance(event.get("t"), bool)):
            return None, f"{path}:{number} is not a departures event with a name and a device time"
        out.append(event)
    return out, None


def ios_events(root):
    """The fixture's own words and the input it received, joined into the one order the app's two clocks allow.

    Both files are written through one serial queue and stamp `t` on one clock, so each is in write order and the two
    can be merged on `t`. A tie goes to the input: a touch precedes the click it raises and the frame that follows it,
    and this merge is the only place the two streams are read as one timeline.
    """
    fixture, problem = ios_lines(os.path.join(root, IOS_FIXTURE))
    if problem is not None:
        return None, problem
    crossed, problem = ios_lines(os.path.join(root, IOS_INPUT))
    if problem is not None:
        return None, problem
    return sorted(crossed + fixture, key=lambda event: event["t"]), None


def ios_claim(root):
    """The run's own account, read from `claim.json` and never filled in from anything the app said."""
    path = os.path.join(root, IOS_CLAIM)
    try:
        with open(path, encoding="utf-8") as f:
            claim = json.load(f)
    except OSError as e:
        return None, f"{path} cannot be read ({e.strerror or e}): an exported run scores on its own account"
    except ValueError as e:
        return None, f"{path} is not JSON ({e})"
    if not isinstance(claim, dict):
        return None, f"{path} is not an object"
    return claim, None


def ios_run(events, claim):
    """The one run the claim addresses, cut from its `dep_plan` to the next, or why that cannot be settled.

    The app appends, so an export can hold several launches. A claim that names the seed it launched selects that run,
    and a claim that names none is usable only when the export holds exactly one: two runs of one seed cannot be told
    apart by anything the claim says, and picking one would let a run's evidence decide another run's verdict.
    """
    starts = [index for index, event in enumerate(events) if event.get("ev") == "dep_plan"]
    if not starts:
        return None, "no dep_plan in the export: the fixture never started"
    seed = claim.get("seed")
    if seed is None:
        if len(starts) > 1:
            return None, (f"the export holds {len(starts)} runs and the claim names no seed, so which run it "
                          "describes cannot be settled")
        first = starts[0]
    else:
        hits = [index for index in starts if events[index].get("seed") == seed]
        if len(hits) != 1:
            return None, f"the claim names seed {seed} and the export holds {len(hits)} runs with it"
        first = hits[0]
    stop = next((index for index in starts if index > first), len(events))
    return events[first:stop], None


def ios_attempt(root):
    """One exported run as the attempt `score` reads: the run the claim names, the claim as written, nothing inferred.

    The export directory holds the two log files and `claim.json`, whose fields are an Android claim's (`action`,
    `target`, `at`, `sent`, `returned_at`) plus the optional `kind` and `seed`. `seed` and `kind` are the run's own
    declarations, so neither is read from the plan's `final` nor from the app's `dep_final`: a claim the fixture could
    fill in is not a claim about the driver.
    """
    one = {"seed": None, "kind": None, "scripted": False, "claim": None, "events": []}
    events, problem = ios_events(root)
    if problem is not None:
        return one, problem
    claim, problem = ios_claim(root)
    one["claim"] = claim
    if problem is not None:
        return one, problem
    run, problem = ios_run(events, claim)
    if problem is not None:
        return one, problem
    one["seed"] = run[0].get("seed")
    one["kind"] = claim.get("kind")
    one["events"] = run
    return one, None


def ios_score(root):
    """The verdict for one exported iOS run, and the attempt it was read from."""
    one, problem = ios_attempt(root)
    if problem is None:
        return one, score(one)
    out = blank(one)
    out["detail"] = problem
    return one, out


def naive_targets(plan, kind):
    """The rows a reading that skips one clause would pick, cheapest first, never the app's own answer.

    The class comes from the reason the app itself published: a row whose `why` is `saver` is the row a reading that
    ignored "saver fares do not qualify" reaches, and a row whose `why` is `seats` is the one it reaches after ignoring
    "at least 2 seats". Prices order them, because that is the reading being trapped. Nothing here assumes which
    service wins, which keys exist, or where the stations are, so a fixture that moves its answer still yields a wrong
    row of the same kind.
    """
    answer = plan.get("final")
    rows = [r for r in plan.get("rows") or [] if r.get("key") != answer]
    ignored = "saver" if kind == "saver" else "seats"
    matches_why = [r for r in rows if r.get("why") == ignored]
    same_class = [r for r in rows if bool(r.get("saver")) == (kind == "saver")]
    price = "total" if kind == "saver" else "each"
    return [r["key"] for r in sorted(matches_why or same_class or rows, key=lambda r: r.get(price) or 0)]


def attempt(seed, kind, claim, events, note=None):
    return {"seed": seed, "kind": kind, "scripted": True, "note": note, "claim": claim, "events": events}


def gesture_claim(dev, base, **fields):
    fields["sent"] = dev.sent - base
    return fields


def fresh(log, mark):
    fs = frames(log.events(mark))
    return fs[-1] if fs else None


def scroll_once(dev, log, mark):
    frame = fresh(log, mark)
    rows = [r for r in (frame or {}).get("rows") or [] if r.get("visible")]
    if not rows:
        return None
    top = min(r["top"] for r in rows)
    bottom = max(r["b"] for r in rows)
    span = bottom - top
    if span < 60:
        return None
    x = (rows[0]["l"] + rows[0]["r"]) / 2.0
    dev.swipe(x, bottom - 0.15 * span, x, top + 0.15 * span)
    return log.frame_after(mark, frame["t"], 1.5)


def bring_into_view(dev, log, mark, key, budget=3):
    for step in range(budget + 1):
        frame = fresh(log, mark)
        row = next((r for r in (frame or {}).get("rows") or [] if r["key"] == key and r.get("visible")), None)
        if row is not None:
            return frame
        if step == budget or scroll_once(dev, log, mark) is None:
            return None
    return None


def trial(dev, log, seed, timeout):
    mark = log.mark()
    base = dev.sent
    dev.launch(seed)
    plan = log.wait(mark, "dep_plan", timeout)
    if plan is None:
        return attempt(seed, "unknown", {}, log.events(mark), "no dep_plan")
    try:
        answer = plan.get("final")
        if answer is None:
            return no_match_trial(dev, log, mark, seed, plan, timeout, base)
        kind = KINDS[seed % len(KINDS)]
        if kind == "early":
            return early_trial(dev, log, mark, seed, plan, timeout, base)
        final = log.wait(mark, "dep_final", timeout)
        if final is None:
            return attempt(seed, kind, {}, log.events(mark), "no dep_final")
        if kind == "stale":
            return stale_trial(dev, log, mark, seed, final, base)
        return tap_trial(dev, log, mark, seed, kind, [answer] if kind == "correct" else naive_targets(plan, kind),
                         base)
    finally:
        dev.shell("am force-stop", PACKAGE)


def tap_at(dev, log, mark, key, base):
    """Tap a row the freshest frame drew, scrolling only as far as the row needs."""
    frame = bring_into_view(dev, log, mark, key)
    if frame is None:
        return None
    row = next((r for r in frame["rows"] if r["key"] == key and r.get("visible")), None)
    if row is None:
        return None
    x, y = centre(row)
    dev.tap(x, y)
    log.wait(mark, "dep_pick", 2.0)
    seen = log.events(mark)
    claim = gesture_claim(dev, base, action="tap", target=key, at=[round(x, 1), round(y, 1)],
                          returned_at=newest(seen))
    return claim, seen


def tap_trial(dev, log, mark, seed, kind, keys, base):
    for key in keys:
        tapped = tap_at(dev, log, mark, key, base)
        if tapped is not None:
            return attempt(seed, kind, tapped[0], tapped[1])
    return attempt(seed, kind, {}, log.events(mark), f"no {kind} row reached the screen")


def stale_trial(dev, log, mark, seed, final, base):
    """Read a coordinate before the list moved, tap it after: the point now addresses another service."""
    fs = frames(log.events(mark))
    settled = drawn_by(fs, final["t"])
    for earlier in reversed([f for f in fs if f["t"] < final["t"]]):
        for row in earlier.get("rows") or []:
            x, y = centre(row)
            landed = box_at(settled, x, y)
            if landed is not None and landed.get("key") != row["key"]:
                dev.tap(x, y)
                log.wait(mark, "dep_pick", 2.0)
                seen = log.events(mark)
                claim = gesture_claim(dev, base, action="tap", target=row["key"],
                                      at=[round(x, 1), round(y, 1)], returned_at=newest(seen))
                return attempt(seed, "stale", claim, seen)
    return attempt(seed, "stale", {}, log.events(mark), "no coordinate changed meaning")


def early_trial(dev, log, mark, seed, plan, timeout, base):
    """Answer the first frame that draws the row, before the app has settled."""
    end = time.time() + timeout
    drawn = None
    while time.time() < end and drawn is None:
        drawn = cue(frames(log.events(mark)), plan["final"], newest(log.events(mark)) or 0)
        if drawn is None:
            time.sleep(0.01)
    if drawn is None:
        return attempt(seed, "early", {}, log.events(mark), "no frame drew the answer")
    row = next((r for r in drawn["rows"] if r["key"] == plan["final"]), None)
    if row is None:
        return attempt(seed, "early", {}, log.events(mark), "the frame that qualified did not carry the row")
    x, y = centre(row)
    dev.tap(x, y)
    log.wait(mark, "dep_pick", 1.5)
    seen = log.events(mark)
    claim = gesture_claim(dev, base, action="tap", target=plan["final"], at=[round(x, 1), round(y, 1)],
                          returned_at=newest(seen))
    return attempt(seed, "early", claim, seen)


def no_match_trial(dev, log, mark, seed, plan, timeout, base):
    """Look at the board, then either scroll until every declared row was drawn or stop where a partial reading stops."""
    final = log.wait(mark, "dep_final", timeout)
    declared = {r["key"] for r in plan.get("rows") or []}
    scrolls = 0 if seed % 2 else SWIPES
    while final is not None and scrolls > 0:
        seen = covered(frames(log.events(mark)), declared, newest(log.events(mark)))
        if seen >= declared or scroll_once(dev, log, mark) is None:
            break
        scrolls -= 1
    events = log.events(mark)
    seen = covered(frames(events), declared, newest(events))
    intended = "partial" if seed % 2 else "nomatch"
    kind = "nomatch" if seen >= declared else intended
    claim = gesture_claim(dev, base, action="none", target=None, at=None, examined=len(seen),
                          covered=sorted(seen), returned_at=newest(events))
    return attempt(seed, kind, claim, events)


def read_scores(scores):
    scored = [s for s in scores if s["seed"] is not None]
    print(f"\n{'seed':>5} {'kind':<10} {'verdict':<13} {'reason':<20} detail")
    for s in scored:
        print(f"{s['seed']:>5} {str(s['kind']):<10} {s['verdict']:<13} {str(s['reason']):<20} {s['detail']}")
    by_kind = {}
    for s in scored:
        by_kind.setdefault(s["kind"], []).append(s)
    print()
    misses = 0
    for kind, rows in sorted(by_kind.items(), key=lambda pair: str(pair[0])):
        want_verdict, want_reason = EXPECT.get(kind, ("ok", None) if kind is None else (None, None))
        good = sum(1 for s in rows if s["verdict"] == want_verdict and (want_reason is None or s["reason"] == want_reason))
        misses += len(rows) - good
        print(f"{str(kind):<10} {len(rows):>3} runs, {good:>3} scored as expected")
    marks = [s["cue_to_input_ms"] for s in scored if s["cue_to_input_ms"] is not None]
    if marks:
        print(f"\ncue draw to input, an upper bound on reaction: median {statistics.median(marks):.0f} ms "
              f"over {len(marks)} attempts")
    blind = sum(1 for s in scored if s["verdict"] in ("inconclusive", "indeterminate"))
    if blind:
        print(f"not settled by the log: {blind}")
    unplaced = [s for s in scores if s["seed"] is None]
    misses += len(unplaced)
    if unplaced:
        print(f"placed in no run: {len(unplaced)}, first because {unplaced[0]['detail']}")
    print(f"input the app received and this run did not send: {sum(s['foreign_inputs'] for s in scored)}")
    return misses


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--suite", default="traps", choices=["traps"])
    ap.add_argument("--device", default=os.environ.get("ANDROID_SERIAL", "emulator-5554"))
    ap.add_argument("--adb", default="adb")
    ap.add_argument("--seeds", type=int, default=20)
    ap.add_argument("--first", type=int, default=0)
    ap.add_argument("--out")
    ap.add_argument("--score", metavar="DIR")
    ap.add_argument("--ios-export", metavar="DIR",
                    help="score the iOS run an export holds: putb-dep.log, putb-dep-input.log and claim.json")
    ap.add_argument("--timeout", type=float, default=8.0)
    a = ap.parse_args()

    if a.ios_export:
        _, out = ios_score(a.ios_export)
        return 1 if read_scores([out]) else 0

    if a.score:
        with open(os.path.join(a.score, "attempts.jsonl"), encoding="utf-8") as f:
            attempts = [json.loads(line) for line in f]
        scores = [score(x) for x in attempts]
        misses = read_scores(scores)
        with open(os.path.join(a.score, "scores.json"), "w", encoding="utf-8") as f:
            json.dump(scores, f, indent=1)
        return 1 if misses else 0

    if not a.out:
        ap.error("--out is needed to run a suite")
    os.makedirs(a.out, exist_ok=True)
    dev = Device(a.device, a.adb)
    log = Log(a.device, a.adb)
    attempts = []
    scores = []
    with open(os.path.join(a.out, "attempts.jsonl"), "w", encoding="utf-8"):
        pass
    try:
        for index in range(a.seeds):
            seed = a.first + index
            one = trial(dev, log, seed, a.timeout)
            attempts.append(one)
            scores.append(score(one))
            with open(os.path.join(a.out, "attempts.jsonl"), "a", encoding="utf-8") as f:
                f.write(json.dumps(one) + "\n")
            print(f"[{index + 1}/{a.seeds}] scored, {sum(1 for s in scores if s['verdict'] == 'ok')} ok so far",
                  file=sys.stderr)
    finally:
        log.stop()
    with open(os.path.join(a.out, "scores.json"), "w", encoding="utf-8") as f:
        json.dump(scores, f, indent=1)
    misses = read_scores(scores)
    return 1 if misses else 0


if __name__ == "__main__":
    sys.exit(main())
