//! What comes and goes over an app by itself: toasts and heads-up notifications from `dumpsys window windows`, since
//! no accessibility window list names a toast, and the text caret from the agent.

use phonedriver_core::geometry::Rect;
use serde_json::Value;

/// How far below its card a heads-up notification's shadow was still seen: 43 px at 2.625 px a point (API 37).
const BANNER_SHADOW: f32 = 18.0;

/// Each visible toast and heads-up notification on display 0, in points, with its shadow.
pub fn parse(dumpsys: &str, density: f32) -> Vec<(&'static str, Rect)> {
    dumpsys
        .split("\n  Window #")
        .filter(|w| w.contains("mDisplayId=0 ") && w.contains("isVisible=true"))
        .filter_map(|w| {
            if w.contains(" ty=TOAST ") {
                toast(w, density).map(|r| ("toast", r))
            } else if w.contains(" ty=NOTIFICATION_SHADE ") {
                banner(w, density).map(|r| ("notification", r))
            } else {
                None
            }
        })
        .collect()
}

/// The agent's `caret` reply in points: `caret`, the strip a 2 dp caret takes beside the character placed, or `empty
/// field`, the bounds of a focused field with no character to place it by.
pub fn caret(reply: &Value, density: f32) -> Option<(&'static str, Rect)> {
    let at = |v: &Value| v.as_f64().map(|v| v as f32 / density);
    if let Some(b) = reply["empty"].as_array() {
        let [left, top, right, bottom] = <&[Value; 4]>::try_from(b.as_slice()).ok()?;
        let (x, y) = (at(left)?, at(top)?);
        let (w, h) = (at(right)? - x, at(bottom)? - y);
        return Some(("empty field", Rect { x, y, w, h }));
    }
    let (x, top, bottom) = (at(&reply["x"])?, at(&reply["top"])?, at(&reply["bottom"])?);
    let strip = Rect {
        x: x - 0.5,
        y: top - 1.0,
        w: 3.0,
        h: bottom - top + 2.0,
    };
    Some(("caret", strip))
}

fn frame(window: &str) -> Option<[f32; 4]> {
    numbers(after(window, " frame=[")?, " last=")?
        .try_into()
        .ok()
}

/// A toast is its window's frame with the surface insets its shadow is drawn in.
fn toast(window: &str, density: f32) -> Option<Rect> {
    let [left, top, right, bottom] = frame(window)?;
    let insets = after(window, "surfaceInsets=Rect(").and_then(|r| numbers(r, ")"));
    let [l, t, r, b] = match insets.as_deref() {
        Some(&[l, t, r, b]) => [l, t, r, b],
        _ => [0.0; 4],
    };
    Some(Rect {
        x: (left - l) / density,
        y: (top - t) / density,
        w: (right - left + l + r) / density,
        h: (bottom - top + t + b) / density,
    })
}

/// A heads-up notification has no window of its own: the shade's full-screen window then takes touches from the top
/// down to the card's bottom, narrower than the screen. An open shade takes them everywhere, and a hidden one only in
/// the status bar, over its whole width. The band is given the screen's width, which the shadow reaches.
fn banner(window: &str, density: f32) -> Option<Rect> {
    let [left, top, right, bottom] = frame(window)?;
    let region = after(window, "touchable region=SkRegion(")?
        .lines()
        .next()?;
    let end = region
        .split(")(")
        .filter_map(|r| <[f32; 4]>::try_from(numbers(&format!("{r};"), ";")?).ok())
        .find(|&[x0, y0, x1, y1]| y0 == top && (x0 > left || x1 < right) && y1 <= bottom / 2.0)?[3];
    Some(Rect {
        x: left / density,
        y: top / density,
        w: (right - left) / density,
        h: (end - top) / density + BANNER_SHADOW,
    })
}

fn after<'a>(text: &'a str, mark: &str) -> Option<&'a str> {
    text.split_once(mark).map(|(_, rest)| rest)
}

/// The numbers before `end`, whatever separates them.
fn numbers(text: &str, end: &str) -> Option<Vec<f32>> {
    text.split_once(end)?
        .0
        .split(|c: char| !c.is_ascii_digit())
        .filter(|n| !n.is_empty())
        .map(|n| n.parse().ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `dumpsys window windows` of an API 37 emulator right after a paste, cut to the lines of three windows.
    const PASTED: &str = r"  Window #1 Window{3df9cff u0 ScreenDecorOverlay}:
    mDisplayId=0 mSession=Session{a 1:u0a10189} mClient=android.os.BinderProxy@1
    mAttrs={(0,0)(fillx136) sim={adjust=pan} ty=NAVIGATION_BAR_PANEL fmt=TRANSLUCENT
    Frames: parent=[0,0][1080,2424] display=[0,0][1080,2424] frame=[0,0][1080,136] last=[0,0][1080,136] insetsChanged=false
    isOnScreen=true
    isVisible=true
  Window #2 Window{5e3f5a3 u0 Toast}:
    mDisplayId=0 mSession=Session{fb8f1b 953:u0a10189} mClient=android.os.BinderProxy@eaf30d2
    mOwnerUid=10189 showForAllUsers=true package=com.android.systemui appop=TOAST_WINDOW
    mAttrs={(0,126)(wrapxwrap) gr=BOTTOM CENTER sim={adjust=pan} ty=TOAST fmt=TRANSLUCENT surfaceInsets=Rect(11, 11 - 11, 11)
      fl=NOT_FOCUSABLE NOT_TOUCHABLE KEEP_SCREEN_ON HARDWARE_ACCELERATED
    mBaseLayer=271000 mSubLayer=0    mToken=WindowToken{b7aae9c type=2005 android.os.Binder@8e3be0f}
    Frames: parent=[0,142][1080,2424] display=[0,142][1080,2424] frame=[120,2140][960,2298] last=[120,2140][960,2298] insetsChanged=false
     surface=[11,11][11,11]
    isOnScreen=true
    isVisible=true
  Window #3 Window{2ee991 u0 Toast}:
    mDisplayId=0 mSession=Session{b 2:u0a10190} mClient=android.os.BinderProxy@2
    mAttrs={(0,126)(wrapxwrap) gr=BOTTOM CENTER ty=TOAST fmt=TRANSLUCENT surfaceInsets=Rect(11, 11 - 11, 11)
    Frames: parent=[0,142][1080,2424] display=[0,142][1080,2424] frame=[100,100][200,200] last=[100,100][200,200] insetsChanged=false
    isOnScreen=false
    isVisible=false
";

    #[test]
    fn a_visible_toast_is_its_frame_with_the_shadow_around_it_and_a_gone_one_is_none() {
        let found = parse(PASTED, 2.625);
        assert_eq!(found.len(), 1, "{found:?}");
        let (kind, r) = found[0];
        assert_eq!(kind, "toast");
        let px = |v: f32| (v * 2.625).round();
        assert_eq!(
            (px(r.x), px(r.y), px(r.x + r.w), px(r.y + r.h)),
            (109.0, 2129.0, 971.0, 2309.0),
            "{r:?}"
        );
    }

    #[test]
    fn a_toast_on_another_display_is_not_on_the_screen() {
        let other = PASTED.replace(
            "mDisplayId=0 mSession=Session{fb8f1b",
            "mDisplayId=2 mSession=Session{fb8f1b",
        );
        assert!(parse(&other, 2.625).is_empty());
    }

    /// The shade's window on an API 37 emulator while a heads-up notification was down, cut to what is read.
    const HEADS_UP: &str = r"  Window #4 Window{8efdcbb u0 NotificationShade}:
    mDisplayId=0 mSession=Session{d1fac11 4372:u0a10189} mClient=android.os.BinderProxy@fdc654a
    mAttrs={(0,0)(fillxfill) gr=TOP CENTER_VERTICAL sim={adjust=pan} ty=NOTIFICATION_SHADE fmt=TRANSLUCENT
    mTouchableInsets=3 mGivenInsetsPending=false
    touchable region=SkRegion((42,0,1038,363))
    Frames: parent=[0,0][1080,2424] display=[0,0][1080,2424] frame=[0,0][1080,2424] last=[0,0][1080,2424] insetsChanged=false
    isOnScreen=true
    isVisible=true
";

    #[test]
    fn a_heads_up_notification_is_the_band_the_shade_takes_touches_in_with_its_shadow() {
        let found = parse(HEADS_UP, 2.625);
        assert_eq!(found.len(), 1, "{found:?}");
        let (kind, r) = found[0];
        assert_eq!(kind, "notification");
        // The card ends at 363 px and its shadow was seen to 406 px; it spilled to both edges.
        assert_eq!((r.x, r.y), (0.0, 0.0), "{r:?}");
        assert!((r.w * 2.625 - 1080.0).abs() < 1.0, "{r:?}");
        let bottom = (r.y + r.h) * 2.625;
        assert!((406.0..=420.0).contains(&bottom), "{r:?}");
    }

    #[test]
    fn a_shade_that_is_open_hidden_or_only_a_status_bar_is_no_notification() {
        let with = |region: &str| HEADS_UP.replace("SkRegion((42,0,1038,363))", region);
        for screen in [
            with("SkRegion((0,0,1080,2424))"),
            with("SkRegion((42,0,1038,1900))"),
            with("SkRegion((0,0,1080,142))"),
            with("SkRegion((0,0,1080,142)(485,142,595,174))"),
            with("SkRegion()"),
            HEADS_UP.replace("isVisible=true", "isVisible=false"),
            HEADS_UP.replace("mDisplayId=0 ", "mDisplayId=2 "),
        ] {
            assert!(parse(&screen, 2.625).is_empty(), "{screen}");
        }
    }

    #[test]
    fn a_caret_is_a_thin_strip_beside_its_character_and_an_empty_field_its_bounds() {
        let at = serde_json::json!({"ok": true, "x": 105.0, "top": 294.0, "bottom": 357.0});
        let (kind, r) = caret(&at, 2.5).unwrap();
        assert_eq!(
            (kind, r.x, r.y, r.w),
            ("caret", 41.5, 294.0 / 2.5 - 1.0, 3.0)
        );
        assert!((r.h - (63.0 / 2.5 + 2.0)).abs() < 0.001, "{r:?}");
        let empty = serde_json::json!({"ok": true, "empty": [0, 250, 1000, 375]});
        assert_eq!(
            caret(&empty, 2.5),
            Some((
                "empty field",
                Rect {
                    x: 0.0,
                    y: 100.0,
                    w: 400.0,
                    h: 50.0
                }
            ))
        );
        assert_eq!(caret(&serde_json::json!({"ok": true}), 2.5), None);
    }
}
