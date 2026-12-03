//! The screen's system gesture areas, as Android reports them (decision D264): where a touch that goes down is the
//! system's Back, Home or notification shade and not the app's.

use phonedriver_core::geometry::Rect;
use serde_json::{Value, json};
use tokio::sync::Mutex;

/// A reading of the areas and the navigation state it was read under.
type Reading = Option<(String, Vec<Rect>)>;

/// The last reading, kept while the navigation state the caller passes as `key` is unchanged. The key is the agent's
/// reading of what moves the areas: the navigation mode, the Back sensitivity, and the display's rotation and size
/// (D264). It comes with each tree the agent walks, so the newest is that of the screen the host last read, and is
/// asked for on its own only before any (D683). Device events are not used: the agent reports a window change for
/// every scroll, so a reading dropped on one was read again before each drag of a search (0.4 to 5.2 s a search on a
/// loaded emulator), and those events overflow the backlog a rotation would come through.
#[derive(Default)]
pub struct Zones {
    kept: Mutex<Reading>,
    heard: std::sync::Mutex<Option<Value>>,
}

/// What of a navigation reading moves the areas, as the key a reading of them is kept under; `None` for a reply that
/// does not say the display's size, so that nothing is kept under it.
pub fn key(nav: &Value) -> Option<String> {
    nav.get("w")?;
    Some(
        json!({
            "navigation_mode": nav["navigation_mode"],
            "back_gesture_inset_scale_left": nav["back_gesture_inset_scale_left"],
            "back_gesture_inset_scale_right": nav["back_gesture_inset_scale_right"],
            "rotation": nav["rotation"],
            "w": nav["w"],
            "h": nav["h"],
        })
        .to_string(),
    )
}

impl Zones {
    /// Takes the navigation state a `tree` reply carries, if it carries one.
    pub fn hear(&self, tree_reply: &Value) {
        if let Some(nav) = tree_reply.get("nav") {
            *self.heard.lock().unwrap_or_else(|e| e.into_inner()) = Some(nav.clone());
        }
    }

    /// The newest navigation state a `tree` reply carried.
    pub fn heard(&self) -> Option<Value> {
        self.heard.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// The kept reading while `key` is what it was read with, or `dumpsys` as `read` gives it, parsed. A failed read
    /// is no areas, as before D264, and with no key nothing is kept.
    pub async fn get<F>(&self, key: Option<String>, read: F, density: f32) -> Vec<Rect>
    where
        F: Future<Output = Option<String>>,
    {
        let mut kept = self.kept.lock().await;
        if let (Some((was, zones)), Some(key)) = (&*kept, &key)
            && was == key
        {
            return zones.clone();
        }
        let zones = read
            .await
            .map(|out| parse(&out, density))
            .unwrap_or_default();
        if let Some(key) = key
            && (!gestural(&key) || zones.iter().any(|z| z.h > z.w))
        {
            *kept = Some((key, zones.clone()));
        }
        zones
    }
}

/// Whether the agent's reading of the settings says gesture navigation (`navigation_mode` 2), where the screen's
/// sides are Back. A reading in that mode that lists no side area is not kept: on an emulator whose system UI had
/// stopped answering (2026-11-30) one did, and drags went down in Back until the next reading.
fn gestural(key: &str) -> bool {
    key.contains(r#""navigation_mode":"2""#)
}

/// The area of a hidden display's own status bar, which reaches `status_bar` points down a screen `width` wide. That
/// bar takes a touch, and `dumpsys` areas are read for the phone's own screen only (decision D920).
pub fn hidden(status_bar: Option<f32>, width: f32) -> Vec<Rect> {
    status_bar
        .map(|h| Rect {
            x: 0.0,
            y: 0.0,
            w: width,
            h,
        })
        .into_iter()
        .collect()
}

/// The `systemGestures` and `mandatorySystemGestures` frames of display 0 in `dumpsys window displays`, in points.
/// Android lists each twice (the source and its control); empty frames are left out.
pub fn parse(dumpsys: &str, density: f32) -> Vec<Rect> {
    let mut zones: Vec<Rect> = Vec::new();
    let mut display = None;
    for line in dumpsys.lines() {
        if let Some(rest) = line.trim_start().strip_prefix("Display: mDisplayId=") {
            display = rest.split_whitespace().next().map(str::to_string);
            continue;
        }
        if display.as_deref() != Some("0") || !line.contains("visible=true") {
            continue;
        }
        let Some((_, after)) = line.split_once(" type=") else {
            continue;
        };
        if !matches!(
            after.split_whitespace().next(),
            Some("systemGestures" | "mandatorySystemGestures")
        ) {
            continue;
        }
        let Some((_, frame)) = after.split_once("frame=[") else {
            continue;
        };
        let n: Vec<f32> = frame
            .split([',', ']', '['])
            .take(5)
            .filter_map(|s| s.parse().ok())
            .collect();
        if let [l, t, r, b] = n[..]
            && r > l
            && b > t
        {
            let zone = Rect {
                x: l / density,
                y: t / density,
                w: (r - l) / density,
                h: (b - t) / density,
            };
            if !zones.contains(&zone) {
                zones.push(zone);
            }
        }
    }
    zones
}

#[cfg(test)]
mod tests {
    use super::*;

    /// API 37 emulator, gesture navigation, 1080x2424 at 2.625 (the lines that matter, as `dumpsys` prints them).
    const GESTURES: &str = "WINDOW MANAGER DISPLAY CONTENTS (dumpsys window displays)
  Display: mDisplayId=0 (organized)
        InsetsSource id=88cc0005 type=mandatorySystemGestures frame=[0,0][1080,174] visible=true flags= sideHint=TOP
        InsetsSource id=88cc0006 type=tappableElement frame=[0,0][1080,142] visible=true flags= sideHint=TOP
        InsetsSource id=92250004 type=systemGestures frame=[0,0][78,2424] visible=true flags= sideHint=LEFT
        InsetsSource id=92250005 type=mandatorySystemGestures frame=[0,2340][1080,2424] visible=true flags= sideHint=BOTTOM
        InsetsSource id=92250006 type=tappableElement frame=[0,0][0,0] visible=true flags= sideHint=NONE
        InsetsSource id=92250024 type=systemGestures frame=[1002,0][1080,2424] visible=true flags= sideHint=RIGHT
        mSource=InsetsSource id=92250024 type=systemGestures frame=[1002,0][1080,2424] visible=true flags= sideHint=RIGHT
  Display: mDisplayId=2
        InsetsSource id=1 type=systemGestures frame=[0,0][50,500] visible=true flags= sideHint=LEFT
";

    #[test]
    fn the_key_is_the_navigation_state_and_not_the_replys_own_numbers() {
        let reply = |id: u64, now: u64, rotation: u64| {
            serde_json::json!({"id": id, "ok": true, "now_us": now, "navigation_mode": "2",
                "back_gesture_inset_scale_left": null, "back_gesture_inset_scale_right": null,
                "rotation": rotation, "w": 1080, "h": 2424})
        };
        assert_eq!(key(&reply(4, 100, 0)), key(&reply(9, 700, 0)));
        assert_ne!(key(&reply(4, 100, 0)), key(&reply(4, 100, 1)));
        assert!(gestural(&key(&reply(4, 100, 0)).unwrap()));
        assert_eq!(key(&serde_json::json!({"id": 4, "ok": true})), None);
    }

    #[test]
    fn the_navigation_state_is_the_newest_a_tree_reply_carried() {
        let nav = |rotation: u64| serde_json::json!({"navigation_mode": "2", "rotation": rotation, "w": 1080, "h": 2424});
        let zones = Zones::default();
        assert_eq!(zones.heard(), None);
        zones.hear(&serde_json::json!({"gen": 1, "nodes": [], "nav": nav(0)}));
        zones.hear(&serde_json::json!({"gen": 1, "same": true}));
        assert_eq!(zones.heard(), Some(nav(0)));
        zones.hear(&serde_json::json!({"gen": 2, "nodes": [], "nav": nav(1)}));
        assert_eq!(zones.heard(), Some(nav(1)));
    }

    #[tokio::test]
    async fn a_reading_is_kept_until_the_navigation_settings_or_the_display_change() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let zones = Zones::default();
        let reads = AtomicUsize::new(0);
        let read = || async {
            reads.fetch_add(1, Ordering::Relaxed);
            Some(GESTURES.to_string())
        };
        let upright = Some(r#"{"navigation_mode":"2","rotation":0}"#.to_string());
        assert_eq!(zones.get(upright.clone(), read(), 2.625).await.len(), 4);
        assert_eq!(zones.get(upright.clone(), read(), 2.625).await.len(), 4);
        assert_eq!(reads.load(Ordering::Relaxed), 1);
        let three = Some(r#"{"navigation_mode":"0","rotation":0}"#.to_string());
        assert!(
            zones
                .get(three, async { Some(String::new()) }, 2.625)
                .await
                .is_empty()
        );
        assert_eq!(zones.get(upright.clone(), read(), 2.625).await.len(), 4);
        assert_eq!(
            reads.load(Ordering::Relaxed),
            2,
            "a changed mode is read again"
        );
        let turned = Some(r#"{"navigation_mode":"2","rotation":1}"#.to_string());
        zones.get(turned, read(), 2.625).await;
        assert_eq!(reads.load(Ordering::Relaxed), 3, "a rotation is read again");
        let top_only = "  Display: mDisplayId=0\n        InsetsSource id=1 type=mandatorySystemGestures frame=[0,0][1080,174] visible=true\n";
        assert_eq!(
            zones
                .get(upright.clone(), async { Some(top_only.to_string()) }, 2.625)
                .await
                .len(),
            1
        );
        zones.get(upright, read(), 2.625).await;
        assert_eq!(
            reads.load(Ordering::Relaxed),
            4,
            "gesture navigation with no Back area is not kept"
        );
    }

    #[test]
    fn a_hidden_displays_own_status_bar_is_an_area_a_touch_keeps_out_of() {
        assert_eq!(
            hidden(Some(52.0), 411.0),
            [Rect {
                x: 0.0,
                y: 0.0,
                w: 411.0,
                h: 52.0
            }]
        );
        assert!(hidden(None, 411.0).is_empty());
    }

    #[test]
    fn the_back_home_and_shade_areas_of_the_default_display_are_read_in_points() {
        let zones = parse(GESTURES, 2.625);
        let rounded: Vec<[i32; 4]> = zones
            .iter()
            .map(|z| [z.x, z.y, z.w, z.h].map(|v| v.round() as i32))
            .collect();
        assert_eq!(
            rounded,
            [
                [0, 0, 411, 66],
                [0, 0, 30, 923],
                [0, 891, 411, 32],
                [382, 0, 30, 923]
            ]
        );
        assert!(parse("", 2.625).is_empty());
    }
}
