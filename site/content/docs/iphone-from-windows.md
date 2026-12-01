---
title: How to control an iPhone from Windows without a Mac
seo: Control a real iPhone from Windows with an AI agent, no Mac
nav: iPhone from Windows
meta: An AI agent on Windows can read and tap a real iPhone with no Mac, no jailbreak and a free Apple ID. The steps, the tap speeds and what does not work.
description: Let Claude Code, Codex or Cursor on Windows control a real iPhone over USB or Wi-Fi, with no Mac and a free Apple ID. Steps, measured speed and limits.
updated: 2026-11-30
date: 2026-11-30
---

Yes, an AI agent on Windows can control a real iPhone without a Mac. You install phonedriver's small test runner, signed with a free Apple ID in Sideloadly, and phonedriver reads the screen as text and taps through it over USB or Wi-Fi. It needs iOS 17 or later and no jailbreak.

## What you need

- A Windows PC with Node 18 or later. Tested on Windows 11.
- An iPhone or iPad on iOS 17 or later, and a cable for setup.
- An Apple ID. A free one works, and its signature lasts 7 days.

## Steps

1. Install **Apple Devices** from the Microsoft Store (or iTunes). Plug the phone in, unlock it and tap Trust.
2. Download `PhonedriverRunner.ipa` from the release of the phonedriver you run ([the latest]({{REPO}}/releases/latest/download/PhonedriverRunner.ipa); `phonedriver doctor` gives the link for yours). GitHub's macOS machines build it unsigned with each release. From 0.1.7 its checksum is beside it (`PhonedriverRunner.ipa.sha256`), and `gh attestation verify PhonedriverRunner.ipa --repo hridaya423/phonedriver` shows it came from the release workflow.
3. Install it with [Sideloadly](https://sideloadly.io), signed with your Apple ID. A free Apple ID's signature lasts 7 days, and Sideloadly can sign it again. phonedriver never sees your Apple ID. On the phone, trust it under Settings > General > VPN & Device Management.
4. Turn on Settings > Privacy & Security > Developer Mode and restart the phone.
5. Run `phonedriver ios setup --download-ddi`. It downloads Xcode 27.2's developer disk image once from [doronz88/DeveloperDiskImage](https://github.com/doronz88/DeveloperDiskImage) at a pinned commit, checks each file's SHA-256, and mounts it. With the three files from a Mac's Xcode, use `--ddi <folder>` instead. Then it finds the runner and starts it.
6. Optional: with the phone still plugged in and unlocked, `phonedriver ios wifi on`, then unplug it. It stays in `phonedriver devices` while both are on the same network and the phone is awake. Everything goes through the pairing's encrypted tunnel, and phonedriver checks that the phone on the network is the one it paired with. A pairing made before 0.1.7 cannot be checked, so phonedriver asks you to plug the phone in and run `phonedriver ios wifi on` once more.

Then add phonedriver to your agents with `npx -y phonedriver init`, and ask for something on the phone.

## How fast it is

Tested on an iPhone 16e (iOS 26.5) from Windows 11. A tap takes **1.3 to 1.5 s** from Windows, against **0.45 to 0.53 s** from a Mac, because the screen's settle is read from polled screenshots.

| | Cable | Wi-Fi |
|---|---|---|
| Setup | Tested | Needs the cable once |
| `snapshot`, `screenshot`, `tap`, `press back` | Tested | Tested |
| `type` | Tested | Not tested |
| `doctor`, `apps`, `launch` | Not tested | Tested |

## What does not work

- **The iOS Simulator.** It needs a Mac with Xcode.
- **Building your app.** Windows has no Xcode. phonedriver drives apps already on the phone.
- **Unlocking.** phonedriver never types a passcode. A locked phone drops off Wi-Fi now and then, and the next command connects again in 10 to 19 s.
- **Linux is unproven.** It takes the same path with usbmuxd, but it has not been tried on a phone.

For a Mac, see [Real iPhone](/docs/iphone/).
