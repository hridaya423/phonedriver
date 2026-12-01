# iOS v2 hardware probes: P1, P3, P5, and zero-install network X-Ray (#32b)

2026-12-01. Run on the test iPhone (13 Pro Max, `iPhone14,3`, iOS 27.0.1 `24A446`, over USB to the MacBook) and an ephemeral iPhone 17 Simulator (iOS 26.5, on the Mac mini). Throwaway binaries (`cmio_probe`, `ios_probe`) stayed outside the repo and were deleted from the Mac mini after the run.

---

## P1: All 85 iOS 27.0.1 RSD services and virtual display check

CoreDevice tunnel opened over USB in **86.3 ms** (`protocol_version=7`), listing **85 RSD services** (no Continuity / iPhone Mirroring / FrontBoard offscreen-app service exists in RSD).

### High-leverage services discovered

| Service | Protocol / features | What it unlocks |
|---|---|---|
| `com.apple.coredevice.displayservice` | `getmediasupportinfo`, `getmediastreamserverstatus`, `startaudiooutput`, `startvideooutput`, `startmediastream`, `stopmediastream` | Advertised `supportedFeatures = 972`: **"Primary video display mirrored output stream, System audio output stream, Virtual external video output stream, Video output stream by display ID, Display information, Screenshot capture"** (`avcFrameworkVersion = 2235.63.1.2`). `getdisplayinfo` reported `displayId 1` (`LCD`, 1284x2778 @ 120 Hz) plus five external `Wireless` slots (`displayId 2` to `6`). |
| `com.apple.coredevice.configuration` | `customizeuistyle`, `customizeappearancesettings`, `voiceover`, `customizeliquidglass`, `configurationprofiles` | Dark/light mode, text size, reduce motion, contrast, and VoiceOver without UI touches (`#51` matrix). |
| `com.apple.coredevice.appservice` | `launchapplication`, `listapps`, `listprocesses`, `streamapplist`, `streamprocesslist`, `monitorprocesstermination`, `sendmemorywarningtoprocess`, `sendsignaltoprocess` | Instant crash push (`monitorprocesstermination`, `#4`) and memory-pressure chaos (`sendmemorywarningtoprocess`, `#52`). |
| `com.apple.coredevice.deviceinfo` | `getdisplayinfo`, `displayinfoupdates`, `getlockstate`, `monitormotion`, `querymobilegestalt` | Direct lock-state check and display-change push. |
| `com.apple.instruments.dtservicehub` | `ConditionInducer` (DVT) | Verified live: **3 groups** — `SlowNetworkCondition` (16 Apple profiles: `100PctLoss`, `VeryBadNetwork`, `Edge`, `3G`, `LTE`, `HighLatencyDNS`, etc.), `ThermalCondition` (`Fair`/`Serious`/`Critical`), `GPUPerformanceState` (`Min`/`Mid`/`Max`) (`#51`, `#59`). |
| `com.apple.coredevice.locationservice` | `simulatelocation` | Verified live: 4 built-in routes (`City Run`, `City Bicycle Ride`, `Apple`, `Freeway Drive`). |
| `com.apple.carkit.remote-iap.service` + `com.apple.carkit.service.shim.remote` | CarPlay IAP over RSD | Potential CarPlay surface (P2; not probed further). |
| `com.apple.private.siriappintentsd.orchestrator` | RemoteXPC (`AppleInternal` entitlement) | App Intents orchestrator (`#20`; requires checking whether a non-internal tunnel can invoke it). |
| `com.apple.webinspector.shim.remote` | Lockdown shim | Safari and WKWebView DevTools inspection over RSD. |
| `com.apple.pcapd.shim.remote` | Lockdown shim | Returned `ServiceProhibited` over RSD; lockdown `com.apple.pcapd` succeeded (see `#32b` below). |

**Honest boundary for P1:** No RSD service exposes locked-screen app driving or Continuity / iPhone Mirroring. However, **`VirtualExternalDisplay`** and **`SecondaryVirtualDisplay`** in `com.apple.coredevice.displayservice` were found in `CoreDeviceUtilities.framework` (`CoreDeviceVideoDisplayMode`, `VideoStreamDisplayWidth`, `VideoStreamDisplayHeight`) and verified live below.

---

## P1b + P7: Virtual external displays and iPad Pro M5 (iPadOS 27.0)

Tested on the test iPad (iPad Pro 13-inch M5, `iPad17,3`, iPadOS 27.0 `24A437`, over USB) and the test iPhone (iOS 27.0.1).

- **iPad RSD baseline:** Tunnel opened in **38.1 ms** (`protocol_version=7`), **84 RSD services** (same set as iPhone's 85 minus `com.apple.carkit.remote-iap.service`). Primary display `id=1` (`LCD`, 2752x2064 @ 120 Hz, `pointScale=2`), plus `TVOut` (`id=2`) and five external `Wireless` slots (`id=3` to `7`).
- **`pcapd` on iPad:** Same behavior as iPhone — `com.apple.pcapd.shim.remote` returned `ServiceProhibited`, direct lockdown `com.apple.pcapd` connected immediately (5 packets in 4 s while idle on Home Screen).
- **CMIO multi-device check:** With both iPhone and iPad plugged in over USB, `CoreMediaIO` listed both devices simultaneously (`2 external/muxed capture devices`).

### Live `VirtualExternalDisplay` and `SecondaryVirtualDisplay` probe (`1280x800`)

| Device | Mode | Start latency | New live display in `getdisplayinfo` | RTP video received in 1.5 s | Clean stop |
|---|---|---|---|---|---|
| iPad Pro M5 (iPadOS 27.0) | `VirtualExternalDisplay` | **60.4 ms** | `display id=3 name="Wireless" ext=true curSize=[1280, 800]` | **301 packets (311 KB)** | `stop_media_stream: OK` |
| iPad Pro M5 (iPadOS 27.0) | `SecondaryVirtualDisplay` | **24.3 ms** | `display id=3 name="Wireless" ext=true curSize=[1280, 800]` | **119 packets (101 KB)** | `stop_media_stream: OK` |
| iPhone 13 Pro Max (iOS 27.0.1) | `VirtualExternalDisplay` | **108.1 ms** | `display id=2 name="Wireless" ext=true curSize=[1280, 800]` | **61 packets (24 KB)** | `stop_media_stream: OK` |

### HID surfaces (before and during virtual display)

`UniversalHidServiceClient::list_connected_services()` returned the same 5 surfaces before and during the virtual display on both devices:
1. `service_id: 257` `CoreDevice touchscreen(nil)` (Usage Page 13 / Digitizer, Usage 4 / Touch Screen — up to 5 concurrent contacts in `mainTouchscreen`)
2. `service_id: 512` `CoreDevice keyboard`
3. `service_id: 1026` `CoreDevice mainScreenButtons`
4. `service_id: 1280` `CoreDevice avpCustom`
5. `service_id: 1281` `CoreDevice touchscreenGesture` (Usage Page 1 / Generic Desktop, Usage 2 / **Mouse**)

**Takeaway for P7 (iPad parallel lanes) — verified by decoding frames and walking AX:**
- **Decoded virtual-display frames (`1072x816`, after 8 RTP packets each):** Visually inspecting decoded H.264 frames from both `VirtualExternalDisplay` and `SecondaryVirtualDisplay` on the iPad Pro M5 proved **both modes stream a scaled mirror of the primary LCD** (showing the same `Clock` screen + blue mirroring status pill), **not** an independent extended desktop. That matches iPadOS's default wireless-display mirroring behavior when no physical external-display extended mode / pointer is active.
- **Multi-app AX check (`Settings` + `Clock` full-screen):** Right after launching `Clock` (`pid 524`) over `Settings` (`pid 520`), both answered `rax.application(pid)` + `walk` (`Clock` 13 nodes in 112 ms, `Settings` 32 nodes in 520 ms during its brief grace window). 40 s later, backgrounded `Settings` dropped to 1 node (root only, 4.0 ms) while `Clock` stayed at 13 nodes (72.7 ms).
- **What still needs a hands-on Stage Manager setup to prove P7's side-by-side lane:** Putting two apps visibly side-by-side on screen in iPadOS Stage Manager / Split View (where neither app is suspended) to confirm both return full trees with distinct left/right `frame` bounds and accept concurrent 5-contact `mainTouchscreen` taps (`send_multitouch`). Even without extended virtual displays, **P3 fast warm switching + side-by-side Split View / Stage Manager on the 13-inch primary display (`1376x1032 pt`)** is the realistic Apple parallel-lane path.

---

## P3: Real iPhone background AX query and warm-app switch latency

### Background AX query (`remoteAXService`)

| Target process while `com.apple.Preferences` (`pid 918`) was in front | `rax.application(pid)` | `rax.walk()` |
|---|---|---|
| `Preferences` (front, `pid 918`) | `rax.front()` 5.6 ms | 12 nodes in 112.5 ms |
| `SpringBoard` (always running, `pid 37`) | 2.4 ms | 8 nodes in 123.7 ms |
| `dev.phonedriver.testbed` (warm in background, `pid 924`) | 1.9 ms (handle returned) | **TIMED OUT (4 s)** |

**Result:** iOS suspends ordinary background apps, so `remoteAXService` cannot walk a suspended background app's UI tree. Reading a background app requires foregrounding it.

### CoreDevice warm-app switch (`AppServiceClient::launch_application`)

8 alternating switches (4 rounds) between `dev.phonedriver.testbed` and `com.apple.Preferences`:

- **Overall (8 switches):** `launch_rpc` p50 = **59.3 ms**; `rax.front()` matched the new PID in **7 of 8** switches, p50 = **94.8 ms** (passes the `<250 ms` gate).
- **By app:**
  - `com.apple.Preferences` (stayed resident at `pid 918`): `launch_rpc` 35.0–59.3 ms; `rax.front()` **75.9, 77.2, 83.5, 94.8 ms**.
  - `dev.phonedriver.testbed` (debug-signed app; `pid 917` -> `924` on round 2): `launch_rpc` 38.0–524.0 ms; `rax.front()` 970.4, timeout, 1,417.8, 1,292.5 ms.

**Result:** Think-time multiplexing across 2–3 agents on one physical iPhone (`#26` Tier 3) is viable: resident warm apps switch in under 100 ms, and even debug-signed apps switch in ~1 s against 3–8 s LLM think windows.

---

## P5: QuickTime CMIO 60 fps stream (for physical iOS 17–26 iPhones)

Tested on macOS 27 with `kCMIOHardwarePropertyAllowScreenCaptureDevices = 1` (`CoreMediaIO` + `AVCaptureSession`, `.muxed` external device, zero code installed on the phone).

| Measurement | Result | Kill gate |
|---|---|---|
| Session startup to first frame | **3,232.8 ms** (one-time USB CMIO handshake) | — |
| Resolution and format | **1284x2778** NV12 (`420v` `IOSurface`) | native |
| Steady-state frame rate | **57.9–60.0 fps** (106 frames in 1.77 s; 257 frames in 4.44 s) | 60 fps |
| Point-scaled (1x) PNG encode latency | **21.5 ms p50** (10 samples: 20.4–29.2 ms) | **<40 ms** (down from 332 ms) |
| Live audio on the same stream (`#58`) | **Yes** (`AVCaptureAudioDataOutput` added cleanly, 206 audio buffers in 5.5 s) | bonus |
| Status bar in CMIO stream (`#48`) | Apple's QuickTime stream automatically sets `09:41`, full signal, full Wi-Fi, full battery | bonus |

**Implementation detail:** `AVCaptureDevice.uniqueID` and `kCMIODevicePropertyDeviceUID` return a CMIO UUID (not the USB UDID), so multi-iPhone hosts need device-name or IOKit serial correlation. Also not yet tested: whether an active `PhonedriverRunner` XCTest session survives CMIO capture start on an iOS 17–26 iPhone (test on the iPhone 14 Plus / runner tier when implementing `#9`).

---

## #32b: Zero-install Network X-Ray on iOS Simulator and Physical iPhone

### iOS 26.5 Simulator (`SIMCTL_CHILD_CFNETWORK_DIAGNOSTICS=3`)

- Tested against a local `POST http://127.0.0.1:18924/api/checkout -> 422` server inside an ephemeral iPhone 17 Simulator.
- `CFNETWORK_DIAGNOSTICS=3` prints nothing to stdout/stderr. Instead, it writes to the Simulator unified log (`xcrun simctl spawn <udid> log stream --level debug --predicate 'subsystem == "com.apple.CFNetwork"'`).
- Captured **280 log lines**, including structured task summaries (`transaction_duration_ms`, `response_status`, with path redacted to `<redacted>`) **and** unredacted `RAW-SEND` / `RAW-RECV` hex+ASCII wire dumps (`POST /api/checkout`, `422`) with zero MITM proxy and zero app modifications.

### Physical iPhone (`com.apple.pcapd`, iOS 27.0.1)

- `com.apple.pcapd.shim.remote` over RSD returned `ServiceProhibited`.
- Direct lockdown `com.apple.pcapd` connected immediately with zero installation and captured **53 packets in 5 s** on interface `en`, with **51 of 53** tagged with `pid`, `comm`, and effective `ecomm` (`apsd`, `heartbeatd/lockdownd`, `ndoagent`, `remotepairingdev`).
- Ready for per-app DNS + TLS SNI host/tracker visibility with zero MITM certificate.

---

## Feature probes: #20 (Shortcuts / App Intents), #32b (WebInspector), #35 (Perf), #36 (Energy)

### Physical iPhone (iOS 27.0.1, zero install, read-only)

| Service / Feature | Transport | Live result |
|---|---|---|
| `com.apple.private.siriappintentsd.orchestrator` (`#20`) | CoreDevice RSD RemoteXPC | **XPC handshake succeeded** (even though listed as `AppleInternal`; payload schema still to map). |
| `com.apple.webinspector.shim.remote` (`#32b` WebView/Safari) | CoreDevice RSD shim | **RSD checkin succeeded** (lockdown `com.apple.webinspector` failed with socket IO error — opposite of `pcapd`). |
| DVT `GraphicsClient` (`#35`) | `dtservicehub` | **Live sample returned** (`fps`, `alloc_system_memory`, `in_use_system_memory`, `gpu_bundle_name: "Built-In"`). |
| DVT `SysmontapClient` (`#35`) | `dtservicehub` | **Live sample returned** (`system_cpu_usage`, `CPU_TotalLoad`, system VM stats). |
| DVT `EnergyMonitorClient` (`#36`) | `dtservicehub` | **Live sample returned** (`1,082` bytes of `NSKeyedArchive` for SpringBoard PID). |
| DVT `NetworkMonitorClient` (`#32b`) | `dtservicehub` | **Live connection event returned** (`ConnectionDetectionEvent` with local/remote IPv6, port, interface, PID). |

### Android 17 (API 37 emulator, read-only)

- **`dumpsys shortcut` (`#20`):** Lists live launcher shortcuts with IDs, labels, and intents across stock apps (`Clock`: `New alarm`, `New timer`, `Start`, `Screen saver`; `Messages`: `New conversation`; `Gmail`: `Compose`; `Dialer`: `New contact`; `YouTube`: `Subscriptions`, `Shorts`, `Search`).
- **Android 17 `app_function` (`IAppFunctionManager`, `#20`):** Live on API 37 (`dumpsys app_function` dumps structured `AppFunctionMetadata` with `schemaCategory`, `schemaName`, `functionId`).
- **`dumpsys gfxinfo <pkg> framestats` & `batterystats` (`#35`, `#36`):** Live frame totals, janky frame %, p50/p90/p95/p99 frame times (ms), slow UI thread / missed vsync counts, and per-wakelock / power estimates all readable by `shell` user.
