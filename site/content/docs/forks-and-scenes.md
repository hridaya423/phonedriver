---
title: How to copy an emulator, rewind an app and test two phones in one run
seo: Fork an emulator, rewind app data, test two phones at once
nav: Forks, checkpoints and scenes
meta: phonedriver fork copies an Android emulator or iOS Simulator, checkpoint saves and restores an app's data, and a scene replays one run on two phones.
description: fork copies an Android emulator or an iOS Simulator so several agents start from one state, checkpoint puts an app's data back, and a scene replays one run on two or three phones.
updated: 2026-12-04
date: 2026-12-04
---

These commands are for runs that need more than one phone, or the same starting point more than once. `fork` copies an emulator or a Simulator, `checkpoint` saves an app's data and puts it back, a scene is one saved run with two or three people in it, and `farm up` makes the devices of other machines work as local ones.

## Copy an emulator or a Simulator

`fork` makes copies of a device that holds an app with its state, so several agents start from the same place:

```console
$ phonedriver fork avd:Pixel_Tablet_API_37 -n 1
ok forked Pixel_Tablet_API_37 into 1 · 83.8 s
android:emulator-5556  Pixel_Tablet_API_37 (fork 1)  booted
```

An Android copy is the AVD started again, read-only, on a console port of its own. It reads the AVD's disks and keeps what it changes in files that go away when it stops, so copies never write the AVD or its snapshots. The emulator allows a second instance only while every running one is read-only, so fork an AVD that is off.

```console
$ phonedriver fork "iPhone 17" -n 2
ok forked iPhone 17 into 2 · 36.3 s
sim:F1A2…  iPhone 17 (fork 1)  booted
sim:9C0D…  iPhone 17 (fork 2)  booted
$ phonedriver fork list
sim:F1A2…  iPhone 17 (fork 1)  of sim:E02F…  booted  held by agent1
$ phonedriver fork rm --all
ok removed 2 forks
```

A Simulator's copy carries what is on the source's disk: apps, their data, settings and keychain files. It boots cold, so nothing that was running comes with it. The source has to be shut down; `fork --stop` shuts a running one down for the copy and starts it again. Copies live in a device set of their own under phonedriver's home, so Xcode's and `simctl`'s lists do not show them.

Each copy is a device of its own: `devices` lists it and a session leases it. On a quiet Mac mini each Simulator copy took 3.3 s and 7.5 MB to make, four booted together in 19.6 s, and a booted copy took about 1.2 GB of memory. `fork` is a command, not an MCP tool.

## Save an app's data and go back to it

```console
$ phonedriver checkpoint signed-in --app Shop
ok checkpoint "signed-in" · Shop's data, 238 KB · 1.3 s · the app was started again
$ phonedriver checkpoint rewind signed-in
ok rewound Shop's data to "signed-in" (saved 12 minutes ago, 238 KB) · 2.5 s
```

`checkpoint <name> --app Shop` stops the app, copies its data folder and starts the app again. `checkpoint rewind <name>` replaces the app's data with the saved copy, starts it on its first screen and prints the screen. An agent can sign in once, save, and return to the signed-in app before each attempt.

Without `--app`, an Android emulator saves its whole state: disk, memory and every running app, about 320 MB on an API 31 image in 2 s. A rewind of that loads in about 4 s. The emulator's own snapshots are never touched.

The data is the app's own files, databases and preferences. A Simulator's keychain, a granted permission and an account on the device are not in it.

## Two people in one run

A scene is a steps file whose steps name who does them, for an app with two people in it: one sends, the other sees it. Drive both phones, then save both sessions as one file in the order the steps were done:

```console
$ phonedriver save live/chat.steps --as alice=emulator-5554 --as bob=emulator-5562
saved 7 steps to live/chat.steps
1. bob: launch dev.phonedriver.testbed
2. bob: open dev.phonedriver.testbed://tab/peer
3. alice: launch dev.phonedriver.testbed
4. alice: open dev.phonedriver.testbed://tab/peer
5. alice: type "see you at 6" into "Message"
6. alice: tap "Send to peer"
7. bob: wait "see you at 6"
```

`replay` binds each name to a device and runs the steps in the file's order, with no model:

```console
$ phonedriver replay live/chat.steps --as alice=emulator-5554 --as bob=emulator-5562
replayed 7 steps on 2 devices in 6.3 s, 1 typed text verified (run 402f1979)
1. bob    restarted phonedriver testbed
2. bob    opened dev.phonedriver.testbed://tab/peer
3. alice  restarted phonedriver testbed
4. alice  opened dev.phonedriver.testbed://tab/peer
5. alice  typed into @e32 · verified
6. alice  tapped @e33 "Send to peer"
7. bob    "see you at 6 402f1979" appeared after 1 tree read
```

The scene has one `{{run}}`, so the text one phone types with it is the text the other waits for. A failure names the step, the person and the phone, shows that phone's screen and says how to go on. The approval guard, secrets and the app scope hold on each phone.

Over MCP, `replay` takes `as`, an object from each name to a device. [Replay in CI](/docs/replay-in-ci/) covers steps files, secrets and variables.

## Steps at the same moment

A line `{"together": [...]}` runs one step for each of several people at once, and the next line starts when all of them have finished. A wait, check or assert may carry `"within_ms"`: it fails when what it waited for came later than that after the line before it.

```json
{"as":"alice","method":"act","params":{"action":{"kind":"tap","target":{"text":"Send"}}}}
{"together":[{"as":"bob","method":"wait","params":{"condition":{"appears":{"text":"see you at 6"}}},"within_ms":2000},{"as":"carol","method":"wait","params":{"condition":{"appears":{"text":"see you at 6"}}},"within_ms":2000}]}
```

The step's line says the time: `2. bob    saw "see you at 6" · 840 ms of 2000 ms`. The time is the client's clock and includes about one screen read.

## One app under several accounts

On Android 13 and later, a [lane](/docs/several-agents-on-one-phone/) can run as an Android user of its own, so one emulator runs one app two or three times, each with its own data and account. In a scene, `--profile` makes the profile for one run and removes it when the run ends:

```sh
phonedriver replay chat.steps --as alice=emulator-5554+a --as bob=emulator-5554+b --profile bob=dev.phonedriver.testbed
```

This is experimental and heavy for the emulator. `profile new` took 11 to 267 s on API 37 emulators on a Windows host, about 40 s on a quiet computer.

## A farm over ssh

Put each machine that has devices in a `phonedriver.toml` and run `phonedriver farm up`. It needs the same phonedriver version on every machine and `ssh` that works without a prompt. Nothing listens on any machine and there is no tunnel to make.

```toml
[hosts.winbox]
ssh = "me@winbox"
binary = "C:/tools/phonedriver.exe"
adb_server = "tcp:127.0.0.1:5037"

[hosts.minibox]
ssh = "minibox"
```

```sh
phonedriver farm up
phonedriver devices
phonedriver --device winbox/android:emulator-5554 snapshot
phonedriver farm status
phonedriver farm down
```

`devices` lists every host's devices as `host/id`. A file you ask for lands on your machine: `record -o clip.mp4` writes `clip.mp4` here. Approvals, the stop switch and [the live page](/docs/live/) work as for a local phone, and your answer goes to the host that has the phone.

If a link drops, the next call says `host winbox is down` and the link comes back by itself. A host on another version is refused, and both versions are named.

## Limits

- **A phone cannot be copied.** `fork` refuses one, and so does a whole-device `checkpoint`. On a phone, `checkpoint --app` saves only an app phonedriver installed.
- **A release app on an Android emulator** cannot be read for a checkpoint unless the image gives root. A Google APIs image does and a Play Store one does not.
- **Scenes are experimental.** They ran on two Android emulators, 10 replays of 10, and through MCP on an emulator with a Simulator, 5 of 5. Two Simulators, a physical phone and two machines in one scene are not tried.
- **Several accounts have crashed emulators.** On a busy Windows host with an NVIDIA card an emulator process with profiles on it exited six times. With the emulator's software renderer, three accounts passed 6 of 6 runs, a small count.
- **`doctor`, `init`, `start`, `wifi`, `ios`, `boot` and `fork`** work on the machine they run on and say so for a `host/device`.
