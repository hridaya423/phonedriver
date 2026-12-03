//! Translation between the `Device` port's types and the agent's wire format.

use phonedriver_core::device::{Button, DeviceEvent, Gesture, Key, TextInput};
use phonedriver_core::error::{Error, Op};
use phonedriver_core::geometry::{Scale, Size};
use phonedriver_core::raw::RawTree;
use serde_json::{Value, json};

/// How long an app waits for the keyboard to answer a key before it handles the key itself (`InputMethodManager`'s
/// timeout, logged as `Timeout waiting for IME to handle input event after 2500 ms` on API 37).
pub const KEYBOARD_TURN_MS: u64 = 2500;

const KEYCODE_HOME: i32 = 3;
const KEYCODE_BACK: i32 = 4;
const KEYCODE_DPAD_UP: i32 = 19;
const KEYCODE_DPAD_DOWN: i32 = 20;
const KEYCODE_DPAD_LEFT: i32 = 21;
const KEYCODE_DPAD_RIGHT: i32 = 22;
const KEYCODE_VOLUME_UP: i32 = 24;
const KEYCODE_VOLUME_DOWN: i32 = 25;
const KEYCODE_TAB: i32 = 61;
const KEYCODE_ENTER: i32 = 66;
const KEYCODE_DEL: i32 = 67;
const KEYCODE_ESCAPE: i32 = 111;
const KEYCODE_APP_SWITCH: i32 = 187;
const KEYCODE_SLEEP: i32 = 223;

pub fn raw_tree(reply: &Value, density: f32) -> Result<RawTree, Error> {
    RawTree::from_android_json(&reply.to_string(), Scale { density }).map_err(|e| {
        Error::Transport {
            detail: format!("the agent sent a tree that does not parse: {e}"),
        }
    })
}

pub fn keycode(k: Key) -> i32 {
    match k {
        Key::Enter => KEYCODE_ENTER,
        Key::Backspace => KEYCODE_DEL,
        Key::Tab => KEYCODE_TAB,
        Key::Escape => KEYCODE_ESCAPE,
        Key::ArrowUp => KEYCODE_DPAD_UP,
        Key::ArrowDown => KEYCODE_DPAD_DOWN,
        Key::ArrowLeft => KEYCODE_DPAD_LEFT,
        Key::ArrowRight => KEYCODE_DPAD_RIGHT,
    }
}

/// The key a button presses; `Notifications` has no key, it pulls the shade down.
pub fn button_keycode(b: Button) -> Option<i32> {
    match b {
        Button::Home => Some(KEYCODE_HOME),
        Button::Back => Some(KEYCODE_BACK),
        Button::Recents => Some(KEYCODE_APP_SWITCH),
        Button::Notifications
        | Button::Fingerprint
        | Button::WrongFingerprint
        | Button::Landscape
        | Button::Portrait => None,
        Button::Lock => Some(KEYCODE_SLEEP),
        Button::VolumeUp => Some(KEYCODE_VOLUME_UP),
        Button::VolumeDown => Some(KEYCODE_VOLUME_DOWN),
    }
}

/// Points become device pixels here and nowhere else.
///
/// With `rest`, each point held where the one before it was, once the finger has moved, is sent half a pixel off it,
/// back and forth, until the last move before the lift, which is back on the held point, as is the lift. A hold before
/// the finger moves (a drag's pick-up, a long press) is sent as it is. Sent at one place, Android's velocity
/// tracker dropped the held samples once the app had resampled one, kept the speed of the last real move, and a React
/// Native list flung 522 dp on after a scroll held still before its lift (API 37 emulator, decision D310). The
/// Simulator's scroll does the same (D300).
pub fn gesture_request(g: &Gesture, density: f32, rest: bool) -> Value {
    let pointers: Vec<Value> = g
        .fingers
        .iter()
        .enumerate()
        .map(|(id, path)| {
            let (mut held, mut moved) = (0u32, false);
            let path: Vec<Value> = path
                .iter()
                .enumerate()
                .map(|(i, p)| {
                    let x = (p.at.x * density).round() as i64;
                    let y = (p.at.y * density).round() as i64;
                    moved |= i > 0 && path[i - 1].at != p.at;
                    if rest && moved && i + 2 < path.len() && path[i - 1].at == p.at {
                        held += 1;
                        let off = if held % 2 == 1 { 0.5 } else { -0.5 };
                        json!({"x": x, "y": y as f64 + off, "t_ms": p.t_ms})
                    } else {
                        json!({"x": x, "y": y, "t_ms": p.t_ms})
                    }
                })
                .collect();
            json!({"id": id, "path": path})
        })
        .collect();
    json!({"op": "gesture", "pointers": pointers})
}

pub fn text_request(t: &TextInput) -> Value {
    let (mode, text, sensitive) = match t {
        TextInput::Paste(s) => ("paste", s, false),
        TextInput::PasteSecret(s) => ("paste", s, true),
        TextInput::SetValue(s) => ("set", s, false),
        TextInput::SetSecret(s) => ("set", s, true),
        TextInput::Keystrokes(s) => ("keys", s, false),
    };
    let mut request = json!({"op": "text", "mode": mode, "text": text});
    if sensitive {
        request["sensitive"] = true.into();
    }
    request
}

/// Maps an event the agent pushed on the control stream; unknown events are ignored.
pub fn event(v: &Value, density: f32) -> Option<DeviceEvent> {
    match v["ev"].as_str()? {
        "window_changed" => Some(DeviceEvent::WindowChanged {
            package: v["pkg"].as_str().map(str::to_string),
        }),
        "display_changed"
            if v["density"]
                .as_f64()
                .is_some_and(|d| (d as f32 - density).abs() > 0.01) =>
        {
            Some(DeviceEvent::DensityChanged)
        }
        "display_changed" => Some(DeviceEvent::DisplayChanged {
            screen: Size {
                w: v["w"].as_f64()? as f32 / density,
                h: v["h"].as_f64()? as f32 / density,
            },
            rotation: v["rotation"].as_u64()? as u8,
        }),
        "state" => Some(DeviceEvent::Locked(v["locked"].as_bool()?)),
        "stopped" => Some(DeviceEvent::Stopped {
            at: v["at"].as_str()?.to_string(),
        }),
        _ => None,
    }
}

/// Turns a failed agent reply into the error an agent should see.
pub fn reply_error(op: Op, error: &str) -> Error {
    if let Some((_, at)) = error.split_once("the person stopped the agent at ") {
        return Error::UserStopped {
            on: phonedriver_core::error::StoppedOn::Phone,
            at: at.trim().to_string(),
        };
    }
    if error.contains("unmappable character") {
        return Error::Unsupported {
            op,
            reason: "keystroke mode has no key for this character; use paste mode",
        };
    }
    if error.contains("no focused input field") {
        return Error::Refused {
            detail: "no field has input focus, so no text was set; tap the field, then type".into(),
        };
    }
    if error.contains("the hidden display has no power button") {
        return Error::Unsupported {
            op,
            reason: "the hidden display has no power button, so the phone's own screen is left as it is",
        };
    }
    if error.contains("the hidden display has no notification shade") {
        return Error::Unsupported {
            op,
            reason: "the hidden display has no notification shade",
        };
    }
    // Android 8 answers so when a swipe closed the dialog under the finger: its moves went in, its lift did not.
    if error.contains("the system rejected an input event") {
        return Error::Refused {
            detail: format!(
                "Android did not take the whole {}: the window under it closed or changed on the way, so part of it may have arrived. `snapshot` shows the screen now",
                op.name()
            ),
        };
    }
    if error.contains("TransactionTooLargeException") {
        return Error::Refused {
            detail: format!(
                "{} is too large for Android: one call between its processes carries about 1 MB (TransactionTooLargeException)",
                op.name()
            ),
        };
    }
    if error.contains("IllegalArgumentException: no app handles") {
        return Error::Unsupported {
            op,
            reason: "no app on this device opens that link",
        };
    }
    Error::Transport {
        detail: format!("the agent could not run {}: {error}", op.name()),
    }
}

/// `open` of a link no app opens, refused in words, not as `open_url is not supported on this device`. The link is not
/// echoed: a `data:` link can hold a whole page.
pub fn open_refused(e: Error) -> Error {
    match e {
        Error::Unsupported {
            op: Op::OpenUrl, ..
        } => Error::Refused {
            detail: "no app on this device opens that link".into(),
        },
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use phonedriver_core::device::TimedPoint;
    use phonedriver_core::element::Role;
    use phonedriver_core::geometry::Point;
    use phonedriver_core::prune::prune;

    const SETTINGS: &str =
        include_str!("../../core/tests/fixtures/android/real_settings_main.json");

    #[test]
    fn a_link_no_app_opens_is_not_a_broken_connection() {
        let e = reply_error(
            Op::OpenUrl,
            "java.lang.IllegalArgumentException: no app handles data:text/html,<form></form>",
        );
        assert!(
            matches!(
                e,
                Error::Unsupported {
                    op: Op::OpenUrl,
                    ..
                }
            ),
            "{e:?}"
        );
        assert!(!e.to_string().contains("<form>"), "{e}");
        assert!(e.hint().contains("`https:`"), "{}", e.hint());
        let said = open_refused(e);
        assert_eq!(said.to_string(), "no app on this device opens that link");
        assert!(said.hint().contains("`https:`"), "{}", said.hint());
        assert!(matches!(
            open_refused(Error::DeviceGone { id: "x".into() }),
            Error::DeviceGone { .. }
        ));
    }

    #[test]
    fn a_clipboard_too_large_for_android_is_not_a_broken_connection() {
        let e = reply_error(
            Op::Clipboard,
            "java.lang.RuntimeException: android.os.TransactionTooLargeException: data parcel size 2306708 bytes",
        );
        assert!(matches!(e, Error::Refused { .. }), "{e:?}");
        let said = e.to_string();
        assert!(
            said.contains("too large") && said.contains("TransactionTooLargeException"),
            "{said}"
        );
        assert!(!e.hint().contains("doctor"), "{}", e.hint());
    }

    #[test]
    fn text_set_with_no_field_in_focus_is_said_in_words_and_not_as_a_lost_connection() {
        let e = reply_error(
            Op::Text,
            "java.lang.IllegalStateException: no focused input field",
        );
        assert!(matches!(e, Error::Refused { .. }), "{e:?}");
        let said = e.to_string();
        assert!(
            said.contains("no field has input focus") && !said.contains("java"),
            "{said}"
        );
        assert!(!e.hint().contains("doctor"), "{}", e.hint());
    }

    #[test]
    fn what_the_hidden_display_lacks_is_unsupported_not_a_broken_connection() {
        let lock = reply_error(
            Op::Button,
            "java.lang.IllegalStateException: the hidden display has no power button; the phone's own screen is left as it is",
        );
        assert!(
            matches!(lock, Error::Unsupported { op: Op::Button, .. }),
            "{lock:?}"
        );
        let shade = reply_error(
            Op::Button,
            "java.lang.IllegalStateException: the hidden display has no notification shade",
        );
        assert!(matches!(shade, Error::Unsupported { .. }), "{shade:?}");
    }

    #[test]
    fn a_gesture_android_took_only_part_of_is_said_in_words_and_not_as_a_lost_connection() {
        let e = reply_error(
            Op::Gesture,
            "java.lang.IllegalStateException: the system rejected an input event",
        );
        assert!(matches!(e, Error::Refused { .. }), "{e:?}");
        let said = e.to_string();
        assert!(
            said.contains("part of it may have arrived") && said.contains("`snapshot`"),
            "{said}"
        );
    }

    #[test]
    fn raw_tree_converts_pixels_to_points_and_keeps_roles_and_flags() {
        let reply: Value = serde_json::from_str(SETTINGS).unwrap();
        let tree = raw_tree(&reply, 2.625).unwrap();
        let nodes = prune(&tree);
        let net = nodes
            .iter()
            .find(|n| {
                n.label
                    .as_deref()
                    .is_some_and(|l| l.starts_with("Network & internet"))
            })
            .expect("Network & internet");
        assert_eq!(net.role, Role::Button);
        let px = &reply["nodes"][net.raw]["b"];
        let (l, t, r) = (
            px[0].as_f64().unwrap() as f32,
            px[1].as_f64().unwrap() as f32,
            px[2].as_f64().unwrap() as f32,
        );
        assert!((net.bounds.x - l / 2.625).abs() < 0.01, "{:?}", net.bounds);
        assert!((net.bounds.y - t / 2.625).abs() < 0.01, "{:?}", net.bounds);
        assert!(
            (net.bounds.w - (r - l) / 2.625).abs() < 0.01,
            "{:?}",
            net.bounds
        );
        assert!(net.bounds.w < 500.0, "points, not pixels: {:?}", net.bounds);
    }

    #[test]
    fn raw_tree_rejects_garbage_as_a_transport_error() {
        let err = raw_tree(&json!({"nodes": [{"p": 5}]}), 2.0).unwrap_err();
        assert!(matches!(err, Error::Transport { .. }));
    }

    #[test]
    fn gestures_leave_in_pixels_one_finger_per_pointer_id() {
        let g = Gesture {
            fingers: vec![
                vec![
                    TimedPoint {
                        at: Point { x: 100.0, y: 200.0 },
                        t_ms: 0,
                    },
                    TimedPoint {
                        at: Point { x: 100.4, y: 200.0 },
                        t_ms: 50,
                    },
                ],
                vec![TimedPoint {
                    at: Point { x: 10.5, y: 20.25 },
                    t_ms: 0,
                }],
            ],
        };
        let r = gesture_request(&g, 2.625, false);
        assert_eq!(r["op"], "gesture");
        assert_eq!(r["pointers"][0]["id"], 0);
        assert_eq!(
            r["pointers"][0]["path"][0],
            json!({"x": 263, "y": 525, "t_ms": 0})
        );
        assert_eq!(r["pointers"][0]["path"][1]["x"], 264);
        assert_eq!(r["pointers"][1]["id"], 1);
        assert_eq!(
            r["pointers"][1]["path"][0],
            json!({"x": 28, "y": 53, "t_ms": 0})
        );
    }

    #[test]
    fn a_scroll_moves_each_held_sample_half_a_pixel_and_lifts_on_the_end() {
        let to = Point { x: 200.0, y: 300.0 };
        let g = phonedriver_core::gesture::drag(Point { x: 200.0, y: 700.0 }, to, 10, 250, 150);
        let px = |r: &Value| -> Vec<(f64, f64)> {
            r["pointers"][0]["path"]
                .as_array()
                .unwrap()
                .iter()
                .map(|p| (p["x"].as_f64().unwrap(), p["y"].as_f64().unwrap()))
                .collect()
        };
        let end = (525.0, 788.0);
        let held = px(&gesture_request(&g, 2.625, false));
        assert_eq!(held[10..], [end; 7]);
        let path = px(&gesture_request(&g, 2.625, true));
        assert_eq!(path.len(), 17);
        assert_eq!(path[..11], held[..11]);
        let (lift, last_move) = (path[16], path[15]);
        assert_eq!((last_move, lift), (end, end));
        for pair in path[..16].windows(2) {
            assert_ne!(
                pair[0], pair[1],
                "two samples in a row at one place: {path:?}"
            );
        }
        for &(x, y) in &path[10..] {
            assert_eq!(x, end.0);
            assert!(
                (y - end.1).abs() <= 0.5,
                "{y} is more than half a pixel off {}",
                end.1
            );
        }
    }

    #[test]
    fn a_held_sample_moves_half_a_pixel_only_after_the_finger_has_moved() {
        use phonedriver_core::gesture::{press_drag, tap};
        let at = Point { x: 200.0, y: 700.0 };
        let to = Point { x: 200.0, y: 300.0 };
        for still in [tap(at, 1, None), tap(at, 1, Some(600)), tap(at, 2, None)] {
            assert_eq!(
                gesture_request(&still, 2.625, true).to_string(),
                gesture_request(&still, 2.625, false).to_string()
            );
        }
        let g = press_drag(at, to);
        let plain = gesture_request(&g, 2.625, false);
        let rested = gesture_request(&g, 2.625, true);
        let points = |r: &Value| r["pointers"][0]["path"].as_array().unwrap().clone();
        let (plain, rested) = (points(&plain), points(&rested));
        let first_move = plain.iter().position(|p| p["y"] != plain[0]["y"]).unwrap();
        assert_eq!(
            rested[..first_move],
            plain[..first_move],
            "the pick-up hold"
        );
        let n = rested.len();
        assert_eq!(
            rested[n - 2..],
            plain[n - 2..],
            "the last move and the lift"
        );
        let y = |p: &Value| p["y"].as_f64().unwrap();
        for pair in rested[first_move..n - 1].windows(2) {
            assert_ne!(
                pair[0], pair[1],
                "two samples in a row at one place: {rested:?}"
            );
        }
        for (r, p) in rested.iter().zip(&plain) {
            assert_eq!(r["x"], p["x"]);
            let off = (y(r) - y(p)).abs();
            assert!(off == 0.0 || off == 0.5, "{off} px off the plan");
        }
    }

    #[test]
    fn keys_and_buttons_map_to_android_keycodes() {
        assert_eq!(keycode(Key::Enter), 66);
        assert_eq!(keycode(Key::Backspace), 67);
        assert_eq!(button_keycode(Button::Home), Some(3));
        assert_eq!(button_keycode(Button::Back), Some(4));
        assert_eq!(button_keycode(Button::Recents), Some(187));
        assert_eq!(button_keycode(Button::Notifications), None);
    }

    #[test]
    fn pushed_events_map_to_device_events_in_points() {
        assert_eq!(
            event(
                &json!({"ev":"window_changed","w":12,"pkg":"com.android.settings","t":5}),
                2.625
            ),
            Some(DeviceEvent::WindowChanged {
                package: Some("com.android.settings".into())
            })
        );
        assert_eq!(
            event(
                &json!({"ev":"display_changed","w":2625,"h":1050,"rotation":1}),
                2.625
            ),
            Some(DeviceEvent::DisplayChanged {
                screen: Size {
                    w: 1000.0,
                    h: 400.0
                },
                rotation: 1
            })
        );
        assert_eq!(
            event(
                &json!({"ev":"display_changed","w":1080,"h":2424,"rotation":0,"density":3.5}),
                2.625
            ),
            Some(DeviceEvent::DensityChanged)
        );
        assert_eq!(
            event(&json!({"ev":"state","locked":true}), 2.625),
            Some(DeviceEvent::Locked(true))
        );
        assert_eq!(
            event(&json!({"ev":"stopped","at":"14:02:07"}), 2.625),
            Some(DeviceEvent::Stopped {
                at: "14:02:07".into()
            })
        );
        assert_eq!(event(&json!({"ev":"nope"}), 2.625), None);
        assert_eq!(event(&json!({"id":3,"ok":true}), 2.625), None);
    }

    #[test]
    fn the_agents_refusal_after_the_stop_is_user_stopped() {
        assert_eq!(
            reply_error(
                Op::Gesture,
                "java.lang.IllegalStateException: the person stopped the agent at 14:02:07"
            ),
            Error::UserStopped {
                on: phonedriver_core::error::StoppedOn::Phone,
                at: "14:02:07".into()
            }
        );
    }

    #[test]
    fn a_secret_set_as_the_value_is_marked_sensitive_for_the_paste_it_may_fall_back_to() {
        let secret = text_request(&TextInput::SetSecret("s".into()));
        assert_eq!(secret["mode"], "set");
        assert_eq!(secret["sensitive"], true);
        assert!(
            text_request(&TextInput::SetValue("s".into()))
                .get("sensitive")
                .is_none()
        );
    }

    #[test]
    fn a_secret_paste_marks_the_clipboard_sensitive() {
        let secret = text_request(&TextInput::PasteSecret("s".into()));
        assert_eq!(secret["mode"], "paste");
        assert_eq!(secret["sensitive"], true);
        assert!(
            text_request(&TextInput::Paste("s".into()))
                .get("sensitive")
                .is_none()
        );
    }

    #[test]
    fn text_modes_map_to_agent_modes_and_unmappable_characters_are_unsupported() {
        assert_eq!(text_request(&TextInput::Paste("a".into()))["mode"], "paste");
        assert_eq!(
            text_request(&TextInput::SetValue("a".into()))["mode"],
            "set"
        );
        assert_eq!(
            text_request(&TextInput::Keystrokes("a".into()))["mode"],
            "keys"
        );
        assert!(matches!(
            reply_error(
                Op::Text,
                "java.lang.IllegalArgumentException: unmappable character U+E9 at 1"
            ),
            Error::Unsupported { op: Op::Text, .. }
        ));
        assert!(matches!(
            reply_error(Op::Tree, "boom"),
            Error::Transport { .. }
        ));
    }
}
