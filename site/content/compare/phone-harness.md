---
title: phonedriver vs phone-harness
seo: phonedriver vs phone-harness: speed, tokens and iOS paths
updated: 2026-12-05
meta: phonedriver vs phone-harness 0.3.3: 27/27 vs 14/18 passed on nine phone jobs on 10 November 2026, 4.4x faster wall time, Unicode typing, zero telemetry, and iPhone Mirroring.
description: On 10 November 2026 phonedriver passed 27/27 runs in 306 s where phone-harness 0.3.3 passed 14/18 in 1,360.5 s. phone-harness still won two jobs on tokens and drives iPhones without Xcode.
---

## The short answer

phone-harness is a clever idea: instead of exposing individual MCP tools, the agent writes short Python scripts piped to a CLI, driving Android over `adb` and iPhones through macOS iPhone Mirroring + Vision OCR.

In practice, wrapping `adb` one command at a time gets slow and brittle. Across nine real Android phone jobs (10 November 2026), **phonedriver 0.1.0 passed 27/27 runs in 306 s (657,542 tokens)** while **phone-harness 0.3.3 passed 14/18 in 1,360.5 s (1,127,495 tokens)**: 4.4x slower wall time and 1.7x the tokens. phone-harness was not run again when the jobs were repeated on 5 December 2026.

Credit where it's due: when phone-harness *doesn't* hit a `uiautomator dump` snag, its lean script model is genuinely frugal—it beat phonedriver on tokens in two of the nine jobs (`clock-settings` and `messages-pin-archive`). And if you want to drive an iPhone without touching Xcode or signing an XCTest runner, phone-harness's iPhone Mirroring path is its real superpower.

## Side by side

| | phonedriver | phone-harness 0.3.3 |
|---|---|---|
| Interface | MCP server + CLI (typed tools + `batch`) | CLI that executes agent-written Python scripts |
| Android engine | Resident helper, open `UiAutomation`, H.264 stream | One `adb` call per op (`uiautomator dump`, `screencap`) |
| iPhone engine | Custom XCTest runner (needs Mac + Xcode + signing, or a signed IPA from Windows). Experimental in 0.2.0: an iOS 27 iPhone with nothing installed, run on one iPhone on the cable | macOS iPhone Mirroring window + Apple Vision OCR |
| Waiting | Visual settle detection + line diff | Fixed sleeps + hash-compare stability check |
| Unicode typing | Full UTF-8 & emoji (160.6 ms / 100 chars) | ASCII only |
| Telemetry | None | Ships scripts, outputs, and calls to PostHog by default (`DO_NOT_TRACK=1` opts out; undocumented in 0.3.3 README) |

## Measured speed (Android 17 emulator)

Even with phone-harness's Python helpers called in-process (sparing it Python startup on every call), keeping a resident helper on Android leaves a wide gap:

| Operation | phonedriver | phone-harness 0.3.3 | Speedup (95% CI) |
|---|---|---|---|
| UI tree, 1,000-row list | 8.3 ms | 2,133.2 ms | **257x** (212.5–279.6) |
| UI tree, Settings | 28.3 ms | 2,173.7 ms | **77x** (68.9–92.2) |
| Screenshot | 5.2 ms | 272.4 ms | **53x** (41.6–59.1) |
| Type 100 characters | 106.0 ms | 3,202.2 ms | **30x** (28.0–32.3) |
| Tap, 1.5 s apart | 32.5 ms | 181.8 ms | **5.6x** (5.0–6.3) |
| Tap, back to back | 26.9 ms | 113.8 ms | **4.2x** (3.1–4.9) |
| Tap, then what changed | 573.5 ms | not supported | — |

## What happened on the nine real phone jobs

phone-harness lost four of its 18 runs: **0/2 on `relay-code`** (because `uiautomator dump` fails with `"could not get idle state"` on Android's Contacts screen), **1/2 on `wakelock-restrict`**, and **1/2 on `qa-signup`** (which hit the 10-minute cap). Those failed runs sit inside its 1.13M token total; on jobs it finished cleanly, it was right beside phonedriver—winning `clock-settings` (79,931 vs. 95,962) and `messages-pin-archive` (42,452 vs. 45,240).

:::receipts Versions, telemetry check & raw data
- **Speed run:** 5 December 2026 on `emulator-5554` (API 37), 50 runs after 20 warm-ups, phonedriver `0.2.0` vs. phone-harness `0.3.3`. The speedup is the ratio of the medians. Full raw data in [`docs/bench/speed.md`]({{REPO}}/blob/main/docs/bench/speed.md).
- **Jobs run:** 10 November 2026 on `Pixel_Tablet_API_37`, Claude Sonnet 5.5, 3 passes for phonedriver 0.1.0 and 2 for phone-harness. Full table in [the nine-job benchmark post](/blog/phonedriver-vs-mobile-mcp-vs-phone-harness-vs-adb-real-phone-jobs/).
- **Not rerun on 5 December 2026:** that day phonedriver 0.2.0 used 1,226,236 tokens on the same nine jobs under a newer Claude Code, 86% more than its 10 November number, and passed 26 of 27 runs. phone-harness was not measured under those conditions, so the 1.7x above holds for 10 November only. See [`docs/bench/jobs.md`]({{REPO}}/blob/main/docs/bench/jobs.md).
- **Telemetry note:** Checked in `src/phone_harness/telemetry.py` at commit `4bebff1` (5 November 2026). I disabled telemetry for every benchmark run; the project may have changed since.
:::

## Use which

Pick **phonedriver** for speed, MCP integration, Unicode typing, settled diffs, payment approvals, and zero telemetry. Pick **phone-harness** if you want to drive an iPhone through macOS iPhone Mirroring without setting up Xcode or an Apple signing certificate (trading off multi-touch, icon-only controls, and phone unlocking while mirrored).

## Questions

### Why did phone-harness beat phonedriver on two of the nine jobs?

On jobs where `uiautomator dump` did not time out (`clock-settings` and `messages-pin-archive`), phone-harness's thin CLI wrapper avoided per-turn MCP tool schema overhead and finished in slightly fewer tokens (79,931 vs. 95,962 and 42,452 vs. 45,240).

### Does phone-harness need Xcode for a real iPhone?

No. phone-harness drives a physical iPhone through macOS iPhone Mirroring and Vision OCR, avoiding Xcode signing setup. phonedriver builds an XCTest runner (from Xcode on macOS, or via a signed release IPA on Windows) so it reads the real accessibility tree and supports multi-touch.

### Does phone-harness send telemetry?

In `phone-harness 0.3.3` (checked 5 November 2026 at commit `4bebff1`), telemetry to PostHog was enabled by default and could be disabled with `DO_NOT_TRACK=1`. phonedriver sends zero telemetry ([no telemetry](/docs/no-telemetry/)).
