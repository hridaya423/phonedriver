# iOS spikes

## I4: WebDriverAgent baseline and runner snapshot technique (2026-11-05)

**Setup.** Mac mini, Xcode 27.0 (27A266a), iOS 27.0 simulator SDK, iPhone 17 simulator running iOS 26.5 (the only simulator runtime on the mini). WebDriverAgent `3d6a4e0` built with `xcodebuild -scheme WebDriverAgentRunner test` (WDA 16.15.3). Client on the same Mac over loopback. Screens: testbed List tab (`-tab list`), testbed Taps tab (`-tab taps`), Settings root (`com.apple.Preferences`). Each row: 2 warm-up calls, then 20 timed calls; p50 and p95 in milliseconds. Spike code was `spikes/ios-runner-snapshot/` (`time_wda.py` and an Objective-C XCTest), deleted at the end of the phase.

### WDA `GET /session/:id/source` (HTTP round trip, client side)

| Screen | Settings | p50 | p95 | Elements | Tree depth |
|---|---|---|---|---|---|
| List | default (`snapshotMaxDepth` 50) | 380.7 | 388.0 | 150 | 12 |
| List | `snapshotMaxDepth` 30 | 380.7 | 383.9 | 150 | 12 |
| List | depth 30, `waitForIdleTimeout` 0, `animationCoolOffTimeout` 0, `excluded_attributes=visible,accessible,hittable` | **45.0** | 45.4 | 150 | 12 |
| List | same, `format=json` | 193.7 | 198.7 | 150 | |
| Taps | default | 109.2 | 110.2 | 59 | 8 |
| Taps | depth 30 | 109.1 | 109.6 | 59 | 8 |
| Taps | depth 30, idle waits off, excluded attributes | **26.5** | 27.3 | 59 | 8 |
| Taps | same, `format=json` | 83.7 | 85.3 | 59 | |
| Settings | default | 476.7 | 482.6 | 168 | 21 |
| Settings | depth 30 | 477.0 | 481.5 | 168 | 21 |
| Settings | depth 30, idle waits off, excluded attributes | **49.9** | 50.2 | 168 | 21 |
| Settings | same, `format=json` | 218.4 | 220.5 | 168 | |

An earlier pass (same build, 20 runs) also tried smaller depths: `snapshotMaxDepth` 15 cuts Settings to 25 of 168 elements (72 ms) and 10 cuts the List tab to 122 of 150 elements, so depth below about 21 loses real content on stock apps. Depth 30 is the smallest round value that keeps every tree complete; it does not change the time when the tree is shallower than 30.

What dominates WDA's time is the per-element `visible`, `accessible` and `hittable` attributes, not the depth: excluding them cuts 380 ms to 45 ms on the List tab. The JSON format is slower than XML because it computes more per element.

### In-process snapshot inside an XCTest (no transport)

`XCAXClient_iOS` from `[XCUIDevice.sharedDevice accessibilityInterface]`, element = first of `activeApplications`, `requestSnapshotForElement:attributes:parameters:` with `defaultParameters` plus `maxDepth`. The reduced attribute list comes from `+[XCElementSnapshot axAttributesForElementSnapshotKeyPaths:isMacOS:]` with `label, value, identifier, frame, elementType, enabled, selected, hasFocus, placeholderValue`, which returns an `NSSet` of 12 AX names (pass `allObjects`; an `NSSet` raises `array argument is not an NSArray`). Enabled and selected travel inside `XC_kAXXCAttributeTraits`. The standard list (`sanitizedElementSnapshotHierarchyAttributesForAttributes:nil`) is 22 names and is already in AX form. Defaults on this Xcode: `maxDepth`, `maxChildren`, `maxArrayCount` all `INT_MAX`.

| Screen | Variant | p50 | p95 | Nodes | Depth |
|---|---|---|---|---|---|
| List | public `-[XCUIApplication snapshotWithError:]` | 34.2 | 34.8 | 150 | 12 |
| List | AX, standard attributes, depth 30 | 24.9 | 25.0 | 150 | 12 |
| List | AX, reduced attributes, depth 30 | 20.7 | 21.0 | 150 | 12 |
| List | AX reduced + flatten to `RawNode` + JSON | **21.2** | 21.5 | 150 | 12 |
| Taps | public `snapshotWithError:` | 19.0 | 19.4 | 59 | 8 |
| Taps | AX standard, depth 30 | 13.5 | 13.7 | 59 | 8 |
| Taps | AX reduced, depth 30 | 11.8 | 12.4 | 59 | 8 |
| Taps | AX reduced + flatten + JSON | **12.2** | 13.9 | 59 | 8 |
| Settings | public `snapshotWithError:` | 37.6 | 38.0 | 168 | 21 |
| Settings | AX standard, depth 30 | 28.2 | 28.6 | 168 | 21 |
| Settings | AX reduced, depth 30 | 23.0 | 23.9 | 168 | 21 |
| Settings | AX reduced + flatten + JSON | **23.7** | 23.9 | 168 | 21 |

Flattening to `RawNode` and encoding JSON costs under 1 ms at these sizes.

### What this sets for D4

Two readings of "WDA with `snapshotMaxDepth` tuned":
- Depth only (the literal D4 wording): 381 / 109 / 477 ms. The technique beats it by 9x to 20x.
- Every WDA knob a careful user would turn (depth 30, idle waits off, `excluded_attributes`): 45.0 / 26.5 / 49.9 ms. Half of that is 22.5 / 13.3 / 25.0 ms. The in-process technique (21.2 / 12.2 / 23.7 ms) is just under half before any transport cost, so the runner can meet 2x only if its transport and request handling add about 1 ms.

We hold the runner to the stricter bar. Task 5.3 measures it end to end over TCP.

## D4: runner end to end vs WebDriverAgent (2026-11-05, task 5.3)

Same simulator, screens and client machine as I4. Runner: `snapshot` with `max_depth` 30 over its TCP socket (length-prefixed JSON, `TCP_NODELAY`), measured from the client. WDA: `GET /session/:id/source` over HTTP. The runner and WDA ran one after the other, never together. 2 warm-up calls, then 50 timed calls per row; times in ms.

| Screen | Runner p50 | Runner p95 | WDA depth 30 p50 | WDA fully tuned p50 | WDA fully tuned p95 | Ratio p50 (tuned / runner) | Ratio p95 |
|---|---|---|---|---|---|---|---|
| List (150 elements) | 22.2 | 22.7 | 380.4 | 44.8 | 46.1 | **2.02x** | 2.03x |
| Taps (59) | 12.9 | 13.5 | 108.8 | 26.1 | 26.5 | **2.02x** | 1.96x |
| Settings (168) | 24.7 | 25.5 | 477.4 | 49.7 | 50.7 | **2.01x** | 1.99x |

"Fully tuned" means depth 30, `waitForIdleTimeout` 0, `animationCoolOffTimeout` 0, `excluded_attributes=visible,accessible,hittable`. With depth 30 and excluded attributes only (idle waits left at defaults), WDA measured 48.6 / 26.3 / 49.9 ms.

**Verdict.** D4's literal bar (WDA with `snapshotMaxDepth` tuned) is met by 8x to 19x. Against WDA with every knob turned, the runner is just over 2x at p50 on all three screens and just under 2x at p95 on Taps and Settings. The margin is about 1%, small enough that run-to-run noise or an Xcode update can flip it.

**How the runner got there.** The first runner build requested the attribute list produced by `axAttributesForElementSnapshotKeyPaths:` (12 AX names, including window context and display ids, automation type and base type). It measured 23.4 / 13.5 / 26.0 ms (20 runs), which is 1.91x to 1.93x of fully tuned WDA, a miss. Profiling inside the runner (List tab) showed `activeApplications` at 1.4 ms, the AX request at 21 to 24 ms, flattening at 0.45 ms, JSON at 0.4 ms and the main-thread hop under 0.05 ms. Requesting 8 raw names (label, value, identifier, frame, element type, traits, placeholder value, native focus) saved about 1.2 to 1.5 ms. It gave byte-identical node lists on all nine testbed tabs, including the WKWebView, the on-screen keyboard (36 key nodes) and an alert; the only diff was the Busy tab's spinning image, which moved between the two snapshots. The per-snapshot `activeApplications` call (1.4 ms) stays, because it is how the runner follows app switches.

**Runner screenshots** (`XCUIScreen.mainScreen.screenshot`, 1206 x 2622 px, 50 runs): JPEG q80 p50 75 to 81 ms, JPEG q30 74 to 78 ms, PNG 62 to 64 ms. Encoding is not the bottleneck (q30 saves 2 ms), so task 5.6's "JPEG q30 at half scale for settle polling" idea needs scaling, not just quality, to help. All are under the 300 ms threshold in task 5.6.

## Device access probe, an iPhone 14 Plus (2026-11-06, task 6.2 start; stopped)

Not I2 yet: nothing could be paired or tunneled. What was observed, with `xcrun devicectl` and a throwaway idevice 0.1.68 program (`spikes/ios-device/`, deleted):

- The phone is **iOS 26.1** (build 23B85), not 26.5 as the planning notes say. Developer Mode is enabled. Model iPhone14,8, UDID <iPhone 14 Plus udid>.
- It is reachable **only over the network**, not USB: `devicectl` reports `transportType: localNetwork`, `tunnelState: disconnected` when idle (the CoreDevice tunnel exists only while a `devicectl` or `xcodebuild` command holds it), `system_profiler SPUSBDataType` and `ioreg -p IOUSB` list no iPhone, `dns-sd` finds a `_remotepairing._tcp` advertisement and no `_apple-mobdev2._tcp`, and idevice's `UsbmuxdConnection::get_devices()` returned an empty list. The usbmuxd and lockdown path that `crates/ios/src/transport.rs` assumes therefore cannot see this phone. idevice also has a `remote_pairing` module for the network path; it needs its own pairing record, created by a person approving a prompt on the phone, and was not tried.
- Signing works: the testbed built for `generic/platform=iOS` with `-allowProvisioningUpdates DEVELOPMENT_TEAM=<team id> CODE_SIGN_STYLE=Automatic CODE_SIGN_IDENTITY="Apple Development"` in 10 s, signed by "Apple Development: <developer name> (<certificate id>)", profile "iOS Team Provisioning Profile: *" (wildcard, team <developer name>, expires 2027-10-20, lists this UDID). `devicectl device install app` installed `dev.phonedriver.testbed` without a prompt.
- `devicectl device process launch dev.phonedriver.testbed` failed: `Locked ("Unable to launch dev.phonedriver.testbed because the device was not, or could not be, unlocked")`. The phone is locked with a passcode, and phonedriver never enters passcodes, so work stopped here.

## I2: RSD services by iOS version (2026-11-06, task 6.2)

Both devices wired over USB, usbmuxd and lockdown, then `CoreDeviceProxy` over the userspace TCP stack and `RsdHandshake` (`crates/ios/src/transport.rs`, `Tunnel::open`).

| Device | iOS | RSD services | `coredevice.displayservice` | `hid.universalhidservice` | `hid.indigo` | `pasteboardservice` | `axAuditDaemon.remoteAXService` |
|---|---|---|---|---|---|---|---|
| iPhone 14 Plus | 26.1 | 83 | listed | listed | listed | listed | listed |
| iPad Pro 13-inch (M5) | 27.0 | 84 | listed | listed | listed | listed | listed |

Listing is not availability. Starting the display stream on the iPhone (iOS 26.1) fails with "Remote control requires iOS 27.0 or later on this device", so the CoreDevice tier needs iOS 27 and `choose_tier` keeps its `major >= 27` condition. The planning notes' "expect no `universalhidservice` below 27" was wrong: the service is listed on 26.1 and refuses to work. Live discovery (`crates/ios/tests/physical_live.rs`) returns the iPad as `coredevice` and the iPhone as `runner`.

## I3: which codec the device sends (2026-11-06, task 6.2)

On the iPad (iOS 27.0), with idevice's default offer, the device sends **HEVC on payload type 100** (NAL header test of the task plan): idevice is right, go-ios's labels are wrong. With an offer that lists only the H.264 bank, the device accepts and sends **H.264 on payload type 123** at 2736 x 2064 (High profile, level 5.2), and `openh264` decodes it. Decision (D3, architecture 7.2 and 8): offer H.264 only, so one decoder (`openh264`) serves every OS and VideoToolbox is not needed. Corrected on 2026-12-02: `openh264` decodes the stream and gets its pictures wrong from the third one after a keyframe, so a Mac uses VideoToolbox (decision D758).

## I1: HID on the iPad (2026-11-06, iOS 27.0), as far as it was measured

- Touch: normalized 16-bit touchscreen reports land where aimed. A tap at (895, 540) of the stream's 1032 x 1368 frame reached the testbed as `touch began x 895 y 543` (the real screen is 1376 pt high, so y is 0.6% further down than the frame suggests) and as `tap b3`. Without a display stream HID input does nothing (idevice `hid.rs`); the stream is always started first.
- Buttons: Home (consumer usage page 0x0C, usage 0x40) sent the testbed to the background.
- Keyboard: creating the HID keyboard makes iOS treat a hardware keyboard as attached, so the software keyboard does not appear (the runner's snapshot said "keyboard hidden" with the Plain field focused). Modifiers in the same report as the key are ignored; one report per key, modifiers first, 25 ms apart typed `Ab1!` exactly (10 ms dropped the character after a Shift).
- Paste: Cmd+V raises "Testbed would like to paste from dtpasteboardd" every time; after "Allow Paste" the field received `héllo 😀 世界` intact.
- Tap latency and glass-to-frame latency: see I6 (measured once the stream fix of I6 was in).

## I6: the frozen CoreDevice stream (2026-11-06, iPad iOS 27.0, USB)

Root cause: a receiver backlog, not stale content. Method: spike code with environment switches in `coredevice.rs` (deleted), the testbed's event log as truth, a hash of the app area and screenshots after taps on B3 and B7 (the Taps tab shows "Last tap: bN").

| # | Hypothesis | Experiment | Result |
|---|---|---|---|
| 1 | The depacketizer drops or merges slices | Parsed `ipad_testbed_h264.rtp` independently: NAL types, FU-A, slices, `first_mb_in_slice`, markers per RTP timestamp | Every access unit is one slice (`first_mb=0`), no STAP-A in pictures, markers and timestamps group as our depacketizer does. Ruled out for the 200 packets of the fixture. |
| 2 | Acks need the frame counter in the RTP header extension (profile 0x9311, one word: high 16 bits packet count of the frame, low 16 bits a per-frame counter) | `PU_ACK=ext` and `extcount` against the baseline (acks carry the RTP timestamp, as Apple's capture shows) | No change: same stale app area. |
| 3 | The device waits for acknowledgments | no acks; no RCTL reports; both | No change. |
| 4 | The audio stream or the offer matters | H.264 offer vs idevice's default HEVC offer (packet log only) | HEVC arrives in real time: a picture every 50 ms with RTP timestamps advancing 1200 (24 kHz) per 50 ms. H.264 arrives at the same rate. |
| 5 | The device sends stale content | Compared packet arrival time with the time our decoder finished each picture | Lag grew 2 s per 10 s, 34 s at 40 s: pictures arrive on time and are processed 5 per second. |
| 6 | Where the time goes | Timed each step | decode 11 ms; `Frame::rotated_cw` 115 ms; `FrameStore::publish` 71 ms (unoptimized build): 190 ms per picture against a 50 ms arrival interval. |

Fix (commit "fix(ios): the CoreDevice stream was a backlog..."): `decode_stream` decodes everything and publishes only when the queue is empty; test `a_decoder_that_falls_behind_publishes_only_the_newest_picture...` was red (no `receive` module), then green. Live: taps on B3 and B7 every 2.2 s for 30 s, the screenshot's "Last tap" followed the taps in every shot checked (b3 on even, b7 on odd taps; before the fix it stayed on the first value).

Measured on the iPad after the fix (development build with `CARGO_PROFILE_DEV_PACKAGE_*_OPT_LEVEL=3` for openh264, video and ios, `watch` and `latency` spike tests, 800 ms between taps, 3 warm-ups): 23 taps, 0 timeouts, tap (HID touch down and up) p50 31.3 ms p95 32.3 ms, tap to the first changed frame p50 377.8 ms p95 1102.7 ms. Not met: stability. Runs of 40, 60, 70 and 100 taps at 1.8 s spacing (up to 3 min) had stretches with no changed frame within 3 s (0 of 40, 20 of 60, 16 of 70, 75 of 100). With a per-second counter in the decoder, those stretches showed 3 to 15 pictures decoded per second while the device sent about 20 and the queue growing from 75 to 245 datagrams: the decode thread was starved while other agents' builds kept the load average at 20 to 30. It is not proven that a release build on an idle host keeps up (decode alone is 11 ms); that is the next measurement. If it does not, the options are to drop the queue and wait for a keyframe when it grows past a bound (keyframe requests were ignored in Phase 6, so this needs a test) or to move the decode off the shared pool.

## I5: signing-free tree from the audit service (not run)

Not attempted. The CoreDevice tier returns an empty tree for the session to read with OCR (Phase 7), and the runner provides the tree where it is installed. `axAuditDaemon.remoteAXService` is listed on both devices (I2); walking it remains open.

### I6 follow-up: cheap publish, release-build stability, and two gaps (2026-11-06, iPad iOS 27.0, battery 28% charging)

Change: `Frame::turned_cw()` marks the quarter turn instead of doing it (115 ms in a debug build); the thumbnail for the settle detector is computed straight from the unturned luma plane (test `a_turned_frame_has_the_thumbnail_and_size_of_its_upright_picture`); `encode_png` turns the picture only when a screenshot is taken. `decode_stream` now takes `Pacing`: it shows the newest picture when the queue is empty or every 100 ms during a backlog, and above 400 waiting datagrams only decodes and counts `FrameStore::publishes_skipped` (a skip is the observed failure mode: a starved host, I6 above). Per-stage cost was not re-timed in isolation; the end-to-end release run below is the evidence.

Release build (`CARGO_INCREMENTAL=0 cargo build --release -p phonedriver`), own daemon with `PHONEDRIVER_IOS_TIER=coredevice`, host load average 3 to 15: 135 s of alternating taps on B3 and B7, one per second plus the settle wait: 95 taps, 0 missed changes (`changed` true for each), tap-to-settled-diff p50 430 ms p95 524 ms; the testbed's event log holds exactly 95 `tap` events in that window, alternating b3, b7. No backlog was seen.

Not met, found on the way: (1) the stream is not turned by device orientation. With the testbed in landscape the screenshot comes out sideways (1032x1368, content rotated), and taps must be given in that frame's coordinates (B3 at 661,1188), not the app's. The tier assumes the portrait case measured earlier. (2) The tier has no accessibility tree: `snapshot` is OCR text without refs, so tap-by-text and refs do not work. Because of both, CoreDevice stays opt-in.

## W1: Wi-Fi off a Mac through remote pairing (2026-11-20)

**Question.** D47 reaches a phone on Wi-Fi with Xcode's pairing. Off a Mac there is no Xcode, and over Wi-Fi every lockdown service closes after TLS (D47), so the runner cannot start there and setup cannot read the app list or the image state. Does idevice's `remote_pairing` (the pairing Xcode uses for "Connect via network") open the same services from Windows?

**Setup.** iPhone17,5 (iPhone 16e), iOS 26.5, Developer Mode on, the developer disk image mounted, PhonedriverRunner installed with Sideloadly. Windows 11, Apple Devices' usbmuxd, home Wi-Fi. idevice 0.1.68 with one added function (below). Spike code was `spikes/wifi-pairing/` (`pair`, `browse`, `tunnel`, `launch`), deleted at the end of the phase.

**Pairing, once, on the cable.** The spike started `com.apple.dt.remotepairingdeviced.lockdown` over lockdown (75 ms) and ran pair-setup through it with `RemotePairingClient`. The phone answered without `awaitingUserConsent`, so idevice asked for a code, and the phone showed none. The fixed code `000000`, the one idevice uses when the phone asks for consent, was accepted. Nothing appeared on the phone at any point. The record (`.rppairing`) was written. `EnableWifiConnections` was set the same way as `phonedriver ios wifi on`. This is unlike D47's rejected-option note, which expected a second approval on the device.

**Discovery.** Right after the pairing the phone announced `_remotepairing._tcp` at 192.168.1.164, port 49152, `ver=24`, `flags=0`, next to the `_apple-mobdev2._tcp` announcement D47 uses. The `authTag` on `_apple-mobdev2` matched this PC's cable pair record. Before the pairing, `_remotepairing._tcp` was not announced.

**Over Wi-Fi.** These are ranges over three runs: `tunnel 192.168.1.164 49152` once, then `launch` twice. All three went to the phone's Wi-Fi address. The cable was out for the last run (usbmuxd listed no device); for the first two it may still have been in.

| Step | ms |
|---|---|
| pair-verify with the record | 33 to 88 |
| `createListener` | 80 to 217 |
| TLS-PSK tunnel (MTU 16000) | 42 to 259 |
| RSD handshake through the tunnel (83 services, among them `com.apple.dt.testmanagerd.remote`, `com.apple.instruments.dtservicehub` and the `*.shim.remote` lockdown services) | 52 to 65 |
| amfi shim, Developer Mode status (`true`), `tunnel` only | 248 + 111 |
| image mounter shim, mounted images (1), `tunnel` only | 289 + 137 |
| installation proxy shim, user apps (101, runner found by executable) | 146 to 247 + 522 to 836 |

**Starting the runner off the cable.** idevice's `XCUITestService::run` builds its tunnel only through lockdown's `CoreDeviceProxy`, which closes over Wi-Fi. The spike added `XCUITestService::run_over_rsd(handle, handshake, ios_major, cfg, listener, timeout)` to a copy of idevice 0.1.68: the same steps as `run`, with the three DTX connections opened through the caller's tunnel and the iOS version passed in, not read from lockdown. `launch 192.168.1.164 49152 <udid>`, two runs:

- The runner answered `hello` through the tunnel 7.3 s after the command started (first run; the cable may still have been in) and 2.7 s after (second run, usbmuxd listing no device): `{"ios":"26.5","model":"iPhone17,5","screen":{"w":390,"h":844,"scale":3},"udid":"<udid>","version":"0.1.0","build":"wifi-spike",…}`.
- It also answered straight at `192.168.1.164:27753` over Wi-Fi without the tunnel, as in D47.
- Five more `hello` round trips through the tunnel: 99 and 107 ms each.
- The runner's log shows the normal start (`Notifying test runner ready`, `_IDE_startExecutingTestPlanWithProtocolVersion:36`, test bundle loaded).

**Result.** From Windows, after one pairing on the cable with nothing to approve on the phone, everything setup and the daemon need is reachable over Wi-Fi: Developer Mode state, image state (and so the image mounter), the app list, and the runner's start through testmanagerd. Built as decision D103 the same day, with `run_over_rsd` added to idevice (Coreho's commit `3bd5d45`, built from `hridaya423/idevice`).

**Not measured.** Whether the record survives a phone restart or an iOS update; what happens when the phone sleeps (D47 saw both announcements withdrawn when the screen went off); a tap or snapshot through the daemon over this path; other phones or iOS versions; how long the record stays valid.

## F1: forking a Simulator with `simctl clone` (2026-11-28, Mac mini, Xcode 27, iOS 26.5, iPhone 17)

**Question.** Can N independent copies of a Simulator that holds an app with saved state be made cheaply, each driven by its own session, and what does a copy carry?

**What was measured** (the host was shared with another agent's Xcode builds, so times are not benchmark numbers; free memory from `vm_stat`, free disk from `df`):

- **The source must be shut down.** `simctl clone` of a booted device: `Unable to clone device in current state: Booted`. `simctl shutdown` returns before the device is listed as shut down; a clone straight after is refused the same way, so the daemon waits for `Shutdown` in `simctl list`.
- **A clone is copy-on-write.** Four clones: 13.3 s one after another (3.3 s each) and 30 MB of free disk lost, 7.5 MB a clone. After booting, 156 MB over the four: a boot writes about 25 MB per device. The 43 GB of `CoreSimulator` is not touched.
- **Four booted at once, no window.** `simctl boot` in parallel then `bootstatus -b`: 19.6 s to the last. No `Simulator.app` runs, so no window opens. Free memory fell from 9,087 MB to 4,371 MB with the four idle, about 1.2 GB each, before any runner.
- **Carried by the copy:** the apps and their data, `UserDefaults`, the files in the data container, the device's settings, its keychain files (they are inside the device folder). The testbed's `dark` default was `true` on the source and `{"dark":true,"ev":"launch"}` in each copy's log. Not carried: anything running (a copy always boots cold), and the identity the system makes at first boot is the copy's own.
- **A private device set does not work with the runner.** `simctl --set <dir> clone` and `boot` work, but `xcodebuild test-without-building -destination id=<udid>` answers `Unable to find a device matching the provided destination specifier` for a device in another set, and `-showdestinations` does not list it. Nothing in CoreSimulator's strings names an environment variable that moves the default set. So forks live in the default set, named `<source> (fork N)`, and `fork rm` deletes only the ones phonedriver recorded.
- **`simctl clone` shares the source's apps (found by looking at the log).** Four forks that each tapped a button wrote all four taps into one `putb.log`, and `simctl get_app_container <fork> <bundle> data` printed the source's path. `lsof` on a fork's app showed the source's bundle and the source's data container open. The cause: the LaunchServices store (`data/var/db/lsd/com.apple.LaunchServices-*.csstore`) and `data/var/run/launchd_bootstrap.plist` hold absolute paths with the source's id, and the clone copies them as they are. Replacing the source's id with the copy's in those two places while the copy is shut down (both ids are 36 characters, so no offset moves) made the copy's `get_app_container` and `lsof` show its own folders. `fork` does this, and after booting checks that `simctl listapps` of every copy names no path of the source; if one does, the copies are removed and the fork fails.
- **Four forks, four sessions at once** (each a `launch Testbed --restart` and a tap of a different button, `PHONEDRIVER_SESSION=agent1` to `agent4`, in parallel): each fork's own `putb.log` held the four lines the source had before the copy, `{"dark":true,"ev":"launch"}`, and exactly one new tap, its own button (`b1` to `b4`). `get_app_container` gave four different folders, none the source's.
- **`fork rm --all`** shut down and deleted the four in 14.4 s; `simctl list devices` was then the same three devices as before the first fork (`Bench iPhone 17`, the source, another agent's `pd-v2-sim`).

**Not measured.** Four runners at once on this 10-core machine were started (four `xcodebuild test-without-building`) and each session answered, but no CPU or memory figure was taken for them; a source with a keychain item (the testbed has none); an app that keeps its session in the keychain; forks of a source that has run for days.

## P4: the Simulator's tree and input without XCTest (2026-11-28, Mac mini M4, Xcode 27.0, iPhone 17 simulator, iOS 26.5)

**Question.** Can a booted Simulator be read and driven in tens of milliseconds with no PhonedriverRunner running? The tree through `AXPTranslator` (AccessibilityPlatformTranslation.framework) with `SimDevice sendAccessibilityRequestAsync:completionQueue:completionHandler:` as the bridge, and input through simio's Indigo HID path (decision D93). The spike is `spikes/axp/` (deleted at the end of the work); `tree.m` printed the tree in the runner's wire format so that each screen could be compared with the runner's snapshot of the same screen.

**How it is asked.** A bridge object is set as `AXPTranslator.sharedInstance.bridgeTokenDelegate`; its callback block hands each `AXPTranslatorRequest` to the device. `frontmostApplicationWithDisplayId:0 bridgeDelegateToken:` returns the app's `AXPTranslationObject`. Each element is then one request of type 5 (multiple attributes) whose parameters are `{attributes: [numbers]}`, answered in one dictionary keyed by attribute number: 61 element type (the same `XCUIElementType` values the runner reports, 48 is StaticText), 33 label, 53 value, 25 identifier, 21 frame in points, 27 enabled, 30 selected, 28 focused, 42 placeholder, 8 children, 6 the app's bundle ID, 77 UIKit traits. A batch for one element costs 0.5 to 1 ms. A request for 100 attribute numbers at once returns nothing, because some number in 80 to 99 is refused; the nine above are enough.

**Accessibility must be on in the Simulator.** On a Simulator whose `com.apple.Accessibility` preferences say `ApplicationAccessibilityEnabled = 0` (a fresh one, or after the runner's `xcodebuild` has not run since boot), the first read of an app already running returns the application element alone (1 node, no frame). The first request itself turns the preference on (`defaults read` shows `ApplicationAccessibilityEnabled = 1` afterwards), and the app's tree appears once it has noticed: on a freshly booted Simulator the first read took 2,119 ms and returned 16 nodes; every later read is fast. `AXPTranslator enableAccessibility` raises `NSInvalidArgumentException` (an abstract class), and `setAccessibilityEnabled:` changed nothing. So the first read on a Simulator that never had accessibility on costs about 2 s, against the runner's 4.95 s start; on one that had it on (any Simulator the runner has run on since the preference was written) it does not.

**Speed.** From the start of the process to the first tree: 154, 200, 262 and 276 ms in four runs (dlopen of the two frameworks, the device lookup and the first read). Per read, p50 of 20 reads in one process: Settings main 13 nodes 16.1 ms; the testbed's Taps tab 36 nodes 17.4 ms; the testbed's Text tab with the keyboard up 50 nodes 24.5 ms. About 0.5 ms an element. The runner's snapshot for the same screen asked through `phonedriver snapshot --no-settle` took 70.0 ms at p50 over 20 runs (CLI, daemon and XCTest together; architecture 7.3 puts XCTest's own part at 13 to 25 ms). Whole-tree requests were tried: request types 11, 12 and 13 with a few parameter shapes returned nothing or waited the full 5 s; no single request gives the tree.

**Parity with the runner**, by screen (`compare.py`: every element in the runner's tree that takes a tap, text or a switch, matched in the AXP tree on role, label, value and bounds within 1 point):

| Screen | Runner's input elements | Found | Differences |
|---|---|---|---|
| Testbed, Taps | 35 | 34 | The `Dark theme` switch: the runner has a labeled switch the width of the row around an unlabeled inner switch (bounds 325,235 to 388,263, value 0); AXP has the row alone, 16,235 to 386,263, with the inner switch's centre as the element's activation point (356.5, 249). |
| Settings | 25 | 22 | The 11 rows are `Button`s in AXP, `Cell` around a `Button` in the runner (same bounds, same label). The bottom toolbar's search field `Search` and its two `Dictate` buttons are missing: the Toolbar group has no children by any attribute, but a hit test at (200, 822) returns the search field with its label, frame and placeholder. |
| Safari on example.com | 6 | 5 | The page is missing: the group `Example Domain`, its text and the link `Learn more` (the runner's webview has 92 nodes, AXP's tree 6). A hit test inside the page returns nothing at four points. The address field has element type 0 (Any) in AXP and TextField in the runner. |
| Testbed, Web tab (a `WKWebView`) | 13 | 9 | Both text fields, `Submit` and the link `Details` are missing: web content is not in the tree at all. Resolving behaviour 0 to 3 and client types 0 to 3 changed nothing. |
| A permission prompt over the testbed (SpringBoard in front) | 2 | 2 | Both buttons and both texts are found; the runner's `Alert` element (41,344 to 361,558) has no counterpart, so there is no `alert` window around them. |
| The Text tab with the keyboard up | 55 | 50 | The three fields' value is their placeholder text (`Plain`) where the runner has no value and the placeholder as `hint`; the multi-line field is `TextView` in AXP, `TextField` in the runner; `shift` and `return` are `Key` in AXP, `Button` in the runner; the runner's three zero-width `Padding` keys on each side and the `Dictate` button under the keyboard are not in AXP; the three `Cell`s that wrap the fields are not either. |

Every difference above is a finding, none an error of the spike. Two are not small: nothing inside a web view can be seen or tapped through this tree, and a toolbar's contents can be missing. The tree is also the accessibility hierarchy (36 nodes for the Taps tab, where the runner's has 65 with its `Window`, `Other` and `Cell` containers), so the host's pruning will see fewer wrappers.

**Input through simio's Indigo path** (`input.py`, judged by the testbed's own log, `putb.log`, which records every touch the window sends):

| Input | Result |
|---|---|
| Tap | 20 of 20 taps on `B3` logged `{"ev":"tap","id":"b3"}` and 20 `began` touches within 0.17 pt of the target. A tap on an empty spot logged two touches (began, ended) and no tap. |
| Drag | 300 pt up in 400 ms (17 points) moved the list's first row from 1 to 13, and again to 24; 300 pt down moved it from 71 to 58. 16 `moved` touches each. |
| Fling | 300 pt up in 60 ms (4 points): first row 25 to 70; 300 pt down: 58 to 1. The coasting is real: the same distance as a slow drag took the list 45 rows instead of 12. |
| Home button | `IndigoHIDMessageForButton(0, direction, 0x33)` (down 1, up 2, as idb sends it) put SpringBoard's home screen in front of Settings. The lock button (source 1) was not run in the spike. |
| Text | Not played again: D93 measured it (a default text field got `x ‘q’ ‘r’ — teh ok. gary2mail.com` for `x "q" 'r' -- teh ok. Gary@Mail.com`), and the bench of 2026-11-17 dropped HID typing for that. Text stays with the runner. |
| Several fingers, a turned app | One finger only in simio, as before; the runner plays them. |

**What this sets.** The tree can be served without the runner in 16 to 25 ms per read, and the first read of a Simulator that has had accessibility on takes about 260 ms from the helper's start. It cannot be served for a screen that holds web content, and it can miss what a toolbar holds. Built as decisions D156 to D158.

## P5: what the accessibility translator says of a list and of accessibility being on (2026-11-30, Mac mini, iPhone 17 Pro Simulator, iOS 26.5)

Throwaway probe `spikes/simattrs` (deleted): simio's translator asked for every attribute number 0 to 399 on the testbed's SwiftUI list of 1,000 rows. The list is a `CollectionView` (type 32) whose attribute 127 is its content size, 402 × 52,055; no attribute held a scroll offset, before or after a scroll, so the translator cannot say which way a list still goes (decision D312). With XCTest attached (`AutomationEnabled` 1) the same tree held no collection view, 4 reads of 4. Accessibility in a Simulator is `AccessibilityEnabled` and `ApplicationAccessibilityEnabled` in `com.apple.Accessibility`; XCTest sets them and `AutomationEnabled` to 1 when a runner starts and all three to 0 when it stops. An app running while they are 0 answers with itself alone; writing them true and posting `com.apple.accessibility.cache.ax` gives its whole tree 51 to 184 ms after the 0.7 s of commands, 5 of 5, and writing them false leaves it whole (decision D318). A SwiftUI sheet comes as `PopoverDismissRegion` twice at (-402, -874, 1206 × 2622) beside the sheet's controls, and an alert raised over it comes without the region (decision D313).
