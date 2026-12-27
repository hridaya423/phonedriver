# Speed, phonedriver against adb and phone-harness

The README chart comes from the run of 2026-12-05 with phonedriver 0.2.0. The runs of 2026-11-11 (0.1.1) and 2026-11-07 (0.1.0), which the chart showed before, are kept below.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../../.github/assets/speed-dark.svg">
    <img alt="Up to 204 times faster than adb. phonedriver against adb and phone-harness, Android 17 emulator (API 37), p50 of 50 runs. UI tree, 1,000-row list: phonedriver 8.3 ms, adb 2,047.4 ms, phone-harness 2,133.2 ms; 247 times faster than adb, 257 times faster than phone-harness. UI tree, Settings: phonedriver 28.3 ms, adb 2,076.5 ms, phone-harness 2,173.7 ms; 73 times faster than adb, 77 times faster than phone-harness. Screenshot: phonedriver 5.2 ms, adb 229.5 ms, phone-harness 272.4 ms; 44 times faster than adb, 52 times faster than phone-harness. Type 100 characters: phonedriver 106.0 ms, adb 3,040.4 ms, phone-harness 3,202.2 ms; 29 times faster than adb, 30 times faster than phone-harness. Tap, then what changed: phonedriver 573.5 ms, adb 2,234.4 ms, phone-harness has no equivalent; 3.9 times faster than adb. Tap, back to back: phonedriver 26.9 ms, adb 96.8 ms, phone-harness 113.8 ms; 3.6 times faster than adb, 4.2 times faster than phone-harness. Tap, 1.5 s apart: phonedriver 32.5 ms, adb 61.8 ms, phone-harness 181.8 ms; 1.9 times faster than adb, 5.6 times faster than phone-harness." src="../../.github/assets/speed-light.svg" width="100%">
  </picture>
</p>

The bar is p50 and the tick is p95. The headline chart in the README uses four of these seven rows.

## The current run (2026-12-05)

phonedriver 0.2.0, built in release mode on the host (rustc 1.99.1) from main `5ccedf1d`; the screenshot row is from the commit that carries D1185, see below. Same host (`win-ts`), same emulator image (`google/sdk_gphone64_x86_64/emu64xa:17/CE2A.260420.051.A3/16571990:userdebug/dev-keys`, 1080x2424 at 420 dpi, `-gpu swangle_indirect`, software rendering), same phone-harness 0.3.3 and adb 37.0.1, same script as the runs below with one change to the two tree rows, described next. One pass, 10:19 to 11:00 UTC, and the screenshot row again at 12:37 UTC. Raw samples: `docs/bench/data/speed-2026-12-05/`, the screenshot row's in `screenshot-pass/`.

Headline: reading a 1,000-row list is 204x faster than adb. The p50s are 8.3 ms against 2,047.4 ms, a ratio of 247.0, with a 95% CI of 204.5 to 268.2. The lower bound is below 90% of the p50 ratio, so by the rule in Method the lower bound is the headline. The chart shows the p50 ratio. On 11 November the same read took 12.7 ms against 2,163.7 ms (170x).

**What changed in the script.** Since 0.2.0 a read of a screen that has not changed is answered from the last walk (D635), so the old tree row would have set a remembered answer against adb's full dump. The `phonedriver` row now runs `shell true`, untimed, before every read. It changes nothing on screen and counts as a call that can act, and a read after such a call walks the tree again (D640). That is the read an agent makes. The read with nothing done in between is its own row, `phonedriver, unchanged screen`, which is what the `phonedriver` row measured through 0.1.x. The screen was the same before and after both tree rows (`screen_same_after` in `meta.json`).

What to know about this run:

- **Host load.** `Processor(_Total)` averaged 13% over 15 s before the start, with no compiler running. The 5-second readings before and after each row average 4 to 17%, except three: 33% before the screenshot row, 38% after the tap-and-diff row and 43% before the Settings row. A check 30 minutes into the run found 35% with no compiler running, so those readings are the emulator and the three tools at work. Every reading is in `meta.json`. Another project's build started 82 s after the last sample.
- **Emulator.** Booted 13 minutes before the first sample, the system image read from an SSD. Guest load average 0.08 at the start and 1.70 at the end. `emulator-5570` was also running, idle.
- **One pass.** The 11 November run measured the tree rows twice and used the lower pass. A second pass of the tree rows was not possible here: the host was busy again by the time the first ended.
- **Screenshot was measured twice, and the second is the row.** In the first pass a screenshot took 19.4 ms, where the 11 November run had 9.1 ms: since 0.1.5 a screenshot waits for a mark in the video stream (D74), and the helper on the phone noticed the request only at its next look, 10 to 20 ms apart. That was a regression, and D1185 removes the wait when the encoder is not behind. With that commit's build the row was run again, alone: 5.2 ms against adb's 229.5 ms, 44.3x, interval 35.9 to 50.5, so the headline is 35x by the lower-bound rule. Host load around it averaged 16% and 18% (highest reading 35%), with no compiler running and four other emulators up. Before the rerun, 20 screenshots taken right after taps that change the screen, and 20 taken 600 ms after a tap that was not waited for, all showed the new screen. The first pass's row is kept in the table as `screenshot (first pass)`.
- **The unchanged-screen read is not the headline.** On the list it took 7.6 ms against 8.3 ms for the read after an act, so the two rows nearly agree. On Settings it is bimodal: 19 of 50 reads came back in under 5 ms, answered from the last walk, and 29 took 15 ms or more, a new walk, because Settings redraws itself in runs. Its p50 of 16.9 ms falls between the two.
- **Taps.** phonedriver's times moved little (26.9 ms back to back, was 38.5; 32.5 ms paced, was 28.7). adb's fell further on the quieter host (96.8 ms, was 170.5; 61.8 ms, was 69.4), so the ratios are lower: 3.6x and 1.9x. Tap, then what changed is 3.9x (573.5 ms against 2,234.4 ms), where it was 4.8x (514.0 ms against 2,477.2 ms). That one is a loss: side by side in one sitting, 0.2.0 took about 50 ms longer than 0.1.8 (582 ms against 525 ms, 20 taps each), and the cause was not found.
- **Typing** is 28.7x (106.0 ms against 3,040.4 ms), interval 26.3 to 31.1, up from 23.0x.
- **Cold start** is 2.3x: 932.6 ms against 2,102.4 ms, where 0.1.1 took 1,176.0 ms.
- **Tap, device side** is in the table and in no claim. phonedriver's p50 is 4.4 ms, the clock offset is good to about 2 ms (round trip 3.5 ms), and the interval on the ratio runs from 4.2 to 15.0.

| op | tool | n | p50 ms | p95 ms |
|---|---|---|---|---|
| tap | phonedriver | 50 | 26.9 | 209.9 |
| tap | phone-harness | 50 | 113.8 | 244.5 |
| tap | adb | 50 | 96.8 | 134.1 |
| tap, paced | phonedriver | 50 | 32.5 | 47.4 |
| tap, paced | phone-harness | 50 | 181.8 | 1043.0 |
| tap, paced | adb | 50 | 61.8 | 377.1 |
| screenshot | phonedriver | 50 | 5.2 | 8.1 |
| screenshot | phone-harness | 50 | 272.4 | 301.7 |
| screenshot | adb | 50 | 229.5 | 248.9 |
| tap, device side | phonedriver | 50 | 4.4 | 16.7 |
| tap, device side | phone-harness | 50 | 34.6 | 108.7 |
| tap, device side | adb | 50 | 28.1 | 40.0 |
| tap, then what changed | phonedriver | 50 | 573.5 | 704.2 |
| tap, then what changed | adb | 50 | 2234.4 | 2325.7 |
| tree, Settings | phonedriver | 50 | 28.3 | 56.4 |
| tree, Settings | phone-harness | 50 | 2173.7 | 2289.2 |
| tree, Settings | adb | 50 | 2076.5 | 2162.8 |
| tree, Settings | phonedriver, unchanged screen | 50 | 16.9 | 35.3 |
| tree, Settings | phonedriver, settled | 50 | 2.9 | 45.0 |
| tree, list | phonedriver | 50 | 8.3 | 16.2 |
| tree, list | phone-harness | 50 | 2133.2 | 2223.7 |
| tree, list | adb | 50 | 2047.4 | 2129.1 |
| tree, list | phonedriver, unchanged screen | 50 | 7.6 | 16.3 |
| tree, list | phonedriver, settled | 50 | 7.4 | 14.7 |
| type 100 characters | phonedriver | 50 | 106.0 | 176.8 |
| type 100 characters | phone-harness | 50 | 3202.2 | 3650.7 |
| type 100 characters | adb | 50 | 3040.4 | 3445.7 |
| type 100 characters | phonedriver, mixed Unicode | 50 | 113.8 | 167.6 |
| cold start, first screen read | phonedriver | 10 | 932.6 | 1026.9 |
| cold start, first screen read | phone-harness | 10 | 2327.0 | 2386.7 |
| cold start, first screen read | adb | 10 | 2102.4 | 2131.0 |
| screenshot (first pass) | phonedriver | 50 | 19.4 | 27.8 |
| screenshot (first pass) | phone-harness | 50 | 251.3 | 312.0 |
| screenshot (first pass) | adb | 50 | 223.9 | 260.8 |

| op | adb / phonedriver (p50) | 95% CI | phone-harness / phonedriver (p50) | 95% CI |
|---|---|---|---|---|
| tap | 3.6x | 2.7 to 4.3 | 4.2x | 3.1 to 4.9 |
| tap, paced | 1.9x | 1.7 to 2.1 | 5.6x | 5.0 to 6.3 |
| screenshot | 44.3x | 35.9 to 50.5 | 52.6x | 41.6 to 59.1 |
| tap, device side | 6.4x | 4.2 to 15.0 | 7.9x | 5.0 to 19.3 |
| tap, then what changed | 3.9x | 3.7 to 4.1 | not supported |  |
| tree, Settings | 73.5x | 65.8 to 88.0 | 76.9x | 68.9 to 92.2 |
| tree, list | 247.0x | 204.5 to 268.2 | 257.4x | 212.5 to 279.6 |
| type 100 characters | 28.7x | 26.3 to 31.1 | 30.2x | 28.0 to 32.3 |
| cold start, first screen read | 2.3x | 2.2 to 2.3 | 2.5x | 2.4 to 2.6 |
| screenshot (first pass) | 11.5x | 11.0 to 14.7 | 12.9x | 12.5 to 16.3 |

## The run of 2026-12-26: 0.2.5 against 0.2.1

The README chart is not from this run: the machine is a different one. The 0.2.5 build is main at `e846dad1` before the version bump, so its `--version` says 0.2.1. The 0.2.1 build is the released Linux binary. Two cloud machines (8 cores, 16 GB) each ran Android 14 in a container (redroid) with nothing else on it. One ran 0.2.5 then 0.2.1, the other 0.2.1 then 0.2.5, about 45 minutes apart. 50 runs per operation, 10 for a cold start. Medians in ms, first machine / second:

| op | 0.2.5 | 0.2.1 | adb beside 0.2.5 |
|---|---|---|---|
| tap, then what changed | 301.5 / 302.8 | 587.0 / 589.7 | 2,112 / 2,126 |
| tree, Settings | 13.4 / 15.0 | 22.1 / 27.1 | 1,970 / 1,982 |
| tap, paced | 8.3 / 21.6 | 39.6 / 28.0 | 22.6 / 29.5 |
| tree, list | 8.1 / 10.3 | 18.4 / 9.3 | 1,953 / 1,961 |
| screenshot | 3.0 / 4.0 | 4.5 / 3.6 | 86.2 / 109.6 |
| tap | 3.1 / 5.3 | 3.7 / 3.7 | 17.4 / 23.4 |
| cold start, first screen read | 598 / 709 | 793 / 634 | 1,958 / 2,019 |
| type 100 characters | 130.4 / 127.6 | 129.8 / 130.0 | 6,623 / 6,607 |

The first three rows are faster on both machines. In the next four the machines disagree, so no change is claimed, and typing did not change.

The tap alone looked slower on the second machine, where adb and phone-harness were slower in the same run. Run again on one clean machine with the two builds taking 24 turns of 100 taps, the median of the turns was 3.9 ms for 0.2.5 and 4.1 ms for 0.2.1, and the 95% interval of the difference was -1.3 to 1.1 ms. That is no difference this test can see.

Not run on this build: the Honor X8, which was not connected, and an iOS Simulator, whose machine was busy. Raw samples: [data/speed-2026-12-26](data/speed-2026-12-26).

## 0.2.0 against its speed fixes (2026-12-04)

A before-and-after pass, not a rerun of the chart. The large, repeatable wins are on the iOS Simulator; on Android the difference stayed inside the noise.

**iOS Simulator** (Mac mini, iOS 26.5, `pd-v3-demo`, **debug builds** of phonedriver 0.2.0 `5682f5c6` and of the fixes, alternating):

| Row | 0.2.0 | With the fixes |
|---|---|---|
| `type --into`, 23 characters (4 blocks of 20) | p50 3,630 ms (3,559 to 3,929) | p50 2,309 ms (1,995 to 2,606) |
| `launch com.apple.Preferences --restart` (8 each) | 2,334 to 3,010 ms | 1,780 to 1,918 ms |
| `snapshot` | p50 56 ms | p50 55 ms |

The typing win is one hardware keyboard attach per `type` instead of one per 16-character run (D1172), 20 of 20 texts verified in both builds. The launch win is the Simulator declaring `FRAMES` while simio follows its screen (D1171): `app_content` fell from 649 to 657 ms to 110 to 113 ms, and five launch replies each listed the same 15 element lines as a `snapshot` right after. Raw typing samples: `docs/bench/data/speed-2026-12-04/simulator-type.jsonl`.

Two more changes make no row here but take work off the device's path: `record stop` with fps or ripples answers once its copy is made without holding the device meanwhile (D1174), and a report that did not stabilize renders its tree once instead of twice (D1175).

**Android** (win-pc, one Android 17 emulator, same image as below, 1080x2424 at 420 dpi, **release builds** of both, taking turns in 5 blocks with 20 warm-ups, 50 samples each). The guest load stayed under 3.3 at the start and end of every block; the host's processor was 24 to 67 % busy with other builds. Raw samples: `docs/bench/data/speed-2026-12-04/`.

| Row | 0.2.0 p50 (p95) | With the fixes p50 (p95) |
|---|---|---|
| Tap, then what changed (Dark theme switch) | 385 ms (533) | 363 ms (444) |
| UI tree, 1,000-row list, settled | 11.2 ms (15.0) | 9.6 ms (13.1) |
| UI tree, Settings, settled | 5.3 ms (53.6) | 15.8 ms (38.9) |

None of these differences is a measured gain. The tap row's block medians overlap (0.2.0 357 to 448 ms, the fixes 335 to 400 ms) under a busy host, and the list row's differ by less than its blocks vary. Settings is bimodal in both builds: about 4 ms when the agent answers `same` and 30 ms when it walks again, because Settings stirs itself in runs. The two medians fall on either side of that line (20 walks of 50 against 25); each mode is the same in both builds (`same` 4.3 against 3.8 ms, a walk 31.2 against 30.4 ms). The "fixes" build here also carried two agent changes (D1173, D1174's timer thread) that were later taken out unproven, so the branch as merged runs the 0.2.0 agent.

## The run of 2026-11-11

phonedriver 0.1.1, built in release mode on the host from main `c3c3598`. Same host (`win-ts`), same emulator image (`google/sdk_gphone64_x86_64/emu64xa:17/CE2A.260420.051.A3/16571990:userdebug/dev-keys`, 1080x2424 at 420 dpi, software rendering), same phone-harness 0.3.3, same script and method as the 7 November run described below. Raw samples: `docs/bench/data/speed-2026-11-11/`; `second-pass/` holds the two tree rows, measured a second time.

Headline: reading a 1,000-row list is 170x faster than adb, 12.7 ms against 2,163.7 ms at p50, 95% CI on the ratio 162.0 to 177.4. The first pass gave 193.1x (11.3 ms against 2,189.0 ms); the lower pass is the one used. On 7 November the same read took 24.0 ms. adb's time did not change, so the gain is phonedriver's.

What to know about this run:

- **Host load.** `Processor(_Total)` was 31 to 80% around the rows (about 15% on 7 November); the load beside each row is in `run.log`. The tablet emulator and an IDE were running. A run from the day before, at 29 to 99% load, is in `docs/bench/data/speed-2026-11-10/` and is not used.
- **Emulator.** Booted 10 minutes before the first sample and idle (load average 0.55) when the run began. No dialog was on screen at the start or at the end.
- **Typing.** The p50 ratio is 23.0x, and the lower bound of its interval is 19.7, below 90% of the p50 ratio, so its headline by the rule below is 20x. The chart shows the p50 ratio.
- **Screenshot** is 32.0x, down from 41.0x: adb's `screencap` was faster in this run (291 ms against 476 ms) and phonedriver's time moved little (9.1 ms against 11.6 ms).
- **Tap, device side** is left out. It gave 0.2 ms for phonedriver with an interval that crosses zero, which is clock-offset noise, not a measurement.

| op | tool | n | p50 ms | p95 ms |
|---|---|---|---|---|
| tap | phonedriver | 50 | 38.5 | 175.6 |
| tap | phone-harness | 50 | 162.8 | 434.9 |
| tap | adb | 50 | 170.5 | 205.1 |
| tap, paced | phonedriver | 50 | 28.7 | 42.2 |
| tap, paced | phone-harness | 50 | 220.4 | 248.1 |
| tap, paced | adb | 50 | 69.4 | 89.5 |
| screenshot | phonedriver | 50 | 9.1 | 11.1 |
| screenshot | phone-harness | 50 | 348.3 | 715.0 |
| screenshot | adb | 50 | 291.2 | 763.7 |
| tap, then what changed | phonedriver | 50 | 514.0 | 612.0 |
| tap, then what changed | adb | 50 | 2477.2 | 5460.4 |
| tree, Settings | phonedriver | 50 | 51.0 | 146.3 |
| tree, Settings | phone-harness | 50 | 2393.8 | 3017.7 |
| tree, Settings | adb | 50 | 2215.7 | 3054.8 |
| tree, Settings | phonedriver, settled | 50 | 49.3 | 61.0 |
| tree, list | phonedriver | 50 | 12.7 | 20.0 |
| tree, list | phone-harness | 50 | 2362.5 | 2398.1 |
| tree, list | adb | 50 | 2163.7 | 2204.5 |
| tree, list | phonedriver, settled | 50 | 12.4 | 17.3 |
| type 100 characters | phonedriver | 50 | 158.3 | 426.6 |
| type 100 characters | phone-harness | 50 | 3928.7 | 10064.9 |
| type 100 characters | adb | 50 | 3638.4 | 9234.2 |
| type 100 characters | phonedriver, mixed Unicode | 50 | 160.6 | 384.7 |
| cold start, first screen read | phonedriver | 10 | 1176.0 | 3014.6 |
| cold start, first screen read | phone-harness | 10 | 2776.6 | 5095.1 |
| cold start, first screen read | adb | 10 | 2248.4 | 7443.5 |
| tree, Settings (first pass) | phonedriver | 50 | 51.5 | 85.4 |
| tree, Settings (first pass) | phone-harness | 50 | 2393.3 | 2642.1 |
| tree, Settings (first pass) | adb | 50 | 2198.2 | 2252.1 |
| tree, Settings (first pass) | phonedriver, settled | 50 | 47.5 | 68.8 |
| tree, list (first pass) | phonedriver | 50 | 11.3 | 17.3 |
| tree, list (first pass) | phone-harness | 50 | 2357.7 | 3245.0 |
| tree, list (first pass) | adb | 50 | 2189.0 | 3519.1 |
| tree, list (first pass) | phonedriver, settled | 50 | 12.4 | 124.4 |

| op | adb / phonedriver (p50) | 95% CI | phone-harness / phonedriver (p50) | 95% CI |
|---|---|---|---|---|
| tap | 4.4x | 3.0 to 5.2 | 4.2x | 3.0 to 5.1 |
| tap, paced | 2.4x | 2.3 to 2.6 | 7.7x | 7.2 to 8.3 |
| screenshot | 32.0x | 30.9 to 33.2 | 38.2x | 36.9 to 39.8 |
| tap, then what changed | 4.8x | 4.7 to 5.2 | not supported |  |
| tree, Settings | 43.5x | 41.1 to 48.0 | 47.0x | 44.3 to 51.7 |
| tree, list | 170.0x | 162.0 to 177.4 | 185.6x | 176.8 to 193.4 |
| type 100 characters | 23.0x | 19.7 to 25.1 | 24.8x | 21.2 to 26.9 |
| cold start, first screen read | 1.9x | 1.4 to 2.4 | 2.4x | 1.7 to 2.6 |
| tree, Settings (first pass) | 42.7x | 40.4 to 45.7 | 46.5x | 44.1 to 49.9 |
| tree, list (first pass) | 193.1x | 181.0 to 225.2 | 208.0x | 194.5 to 225.2 |

## The run of 2026-11-07

Everything from here down describes the earlier run. Raw samples: `docs/bench/data/speed-2026-11-07/` (`samples.csv`, `meta.json`, `run.log`; `second-pass/` holds the three ops that were measured again; `tap-pass-3/`, `device-pass-3/` and `device-pass-4/` re-run the tap rows from main `a1b9eed`, and `guard-baseline/` is the same rows from `aa3f4c3`). To repeat a run: `PH_PYTHON=<python with phone-harness 0.3.3> bash bench/speed/reproduce.sh`.

## Verdict

phonedriver is faster than adb and phone-harness on every operation measured here. The ratio against adb runs from 1.5x (cold start; the tap 1.5 s apart is 1.6x) to 98x (reading a 1,000-row list); a tap sent back to back with others is 2.1x at p50 with a wide interval, 1.2 to 3.0. Against phone-harness it runs from 1.9x to 111x. The headline "up to 98x faster than adb" is the list read: 24.0 ms against 2,352.4 ms at p50, 95% CI on the ratio 92.2 to 106.0.

The bare tap is the weak row. Host to reply it is 117.6 ms when taps come back to back and 72.4 ms when they are 1.5 s apart, as an agent sends them. The first run of this page had 175.6 and 61.6 ms; the back-to-back gap was the tap guard (D27) reading the screen again behind the previous tap's ripple, fixed in `b1b43af` and `a1b9eed` (below). Measured on the device, from the host sending the tap to the testbed's touch listener logging it, phonedriver is 1.7x faster than adb (45.0 ms against 77.0 ms); this row moves by tens of milliseconds between runs (below).

## Rerun on 0.1.1 under load (2026-11-10)

On 10 November I ran the same script again with phonedriver 0.1.1 (main `071147a`) on the same host and the same emulator image. The host was busy with other work: `Processor(_Total)` was 29 to 99% around the rows (about 15% on 7 November), and the emulator had been booted 27 minutes earlier. The absolute times are slower for every tool, so they are not used in the chart. The ratios against adb are close to the 7 November ones:

| op | adb / phonedriver, 7 Nov | adb / phonedriver, 10 Nov | 95% CI, 10 Nov |
|---|---|---|---|
| UI tree, 1,000-row list | 98x | 96.4x | 88.9 to 120.4 |
| Screenshot | 41x | 44.8x | 32.4 to 49.4 |
| UI tree, Settings | 27x | 29.7x | 25.3 to 32.6 |
| Type 100 characters | 19x | 26.0x | 21.9 to 32.6 |
| Tap, then what changed | 4.6x | 5.1x | 4.7 to 5.6 |
| Tap, 1.5 s apart | 1.6x | 2.6x | 1.9 to 3.4 |
| Tap, back to back | 2.1x | 2.8x | 2.2 to 3.6 |

Load slows adb more than phonedriver, because adb starts a process for each call, so the higher ratios here are not a claim. Raw samples, the load beside each row and the full table: `docs/bench/data/speed-2026-11-10/`. Two earlier attempts that day were thrown away: one stopped at a bug in `run_speed.py` (the daemon was not started again before the screenshot rows, fixed), and one ran while the freshly booted emulator showed "System UI isn't responding".

## What happened to the 153x

The first run (`docs/bench/history/m1.md`) read the 1,000-row list in 15.5 ms against phone-harness's 2,370 ms, a ratio of 153. The later busy-machine run (`docs/bench/history/adb.md`) used a different baseline and a different load, and its chart showed 51x against adb with a tap that looked slower than phone-harness's. This run holds the three tools to one machine state and interleaves them. The list read is 24.0 ms against 2,653.7 ms (111x phone-harness, 98x adb). phonedriver's list read is 8 ms slower than in M1 and phone-harness's is 280 ms slower, so the ratio is lower than 153 on both counts. The 153 is not a current number and is not used anywhere.

## Machine and state

| | |
|---|---|
| Host | `win-ts`: Windows 11 10.0.26300, Intel Core i9-13900K, 64 GB. Every tool ran on this host against `emulator-5554`, with the default local adb server on `127.0.0.1:5037`. Nothing went through an ssh tunnel |
| Emulator | `emulator-5554`, `sdk_gphone64_x86_64`, `google/sdk_gphone64_x86_64/emu64xa:17/CE2A.260420.051.A3/16571990:userdebug/dev-keys`, Android 17 (API 37), 1080x2424 at 420 dpi, `-no-window -no-audio -no-snapshot -gpu swangle_indirect` (software rendering) |
| Also running | `emulator-5556` (API 26) and `emulator-5558` (tablet), both idle, plus the machine's ordinary background load (an IDE, Defender, other agents' shells) |
| Host CPU load | `Processor(_Total)` 5 samples, 1 s apart, before and after every op. Means: tap 15%, screenshot 14%, tap then what changed 21%, Settings tree 18%, list tree 26% (max 45%), type 32% (max 47%), cold start 39%. Second pass: tap, paced 13%, type 20%, cold start 16%. No `claude -p` or benchmark run was active on the Mac when either pass started |
| phonedriver | `0.1.0`, built from main `04b61a1` on the host (the three tap rows were re-run from main `a1b9eed`; see "What this does not show") (`cargo build --release -p phonedriver`, rustc 1.99.1), agent jar built with `android-agent/build.sh` |
| phone-harness | 0.3.3 in the isolated venv from M1 (CPython 3.14.7), helpers called in process, telemetry off (`DO_NOT_TRACK`, `PHONE_HARNESS_TELEMETRY=0`, `PHONE_HARNESS_NO_UPDATE_CHECK=1`) |
| adb | 37.0.1-15733141, one `adb` process per call |
| Testbed | `dev.phonedriver.testbed` built 2026-11-06. Later testbed changes touch only the web and checkout screens, not the screens used here (Taps, Settings, List, Text, Gestures) |

## Method

`bench/speed/run_speed.py` runs every tool in one process on the host.

- **Interleaved.** Taps, screenshots, typing and the device-side tap alternate tool by tool, sample by sample, with the start order rotating. The three tools that read the UI tree cannot run at once, because phonedriver's on-device agent holds the one UiAutomation connection that `uiautomator dump` needs (adb and phone-harness fail with "Killed" while it is up). For those ops (both tree reads and tap then what changed) the tools take turns in 5 round-robin blocks of 10 samples, and the phonedriver daemon and agent are stopped while the others run.
- **Warm-up.** 20 runs per tool and op, discarded. Later blocks discard 3.
- **Samples.** 50 per tool and op, plus 50 for phonedriver's settled snapshot and for its mixed-Unicode typing.
- **Statistics.** p50 and p95 per tool. The interval on each p50 ratio is a bootstrap 95% CI: each tool's samples resampled alone, 10,000 times, seed 7 (`bench/speed/stats.py`).
- **Headline rule.** A row's headline ratio is its p50 ratio, unless the lower bound of its interval is below 90% of the p50 ratio, in which case the lower bound is the headline. The list read's bound (92.2) is above 88.3, so its headline is the p50 ratio, 98x. Rows in the chart show p50 ratios.
- **Operations.** As in M1 and `docs/bench/history/adb.md`: tap at a point on the Taps tab (adb and phone-harness at the same pixel); screenshot to a file; tree read of the Settings main screen and of the List tab (phonedriver `snapshot --no-settle`; its settled snapshot is in the table); 100 ASCII characters typed into a text field (the same text for all three); tap on the Dark theme switch and learn what changed (adb: tap, one `uiautomator dump`, diff of node tuples, as in `docs/bench/history/adb.md`). phone-harness has no settle or diff, so that row has no phone-harness bar.
- **Device-side tap.** The Gestures tab logs each `ACTION_DOWN` to logcat (`adb logcat -v epoch`). Latency is the logged time minus the host's send time, with the emulator's clock offset measured through a persistent `adb shell` (offset 0.8122 s before, 0.8126 s after; round trip 15 ms, so each figure is good to about 8 ms). It does not use any reply from phonedriver.

## Results

p50 and p95 in milliseconds. `n` is the sample count.

| op | tool | n | p50 ms | p95 ms |
|---|---|---|---|---|
| tap | phonedriver | 50 | 117.6 | 321.2 |
| tap | phone-harness | 50 | 289.0 | 863.1 |
| tap | adb | 50 | 250.5 | 346.0 |
| screenshot | phonedriver | 50 | 11.6 | 22.5 |
| screenshot | phone-harness | 50 | 570.5 | 809.6 |
| screenshot | adb | 50 | 476.3 | 613.9 |
| tap, device side | phonedriver | 50 | 45.0 | 68.6 |
| tap, device side | phone-harness | 50 | 88.5 | 348.1 |
| tap, device side | adb | 50 | 77.0 | 89.6 |
| tap, then what changed | phonedriver | 50 | 586.9 | 704.8 |
| tap, then what changed | adb | 50 | 2725.8 | 2853.9 |
| tree, Settings | phonedriver | 50 | 89.3 | 189.0 |
| tree, Settings | phone-harness | 50 | 2700.0 | 2816.7 |
| tree, Settings | adb | 50 | 2433.5 | 2517.6 |
| tree, Settings | phonedriver, settled | 50 | 92.5 | 124.4 |
| tree, list | phonedriver | 50 | 24.0 | 36.6 |
| tree, list | phone-harness | 50 | 2653.7 | 2803.8 |
| tree, list | adb | 50 | 2352.4 | 2446.9 |
| tree, list | phonedriver, settled | 50 | 25.3 | 38.1 |
| type 100 characters | phonedriver | 50 | 251.1 | 395.0 |
| type 100 characters | phone-harness | 50 | 5523.3 | 6409.6 |
| type 100 characters | adb | 50 | 4840.9 | 5631.2 |
| type 100 characters | phonedriver, mixed Unicode | 50 | 225.0 | 385.7 |
| cold start, first screen read | phonedriver | 10 | 1620.5 | 1853.8 |
| cold start, first screen read | phone-harness | 10 | 2999.4 | 3107.1 |
| cold start, first screen read | adb | 10 | 2488.0 | 2584.4 |
| tap, paced | phonedriver | 50 | 72.4 | 103.7 |
| tap, paced | phone-harness | 50 | 342.9 | 422.1 |
| tap, paced | adb | 50 | 114.5 | 150.5 |
| type 100 characters (first pass) | phonedriver | 50 | 263.8 | 428.1 |
| type 100 characters (first pass) | phone-harness | 50 | 5972.1 | 7218.6 |
| type 100 characters (first pass) | adb | 50 | 5371.5 | 7159.9 |
| type 100 characters (first pass) | phonedriver, mixed Unicode | 50 | 245.3 | 387.3 |
| tap (first pass) | phonedriver | 50 | 175.6 | 229.7 |
| tap (first pass) | phone-harness | 50 | 232.5 | 684.1 |
| tap (first pass) | adb | 50 | 199.5 | 272.3 |
| tap, paced (first pass) | phonedriver | 50 | 61.6 | 78.7 |
| tap, paced (first pass) | phone-harness | 50 | 319.7 | 359.5 |
| tap, paced (first pass) | adb | 50 | 106.6 | 134.4 |
| tap, device side (first pass) | phonedriver | 50 | 27.5 | 59.3 |
| tap, device side (first pass) | phone-harness | 50 | 76.6 | 290.0 |
| tap, device side (first pass) | adb | 50 | 71.2 | 88.3 |
| cold start, first screen read (first pass) | phonedriver | 10 | 1807.8 | 1881.4 |
| cold start, first screen read (first pass) | phone-harness | 10 | 3232.4 | 3305.7 |
| cold start, first screen read (first pass) | adb | 10 | 2556.7 | 2617.0 |

Ratios of p50s, with the bootstrap 95% CI:

| op | adb / phonedriver (p50) | 95% CI | phone-harness / phonedriver (p50) | 95% CI |
|---|---|---|---|---|
| tap | 2.1x | 1.2 to 3.0 | 2.5x | 1.4 to 3.4 |
| screenshot | 41.0x | 39.1 to 43.5 | 49.2x | 47.5 to 51.4 |
| tap, device side | 1.7x | 1.6 to 2.2 | 2.0x | 1.8 to 2.7 |
| tap, then what changed | 4.6x | 4.5 to 4.7 | not supported |  |
| tree, Settings | 27.2x | 25.6 to 27.8 | 30.2x | 28.5 to 30.8 |
| tree, list | 98.1x | 92.2 to 106.0 | 110.7x | 104.1 to 119.5 |
| type 100 characters | 19.3x | 17.1 to 22.4 | 22.0x | 19.4 to 25.2 |
| cold start, first screen read | 1.5x | 1.4 to 1.6 | 1.9x | 1.7 to 1.9 |
| tap, paced | 1.6x | 1.5 to 1.7 | 4.7x | 4.4 to 5.2 |
| type 100 characters (first pass) | 20.4x | 18.2 to 23.4 | 22.6x | 20.2 to 26.8 |
| tap (first pass) | 1.1x | 1.1 to 1.3 | 1.3x | 1.2 to 1.5 |
| tap, paced (first pass) | 1.7x | 1.6 to 1.9 | 5.2x | 4.7 to 5.6 |
| tap, device side (first pass) | 2.6x | 2.2 to 2.9 | 2.8x | 2.4 to 3.1 |
| cold start, first screen read (first pass) | 1.4x | 1.4 to 1.5 | 1.8x | 1.8 to 1.9 |


Typing 100 ASCII characters ran in both passes; the table shows the second (host load 20% against 32%), and the first pass is in the CSV and in the "(first pass)" rows. phonedriver typed 100 mixed-script characters (ASCII, accents, CJK, Arabic, emoji) in 225.0 ms at p50, which adb and phone-harness cannot type at all (`input text` raises on non-ASCII).

phonedriver's settled snapshot, the call an agent makes, costs about the same as the no-settle read: 92.5 ms against 89.3 ms (Settings) and 25.3 ms against 24.0 ms (list).

## Cold start

From a stopped daemon to the first screen read, 10 rounds, alternating tools (second pass): phonedriver 1,620.5 ms (`daemon stop`, then one CLI `snapshot`, which starts the daemon, finds the agent jar on the device and boots the agent), phone-harness 2,999.4 ms (a fresh Python process, import, first `screen()`), adb 2,488.0 ms (one `uiautomator dump` against the already running adb server). adb has no cold start of its own, so its figure is the same call as the Settings tree row; the comparison is for scale, not a like-for-like. First pass: 1,807.8, 3,232.4 and 2,556.7 ms.

## A physical phone

On 2026-11-09, I ran a smaller pass on a HONOR X8 (TFY-LX2, MagicOS, Android 13, USB). The build was `main` at `aa1f9d3`, in release mode. The phone was on the Display & brightness page in Settings. Each phonedriver row has 30 samples after 3 warm-ups, through the CLI: a new process per call, talking to a running daemon. Each adb row has 20 samples after 2 warm-ups, run after `daemon stop`, so the two tools never ran at once.

| Operation | phonedriver p50 | p95 | adb p50 | p95 | Ratio |
|---|---|---|---|---|---|
| Read the screen (`snapshot --no-settle` against `uiautomator dump /dev/tty`) | 78.5 ms | 128.5 ms | 2,506.6 ms | 2,583.9 ms | 32x |
| Screenshot (`screenshot -o` against `screencap -p`) | 16.4 ms | 21.4 ms | 1,005.7 ms | 1,097.6 ms | 61x |

The screen read was 461 bytes against 25,334 bytes of XML, 55 times smaller. On the main Settings page, `uiautomator dump` failed with `ERROR: could not get idle state.` after 11.5 s, because the page never goes idle, while phonedriver read it in 110 ms. The phone is slower than the emulator host, so phonedriver's own read takes about three times as long as on the emulator (78.5 ms against 24 ms). adb's dump takes about the same time on both.

## What this does not show

- Taps. The first run of this page had back to back at 175.6 ms (first-pass rows) and paced at 61.6 ms. The extra 110 ms came from the tap guard (D27, added after M1): a point tap read the whole tree before injecting, and a read right after a tap queues behind the button's ripple on the app's UI thread (94 ms p50 back to back against 33 ms at rest on the API 26 emulator, from the per-phase trace). `b1b43af` reuses the screen the previous point tap's guard read for up to 1 s; `a1b9eed` stops a ripple (1,000 to 4,500 pt2) from dropping it, so only a window change or a repaint of a quarter of the screen does. Same session, same host, before and after on emulator-5554 (pass `guard-baseline/` is `aa3f4c3`, passes `tap-pass-3/` and `device-pass-3/` are main `a1b9eed`; each 50 samples after 20 warm-ups, interleaved with adb and phone-harness): back to back 220.8 ms before, 117.6 ms after; paced 68.8 before, 72.4 after (within noise: the 1.5 s gap is past the 1 s reuse, so it still reads); host load means 20 to 45% before (the paced block ran at 27 and 45%), 15 to 18% after, so the before paced row is the less trustworthy one. The 117.6 ms is not at paced: its per-phase trace has `input` at 73 ms against 26 ms paced, the agent waiting (D14) for the app to finish handling the event while the app is still painting the ripples of the adb and phone-harness taps sent just before it. D14 stays. On the API 26 emulator with phonedriver alone, back to back went from 126-151 ms to 20 ms. The device-side row (host send to the app's logged touch) is not stable enough to show a change: 28.0 ms before, 45.0 and 4.5 ms in two runs after (`device-pass-3/`, `device-pass-4/`), with adb and phone-harness steady at 62 to 88 ms; a tap that reaches the app while it still paints the previous ripple is logged late, and the clock offset is good to 8 ms at best. A 4.5 ms latency is below what the path can take, so that run's offset is off. Do not read a gain or a loss from that row. The earlier note, 35 taps with phonedriver alone before the fix: p50 179.7 ms back to back, 127.8 ms with 0.5 s between taps, 56.7 ms with 1.5 s between.
- Host load was 10% to 47% during the first pass, from other work on the host. Typing, the one op measured at two load levels, gave close ratios against adb in both passes (20.4x at 32% load, 19.3x at 20%), and absolute times move with load (phone-harness's 100-character typing took 2,104.5 ms in M1 and 5,523.3 ms here; adb's 4,840.9 ms is in line with `docs/bench/history/adb.md`). Absolute numbers are for this host.
- The main pass is emulator only. The physical-phone pass above covers two operations, not typing or taps, and no iOS device is in this run.
- adb returns raw XML and a tap that returns before the app reacts. phonedriver returns a pruned, numbered tree and waits for the app. Different outputs, same job for an agent.
