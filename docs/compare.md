# phonedriver vs adb vs phone-harness vs mobile-mcp

phonedriver is an open-source MCP server and CLI that lets AI agents like Claude Code see and control Android and iOS phones. This page compares it with the three tools an agent is most likely to use for the same job. Every number comes from `docs/bench/`; every statement about another tool names its source. Where a tool was not measured, the cell says so.

## Summary

| | phonedriver | adb | phone-harness 0.3.3 | mobile-mcp 1.0.16 |
|---|---|---|---|---|
| What it is | MCP server and CLI, one Rust binary | Android Debug Bridge, the SDK's command-line tool | Python CLI; the agent pipes it a script | MCP server (Node) |
| Platforms | Android, iOS Simulator, iPhone and iPad | Android only | Android via adb, iPhone via Mac mirroring | Android, iOS, cloud devices |
| Screen as text | Pruned, numbered tree (`@e10 switch "Dark theme" off`) | Raw XML from `uiautomator dump` | OCR text and `uiautomator dump` | One line per element with position and size |
| After a tap | The lines that changed, once the screen settles | Nothing; the caller dumps and diffs | Nothing measured; "tap, then what changed" is not supported | No wait after actions in `server.ts`; the agent lists elements again |
| Read a 1,000-row UI tree (p50) | 8.3 ms | 2,047.4 ms (at least 204x slower) | 2,133.2 ms (at least 212x slower) | not measured |
| Screenshot (p50) | 5.2 ms, waiting for a frame newer than the request (D74, D1185) | 229.5 ms (at least 35x slower) | 272.4 ms (at least 41x slower) | not measured |
| Type 100 characters (p50) | 106.0 ms | 3,040.4 ms (29x slower) | 3,202.2 ms (30x slower) | not measured |
| Tap and see what changed (p50) | 573.5 ms | 2,234.4 ms (3.9x slower; tap, dump and diff in the caller) | not supported | not measured |
| Nine phone jobs, 2026-12-05 (passed; tokens, sum of job medians) | 26 of 27; 1,226,236 | the two jobs it can do: 4 of 4; 200,377 | not run again; on 2026-11-10: 14 of 18; 1,127,495, where phonedriver 0.1.0 used 657,542 | 18 of 18; 3,328,365 |
| Approval before a tap that spends money | Yes (the approval guard, D27) | No | Not checked | Not checked |
| Shell on the device | Yes (`shell`, D21) | Yes (`adb shell`) | Not checked | Not documented in the sources read |
| Unicode typing | Yes (mixed-script text typed in 113.8 ms) | No (`input text` raises on non-ASCII) | No | Not checked |
| License | AGPL-3.0-only | Part of the Android SDK | MIT | Apache-2.0 |

Speed is from the run of 2026-12-05 with phonedriver 0.2.0: p50 of 50 runs after 20 warm-ups on one Android 17 emulator (API 37), the three measured tools interleaved on the emulator's host. No physical Android phone and no iOS device is in this run. Method, p95 and confidence intervals: [`bench/speed.md`](bench/speed.md). Data: [`bench/speed.json`](bench/speed.json).

## Speed

phonedriver is faster than adb and phone-harness on every operation measured. Against adb the ratio of the medians runs from 1.9x (a tap, 1.5 s apart) to 247x (reading a 1,000-row list; 95% interval on the ratio 204.5 to 268.2, so the headline is 204x). Against phone-harness it runs from 2.5x (cold start) to 257x. The bare tap is the closest row: 32.5 ms for phonedriver and 61.8 ms for adb when taps are 1.5 s apart, host to reply. One row got worse since 0.1.1: a tap with the list of what changed took 573.5 ms, where it took 514.0 ms. adb returns raw XML and a tap that returns before the app reacts. phonedriver returns a pruned tree and waits for the app, so the two outputs differ. See [`bench/speed.md`](bench/speed.md), "What this does not show".

## Tokens

Nine jobs that only a phone can do, on three instances of one Android emulator image on 2026-12-05, `claude -p` with `claude-sonnet-5-5`, each run passed or failed from the phone's own data: phonedriver 0.2.0 passed 26 of 27 runs (three passes) with 1,226,236 tokens, the sum of the nine job medians; mobile-mcp 1.0.21 passed 18 of 18 (two passes) with 3,328,365, 2.7x as many. adb was run only on the two jobs that allow a shell route and passed both twice. On 2026-11-10 the ratio was 6.9x (phonedriver 0.1.0 with 657,542 tokens, mobile-mcp 1.0.16 with 4,567,200), and phone-harness 0.3.3, not run again since, passed 14 of 18 with 1,127,495. Details: [`bench/jobs.md`](bench/jobs.md), data in [`bench/jobs.json`](bench/jobs.json).

An earlier, smaller run: three tasks (set an alarm, read a birth date on Wikipedia, submit a web form), `claude -p` with `claude-sonnet-5-5`, a tablet emulator, each task passed or failed from device state. phonedriver used 218,357 tokens (sum of per-task medians) against 330,375 for phone-harness, 34% fewer. Both passed every run. On `wiki-birthdate` phonedriver used more (57,753 against 53,403). Raw adb finished one task in two calls with a shell intent and failed the web form, which has no accessibility nodes. mobile-mcp failed every run because its on-device server did not start in this setup, so its totals say nothing about its design. Runs are single samples per cell. Details: [`bench/tokens.md`](bench/tokens.md), data in [`bench/tokens.json`](bench/tokens.json).

## When to use which

- **adb** when a shell command does the job (`cmd uimode night yes`), or when you need nothing but one tap. It ships with the Android SDK and has no extra moving parts.
- **phonedriver** when an agent must read screens, act, and learn what changed, on Android or iOS, and a human should approve payments.
- **phone-harness** when the agent already writes Python scripts against a phone and the screen is an iPhone mirrored to a Mac.
- **mobile-mcp** when you want an MCP server with cloud devices. Its source and README were read on 2026-11-06 through a summarizing fetch, so re-read them before you rely on this page.

## Limits of phonedriver

One Android phone is tested on hardware, a HONOR X8 on Android 13; the emulator suite passes on API 26 and 37. On iPhone and iPad a tap takes 454 to 534 ms at p50, over its 80 ms budget. The approval guard matches a fixed list of labels in eleven languages, so an unlabeled button is not guarded. See the README's [Supported devices](../README.md#devices).

## Sources

- phonedriver, adb, phone-harness, mobile-mcp: [`bench/speed.md`](bench/speed.md), [`bench/jobs.md`](bench/jobs.md), [`bench/tokens.md`](bench/tokens.md).
- mobile-mcp and phone-harness features: read from their source and documentation in November 2026 (phone-harness at commit `4bebff1`).
- Guard: `decisions.md` D27. Shell: D21.
