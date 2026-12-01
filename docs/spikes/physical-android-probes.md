# Physical OEM Android probes (Honor X8, Android 13 / MagicOS 7.1)

2026-12-01. Physical Honor X8 (`TFY-LX2`, Android 13 / API 33, MagicOS 7.1.0, Qualcomm Snapdragon 680 `arm64-v8a`, 6 GB RAM, `1080x2388` @ 480 dpi = `360x796 pt`, hardware encoder `OMX.qcom.video.encoder.avc`), `shell` user (`uid=2000`, no root), running `dev.phonedriver.testbed` and throwaway Java probes (`P8Probe`, `X8Probe`) against `android-agent/build/phonedriver-agent.jar`.

## Question

Emulator spikes hide real OEM behavior (custom skins, `max-users=1` caps, Qualcomm hardware codecs, secure lockscreens, and restricted permissions). Which v0.2.0 probes and features work unmodified on a stock, unrooted physical OEM Android 13 phone, and what OEM-specific constraints must implementation handle?

## Summary matrix

| Feature / probe | Verdict on Honor X8 (API 33, MagicOS 7.1) | Key measurement or OEM constraint |
|---|---|---|
| **P8** On-device `ImageReader` settle (`0.25 px/pt`, `90x198`) | **Pass** | **20 / 20** toggles on first frame (`691–788 pt²`), **`287.5 ms` p50 settle**, **`1.28 ms` lag** (`SurfaceControl.createDisplay` fallback). Bulk `buf.get(row)` cuts diff `4,083 µs -> 1,167 µs` (**3.5x faster** on ARM). |
| **P8** vs Hardware H.264 (`OMX.qcom.video.encoder.avc`) | **Pass (40x lower lag)** | Even hardware QCOM AVC had **`33.13 ms` avg lag (`76.83 ms` max)** on-device and burned **6.5–35.4% `media.codec` CPU**; `ImageReader` had **`0.83 ms` lag** and **0.0% `media.codec` CPU**. |
| **P9 / #27** Multi-profile lanes (`pm create-user`) | **Pass via `--managed` (OEM catch!)** | `pm get-max-users` = `1` and `CLONE` fails (`code 6`), **but `pm create-user --profileOf 0 --managed` bypasses `max-users=1`** (`uid 10/11/13`), starts with `am start-user -w`, installs existing testbed, runs a second concurrent process (`uid 1110259` alongside `10259`), and removes cleanly with `pm remove-user`. |
| **Hidden virtual displays** (`Hidden.java` flags on API 33) | **Partial (keyguard boundary)** | Two concurrent virtual displays (`540x1194`) created and rendered `171` / `151` live frames while running User 0 and managed User 13 testbed processes. **OEM/API 33 catch:** `DisplayManagerService` strips `FLAG_TRUSTED` and `FLAG_ALWAYS_UNLOCKED` for `shell` (granting only `ROTATES_WITH_CONTENT | PRESENTATION | OWN_CONTENT_ONLY`), so while Display 0 has a secure lockscreen active, activities on virtual displays stay `mVisible=false` and `UiAutomation` sees only `com.android.systemui`. |
| **P11a / #22** Raw touch capture (`getevent`) | **Pass** | `/dev/input/event*` is `root:input` (`0660`) and `shell` is in `input`. `/dev/input/event5` (`input_mt_wrapper`) exposes exact `ABS_MT_POSITION_X` (`0..1079`) and `ABS_MT_POSITION_Y` (`0..2387`). |
| **#13** Hardware kill switch (Volume Down) | **Pass** | `getevent -pl` exposes `KEY_VOLUMEDOWN` on `/dev/input/event0` (`qpnp_pon`) and `event5` as `shell` without root. |
| **#13** Personal Phone Sandbox (`am task lock`) | **Pass (with unpin lock catch)** | `am task lock <taskId>` immediately pins (`mLockTaskModeState=PINNED`) without a dialog; `am task lock stop` unpins (`NONE`), **but triggers the secure lockscreen** when the phone has a PIN/passcode set. |
| **#4** Instant crash/ANR push (`IActivityController`) | **Pass** | `am monitor` (`IActivityManager.setActivityController`) connects cleanly as `shell` with zero `SecurityException`. |
| **#5** Incremental AX tree (`UiAutomation`) | **Pass** | Full 150-node testbed walk: **`7.92 ms` p50** (`0.57 ms` min, `12.75 ms` p90; `546 ms` cold first walk). Live `TYPE_WINDOW_CONTENT_CHANGED` events fire when `info.eventTypes = TYPES_ALL_MASK`. |
| **#11** Unkillable sessions (`setsid`) | **Pass** | `/system/bin/setsid` is present on stock Android 13. |
| **#20, #33–#37, #62** Deep App Sight | **Pass** | `dumpsys shortcut` (215 shortcuts), `dumpsys activity top` (view IDs), `run-as dev.phonedriver.testbed` (full data dir), `dumpsys gfxinfo` (`p50=19ms, p95=27ms, GPU p50=10ms, 3.19% jank`), `meminfo` (`116 MB PSS`), `batterystats`/`power`, `dumpsys package` (deep links), `dumpsys notification --noredact` all work cleanly. |
| **#48** Demo Mode (`com.android.systemui.demo`) | **Partial (OEM catch!)** | Visual screenshot inspection proved MagicOS 7.1 enters demo mode and hides status icons (Bluetooth, vibrate), **but MagicOS's custom clock ignores `clock hhmm 0941`** and keeps showing real wall-clock time. |
| **#58** Playback & mic audio capture (`AudioRecord`) | **Pass** | Calling `Workarounds.apply()` + `Workarounds.createAudioRecord(...)` (already in `phonedriver-agent.jar`) succeeded for **`REMOTE_SUBMIX(8)`**, **`MIC(1)`**, and **`UNPROCESSED(9)`** (`state=1`, live `4,096`-byte PCM reads) with zero root. Calling `AudioRecord.Builder` without `Workarounds` fails with `NullPointerException` (`AttributionSource`). |
| **#59** Mock GPS without any app (`cmd location`) | **Pass (with `appops` trick!)** | Raw `cmd location providers add-test-provider gps` fails with `SecurityException: uid 2000 not allowed to perform MOCK_LOCATION`. Running `appops set com.android.shell android:mock_location allow` + `appops set --uid 2000 android:mock_location allow` unblocks it completely: both `gps` and `fused` providers immediately switched to spoofed coordinates (`Location[gps ... mock]`), then restored cleanly with `remove-test-provider` + `appops ... default`. |

## Detailed P8 switch-toggle results on Honor X8

20 consecutive toggles of `"Dark theme"` (`dev.phonedriver.testbed:id/toggle`, 10 ON and 10 OFF) measured against `PUTB` monotonic timestamps (`logcat -v monotonic`, matching `SystemClock.uptimeMillis()`), using exact `settle.rs` / `frame_store.rs` constants (`luma >= 12`, `first_change_area > 128 pt²`, `significant_area > 4096 pt²`, `quiet = 250 ms`):

| Metric | Honor X8 (`90x198`, `16.08 pt²/px`) |
|---|---|
| Detection rate (`> 128 pt²`) | **20 / 20 (100%)**, every toggle ON and OFF crossed on frame 1 |
| Peak changed area | `691–788 pt²` (median `739.5 pt²`) |
| `PUTB` -> first changed frame | min `32.0 ms`, **p50 `37.5 ms`**, p90 `39.0 ms`, max `41.0 ms` |
| `PUTB` -> first `> 128 pt²` frame | min `32.0 ms`, **p50 `37.5 ms`**, p90 `39.0 ms`, max `41.0 ms` |
| `PUTB` -> settle (`+250 ms` quiet) | min `282.0 ms`, **p50 `287.5 ms`**, p90 `289.0 ms`, max `291.0 ms` |
| Compositor lag (`now - image.getTimestamp()`) | **`1.28 ms` avg** across `1,061` frames (`0.83 ms` in bulk-copy pass) |
| Diff compute time (naive `ByteBuffer.get(off)`) | `4,083 µs` avg (`max 14,661 µs`) |
| Diff compute time (bulk `buf.get(rowBytes)`) | **`1,167 µs` avg** (`3.5x` faster on Snapdragon 680) |
| Hardware H.264 encoder (`OMX.qcom.video.encoder.avc`, `720x1592`) | **`33.13 ms` avg lag** (`max 76.83 ms`), `media.codec` `6.5–35.4%` CPU |

## Actionable implementation notes from OEM testing

1. **P9 (`#27`) profile fallback order:** On OEM phones reporting `max-users=1`, do not fail immediately when `CLONE` returns `code 6`; fall back to `--managed` (Work Profile), which MagicOS allows even at `max-users=1`.
2. **P8 (`#1`) ARM performance:** Always use reusable row `byte[]` buffers (`buf.get(row)`) rather than per-pixel `ByteBuffer.get(off)`. On x86 emulators both look sub-millisecond, but on mid-range physical ARM silicon the naive loop costs 4 ms per frame vs 1.1 ms with bulk copy.
3. **#13 (`guest` / screen pinning):** Warn or handle the post-unpin lockscreen transition: `am task lock stop` locks the device if a secure PIN/biometric is configured.
4. **#48 (`demo` mode on OEM skins):** Do not assume `com.android.systemui.demo clock hhmm 0941` overrides OEM status-bar clocks; verify or offer an optional host-side status-bar overlay for OEM devices.
5. **#58 (Android audio capture):** Reuse `com.genymobile.scrcpy.Workarounds.apply()` and `Workarounds.createAudioRecord(...)` already bundled in `phonedriver-agent.jar`; raw `AudioRecord.Builder` crashes with NPE in `app_process`.
6. **#59 (Physical Android mock GPS):** Automatically grant `appops set com.android.shell android:mock_location allow` (and `--uid 2000`) before `cmd location providers add-test-provider`, and restore to `default` on cleanup so physical Android gets zero-app GPS spoofing out of the box.
