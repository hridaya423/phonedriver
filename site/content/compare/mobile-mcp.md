---
title: phonedriver vs mobile-mcp
seo: phonedriver vs mobile-mcp: 2.7x fewer tokens on mobile jobs
updated: 2026-12-05
meta: Two MCP servers for Android and iOS compared: 2.7x fewer tokens on nine real phone jobs, settled diffs, approval prompts, telemetry, and cloud support.
description: Two accessibility-first MCP servers for Android and iOS. On nine real phone jobs, mobile-mcp used 2.7x the tokens of phonedriver, and it still has cloud features phonedriver doesn't.
---

## The short answer

Both phonedriver and mobile-mcp are accessibility-first MCP servers that let an AI agent drive Android and iOS. The difference shows up once a task takes more than three taps.

Across nine real Android phone jobs (Claude Sonnet 5.5, 5 December 2026), **mobile-mcp 1.0.21 spent 2.7x as many tokens as phonedriver 0.2.0**: 3,328,365 vs. 1,226,236 (sum of per-job medians), in 689 s vs. 440 s. mobile-mcp passed all 18 of its runs and phonedriver 26 of 27. On 10 November, with the versions of that day, the ratio was 6.9x.

Where mobile-mcp wins outright is infrastructure: it connects to cloud devices through Mobile Next Cloud and has a much larger community. Choose the one that fits your setup.

## Side by side

| | phonedriver | mobile-mcp |
|---|---|---|
| Platforms | Android, iOS | Android, iOS, cloud devices |
| Real devices | iPhone & iPad tested; HONOR X8 tested on Android | Android (adb) and iOS (USB) |
| Screen format | Pruned `@eN` text list; OCR fallback when tree is empty | Native accessibility tree; screenshots/coordinates when needed |
| After each action | Waits to settle, returns only changed lines (`+` / `-` / `~`) | Returns full element lists or screenshots |
| Approval before paying | Built-in via MCP elicitation (11 languages) | Not built in |
| Telemetry | None (enforced by a sandboxed network test) | Anonymous telemetry (PostHog / Scarf) on by default; opt out via `MOBILEMCP_DISABLE_TELEMETRY=1` |
| Install | `npx -y phonedriver start`, Homebrew, or shell installer | `npx @mobilenext/mobile-mcp@latest install` |
| License | AGPL-3.0-only | Apache-2.0 |
| Maturity | Released November 2026 | ~10.6k GitHub stars (checked Nov 2026) |

## Why the token gap is 2.7x

Both tools read the accessibility tree before taking screenshots, so the gap isn't "text vs. pixels." It's **what each call carries**.

mobile-mcp 1.0.21 puts several steps in one call, so Claude made fewer calls with it than with phonedriver: **110.5 against 145** across the nine jobs. Each of its calls carried **3.6x the tokens** (~30,100 against ~8,500). A run's first request is 16,647 tokens with mobile-mcp and 7,564 with phonedriver, and mobile-mcp's replies list the screen again where phonedriver sends back the lines that changed. Every turn re-reads the conversation so far, so `0.76x` the calls times `3.6x` the tokens per call comes to `2.7x`.

phonedriver failed one of its 27 runs: in one `qa-signup` run the agent did not report one of the two planted bugs. mobile-mcp failed none. On `wakelock-restrict`, mobile-mcp was faster on wall time (27 s vs. 40 s).

:::receipts Benchmark caveats & setup note
- **Author's test set:** Nine jobs I wrote, 3 passes for phonedriver 0.2.0 (`024f6dd2`) and 2 for mobile-mcp (`1.0.21`) on three instances of one `Pixel_Tablet_API_37` emulator image on 5 December 2026.
- **It was 6.9x on 10 November 2026,** with phonedriver 0.1.0 and mobile-mcp 1.0.16. Since then phonedriver's total went up 86% (657,542 to 1,226,236) and mobile-mcp's went down 27% (4,567,200 to 3,328,365). The Claude Code version changed between the two dates too. Full runs, discarded passes and every difference are in [`docs/bench/jobs.md`]({{REPO}}/blob/main/docs/bench/jobs.md); the 10 November run is written up in [the nine-job benchmark post](/blog/phonedriver-vs-mobile-mcp-vs-phone-harness-vs-adb-real-phone-jobs/).
- **Tunnelled adb caveat:** mobile-mcp's helper binds an `adb forward` port locally, so it fails over a remote/tunnelled adb server. For the benchmark I gave it a local adb server on the machine the agent ran on, and it ran cleanly (18/18 passed).
- **Per-op speed:** I have not benchmarked per-operation latency against mobile-mcp. Feature rows for mobile-mcp come from its README and `1.0.16` source.
:::

## Use which

Pick **phonedriver** if you want lower token usage (2.7x fewer on these nine jobs), settled diffs, an approval prompt before payments, and zero telemetry.

Pick **mobile-mcp** if you need Mobile Next Cloud devices, Apache-2.0 licensing, or a more battle-tested community. For the other options, see [mobile-mcp alternatives](/compare/mobile-mcp-alternatives/). You can install both on the same machine, just don't point them at the same Android device simultaneously—Android only allows one `UiAutomation` client at a time.

## Questions

### How many tokens does mobile-mcp use compared with phonedriver?

Across nine real Android phone jobs on 5 December 2026, per-job medians summed to 3,328,365 tokens for mobile-mcp 1.0.21 and 1,226,236 for phonedriver 0.2.0: 2.7x as many, ranging from 1.6x to 5.1x per job. Both tools are accessibility-first. mobile-mcp made fewer tool calls (110.5 against 145), and each call carried more, because its replies list the screen again where phonedriver returns the lines that changed. On 10 November 2026, with phonedriver 0.1.0 and mobile-mcp 1.0.16, the ratio was 6.9x.

### Is phonedriver a drop-in replacement for mobile-mcp?

No—the tool names and text formats differ—but switching takes one MCP config change because the model reads the tool descriptions automatically. Note that mobile-mcp supports cloud devices, which phonedriver does not. Both set a device's location: phonedriver's `sensor location` works on an Android emulator and the iOS Simulator, and is not proven on a phone.

### Can I run mobile-mcp and phonedriver together?

On separate devices, yes. On the same Android device at the same time, no: both hold Android's single `UiAutomation` connection, so the second tool will fail with `another UiAutomation client`.
