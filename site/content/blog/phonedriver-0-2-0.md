---
title: "phonedriver 0.2.0: an iOS Simulator without XCTest, and the feature I switched off"
seo: "phonedriver 0.2.0: the iOS Simulator without XCTest"
short: "0.2.0: the Simulator without XCTest"
meta: How phonedriver 0.2.0 reads and types on an iOS Simulator with no XCTest runner, answers an unchanged Android screen with same, and why Compose source lines shipped switched off.
description: A Simulator that answers in 314 ms with no runner, a keyboard that lost every Shift, an Android read that answers same, and 74 wrong lines that took a feature out of the release.
date: 2026-12-04
updated: 2026-12-05
label: ENGINEERING
short_card: "phonedriver 0.2.0: an iOS Simulator without XCTest"
card_sub: A keyboard that lost every Shift, a read that answers same, and the feature I switched off.
---

Until this release, the first thing phonedriver did with an iOS Simulator was start an XCTest runner under `xcodebuild`. On a Mac mini that took 2.0 s with the runner already built and 4.95 s the first time, and every Simulator in use kept one running.

In 0.2.0 the first `snapshot` of a Simulator, with the daemon stopped, takes **314 ms** at the median of 10 runs. It was 2,150 ms. No runner starts, and a session that only taps, types and scrolls never starts one.

This post is how that works and what it cost, then three more changes: an Android read that answers `same`, a page where a person answers what the agent may not, and a feature that passed its tests and still shipped switched off.

## Reading a Simulator through its accessibility translator

The runner exists because XCTest is the supported way to read another app's screen on iOS. But a Simulator is a Mac process, and the Mac has a second way in: `AXPTranslator`, in the private AccessibilityPlatformTranslation framework, with a `SimDevice` call that carries its requests into the Simulator. phonedriver's Simulator helper, `simio`, asks it for the frontmost app's tree, one batch request per element, and turns the answer into the same wire format the runner sends. Pruning, refs and rendering are the code they always were.

That tree is the accessibility hierarchy, not XCTest's view hierarchy, and it has gaps. Web content is not in it at all: 4 of 13 input elements on my testbed's Web tab. Settings' bottom toolbar answered with its search field in one read and with no children in the next. So `simio` refuses a screen that shows a known gap, and the runner starts and reads that one.

A list that runs past the screen was one of those gaps, which put Settings itself on the slow path: `launch Settings` took **14.7 s** while the runner started. Reading such a list the fast way, and still printing `2 pages scrollable↓`, brought it to **3.2 s**.

## The keyboard that lost every Shift

Typing was the last reason a plain session started the runner. I had tried the Simulator's HID keyboard in 0.1.5 and rejected it. This is what a default text field received for `x "q" 'r' -- teh ok. Gary@Mail.com`:

```text
x ‘q’ ‘r’ — teh ok. gary2mail.com
```

The curly quotes and the dash I could explain: smart punctuation. `gary2mail.com` I could not: the `@` had become `2`, so Shift was being lost.

The cause turned out to be one line of state. A Simulator honours Shift and Command only while a hardware keyboard is attached to the device. With none attached, the keys arrive and every modifier is dropped. So `simio` now attaches one for the length of the call. Two more faults were behind that one:

- the first Shift after attaching was still dropped (`wi-Fi Gary@Mail.com x1!`), so a bare Shift goes first;
- detaching right after the last key lost the keys still on their way (`x1!` arrived as `x1`), so the detach waits 100 ms.

With the three fixes, 12 of 12 texts came out exact, capitals and symbols included. Text with quotes or `--` still goes to the runner, because smart punctuation rewrites them as they are typed. So does a character a US keyboard has no key for, and anything over 200 characters.

## What the keyboard costs

Attaching a hardware keyboard hides the software one, and it comes back about **1.1 s** after the detach. The reply waits for that, so it sees the screen a person would.

phonedriver types text over 16 characters in runs and checks the field between them. My first version attached and detached for each run, so a 23-character `type` paid the wait twice. Holding the keyboard across the runs of one `type` brought the median from **3,630 ms to 2,309 ms** (debug builds, 20 samples in each of 4 blocks, 20 of 20 texts verified in both).

That is still slower than the runner once the runner is up: it types 102 characters in 267 ms and leaves the keyboard on screen. The trade is a session that starts in a third of a second against a `type` that takes two. And one side effect stays: after phonedriver types, Simulator.app's Connect Hardware Keyboard is off for that device.

## An Android read that answers `same`

On Android the helper walked the accessibility tree on every read, 11 to 52 ms a walk, whether or not anything had changed.

The obvious cache listens for accessibility events and re-walks when one arrives. I measured that before building it, and it would have lied. A Compose text change, a WebView DOM change and a text set inside a view group that swallows its events all changed the tree and sent no event.

So three things dirty the cached walk: any accessibility event, any call that acts, and any frame composed on a mirror of the display at a sixteenth of its size. Nobody reads that mirror's pixels. It exists so that drawing counts as a change. When none of the three has happened, the helper answers `same` in **0.03 to 0.06 ms** on the device, and the read from the host fell from 11 to 52 ms to **1.6 to 4.4 ms**.

A change that draws nothing and announces nothing gets past all three. For that, the 32nd `same` in a row, or the first one more than 10 s after its walk, walks anyway and compares. An app caught changing unannounced is walked on every read from then on. Until that sample, a call that only looks (`snapshot`, `find`, `wait`, `assert`) can read such a change as unchanged. A call that can act never can: a tap, a type or a scroll walks every read, because a stale tree is tolerable for a look and not for aiming a tap or asking the approval guard.

So a tap gains nothing from the cache but the bytes. I tried a narrower `same` for calls that act and took it out before the merge: "tap, then what changed" measured 385 ms without it and 363 ms with it, and the block medians overlapped.

## A page where the person answers

The [approval guard](/blog/letting-claude-order-dinner-without-letting-it-spend-your-money/) holds a tap on Pay and asks you in your MCP client. A headless `claude -p` has nobody at the client, so the form is cancelled and the agent can only ask in chat.

`phonedriver live` serves a page on 127.0.0.1 that shows each phone as the agent drives it. When a client cannot show the form, the question goes there.

<figure class="shot"><img src="/assets/live/approval.jpg" width="1440" height="900" alt="The live page turned orange. The headline says Your agent is asking you. A card asks Tap Place order · $12.00? in phonedriver testbed, lists 2 x Pad thai, Deliver to 12 Elm St and Total $12.00, and has the buttons Decline and Allow." loading="lazy" decoding="async"><figcaption>A held tap on 5 December 2026, from an MCP client with no approval prompt. The app is phonedriver's testbed, not a shop.</figcaption></figure>

An audit before the release found the hole in it. The daemon refused an approval answer only from a connection that greeted as `mcp`. Any other local client could watch the device, read the open question's id from the event and answer `allow`. An agent with a shell is a local client.

Now the daemon mints 32 random bytes when it starts and writes them to a file only your account can read. `phonedriver live` sends that token with every answer. A connection without it sees each question with its id removed, and cannot answer, take the phone over or resume a stopped agent from the page.

It is not a wall between programs of one user: a process running as you can read the file. It stops what reaches the daemon through the protocol alone, which is where a model writing JSON to a socket lives.

## The feature I switched off

`snapshot --source` ends each element's line with the file and line of the code that made it. It works for Flutter debug builds, React Native dev builds and Android layout XML. For Jetpack Compose I built a reader that loads into a debuggable app and names the composable call behind each element. On the testbed's two Compose screens every element got its own call's line.

Then a third re-check used screens that move by themselves: a `LazyColumn` that jumps to an item every 1.2 s, two texts swapped by an offset every 40 to 80 ms, pagers scrolled from code. **74 of 857 placed lines were wrong on Compose 1.12.1, and 76 of 784 on 1.9.4.** Nothing flagged them. The accessibility tree can lag the reader by a whole row, and after a one-row jump rows 0 to 9 of the tree sit exactly on the reader's boxes for rows 1 to 10, so every check by geometry passes.

A wrong source line with no warning is worse than no line, because an agent will edit the file it names. In 0.2.0 a Compose app gets its layout lines only and the snapshot says `Compose source lines are not in this release`. The reader is still in the code, off. The fix needs the text each call drew, compared with the element's own in the same read, and it did not fit before the release.

## What is proven only against fakes

The release has more in it than this post: [assertions and build diffs](/docs/qa-and-ci/) for saved runs, [scenes on two phones](/docs/forks-and-scenes/), and [TypeScript and Python SDKs](/docs/sdks/). Some of it has not met real hardware:

- React Native hot reload in `dev` passes against a fake Metro server and has not run on a real React Native app.
- On the live page, hold and drag were tested against a fake device only. Click and type ran on an emulator.
- CPU share, thread count and screen rate on an iPhone were proven against recorded message shapes, not on an iPhone.

## Numbers against other tools

The numbers above are each one build of phonedriver against the build before it. When this post went up, the three published benchmarks were still 0.1.x runs. Two were run again on 0.2.0 on 5 December 2026:

- **[Speed against adb](/benchmarks/):** a 1,000-row list reads in 8.3 ms against 2,047.4 ms. The ratio of the medians is 247x and the low end of its interval is 204x, which is the number I headline. A screenshot takes 5.2 ms against 229.5 ms.
- **The nine phone jobs:** mobile-mcp 1.0.21 used 2.7x the tokens of phonedriver 0.2.0. In November it was 6.9x: since then phonedriver's total went up 86% and mobile-mcp's went down 27%. phonedriver passed 26 of 27 runs and mobile-mcp 18 of 18.

The Simulator suite against simulator-use has no published 0.2.0 run yet, and its pages still show 0.1.5.

The row to watch there is Simulator typing. The 0.1.5 run lost it to simulator-use, which presses keys on the Simulator's hardware keyboard while phonedriver typed through XCTest and waited for the on-screen one. Both now go through the keyboard port.

:::receipts Where each number comes from
- **Simulator first read, 2,150 ms to 314 ms:** Mac mini, median of 10, [decisions D156 to D158]({{REPO}}/blob/main/docs/decisions.md).
- **Keyboard findings and the 12 of 12:** iPhone 17 Pro Simulator, iOS 26.5, D1155. One attach per `type`: D1172.
- **Typing 3,630 ms to 2,309 ms and the Android rows:** [`docs/bench/speed.md`]({{REPO}}/blob/main/docs/bench/speed.md), "0.2.0 against its speed fixes". The Simulator rows are debug builds.
- **The `same` cache:** emulators of API 26, 33 and 37, D635 to D641.
- **The human token:** D1160. **Compose lines:** D864 to D873 and D899 to D910.
- **Everything else:** the [changelog](/changelog/) for 0.2.0.
:::
