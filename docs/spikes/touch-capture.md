# A person's touches on Android (probe P11, for `teach`)

What `teach` reads on Android and what a physical phone needs for it. The emulator part was run on 2026-11-29 (D230). The phone part was written from AOSP and the emulator; the first phone it met, the owner's Honor X8, spoke protocol A, which the reader now reads (D256, below).

## What the emulator gave (API 37, `Pixel_API_37_b`)

| Check | Result |
|---|---|
| `adb shell id` | `uid=2000(shell) gid=2000(shell) groups=...,1004(input),...` |
| `adb shell getevent -p` | eleven `virtio_input_multi_touch_<n>`, one per display; the main display's is `_1`, with `002f` (slot), `0035` and `0036` (0 to 32767), `0039` (tracking id) |
| `adb shell input tap 100 200` | nothing on any device: it is injected above the kernel, as phonedriver's own taps are |
| `adb emu event mouse x y 0 1`, then `0 0` | a tracking id, the positions and pressure, then tracking id `ffffffff`, within 20 ms on a non-terminal `adb shell` |
| `adb shell sendevent` to the touchscreen | `Permission denied`: the shell user may read it, not write it |

## What a physical phone needs

1. **The shell user in group `input`.** AOSP's `adbd` starts the shell with `AID_INPUT` among its groups, and `/dev/input/event*` is `0660 root:input` (`ueventd.rc`). AOSP's SELinux policy gives the `shell` domain read on `input_device` (`shell.te`), which is what `adb shell getevent` needs. A vendor can take either away. Check: `adb shell id` lists `1004(input)`; `adb shell getevent -p` lists devices with no `could not open` lines.
2. **A touchscreen with multi-touch positions, on either protocol.** The reader takes a device with `0035` and `0036` positions. With `002f` it is protocol B: slots and tracking ids (`0039`) are the fingers, and a tracking id of -1 a lift (the emulator). Without `002f` it is protocol A: each finger is a block closed by `SYN_MT_REPORT` (`0000 0002`), a frame ends at `SYN_REPORT`, and a frame with no block is the lift (the Honor X8's `input_mt_wrapper`, D256). Single-touch screens (`ABS_X`, `ABS_Y`, `BTN_TOUCH`, no `0035`) are not read, and `teach` refuses them before it starts watching. Check: `getevent -p` shows `0035` and `0036`; `002f` says which protocol.
3. **Ranges that span the panel.** A raw position is scaled from its range in `getevent -p` to the screen `wm size` gives, divided by the density. A range in pixels (`0035 ... max 1079`) or finer (`max 4095`) both work. If the person set a lower display resolution, `wm size` prints `Override size`, which the reader uses as the accessibility tree does; the panel's range is unchanged, so the scaling still holds. Check: tap the four corners with `getevent -lt` running and see each axis near its `min` and `max`.
4. **One device with positions, or several that agree.** The reader reads every device `getevent -p` lists with multi-touch positions. A phone that lists a second one (a stylus digitizer, a palm or knuckle sensor, an under-screen fingerprint reader that reports positions) would send touches from it too. Check: `getevent -p` names; if there is more than one with `0035`, touch the screen and see which ones speak.
5. **The screen upright.** A touch while the screen is turned is printed as unmapped. The panel's axes are the natural orientation's, which `wm size` gives.

## To prove it on a phone

With the phone unlocked on its home screen, nothing else changed on it:

```
adb -s <serial> shell id
adb -s <serial> shell getevent -p
adb -s <serial> shell getevent -lt          # touch the screen, Ctrl-C
phonedriver --device android:<serial> teach probe --app Settings
# tap two labelled rows, press Enter
phonedriver --device android:<serial> replay probe
```

Expected: `1004(input)` in `id`; one device with `ABS_MT_SLOT`, `ABS_MT_TRACKING_ID` and both positions; `teach` printing `watching <model>`, then `  1 tap "<row>"` per tap as it happens; `replay` arriving where the teaching ended. A refusal says which of the above failed: `the shell user can read no touchscreen on this device` is 1, 2 or 4 with no positions; a teaching that prints nothing for real taps is 1 (opened but not readable) or 3.
