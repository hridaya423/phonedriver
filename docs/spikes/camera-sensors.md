# Virtual camera QR piping and sensor injection (probe P11b and #59)

2026-12-01. API 37 emulator (`emulator-5554`, `Pixel_API_37`) and temporary read-only API 31 emulator (`emulator-5566`, `Pixel_API_31`, `-no-window -memory 2048 -gpu swiftshader_indirect`) on `win-pc`. QR codes generated and verified on macOS via CoreImage (`CIQRCodeGenerator` / `CIDetectorTypeQRCode`).

## Question

Can phonedriver pipe an arbitrary PNG (such as a QR code or another device's screenshot) into an Android emulator's camera headlessly so a camera/scanner app decodes it cleanly, and swap the image without rebooting? And which physical-world sensor controls work on stock emulators and physical Android devices?

## Camera injection findings

| Mode | Launch flag / config | What happened | Verdict |
|---|---|---|---|
| Default AVD (`emulated`) + `emu virtualscene-image wall <path>` | `hw.camera.back=emulated` | Console answered `OK` even when the file did not exist (silent no-op). | Does not work without changing camera HAL. |
| `virtualscene` + `emu virtualscene-image wall/table <qr.png>` | `-camera-back virtualscene` | Headless 3D room rendered cleanly (`com.android.camera2`), but the default camera faces the living-room TV and cat; the `wall` and `table` posters are out of frame, and the emulator console offers no command to walk/aim the virtual camera. | Unusable for headless QR piping without gRPC camera movement. |
| `imagefile:<path>` | `-camera-back imagefile:<path>` | Rendered the PNG directly into the camera feed headlessly (`-no-window`) with no 3D scene. Overwriting `<path>` on disk hot-reloaded the new image the next time the camera opened (no emulator reboot needed); while a camera session was already open it kept the image loaded at camera open. | **Pass.** Best route for `camera show <png>`. |

### End-to-end QR decode proof (`imagefile:`)

- **Geometry trap found by looking at the viewfinder:** A raw square `688x688` QR PNG filled the frame too tightly and had its right edge clipped in `com.android.camera2`'s portrait viewfinder (`CIDetector`: 0 codes). Framing a `360x360` QR centered-left (`x=180, y=300`) inside a white `1280x960` (4:3) landscape canvas put the entire QR dead center in the viewfinder.
- **Hot-swap + decode result:** Swapped `live.png` on disk from `qr1.png` (`phonedriver://qr-probe-1`) to framed `qr2.png` (`phonedriver://qr-probe-2`), reopened `com.android.camera2`, captured `screencap`: `CIDetectorTypeQRCode` decoded `["phonedriver://qr-probe-2"]` cleanly off the live camera viewfinder.

## Other sensor controls checked on API 37 (`emulator-5554`)

| Sensor / control | Command tested | Result |
|---|---|---|
| Network throttling | `emu network speed edge`, `emu network delay gprs`, restore `full`/`none` | Worked cleanly (`57.8 KB/s`, `35–200 ms`, restored to `0`/`0`). Already allowed by `console.rs` `OFFERED`. |
| Hardware sensors | `emu sensor set light 42`, `emu sensor get light` | Worked (`0 -> 42`). 12 sensors enabled (`acceleration`, `gyroscope`, `magnetic-field`, `orientation`, `temperature`, `proximity`, `light`, `pressure`, `humidity`, uncalibrated variants). |
| GPS via console | `emu geo fix -122.4194 37.7749 15` | Returned `OK`; `dumpsys location` keeps `last location=null` until an app requests GPS updates. |
| GPS via Android shell (works on phones too) | `cmd location providers add-test-provider gps` | Refused with `SecurityException: uid 2000 not allowed to perform MOCK_LOCATION` until `appops set com.android.shell android:mock_location allow` is granted first. |
| Foldable posture | `emu fold`, `emu posture 2`, `emu unfold` | Refused (`KO: Device is not foldable`) on standard phone AVDs (`hw.sensor.hinge=no`); requires a foldable AVD profile. |

## Design takeaway for #59 (`camera show` / sensor injection)

- `phonedriver boot` (or a dedicated camera flag) should launch AVDs with `-camera-back imagefile:<home>/cam/<avd>.png` (seeded with a blank/default image). Then `camera show <png>` pads/frames any input image into a `1280x960` canvas at that path (auto-handling the 4:3 crop so QR codes from Device A always land inside Device B's viewfinder).
- Because `imagefile:` reloads on camera open rather than mid-stream, `camera show` should document that it takes effect on the next camera open (or before launching the scanner).
