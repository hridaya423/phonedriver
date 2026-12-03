//! The toasts Android draws over an app, from `dumpsys window windows`: no accessibility window list names them.

use phonedriver_core::geometry::Rect;

/// Each visible toast on display 0, in points: its window's frame with the surface insets its shadow is drawn in.
pub fn parse(dumpsys: &str, density: f32) -> Vec<Rect> {
    dumpsys
        .split("\n  Window #")
        .filter(|w| {
            w.contains("mDisplayId=0 ") && w.contains(" ty=TOAST ") && w.contains("isVisible=true")
        })
        .filter_map(|w| {
            let frame = numbers(after(w, " frame=[")?, " last=")?;
            let [left, top, right, bottom] = frame[..] else {
                return None;
            };
            let insets = after(w, "surfaceInsets=Rect(").and_then(|r| numbers(r, ")"));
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
        })
        .collect()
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
        let r = found[0];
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
}
