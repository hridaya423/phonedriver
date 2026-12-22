# One recorded iOS export, cut down

These are the two files `Departures.swift` wrote in the app's `Documents` during one seeded launch of the departures
board on a Simulator (`seed 4`, trap 0, `de_DE`) and one tap a person made. `putb-dep.log` keeps eight of that run's
707 lines and `putb-dep-input.log` its one line, both copied byte for byte in the order the app wrote them.

| line | event | `t` | why it is here |
|---:|---|---:|---|
| 1 | `dep_bind` `s6` → `v6` | 75975358 | the row's slot before the list moved |
| 2 | `dep_plan` | 75975358 | the run's start, the rule it asks about and the rows it declares |
| 3 | `dep_frame` | 75975468 | the first frame: every fare a placeholder, nothing settled |
| 4 | `dep_bind` `s6` → `v4` | 75975972 | the same row, now in another slot |
| 5 | `dep_reorder` | 75975972 | what moved it (`at 5 with 3`) |
| 6 | `dep_final` | 75977300 | the first frame that drew the settled answer |
| 7 | `dep_frame` | 76029217 | the frame that was up when the touch arrived |
| 8 | `dep_pick` | 76029315 | the click that touch raised |
| — | `dep_in` (input file) | 76029230 | the touch, at (147, 531) |

Lines 1 and 2, and lines 4 and 5, share a millisecond, which is how one serial queue writes a bind and the event that
called it. Line 7 is 13 ms before the touch and line 8 is 85 ms after it, both on the app's own clock, so neither is a
reaction time.

The rest of the run is not here and nothing in the reader needs it: 682 of the 684 frames, fourteen of the sixteen
binds, `dep_sellout`, `dep_shift` and `dep_ready`.

There is no `claim.json`, because the run left none: the tap was made by hand, and what it was for sits in the notes
of the session that made it, not in anything the exporter could read. `test_reaction.py`'s
`test_the_run_it_left_is_not_scored_without_its_own_account` is what holds the reader to that, and nothing here fills
the field in from the plan's `final` or the app's `dep_final`.

No machine, device, build, account or person is named in either file. `t` is the app's `mach_absolute_time` in
milliseconds as written; nothing was rebased, rounded or filled in.
