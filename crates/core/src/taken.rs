//! What can take the screen from the app a touch was aimed at: another app in front, an incoming call's screen, or a
//! window over the app such as a call's heads-up pill (decision D362).

use crate::alert;
use crate::element::Actions;
use crate::geometry::{Point, Rect, Size};
use crate::raw::{RawNode, RawTree, RawWindow};
use crate::scope;

/// Packages that draw nothing but a call: a telecom or in-call UI in front is a call.
const CALL_PACKAGES: &[&str] = &[
    "com.android.incallui",
    "com.samsung.android.incallui",
    "com.android.server.telecom",
];

const ANSWER: &[&str] = &["answer", "answer call", "accept", "accept call"];
const DECLINE: &[&str] = &["decline", "decline call", "reject", "reject call"];

/// The front application window of a tree: the package the screen belongs to, and whether that window is a call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Front {
    pub package: Option<String>,
    pub call: bool,
}

/// What took the screen, in the words of the refusal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Took {
    Call,
    App,
}

impl Took {
    pub fn what(self) -> &'static str {
        match self {
            Took::Call => "an incoming call",
            Took::App => "another app",
        }
    }
}

/// The first window of kind `application` with a package that is not an alert: the one `Rendered`'s header names.
fn front_window(tree: &RawTree, screen: Size) -> Option<&RawWindow> {
    let alerts = alert::find(tree, screen);
    tree.windows.iter().find(|w| {
        w.kind == "application" && w.package.is_some() && !alerts.iter().any(|(id, _)| *id == w.id)
    })
}

pub fn front(tree: &RawTree, screen: Size) -> Front {
    match front_window(tree, screen) {
        Some(w) => Front {
            package: w.package.clone(),
            call: rings(tree, w),
        },
        None => Front {
            package: None,
            call: false,
        },
    }
}

fn rings(tree: &RawTree, w: &RawWindow) -> bool {
    w.package
        .as_deref()
        .is_some_and(|p| CALL_PACKAGES.contains(&p))
        || answer_and_decline(tree, w.id).is_some()
        || tree.nodes.iter().any(|n| {
            n.window == w.id
                && n.label
                    .as_deref()
                    .is_some_and(|l| l.trim().to_lowercase().starts_with("incoming call"))
        })
}

fn says(n: &RawNode, words: &[&str]) -> bool {
    n.actions.intersects(Actions::TAP)
        && n.label.as_deref().is_some_and(|l| {
            let plain: String = l
                .chars()
                .filter(|c| c.is_alphabetic() || *c == ' ')
                .collect();
            words.contains(&plain.trim().to_lowercase().as_str())
        })
}

/// The two buttons that answer or decline a call in a window: the bounds of the smallest node that holds both.
fn answer_and_decline(tree: &RawTree, window: i32) -> Option<Rect> {
    let mine = |n: &&RawNode| n.window == window;
    let answer = tree
        .nodes
        .iter()
        .position(|n| mine(&n) && says(n, ANSWER))?;
    let decline = tree
        .nodes
        .iter()
        .position(|n| mine(&n) && says(n, DECLINE))?;
    let mut above = vec![answer];
    let mut at = answer;
    while let Some(p) = tree.nodes[at].parent {
        above.push(p);
        at = p;
    }
    let mut at = decline;
    loop {
        if above.contains(&at) {
            return Some(tree.nodes[at].bounds);
        }
        at = tree.nodes[at].parent?;
    }
}

/// The element a touch is aimed at, to tell which window owns it.
#[derive(Debug, Clone, Copy)]
pub struct Aimed<'a> {
    pub bounds: Rect,
    pub label: Option<&'a str>,
    pub id: Option<&'a str>,
}

/// A window drawn over the touch that is not the window it is aimed at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cover {
    pub package: Option<String>,
    pub call: bool,
}

fn owner(tree: &RawTree, e: &Aimed) -> Option<i32> {
    let center = e.bounds.center();
    tree.windows.iter().find_map(|w| {
        tree.nodes
            .iter()
            .any(|n| {
                n.window == w.id
                    && n.bounds.contains_point(center)
                    && (e.id.is_some() && n.resource_id.as_deref() == e.id
                        || e.label.is_some() && n.label.as_deref() == e.label)
            })
            .then_some(w.id)
    })
}

/// The window above (a higher layer than) the one a touch is aimed at that the touch would land on instead: any window over it that holds
/// a point of `path` in its touchable bounds, except the keyboard, system alerts, the system's bars and windows of
/// the same app (its popups). The touch is aimed at `target`'s window, or at the front application window when it
/// has no element (decision D362).
pub fn covering(
    tree: &RawTree,
    screen: Size,
    path: &[Point],
    target: Option<&Aimed>,
) -> Option<Cover> {
    let front = front_window(tree, screen)?;
    let aimed = target.and_then(|e| owner(tree, e)).unwrap_or(front.id);
    over(tree, screen, aimed, |w| {
        path.iter().any(|p| w.bounds.contains_point(*p))
    })
    .map(|w| cover(tree, w))
}

/// The first window over the front application window that is not the keyboard, an alert, a bar or the app's own,
/// and that is worth saying to be over the screen.
pub fn over_front(tree: &RawTree, screen: Size) -> Option<Cover> {
    let front = front_window(tree, screen)?;
    over(tree, screen, front.id, |w| !is_taskbar(tree, w, screen)).map(|w| cover(tree, w))
}

/// A bar along the bottom that holds Back and Home, or nothing to read or act on yet. Android 17 draws its
/// launcher's taskbar so on a display other than the phone's own for a few seconds after a launch (API 37). It is
/// that display's navigation bar, so no reply calls it a cover; a tap into it is still not the app's.
fn is_taskbar(tree: &RawTree, w: &RawWindow, screen: Size) -> bool {
    if !(w.kind == "system" && scope::is_bottom_bar(w, screen)) {
        return false;
    }
    let own = || tree.nodes.iter().filter(|n| n.window == w.id);
    let holds = |id: &str| own().any(|n| n.resource_id.as_deref().is_some_and(|r| r.ends_with(id)));
    (holds(":id/back") && holds(":id/home"))
        || !own().any(|n| n.label.is_some() || !n.actions.is_empty())
}

/// The first system window over the front application window, as `over_front` judges one, and where it lies.
pub fn system_over_front(tree: &RawTree, screen: Size) -> Option<(Cover, Rect)> {
    let front = front_window(tree, screen)?;
    over(tree, screen, front.id, |w| w.kind == "system").map(|w| (cover(tree, w), w.bounds))
}

fn cover(tree: &RawTree, w: &RawWindow) -> Cover {
    Cover {
        package: w.package.clone(),
        call: rings(tree, w),
    }
}

/// The windows of other apps that lie over the front application window, as `over_front` judges them.
pub fn others_over(tree: &RawTree, screen: Size) -> Vec<i32> {
    // A permission dialog is an alert, and may be the only application window listed.
    let dialog = || {
        tree.windows
            .iter()
            .find(|w| w.kind == "application" && w.package.is_some())
    };
    let Some(front) = front_window(tree, screen).or_else(dialog) else {
        return Vec::new();
    };
    above(tree, screen, front.id).map(|w| w.id).collect()
}

fn over(
    tree: &RawTree,
    screen: Size,
    aimed: i32,
    holds: impl Fn(&RawWindow) -> bool,
) -> Option<&RawWindow> {
    above(tree, screen, aimed).find(|w| holds(w))
}

fn above(tree: &RawTree, screen: Size, aimed: i32) -> impl Iterator<Item = &RawWindow> {
    let aimed = tree.windows.iter().find(|w| w.id == aimed);
    let alerts = alert::find(tree, screen);
    tree.windows.iter().filter(move |w| {
        aimed.is_some_and(|a| w.layer > a.layer && w.package != a.package)
            && w.kind != "input_method"
            && w.kind != "accessibility_overlay"
            && !alerts.iter().any(|(id, _)| *id == w.id)
            && !scope::is_bar(w, screen)
            && !empty_side_strip(tree, w, screen)
    })
}

/// A system window down one side of the screen with nothing in it to read or act on. MagicOS lists its two
/// edge-gesture areas this way, 15 pt wide on the Honor X8, and a tap inside one reaches the app under it.
fn empty_side_strip(tree: &RawTree, w: &RawWindow, screen: Size) -> bool {
    w.kind == "system"
        && w.bounds.w <= 0.05 * screen.w
        && (w.bounds.x <= 0.5 || w.bounds.x + w.bounds.w >= screen.w - 0.5)
        && !tree
            .nodes
            .iter()
            .any(|n| n.window == w.id && (n.label.is_some() || !n.actions.is_empty()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::Scale;

    const PHONE: Size = Size { w: 360.0, h: 800.0 };

    fn android(json: &str) -> RawTree {
        RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap()
    }

    fn app(package: &str) -> RawTree {
        android(&format!(
            r#"{{"windows":[{{"id":1,"type":"application","package":"{package}","bounds":[0,0,360,800]}}],
                "nodes":[{{"p":-1,"w":1,"cls":"android.widget.TextView","text":"Row","b":[0,100,360,150],"f":"vVe"}}]}}"#
        ))
    }

    fn call_buttons(window: i32, parent: i32) -> String {
        format!(
            r#"{{"p":{parent},"w":{window},"cls":"android.widget.Button","text":"Decline","b":[20,40,160,100],"f":"vVe","a":["tap"]}},
               {{"p":{parent},"w":{window},"cls":"android.widget.Button","text":"Answer","b":[200,40,340,100],"f":"vVe","a":["tap"]}}"#
        )
    }

    #[test]
    fn the_front_window_is_the_first_application_window_that_is_not_an_alert() {
        let f = front(&app("com.example"), PHONE);
        assert_eq!(f.package.as_deref(), Some("com.example"));
        assert!(!f.call);
    }

    #[test]
    fn the_in_call_ui_of_the_telecom_is_a_call() {
        assert!(front(&app("com.android.incallui"), PHONE).call);
    }

    #[test]
    fn any_apps_screen_with_answer_and_decline_buttons_is_a_call() {
        let tree = android(&format!(
            r#"{{"windows":[{{"id":4,"type":"application","package":"com.chat.app","bounds":[0,0,360,800]}}],
                "nodes":[{{"p":-1,"w":4,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},{}]}}"#,
            call_buttons(4, 0)
        ));
        let f = front(&tree, PHONE);
        assert_eq!(f.package.as_deref(), Some("com.chat.app"));
        assert!(f.call);
    }

    #[test]
    fn a_window_that_says_incoming_call_is_a_call_before_its_buttons_show() {
        let tree = android(
            r#"{"windows":[{"id":4,"type":"system","package":"com.android.systemui","layer":2,"bounds":[0,0,360,100]},
                {"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}],
                "nodes":[{"p":-1,"w":4,"cls":"android.widget.TextView","text":"Incoming call","b":[0,0,360,100],"f":"vVe"},
                         {"p":-1,"w":1,"cls":"android.widget.TextView","text":"Row","b":[0,100,360,150],"f":"vVe"}]}"#,
        );
        assert!(covering(&tree, PHONE, &here(10.0, 10.0), None).is_some_and(|c| c.call));
    }

    #[test]
    fn a_cookie_banner_that_only_accepts_is_not_a_call() {
        let tree = android(
            r#"{"windows":[{"id":4,"type":"application","package":"com.news","bounds":[0,0,360,800]}],
                "nodes":[{"p":-1,"w":4,"cls":"android.widget.Button","text":"Accept","b":[0,0,100,50],"f":"vVe","a":["tap"]},
                         {"p":-1,"w":4,"cls":"android.widget.Button","text":"Manage","b":[0,60,100,110],"f":"vVe","a":["tap"]}]}"#,
        );
        assert!(!front(&tree, PHONE).call);
    }

    fn over_app(extra_window: &str, extra_nodes: &str) -> RawTree {
        android(&format!(
            r#"{{"windows":[{extra_window}
                {{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}}],
                "nodes":[{{"p":-1,"w":1,"cls":"android.widget.TextView","text":"Row","b":[0,100,360,150],"f":"vVe"}}{extra_nodes}]}}"#
        ))
    }

    fn pill() -> RawTree {
        over_app(
            r#"{"id":9,"type":"system","package":"com.android.systemui","layer":2,"bounds":[10,30,350,120]},"#,
            &format!(
                r#",{{"p":-1,"w":9,"cls":"android.widget.FrameLayout","b":[10,30,350,120],"f":"vVe"}},{}"#,
                call_buttons(9, 0)
            ),
        )
    }

    fn here(x: f32, y: f32) -> Vec<Point> {
        vec![Point { x, y }]
    }

    /// An app on a lane's display, with `launcher` as the nodes of the launcher's window along its bottom.
    fn lane_under(launcher: &str) -> RawTree {
        android(&format!(
            r#"{{"windows":[{{"id":9,"type":"system","package":"com.google.android.apps.nexuslauncher","layer":2,"bounds":[0,867,411,923]}},
                {{"id":1,"type":"application","package":"com.example","layer":0,"bounds":[0,0,411,923]}}],
                "nodes":[{{"p":-1,"w":1,"cls":"android.widget.TextView","text":"Row","b":[0,100,360,150],"f":"vVe"}},{launcher}]}}"#
        ))
    }

    #[test]
    fn the_taskbar_a_second_display_gets_after_a_launch_is_not_said_to_be_over_the_app() {
        let screen = Size { w: 411.0, h: 923.0 };
        let button = |id: &str, x: u32| {
            format!(
                r#"{{"p":-1,"w":9,"cls":"android.widget.ImageView","id":"com.google.android.apps.nexuslauncher:id/{id}","b":[{x},873,{},917],"f":"vVe","a":["tap"]}}"#,
                x + 44
            )
        };
        let bar = lane_under(&format!("{},{}", button("back", 183), button("home", 251)));
        assert_eq!(over_front(&bar, screen), None);
        assert!(
            covering(&bar, screen, &here(200.0, 890.0), None).is_some(),
            "a tap there presses Back"
        );
        let filling = lane_under(
            r#"{"p":-1,"w":9,"cls":"android.widget.FrameLayout","b":[0,867,411,923],"f":"vVe"}"#,
        );
        assert_eq!(over_front(&filling, screen), None);
        let banner = lane_under(
            r#"{"p":-1,"w":9,"cls":"android.widget.Button","text":"Set as default","b":[0,867,411,923],"f":"vVe","a":["tap"]}"#,
        );
        assert!(over_front(&banner, screen).is_some());
    }

    #[test]
    fn the_empty_gesture_strips_down_a_phones_sides_cover_nothing() {
        let honor = RawTree::from_android_json(
            include_str!("../tests/fixtures/android/honor_wikipedia_main.json"),
            Scale { density: 3.0 },
        )
        .unwrap();
        let screen = Size { w: 360.0, h: 796.0 };
        assert_eq!(over_front(&honor, screen), None);
        for x in [8.0, 352.0] {
            assert_eq!(covering(&honor, screen, &here(x, 400.0), None), None);
        }
    }

    #[test]
    fn a_side_strip_with_something_in_it_covers_the_touch_on_it() {
        let handle = over_app(
            r#"{"id":9,"type":"system","package":"com.panel","layer":2,"bounds":[348,200,360,500]},"#,
            r#",{"p":-1,"w":9,"cls":"android.view.View","desc":"Panel handle","b":[348,200,360,500],"f":"vVe"}"#,
        );
        assert!(covering(&handle, PHONE, &here(354.0, 300.0), None).is_some());
    }

    #[test]
    fn a_touch_under_a_call_pill_is_covered_and_one_beside_it_is_not() {
        let cover = covering(&pill(), PHONE, &here(100.0, 60.0), None).unwrap();
        assert_eq!(cover.package.as_deref(), Some("com.android.systemui"));
        assert!(cover.call);
        assert_eq!(covering(&pill(), PHONE, &here(100.0, 300.0), None), None);
    }

    #[test]
    fn a_window_over_the_app_that_is_no_call_covers_a_touch_all_the_same() {
        let timer = over_app(
            r#"{"id":9,"type":"system","package":"com.android.systemui","layer":2,"bounds":[10,30,350,120]},"#,
            r#",{"p":-1,"w":9,"cls":"android.widget.TextView","text":"Timer expired","b":[10,30,350,120],"f":"vVe"}"#,
        );
        let cover = covering(&timer, PHONE, &here(100.0, 60.0), None).unwrap();
        assert!(!cover.call);
    }

    #[test]
    fn the_keyboard_the_apps_own_popup_and_the_system_bars_cover_nothing() {
        for window in [
            r#"{"id":5,"type":"input_method","package":"com.google.android.inputmethod.latin","layer":1,"bounds":[0,500,360,800]},"#,
            r#"{"id":6,"type":"application","package":"com.example","layer":1,"bounds":[40,300,320,500]},"#,
            r#"{"id":7,"type":"system","package":"com.android.systemui","layer":3,"bounds":[0,0,360,24]},"#,
        ] {
            let tree = over_app(window, "");
            assert_eq!(covering(&tree, PHONE, &here(100.0, 10.0), None), None);
            assert_eq!(covering(&tree, PHONE, &here(100.0, 400.0), None), None);
            assert_eq!(covering(&tree, PHONE, &here(100.0, 600.0), None), None);
        }
    }

    #[test]
    fn an_element_in_the_window_over_the_app_is_not_covered_by_it() {
        let target = Aimed {
            bounds: Rect {
                x: 20.0,
                y: 40.0,
                w: 140.0,
                h: 60.0,
            },
            label: Some("Decline"),
            id: None,
        };
        assert_eq!(
            covering(&pill(), PHONE, &here(90.0, 70.0), Some(&target)),
            None
        );
    }

    #[test]
    fn an_element_of_the_app_under_the_pill_is_covered_by_it() {
        let target = Aimed {
            bounds: Rect {
                x: 0.0,
                y: 100.0,
                w: 360.0,
                h: 50.0,
            },
            label: Some("Row"),
            id: None,
        };
        assert!(covering(&pill(), PHONE, &here(180.0, 100.0), Some(&target)).is_some());
    }

    #[test]
    fn an_app_with_nothing_over_it_has_no_cover() {
        assert_eq!(
            covering(&app("com.example"), PHONE, &here(100.0, 120.0), None),
            None
        );
    }
}
