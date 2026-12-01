# Android multi-profile lanes (probe P9, for #27)

2026-12-01. API 37 emulator (`emulator-5554`, `Pixel_API_37`, 6 GB RAM on `win-pc`), `shell` user (`uid=2000`, no root, no Device Owner), running the `v0.2.0` binary (`phonedriver.exe` + `phonedriver-agent.jar`) with two hidden virtual-display lanes (`android:emulator-5554+a` and `android:emulator-5554+b`).

## Question

`docs/spikes/lanes.md` (D72) stopped short of same-app parallel lanes because an ordinary Android app holds one task per user: launching the same package on lane B moves it off lane A. Can Android's user profiles run two or more instances of the same package concurrently on hidden displays, with `UiAutomation` reading all of them and input staying isolated?

## Profile types the shell user can create on API 37

| Profile type | Command | Max under User 0 | Started concurrently (`am start-user -w`) | `pm install-existing --user N dev.phonedriver.testbed` |
|---|---|---|---|---|
| `CLONE` | `pm create-user --profileOf 0 --user-type android.os.usertype.profile.CLONE pd_clone` | 1 (second call fails `code 6`) | yes (`UserInfo{10:pd_clone:1010} running`) | yes (<1 s) |
| `MANAGED` (work) | `pm create-user --profileOf 0 --managed pd_work` | 1 (second call fails `code 6`) | yes (`UserInfo{11:pd_work:1020} running`) | yes (<1 s) |
| `PRIVATE` | `pm create-user --profileOf 0 --user-type android.os.usertype.profile.PRIVATE pd_priv` | 1 | yes (`UserInfo{12:pd_priv:1000} running`) | yes (<1 s) |
| Secondary full user | `pm create-user pd_sec` | up to `pm get-max-users` (4) | yes (`UserInfo{13:pd_sec:400} running`) | not tested |

All five users (`0`, `10`, `11`, `12`, `13`) ran simultaneously on the 6 GB emulator.

## Two instances of the same app on two hidden displays

User 0 (`Owner`) launched `dev.phonedriver.testbed` on hidden display 2 (`android:emulator-5554+a`, session `alice`); User 10 (`CLONE`) launched the same package on hidden display 3 (`android:emulator-5554+b`, session `bob`), while display 0 stayed on `NexusLauncherActivity`.

| Check | Result | Proof (`PUTB` logcat `-v uid` and snapshots) |
|---|---|---|
| Separate processes | pass | `u0_a241` PID 6915 on display 2 (`Task #84 U=0 visible=true`) and `u10_a241` PID 6919 on display 3 (`Task #85 U=10 visible=true`) |
| `UiAutomation` reads User 10 | pass | `phonedriver --device android:emulator-5554+b snapshot` returned the full testbed tree (`@e7`–`@e37`) with zero permission errors |
| Switch and tap isolation | pass | `tap "Dark theme"` + `tap "b1"` on `+a` logged under `uid 10241` PID 6915; `tap "b2"` on `+b` logged under `uid 1010241` PID 6919. Snapshot after: `+a` `Dark theme on`, `+b` `Dark theme off` |
| Concurrent taps (`&` in parallel) | pass | `tap "b3"` on `+a` and `tap "b4"` on `+b` both exited 0, logged 63 ms apart: `20:16:18.515 10241 6915 {"ev":"tap","id":"b3"}` and `20:16:18.578 1010241 6919 {"ev":"tap","id":"b4"}` |
| Sequential text input (default paste) | pass | `type "Alice-0" --into plain` on `+a` (`uid 10241`) and `type "Bob-10" --into plain` on `+b` (`uid 1010241`) both returned `ok typed into @e38 · verified`. Snapshots held `Alice-0` on `+a` and `Bob-10` on `+b` |
| Concurrent text input (`&` in parallel) | pass | `type "Conc-A" --into multiline` on `+a` and `type "Conc-B" --into multiline` on `+b` both exited 0, logged 83 ms apart: `20:16:47.986 10241 {"value":"Conc-A"}` and `20:16:48.069 1010241 {"value":"Conc-B"}` |

## Limits and findings for implementation (#27)

- **Watchdog hazard under load:** On the first run (while the emulator had just created a user and both hidden H.264 encoders ran concurrently), concurrent `type` coincided with a 64 s `InputManagerService` monitor block that triggered a `system_server` watchdog restart (`Blocked in monitor com.android.server.input.InputManagerService on monitor thread for 64s`). After a clean restart and 20 s cooldown, both concurrent taps and concurrent typing passed cleanly.
- **Minimal agent change needed:** `Accessibility`, `Input`, `Hidden`, and `TextInput` already worked unmodified for User 10 (`CLONE`). Only `Apps.java` (`ActivityManager.startActivityAsUser` with a lane's `userId`) and profile lifecycle (`pm create-user`, `am start-user -w`, `pm install-existing --user`, `pm remove-user`) need to be wired in.
- **Per-profile clipboard and `run-as`:** `CLONE` shares User 0's clipboard by design, so default paste worked on User 10. `MANAGED` and `PRIVATE` profiles may isolate clipboard access and were not tested for paste; `run-as` does not accept `--user` before the package name, so `checkpoint --app` on non-zero profiles needs its own check.
- **Not tested:** physical Android phone (OEM skins may restrict `pm create-user` or `CLONE`); 3 or 4 concurrent hidden displays at once; `MANAGED` / `PRIVATE` paste isolation.
