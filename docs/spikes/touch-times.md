# What a React Native list receives from a drag (D310)

Asked: why does one `scroll down` on the React Native testbed's list move on or back after the lift, when the native list never coasts and Android's own `input motionevent` drag never moves it after the lift? Emulator API 37 on win-pc, 2026-11-30. The spike code (a copy of the testbed whose `MainActivity` logs every `MotionEvent` it is given, and copies of the agent jar) was never committed and is deleted.

## The two streams

The same drag both ways: down at y 1848, ten moves 116 px apart to 690, held, the lift. Each line is one event as the app received it: action, event time, down time, the event's own y, and the historical samples batched into it (time:y). Fields that were the same on every event of both streams: source 4098 (touchscreen), tool type 1 (finger), device id −1, pressure 1 (0 at the lift), size 1, flags 0, button state 0.

**Ours, run 11, coasted back** (the list was at 3,641 dp at the down, 4,038 at the lift, came to rest at 3,499):

| action | event time | down time | y | historical |
|---|---|---|---|---|
| DOWN | 19051922 | 19051922 | 1848 | |
| MOVE | 19051950 | 19051922 | 1732 | |
| MOVE | 19051983 | 19051922 | 1616 | |
| MOVE | 19052027 | 19051922 | 1456 | 015:1501 |
| MOVE | 19052060 | 19051922 | 1223 | 047:1385 049:1269 |
| MOVE | 19052310 | 19051922 | 690 | 079:1153 111:1037 **247:922 248:806 249:690 250:690 251:690 254:690** 278:690 |
| UP | 19052325 | 19051922 | 690 | |

**Ours, run 2, did not move after the lift** (579 dp at the down, 976 at the lift and at rest): the same moves 14 to 33 ms apart from the first to the last (`316:1269 349:1153 369:1037 397:922 429:806 443:690 …`).

**System `input motionevent`, run 2, did not move after the lift** (2,603 dp at the down, 3,000 at the lift and at rest):

| action | event time | down time | y |
|---|---|---|---|
| DOWN | 19145660 | 19145660 | 1848 |
| MOVE | 19145697 | 19145697 | 1732 |
| MOVE | 19145785 | 19145785 | 1616 |
| MOVE | 19145861 | 19145861 | 1501 |
| MOVE | 19145988 | 19145988 | 1385 |
| MOVE ×6 | 19146500 to 19147437 | each its own | 1269 to 690 |
| MOVE ×3 | 19147857 to 19148478 | each its own | 690 |
| UP | 19148710 | 19148710 | 690 |

## What differs

- **Spacing.** After a stall of 136 ms in run 11 the agent sent the three late moves and the first hold samples 1 ms apart, each stamped when it was sent (`SystemClock.uptimeMillis()`): 232 px in 2 ms. The system's events are 37 to 512 ms apart and never bunch, because `input` runs one process per event.
- **Down time.** The system gives each event its own down time; ours keep the DOWN's, as a finger does. The list did not move after any of the system's drags, so this is not what makes it move.
- **Nothing else.** Source, tool, device, pressure, size, flags and buttons are the same.

Counted: our drag, 5 of 20 moved after the lift; none jumped. The system's drag, 0 of 60 (the script counted one more, an artifact of its reading, not a move after the lift).

**A coast and a jump are not the same thing.** A coast is the list moving on or back a few rows after the lift (run 11: back 539 dp, about 10 rows; the screen showed rows 62 to 75). A jump is a move of a hundred rows or to the top with no drag of that size: the D310 measurement had four (to the top twice, 93 rows back, 119 forward), the touch-log runs none, none with the system's drag.

## The spike

A copy of the agent that stamps each event at the down time plus its planned offset (capped at the present), against the agent as it was, in turn on emulator-5558 at guest load 4.1 to 5.0, 30 plain `scroll down` each, measured from the app's log as the move after the lift:

| agent | moved more than a row after the lift | moves (dp) |
|---|---|---|
| as it was | 5 of 30 | 1004, −898, −111, −93, −2609 |
| planned times | 0 of 30 | |

The fix (D310) is the planned-times copy.

## Same guest, the fix and the spike's copy

On emulator-5554 (guest load 3.8 to 5.6), 30 drags with the agent that capped each time at the present and 30 with the spike's copy, both logged by the same touch-log build. In all 60, every raw sample the app received lies on the planned 25 ms grid from the down, and the lift comes 400 ms after it: the cap never took effect, and the two agents sent the same stream. The list still moved after the lift in 4 of the first 30 (+522, +41, −93, −93 dp) and 1 of the second (−93). With the same stream, that difference is chance, not code. The fix's run 9 rested 899 dp past where its drag began, twice the finger's 441 dp, though its stream matches the still run before it.

## What moves the list after the lift

A copy of the testbed whose activity logs each change of a `ScrollView`'s offset with the stack that made it, 30 drags with the agent that restarts its plan at the real down. One moved after the lift (−87 dp; the reply's first row, Row 69, is where the list came to rest). Every change while the finger was down came from `ScrollView.onTouchEvent`. The two after the lift came from `ScrollView.computeScroll`, `overScrollBy` and `onOverScrolled` (−31 px, then −198 px): Android's own `ScrollView` flinging, which React Native's `ReactScrollView` extends. No change came from a Fabric state update or a `scrollTo` from JavaScript. The app handled that lift 453 ms after its event time, and drew about every 350 ms after it: the app's main thread was starved.

React Native 0.88.1's `VelocityHelper` adds the lift to its tracker before it reads the velocity, so its `onScrollEndDrag` velocity can read 0 while `ScrollView`, which reads its own tracker before adding the lift, flings.

## The tracker at the lift

A copy of the testbed whose activity reads `ScrollView`'s own velocity tracker just before the lift reaches it, and the fling it starts just after, on a healthy emulator-5554 (surfaceflinger, the composer, the software codec and the Bluetooth HAL each under 20 % at rest). In every drag that flung, the tracker read −4,639.5 px/s, which is 116 px in 25 ms, the speed of the drag's last moves; the fling started at 4,639 px/s and carried the list 522 dp (1,370 px). One rule gave the tracker's reading in 15 of 15 drags to a tenth of a pixel a second (−4,639.5, −1,075.4, +1,723.4 and 0): drop every sample after the first point the app's input consumer resampled once the finger stopped, then fit a quadratic over the last 100 ms. The tracker drops a sample at the same place as the one before it once a resampled point is in its history, so the held samples, all at one place, never reached it, and it kept the speed of the moves. An app that draws often resamples often, which is why the healthy guest flung more than the slow one.

## The spike: held samples that move

Three agents in turn on the same guest, 03:48 to 03:59 UTC on 2026-12-01, 30 plain `scroll down` each:

| held samples | moved after the lift | tracker at the lift (px/s) |
|---|---|---|
| at one place (the agent as it was) | 24 of 30, 17 of them more than a row | −4,639 in 17, −1,075 in 7, 0 in 6 |
| half a pixel back and forth | 0 of 30 | −23 in all 30 |
| the moves eased into the stop | 18 of 30 | 0 to 2,678 |

With the samples half a pixel apart, the input consumer still resampled a point after the stop in 23 of the 30 drags, and the tracker still read −23 px/s every time: the samples it dropped were the ones at the same place, not the resampled ones. Easing leaves the held samples at one place, so the tracker keeps whatever the last moves' speed was. The fix (D310) is the half pixel, made in `map::gesture_request` for a scroll only, as D300 does on the Simulator; the last move before the lift and the lift itself are on the held point.

## A drag's held end

`drag` presses 400 ms, moves for 400 ms and holds 100 ms before the lift. Its exact path sent as a `gesture` on emulator-5562, 10 each on the React Native list:

| drop hold | moved after the lift | past a row | tracker at the lift (px/s) |
|---|---|---|---|
| 100 ms at one place (as built) | 9 of 10 | 8 (+194 dp each) | −2,625 in 8, 0 in 1, +1,010 in 1 |
| 100 ms, ±1 px back and forth | 0 of 10 | 0 | −8 in all 10 |
| 150 ms at one place | 7 of 10 | 4 | −2,625 in 4, 0 in 3, +1,181 in 2, +1,010 in 1 |
| 150 ms, ±1 px back and forth | 0 of 10 | 0 | +15 in all 10 |

−2,625 px/s is 105 px in 40 ms, the speed of the drag's moves: the same tracker as the scroll's. A longer hold at one place does not help; the moving samples do. The fix wiggles a held sample only once the finger has moved, so the pick-up is untouched.

## On a phone at 90 or 120 Hz

Not measured. The same reasoning holds and points the same way: a phone that draws at 90 or 120 Hz resamples more often than an emulator at 60, so a scroll whose held samples sat at one place would fling more often there. To check a build, run plain `scroll down` on a React Native list (the testbed's `List` tab) and read, per drag, where the list was at the lift and where it came to rest (`lift` and `scroll` in the testbed's log); a rest more than a row past the lift is a fling. The build before this fix should fling in most drags, and this one in none.
