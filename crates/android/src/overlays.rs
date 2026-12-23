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
