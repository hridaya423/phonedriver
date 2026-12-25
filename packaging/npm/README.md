<p align="center"><img alt="phonedriver: let your AI agent use a phone. Android and iOS, CLI and MCP." src="https://raw.githubusercontent.com/hridaya423/phonedriver/main/.github/assets/social-preview.png" width="100%"></p>

# phonedriver

**phonedriver is an open-source MCP server and CLI that lets AI agents like Claude Code, Codex and Cursor see and control Android and iOS phones.** It shows a screen as numbered text, every tap, type or swipe returns only the lines that changed, and it asks you before it taps Pay.

- **2.7x fewer tokens than mobile-mcp** on nine real phone jobs, with 26 of 27 runs passed.
- **204x faster than adb** at reading a screen (8.3 ms against 2,047.4 ms).
- **Asks before it pays.** A tap on Pay, Buy now or Place order is held until you approve it.
- **No telemetry.** No app to install on an Android phone.

[Website](https://phonedriver.dev) · [Docs](https://phonedriver.dev/docs/) · [Benchmarks](https://phonedriver.dev/benchmarks/) · [GitHub](https://github.com/hridaya423/phonedriver)

<p align="center"><img alt="Claude Code drives an Android phone through phonedriver on the real dominos.co.uk website, fills the basket and the checkout, and taps Buy with GPay. phonedriver holds the tap and asks the human." src="https://raw.githubusercontent.com/hridaya423/phonedriver/main/.github/assets/demo.gif" width="100%"></p>

## Install

Add it to your agent as an MCP server. Nothing else to install: `npx` downloads one binary on first run.

```sh
claude mcp add phonedriver -- npx -y phonedriver mcp     # Claude Code
codex mcp add phonedriver -- npx -y phonedriver mcp      # Codex
```

Cursor, VS Code, Windsurf or any other MCP client: a stdio server with command `npx` and args `["-y", "phonedriver", "mcp"]`.

```json
{ "mcpServers": { "phonedriver": { "command": "npx", "args": ["-y", "phonedriver", "mcp"] } } }
```

Then start an Android emulator, plug in an Android phone with USB debugging on, or boot the iOS Simulator, and check the setup:

```sh
npx -y phonedriver doctor     # says ok, warn or fail for adb, Xcode and each device, with the fix
npx -y phonedriver devices
```

Now give your agent a job that only a phone can do:

> Open my app, sign up with a new account, and tell me every bug you find on the way.

## What the model sees

A screen arrives as a short numbered list, not a screenshot and not XML:

```console
$ npx -y phonedriver snapshot
app com.android.settings (Settings)
@e1 button "Search Settings"
@e2 group scrollable↓
  @e3 button "Google" "Services & preferences"
  @e4 button "Network & internet" "Mobile, Wi‑Fi, hotspot"
  @e10 button "Display & touch" "Dark theme, font size, touch"
```

The model taps by number. phonedriver waits until the screen stops changing and replies with only what changed:

```console
$ npx -y phonedriver tap @e24
ok tapped @e24 "Dark theme"
~ @e24 switch "Dark theme" off → on
```

## Benchmarks

Nine jobs that only a phone can do, Claude Sonnet 5.5, three instances of one Android emulator, 5 December 2026. A script checked the phone's own data afterwards.

| Tool | Runs passed | Tokens | Time |
|---|---|---|---|
| **phonedriver 0.2.0** | **26 of 27** | **1,226,236** | **7.3 min** |
| mobile-mcp 1.0.21 | 18 of 18 | 3,328,365 | 11.5 min |

On 10 November 2026, with phonedriver 0.1.0 and mobile-mcp 1.0.16, the ratio was 6.9x. phone-harness was not run again: that day phone-harness 0.3.3 passed 14 of 18 runs with 1,127,495 tokens, where phonedriver 0.1.0 used 657,542.

Speed against plain adb, median of 50 runs on an Android 17 emulator, phonedriver 0.2.0, 5 December 2026:

| Operation | phonedriver | adb | Faster |
|---|---|---|---|
| Read a 1,000-row screen | 8.3 ms | 2,047.4 ms | 204x |
| Read the Settings screen | 28.3 ms | 2,076.5 ms | 65x |
| Screenshot | 5.2 ms | 229.5 ms | 35x |
| Type 100 characters | 106.0 ms | 3,040.4 ms | 29x |
| Tap, then see what changed | 573.5 ms | 2,234.4 ms | 3.9x |

Where the interval on a ratio is wide, the number is its lower bound: at the medians the list read is 247x, Settings 73x and the screenshot 44x.

Method, raw samples and every run: [phonedriver.dev/benchmarks](https://phonedriver.dev/benchmarks/). Comparisons: [vs mobile-mcp](https://phonedriver.dev/compare/mobile-mcp/), [vs phone-harness](https://phonedriver.dev/compare/phone-harness/), [vs adb](https://phonedriver.dev/compare/adb/).

## Works with

| Device | You need |
|---|---|
| Android emulator | adb |
| Android phone or tablet | adb and USB debugging |
| iOS Simulator | a Mac with Xcode |
| iPhone or iPad from a Mac | Xcode and an Apple Development certificate |
| iPhone or iPad from Windows, no Mac | Apple Devices, Sideloadly and a free Apple ID ([steps](https://phonedriver.dev/docs/iphone-from-windows/)) |

Clients: Claude Code, Codex, Cursor, VS Code and any MCP client that starts a stdio server. An agent with only a shell can run the same commands as a CLI.

## Tools

Twenty MCP tools by default, each also a CLI command: `devices`, `apps`, `snapshot`, `screenshot`, `tap`, `type`, `swipe`, `scroll`, `press`, `launch`, `wait`, `batch`, `set`, `checkpoint`, `clipboard`, `shell`, `setting`, `network` (`sensor network` on the command line), `logs`, `replay`. A 21st, `files`, is listed when `PHONEDRIVER_FILES` is set.

## Safety

- A tap on a button such as Pay, Buy now, Place order, Transfer or Delete account is held until the human approves it, through the MCP client or with CLI exit code 5. [How the approval guard works and its limits](https://phonedriver.dev/docs/approval-guard/).
- Text for a password or a one-time code goes through `type` with `secret` and never reaches logs, traces or replies.
- phonedriver sends no telemetry. A test runs the CLI, the daemon and the MCP server in a sandbox that kills the process on any connection that is not local.

## About this package

This package is a launcher. On first run it downloads the `phonedriver` binary for your platform from [GitHub Releases](https://github.com/hridaya423/phonedriver/releases), checks its SHA-256 against the `.sha256` file published beside it, caches it, and runs it. Later runs start the cached binary with no network. The launcher contacts GitHub only for that download, once per version and platform.

The binary is cached under `~/Library/Caches/phonedriver/npm` (macOS), `$XDG_CACHE_HOME` or `~/.cache/phonedriver/npm` (Linux), or `%LOCALAPPDATA%\phonedriver\npm` (Windows). Each start deletes the cached versions older than the newest two.

Platforms: macOS arm64 and x64, Linux x64 and arm64 (glibc), Windows x64. Needs Node 18 or later and `tar` (Windows 10 and later ships it). Homebrew: `brew install hridaya423/tap/phonedriver`.

## Links

[Docs](https://phonedriver.dev/docs/) · [Install guide](https://phonedriver.dev/docs/install/) · [Changelog](https://phonedriver.dev/changelog/) · [Issues](https://github.com/hridaya423/phonedriver/issues) · License: [AGPL-3.0-only](https://github.com/hridaya423/phonedriver/blob/main/LICENSE)
