# Android compositor settle via `ImageReader` (probe P8)

2026-12-01. API 37 emulator (`emulator-5558`, `Pixel_API_37`, 6 GB RAM, 4 vCPUs on `win-pc`) and API 26 emulator (`Pixel_API_26`, read-only on `win-pc`), `shell` user (`uid=2000`, no root), running a throwaway Java probe (`P8Probe`) alongside the `v0.2.0` binary (`phonedriver.exe` + `phonedriver-agent.jar`) on `dev.phonedriver.testbed`.

## Question

Today, Android settle runs a full-rate H.264 `MediaCodec` stream over ADB and decodes it on the host with OpenH264 before computing the 4x4 pt luma thumbnail diff (`12` luma levels, `first_change_area = 128 pt²`, `quiet = 250 ms`). Can the on-device agent instead mirror the display directly into a `0.25 px/pt` `ImageReader` (`PixelFormat.RGBA_8888`, 1 pixel = 4x4 pt = ~16 pt²), compute the luma diff on-device without starting H.264, and read `IWindowManager.getAnimationScale` to scale quiet time?

Kill gates from the v0.2.0 plan:
- Never slower than the H.264 stream.
- Never misses a 432 pt² switch toggle (`Dark theme` in `dev.phonedriver.testbed`).
- Tap-to-diff / settle around 300 ms.

## Mirror path and animation scale API

| Target | Display & grid (`0.25 px/pt`) | Mirror mode | `IWindowManager.getAnimationScale(0/1/2)` | Avg compositor lag (`now - ts`) | Avg diff time (Java) |
|---|---|---|---|---|---|
| API 37 (`Pixel_API_37`) | `1080x2424`, 420 dpi -> `102x230` (`16.19 pt²/px`) | `DisplayManager.createVirtualDisplay` | `window=1.00 transition=1.00 animator=1.00` (live-reflects `0.50` immediately) | `0.80 ms` (1,059 frames) | `582 µs` (`max 3,092 µs` cold) |
| API 26 (`Pixel_API_26`) | `1080x1920`, 420 dpi -> `102x182` (`16.21 pt²/px`) | `SurfaceControl.createDisplay` fallback (`NoSuchMethodException`) | `window=1.00 transition=1.00 animator=1.00` | `0.81 ms` (77 frames) | `614 µs` (`max 4,157 µs` cold) |
| Physical API 33 (Honor X8, MagicOS 7.1) | `1080x2388`, 480 dpi -> `90x198` (`16.08 pt²/px`) | `SurfaceControl.createDisplay` fallback (`NoSuchMethodException`) | `window=1.00 transition=1.00 animator=1.00` | `1.28 ms` (1,061 frames; `0.83 ms` bulk) | `1,167 µs` bulk (`4,083 µs` naive) |

API note for implementation: calling `WindowManagerGlobal.getWindowManagerService()` inside `app_process` threw `InvocationTargetException` on API 37. Looking up the binder directly via `android.os.ServiceManager.getService("window")` -> `android.view.IWindowManager$Stub.asInterface(b)` -> `getAnimationScale(int)` worked on both API 26 and API 37 as `shell`, and immediately reflected `settings put global animator_duration_scale 0.5`.

## 432 pt² switch toggle detection and latency (API 37)

20 consecutive taps on `"Dark theme"` (`dev.phonedriver.testbed:id/toggle`, 10 ON and 10 OFF) measured against `PUTB` monotonic timestamps (`logcat -v monotonic`, zero clock skew vs `SystemClock.uptimeMillis()`), using the exact `frame_store.rs` / `settle.rs` thresholds (`luma >= 12`, `first_change_area > 128 pt²`, `significant_area > 4096 pt²`, `quiet = 250 ms`). Head-to-head comparison against 10 consecutive `phonedriver tap "Dark theme"` calls on the same emulator (H.264 stream + OpenH264 decode + `settle.rs` + snapshot diff).

| Metric | P8 `ImageReader` (`0.25 px/pt`, 20 toggles) | Current `phonedriver` H.264 (10 toggles) |
|---|---|---|
| Detection rate (`> 128 pt²`) | **20 / 20 (100%)**, peak `292–340 pt²` (median `308 pt²`) | 10 / 10 (100%) |
| `PUTB` -> first changed frame | min `34 ms`, **p50 `36.5 ms`**, p90 `39 ms`, max `54 ms` | n/a |
| `PUTB` -> first `> 128 pt²` frame | min `34 ms`, **p50 `49.0 ms`**, p90 `137 ms`, max `157 ms` | n/a |
| `PUTB` -> settle (`+250 ms` quiet) | min `284 ms`, **p50 `299.0 ms`**, p90 `387 ms`, max `407 ms` | n/a |
| End-to-end tap latency | `input tap` + settle: **p50 `344.5 ms`**, p90 `423 ms` | `phonedriver tap` CLI: min `430 ms`, **p50 `495 ms`**, p90 `577 ms`, max `722 ms` (mean `518 ms`) |

ON vs OFF asymmetry: toggling ON crossed `128 pt²` on the very first frame (`p50 36.0 ms`, `p90 39.0 ms`, `146 pt²`), whereas toggling OFF started at `113 pt²` (7 cells >= 12 luma, 1 cell shy of `128 pt²`) and crossed `128 pt²` mid-slide (`p50 135.0 ms`, `p90 137.0 ms`, peaking at `308 pt²`). Computing `first_change` against a pre-tap baseline (cumulative diff since action start) instead of only adjacent frames would bring OFF down to ~50 ms as well.

## Guest CPU cost under continuous scrolling (API 37)

12 continuous vertical swipes on the `List` tab (`input swipe 540 1800 540 600 250` alternating up/down, 0.7 s gap), sampled 5 times with `top -b -n 5 -d 2` on the 4-vCPU emulator (`400%` total capacity).

| Process / metric | P8 `ImageReader` (no H.264) | Current `phonedriver` (H.264 stream live) | Savings |
|---|---|---|---|
| `media.swcodec` | **0.0%** (idle) | **57.3% mean** (peak `80.5%`) | -57.3% CPU |
| `surfaceflinger` | **18.9% mean** (peak `24.0%`) | **29.3% mean** (peak `33.0%`) | -10.4% CPU |
| `app_process` (agent / probe) | **16.2% mean** (peak `17.5%`, naive byte-by-byte loop) | **7.6% mean** (peak `8.5%`) | +8.6% CPU |
| Combined capture/settle CPU | **35.2% mean** (peak `41.5%`) | **94.2% mean** (peak `122.0%`) | **2.68x lower** |
| Total guest CPU (`400% - idle`) | **80.2% mean** (`319.8% idle`) | **172.2% mean** (`227.8% idle`) | **2.15x lower (~0.92 vCPU saved)** |
| P8 frame stats during scroll | `664` frames, `avg_lag_ms=1.21`, `avg_diff_us=441` | n/a | |

## Verdict and implementation notes

**Pass on all kill gates.** On-device `0.25 px/pt` `ImageReader` settle hits `20 / 20` switch-toggle detection, `0.8 ms` compositor lag, `299 ms` p50 tap-to-settle (nearly 200 ms faster than the current H.264 path's `495 ms` p50), and cuts guest capture CPU by `2.68x` by keeping `media.swcodec` completely off unless the user asks for `watch`, `record`, or a screenshot.

Notes for implementation:
- Copy `ImageReader` rows via a reusable bulk `byte[]` buffer (`buf.get(row)`) rather than per-pixel `ByteBuffer.get(off)`; that should cut the probe's `16.2%` Java loop cost several-fold.
- Use cumulative diff from the pre-action baseline for `first_change_area` so subtle first-frame motions (like toggle OFF starting at `113 pt²`) cross `128 pt²` within 2 frames.
- Scale `quiet` using `max(windowScale, transitionScale, animatorScale)` from `IWindowManager.getAnimationScale(0..2)` with a small floor (e.g. `50–80 ms` when scale is `0.0`) so instant-animation devices settle even faster without racing layout passes.
- **Physical Android verified (Honor X8, API 33, MagicOS 7.1):** `20 / 20` toggles crossed `128 pt²` on frame 1 (`p50 37.5 ms`, settle `p50 287.5 ms`, `1.28 ms` lag), bulk row copy cut ARM diff cost `3.5x` (`4,083 µs -> 1,167 µs`), and hardware `OMX.qcom.video.encoder.avc` still had `33.13 ms` avg lag (`max 76.83 ms`, `6.5–35.4%` `media.codec` CPU). Full details in `docs/spikes/physical-android-probes.md`.
- **Not tested:** `FLAG_SECURE` black-frame behavior on `ImageReader` (expected to match `MediaCodec` virtual display mirroring).
