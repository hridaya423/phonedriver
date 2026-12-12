---
title: phonedriver vs zerotap
seo: phonedriver vs zerotap: Android & iOS MCP servers compared
date: 2026-11-29
updated: 2026-12-04
meta: zerotap runs a local MCP server inside an Android app with no adb; phonedriver installs no Android app, adds iOS and CI replay, and sends zero telemetry.
description: Two MCP servers for letting Claude Code or Cursor control a real phone. zerotap runs directly on Android with no adb; phonedriver installs no Android app, supports iPhones and simulators, and runs zero-model CI replays.
---

## The short answer

**zerotap** (`zerotap.app`, `zerotap-app/agent`) runs a Streamable HTTP MCP server directly inside an Android companion app using Android's Accessibility Service. Its standout advantage is **zero adb and zero USB setup**: install the app on your Android phone, turn on its local MCP toggle, and point Claude Code or Cursor at your phone's LAN address (`http://<phone-ip>:8485/mcp`).

**phonedriver** connects over `adb` on Android (installing no APK and requiring no Accessibility Service toggle) and adds full **iOS support** (iOS Simulator plus physical iPhones and iPads from macOS or Windows), settled screen diffs, multi-agent hidden screens on Android 13+, zero-model [CI replay](/docs/replay-in-ci/), and strict [zero telemetry](/docs/no-telemetry/) enforced by a sandbox test.

## Side by side

| | phonedriver | zerotap |
|---|---|---|
| Platforms | Android phones and emulators, iOS Simulator, physical iPhones and iPads | Android only (its docs and GitHub repository) |
| What goes on an Android phone | Nothing permanently installed: a small jar pushed over `adb` via `app_process`, no Accessibility Service toggle | Companion Android app installed on the phone with Android Accessibility Service enabled |
| Connection | Local stdio MCP server over `adb` (USB or Wi-Fi debugging) or Xcode/usbmuxd | Built-in Streamable HTTP MCP server on the phone (port `8485`, Bearer token); no `adb` needed |
| Safety / approvals | Holds payment and account-deletion taps via MCP elicitation ([approval guard](/docs/approval-guard/)) | On-phone safety prompts for sensitive or destructive actions |
| Several agents on one phone | Yes on Android 13+: hidden virtual displays (`emulator-5554+a`, `+b`) while your screen stays free | Drives the phone's main screen |
| App testing & CI replay | `apps install`, `logs`, `snapshot --audit`, `save`/`replay` with no model in [GitHub Actions](/docs/replay-in-ci/) | Focused on personal Android device control and assistant tasks (settings, SMS, calls, apps) |
| Pricing & license | Free and open source (`AGPL-3.0-only`), no account or paid tier | Free to start with BYOK or paid subscription tiers (`zerotap.app`); companion agent repo on GitHub (`zerotap-app/agent`) |
| Telemetry | None ([verified in CI](/docs/no-telemetry/)) | Check `zerotap.app` privacy terms; phonedriver never phones home after binary download |

Sources checked on 29 November 2026: [zerotap.app](https://zerotap.app) and [zerotap-app/agent](https://github.com/zerotap-app/agent).

## Where zerotap wins

- **No adb or developer setup on Android.** If you do not want to enable USB debugging, install Android platform-tools, or tether a cable for initial pairing, zerotap's on-device HTTP MCP server is simpler to turn on.
- **Phone-first assistant features.** zerotap is built around controlling a personal Android handset directly (including optional system features like contacts, SMS, calls, and device settings) and also ships its own mobile assistant app.

## Where phonedriver wins

- **iPhones, iPads, emulators, and simulators.** zerotap runs on Android. phonedriver lists 20 MCP tools by default. It supports Android phones and emulators, iPhones and iPads from macOS or Windows, and the iOS Simulator on macOS.
- **No installed Android app or Accessibility Service.** phonedriver leaves no APK on the phone and works cleanly on fresh headless emulators in CI.
- **Hidden screens for agents.** On Android 13+, `PHONEDRIVER_DISPLAY=hidden` and `+a`/`+b` lanes let agents work on virtual displays while you keep using your own screen.
- **Token-saving diffs and zero-model CI replay.** Every tap waits for the screen to settle and returns only what changed, and `save`/`replay` turns working flows into deterministic GitHub Actions tests.
- **100% free and open source, zero telemetry.** No account, no subscription tier, and a CI sandbox test that kills the process if it opens any unexpected outbound socket.

## What I have not measured

I have **not** benchmarked zerotap against phonedriver on latency, token usage, or the nine real phone jobs yet, so this page compares architecture, platform support, and setup trade-offs only. If you maintain zerotap and spot anything inaccurate or out of date, [open an issue]({{REPO}}/issues).

:::receipts How we compared
- **Author & disclosure:** Written by the author of phonedriver. No affiliate links or sponsorships.
- **Sources & date:** Public `zerotap.app` site and `zerotap-app/agent` repository checked on 29 November 2026; phonedriver `0.2.0`.
- **Scope:** Architecture and capability comparison only; no speed or token benchmarks have been run against zerotap yet.
:::

## Use which

Choose **zerotap** if you only care about controlling a personal physical Android phone over Wi-Fi without touching `adb` or USB debugging. Choose **phonedriver** if you also need iOS or emulators, want nothing installed on your Android phone, want agents on hidden screens while you keep using your phone, or need zero-model [CI replay](/docs/replay-in-ci/) and [zero telemetry](/docs/no-telemetry/).

## Questions

### Does phonedriver require an Android Accessibility Service app like zerotap?

No. On Android, phonedriver runs a small helper over `adb` via `app_process` (the same pattern as `scrcpy`), so you do not install a companion APK or enable an Accessibility Service.

### Can zerotap control an iPhone or iOS Simulator?

No. zerotap targets Android only because iOS does not expose an equivalent third-party Accessibility Service for background UI automation. phonedriver supports both the [iOS Simulator](/docs/ios-simulator/) and [physical iPhones](/docs/iphone/) alongside Android.

### Which is better for testing my own mobile app in Claude Code?

phonedriver is built for app testing and CI: it installs debug `.apk` and `.app` builds, reads crash logs, runs accessibility audits (`snapshot --audit`), and replays saved `.steps` files in GitHub Actions with zero LLM tokens ([test your app](/docs/test-a-mobile-app/)).
