---
title: How to watch an AI agent drive a phone in your browser
seo: Watch an AI agent use a phone live, and approve its taps
nav: The live page
meta: phonedriver live serves a page on your machine that shows each phone as an agent drives it, asks you before a tap that pays, and lets you take the phone over.
description: phonedriver live serves one page on this machine where you watch every phone an agent drives, answer the approval for a tap that pays, and take the phone over.
updated: 2026-12-04
date: 2026-12-04
---

`phonedriver live` serves one page, on this machine only, that shows each phone and what the agent does to it as it happens. It is also where you answer the approval guard when your agent's client cannot ask you, and where you take the phone out of the agent's hands.

```console
$ phonedriver live
live at http://127.0.0.1:47113/#k=3f9c…   (this machine only; Ctrl-C to stop)
```

Open that address in a browser on the same machine.

<figure class="shot"><img src="/assets/live/watch.jpg" width="1440" height="900" alt="The live page with one Android emulator on it. On the left, the line Idle for 151 ms and the last call, tapped @e86 Timers, new screen. In the middle the phone's Clock app on its Timers tab, with a ring on the tab where the tap landed. On the right, the run: nine calls with their times and outcomes." loading="lazy" decoding="async"><figcaption>The page on 5 December 2026, during a run on an Android 17 emulator. The ring on the phone is where the agent's tap landed.</figcaption></figure>

## What the page shows

- **The phone's screen**, decoded in the browser from the video stream the phone already sends to phonedriver. A device with no video stream (an iOS Simulator, an iPhone) is shown as a picture taken every 250 ms.
- **One line that says what the agent is doing** and for how long: `Working 2.6 s`, `Idle for 34 s`, `The phone needs you`.
- **The run.** Each call with the line the agent got back, its outcome (`new screen`, `no change`), the time it took, the pauses between calls, and what the agent did after a failure. Pointing at a line shows where its touch landed. Each tap, long press, swipe and drag is drawn on the screen as it happens.

A phone no agent holds is not opened until you press `Show screen`. A page opened after the agent started shows its last 30 calls on each phone and any question still waiting.

## Answer an approval

When a tap would spend money or delete an account, phonedriver holds it and asks you. In a client that shows MCP's approval prompt, such as Claude Code, the question appears there. The page takes the question in two cases: the client cannot show the prompt, or it dismisses the prompt in under a second, as `claude -p` does. Then the page turns orange and shows the button, the app and the text near the button, with `Decline` and `Allow` on the `D` and `A` keys. Allow taps that one button once. The agent never sees the question.

<figure class="shot"><img src="/assets/live/approval.jpg" width="1440" height="900" alt="The live page turned orange. The headline says Your agent is asking you. A card asks Tap Place order · $12.00? in phonedriver testbed, shows the lines 2 x Pad thai, Deliver to 12 Elm St, Total $12.00, and has the buttons Decline and Allow." loading="lazy" decoding="async"><figcaption>A held tap, 5 December 2026. The client was a script speaking MCP with no approval prompt, and the app is phonedriver's own testbed.</figcaption></figure>

How the question reaches you depends on the client:

| Client | Where you answer |
|---|---|
| Claude Code, Cursor, and other clients with MCP elicitation | The client's own prompt |
| `claude -p`, Zed, and clients that cannot show the prompt | The live page, when one is open. With no page open, the agent is told nothing was tapped and to ask you in chat |
| Codex and VS Code | The client's prompt if your version shows it, otherwise as the row above |
| The command line | Nothing is asked. The command prints what was held and exits with code 5 |

After a held call on the command line, an agent runs the same command again with `--autonomous` only once you have said yes. [The approval guard](/docs/approval-guard/) lists which taps are held.

## Take the phone over and hand it back

`Take over` (or `T` with the phone in focus) gives you the phone: click to tap, type to type, hold to long-press and drag to swipe. `Esc` or `Hand back` returns it. Closing the page hands back too.

While you have the phone, the agent's calls on it wait and say why. After you hand back, the agent's first call that acts does nothing and gets the screen as you left it, so it does not act on a screen that is gone. What you type into a password, one-time-code or card-code field while you have the phone is masked in every reply the agent gets afterwards.

Your own tap on Pay is not asked about. An agent cannot reach this path.

`Stop the agent` stops it on that phone until you press `Resume the agent` or run `phonedriver resume`. On an Android phone, Volume Down twice does the same from the phone.

## Inspect what the agent read

`Inspect` (or `I`) draws a box around every element the agent last read. Pointing at a box shows the element's line as `snapshot` prints it, and a click copies the command that taps it: `phonedriver tap "Display & touch"`, or `tap @e6` when the label is not unique. It uses the screen the agent was last shown and does not read the phone again.

<figure class="shot"><img src="/assets/live/inspect.jpg" width="1440" height="900" alt="The live page in Inspect mode. A box sits on the Taps tab of the testbed app and a label beside it reads @e2 button Taps, click to copy phonedriver tap Taps. The run on the right lists fifteen calls, one failed." loading="lazy" decoding="async"><figcaption>Inspect on the testbed app. The red line in the run is a tap that found nothing, with the hint the agent got.</figcaption></figure>

## Several phones

With more than one phone the page is a wall of large tiles, the one that needs you first. Click a tile or press its digit to focus it.

<figure class="shot"><img src="/assets/live/wall.jpg" width="1440" height="900" alt="Four phone screens side by side on the live page. The first, on Settings, has an orange outline and says The phone needs you. The second shows the testbed's order screen, idle for 13 s after the allowed tap on Place order. The third, on the Clock app, has a green outline and says Working 353 ms, launch com.google.android.deskclock. The fourth, on Contacts, is idle." loading="lazy" decoding="async"><figcaption>Four screens of one emulator: its own and three lanes. The lane whose agent waits for a person is first.</figcaption></figure>

Phones on other machines appear too once [`phonedriver farm up`](/docs/forks-and-scenes/#a-farm-over-ssh) has connected them. Your answer goes to the machine that has the phone.

## Who can answer

The page listens on 127.0.0.1 only. Every request needs the right `Host`, the page's own `Origin` and the key in the address, and the page fetches nothing from any other address.

Since 0.2.0 the daemon also keeps a human token. It mints 32 random bytes when it starts and writes them to `human.token` in phonedriver's home, readable by your account only. `phonedriver live` reads the token and sends it with every answer, takeover and resume. A connection without it is refused when it tries to take a phone over, answer an approval or resume a stopped agent from the page, and it sees each approval without the id needed to answer it. So an SDK script, an MCP client or a model writing JSON to the daemon's socket cannot answer for you.

The token is not a wall between programs of one user account. A process running as you can read the file. It stops what reaches the daemon through the protocol alone.

## Options

- `--port <N>` picks the port. Otherwise the system picks one. With `--port`, the key in the address stays the same across restarts, so an open tab keeps working. Delete `run/live-<N>.key` in phonedriver's home if you shared the address.
- `--notify-link` lets a click on a desktop notification open the page. On macOS the click needs `terminal-notifier`, on Linux `notify-send` with actions and `xdg-open`. Clicks have been proven in tests of the commands they run, not on a real desktop.
- From another machine, forward the port with `ssh -L`.

## Limits

- **Delay.** On a HONOR X8 over USB the page was 129 to 135 ms behind the phone at the median. On an Android emulator it is 200 to 700 ms, which is the emulator's software encoder; phonedriver adds about 40 ms.
- **What was run where.** Clicking to tap and typing ran on an Android emulator. Hold, drag, and the `Teach` button, which saves your clicks as a flow, were tested against a fake device only.
- **An iPhone has no stop of its own.** phonedriver cannot see its volume keys, so its stop is the page's button.
