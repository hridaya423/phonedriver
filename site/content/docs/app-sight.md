---
title: How to see the code, requests and cost behind a mobile screen
seo: Source lines, network requests and frame costs for a mobile app
nav: Source lines, requests and cost
meta: phonedriver names the source line that made an element, the request behind a tap, and what an action cost in frames, memory, battery and disk. With the limits of each.
description: phonedriver can name the line of your code that made an element, the request behind a tap, and what an action cost in frames, memory, battery and disk. dev returns to the screen you are editing after each build.
updated: 2026-12-04
date: 2026-12-04
---

A snapshot says what is on the screen. These commands say what is behind it: the line of code that made an element, the request a tap sent, what an action cost the app. An agent that fixes your app reads them in place of a guess.

## The code behind an element

Experimental. `snapshot --source` ends each element line with the file and line of the app's code that made it, and `where` gives one element's:

```console
$ phonedriver snapshot --source
app dev.phonedriver.testbed.flutter (Flutter Testbed)
@e1 group "Taps"  ← lib/main.dart:83
@e2 button "Elevated"  ← lib/main.dart:118
…
source: Flutter debug build, 8 of 13 elements
$ phonedriver where "#b1"
lib/main.dart:118:11  ElevatedButton (label at :121)
```

| App | Where the line comes from |
|---|---|
| Flutter debug build | The app's widget inspector, through adb to the Dart VM service. About 110 ms a read on an API 37 emulator |
| React Native dev build | React's DevTools hook and Metro, both on loopback. Metro must run on the machine phonedriver runs on. Seen on React Native 0.88.1 |
| Android views | The layout XML compiled into the APK, by `android:id` or by text. No debug build needed, nothing runs on the device |

Over MCP it is `snapshot` with `source: true`. Without it the snapshot is unchanged and nothing more is read.

**Jetpack Compose lines are switched off in 0.2.0.** A last re-check found wrong lines that nothing flagged on screens that move by themselves, such as a pager or a list that jumps to an item: 74 of 857 placed lines were wrong on Compose 1.12.1 and 76 of 784 on 1.9.4. A Compose app gets its layout lines only, and the snapshot's last line says `Compose source lines are not in this release`. The reader stays in the code, off.

A Flutter profile or release build, a bundled React Native build and iOS give no lines. Each says why in one line.

## The request behind a tap

On a page whose requests phonedriver can see, a reply names the request that explains what the action did:

```console
$ phonedriver tap "Place order"
ok tapped "Place order" · no change after 512ms
net POST /api/checkout 422 in 310 ms
$ phonedriver wait request:"/api/orders"
ok GET /api/orders 200 in 96 ms
```

A reply gains a `net` line for each request that began during the action and failed, and for each still running when the screen settled. A tap whose requests all answered gains nothing. A line is the method, the path, the status and the time. It never holds a header, a body or a query value.

```console
$ phonedriver logs --net --failed
POST /api/address 422 in 11 ms
GET /api/feed 500 in 7 ms
GET /api/ping still running after 41.2 s
```

Which requests are seen:

- **Android.** A web view in a debug build, and a page in Chrome. A native screen and an app's own requests outside its web view are not seen.
- **iOS Simulator.** An app started with `launch <app> --net`. An https request is named by method, host, status and time, and its path is shown as `/…` because Apple hides it.
- **iPhone, over the cable.** `launch <app> --net` reads the app's packets from the phone. An https request names its host and says its status is encrypted.

## What an action cost the app

`--expect perf` reads the app's frames and memory before an action and after it:

```console
$ phonedriver tap "Jank" --expect perf
ok tapped "Jank" · new screen
perf 25 frames, 24 janky, 22 slow ui, worst 650 ms, memory 195 to 195 MB (+0)
```

The CLI prints the line only when the action was notable: its memory grew by 20 MB, or the app's own UI thread ran late in enough of its frames. `phonedriver perf` lists the session's notable actions. On iOS the order reads memory and no frame times, and the line says so.

`assert perf "jank<=5" "mem_mb<=250"` holds a saved run to those numbers. See [QA and CI](/docs/qa-and-ci/#hold-the-screen-to-a-condition).

## Battery and disk

`drain` sends the app to the background, waits, and reports what it held and used:

```console
$ phonedriver drain com.example --idle 6
drain com.example over 7 s in the background: wake lock "jobs:drain" held for 6 s, power estimate needs a phone
```

`storage` reports what the app wrote since a baseline: preference entries, SQLite rows and files.

```console
$ phonedriver storage com.example --begin
storage com.example baseline kept: 0 preference entries, 1 files, 0 tables
$ phonedriver storage com.example
storage com.example 3 changes since the baseline
pref settings dark_mode: true -> false
row databases/orders.db/orders: 9 -> 10 rows, added 10|tea|19
file files/receipt-20.txt: added (7 B)
```

A value whose key names a secret, or whose shape is one, is shown as `•••(n)` with its length. The baseline stays in the daemon's memory, and nothing is copied to your computer.

## The links that crash the app

```console
$ phonedriver routes com.example --fuzz
routes com.example fuzzed 3 links with 54 inputs in 168 s: 2 crashes
crash com.example://product/: java.lang.IndexOutOfBoundsException at com.example.MainActivity.product(MainActivity.java:121)
crash com.example://product/9223372036854775808: java.lang.NumberFormatException: For input string: "9223372036854775808" at com.example.MainActivity.product(MainActivity.java:121) (+9 more inputs, same exception)
```

`routes` lists the links the app answers. `--fuzz` sends each a fixed list of awkward inputs, one at a time, and prints one line per crash with the exception and the code that threw it. It sends links only, no taps, so a screen that needs a state first is not reached.

## Back on the screen after each build

`phonedriver dev <app file> --path <name>` installs each build of an app, goes down one of its saved paths, and prints what changed on the screen the path arrives on:

```console
$ phonedriver dev app/build/outputs/apk/debug/app-debug.apk --path checkout
watching app/build/outputs/apk/debug/app-debug.apk · path checkout (4 steps)
14:02:11 installed (3.4 s) · replayed checkout (14.3 s)
  app com.example.shop (Shop)
14:05:40 installed (1.3 s) · replayed checkout (26.3 s)
  ~ button "Pay now" → "Place order"
  + text "Free delivery over $30"
14:07:02 installed (2.7 s) · crashed at step 3: java.lang.NullPointerException at com.example.shop.Cart.onPay(Cart.kt:88)
```

Give the build command after `--` and `dev` watches your sources as git sees them and builds on each change. A coding agent runs one round after its own build with `--once`, which exits 0 when the path arrived and 1 when it did not.

For a Flutter or React Native app, a Dart or JavaScript change is hot reloaded with no build:

```text
watching this folder, hot reloading Flutter through the VM service · path checkout (2 steps)
14:02:11 attached to `flutter run` · replayed checkout (3.1 s)
14:02:40 hot reloaded (0.8 s)
  ~ button "Pay now" → "Place order"
```

Flutter needs `flutter run --vmservice-out-file=.dart_tool/phonedriver.vm` in one terminal and `--vm-service .dart_tool/phonedriver.vm` on `dev`. React Native reloads through Metro.

## Limits

- **Compose.** No source lines in 0.2.0, as above.
- **React Native hot reload** is proven against a fake Metro server in tests. It has not been run on a real React Native app. Flutter was reloaded live on an API 37 emulator.
- **An emulator's frame times** come from the computer's renderer, so only the app's own thread and its memory count there.
- **Power.** An emulator has no battery, and a phone counts power only while it runs on its battery. No mAh figure has been counted on a phone off its charger.
- **`storage` and `routes`** run on Android and the iOS Simulator. An iPhone's app data and routes are not read, and a non-debuggable app on a phone is refused.
- **iPhone CPU, thread and screen-rate figures** were proven against recorded message shapes, not on an iPhone.
- **`dev` with a Simulator `.app`** is accepted and was not run.
