//! Translation between the `Device` port's types and the runner's wire format (protocol section 3).

use phonedriver_core::device::{App, AppId, Gesture, Key, TimedPoint};
use phonedriver_core::element::Role;
use phonedriver_core::error::Error;
use phonedriver_core::geometry::{Point, Rect, Size};
use phonedriver_core::raw::{NodeFlags, RawNode, RawTree, RawWindow};
use serde_json::{Value, json};

/// The screen in points as the app sees it now: the application element's frame follows the orientation, while the
/// size the runner reported at connect does not.
pub fn screen_of(reply: &Value) -> Option<Size> {
    let b = reply["nodes"].get(0)?["b"].as_array()?;
    let (w, h) = (b.get(2)?.as_f64()? as f32, b.get(3)?.as_f64()? as f32);
    (w > 0.0 && h > 0.0).then_some(Size { w, h })
}

/// The runner reports one foreground app and no windows, so the app becomes the application window and the
/// on-screen keyboard, when present, the input-method window the header and reading order look for.
pub fn raw_tree(mut reply: Value, screen: Size) -> Result<RawTree, Error> {
    let views = input_views(&reply);
    tidy(&mut reply);
    let package = reply["app"]["bundle_id"].as_str().map(str::to_string);
    let alerts = reply.get_mut("alerts").map(Value::take);
    let mut tree = RawTree::from_ios_value(reply).map_err(|e| Error::Transport {
        detail: format!("the runner sent a snapshot that does not parse: {e}"),
    })?;
    let full = Rect {
        x: 0.0,
        y: 0.0,
        w: screen.w,
        h: screen.h,
    };
    tree.windows.push(RawWindow {
        title: None,
        id: 0,
        kind: "application".into(),
        package,
        layer: 0,
        bounds: full,
    });
    off_with_their_row(&mut tree, full);
    add_alerts(&mut tree, alerts)?;
    if let Some(k) = tree
        .nodes
        .iter()
        .find(|n| n.role == Role::Keyboard && n.bounds.y < screen.h)
    {
        let glass = k.bounds.y - KEYBOARD_GLASS;
        let top = input_view_top(&views, k.bounds.y)
            .map_or(glass, |view| view.min(glass))
            .max(0.0);
        tree.windows.push(RawWindow {
            title: None,
            id: -1,
            kind: "input_method".into(),
            package: None,
            layer: 1,
            bounds: Rect {
                x: k.bounds.x,
                y: top,
                w: k.bounds.w,
                h: (screen.h - top).max(k.bounds.y + k.bounds.h - top),
            },
        });
    }
    Ok(tree)
}

/// XCTest marks a cell that is wholly off the screen invisible, and puts what the cell holds at the top left corner of
/// its list, marked visible: 2,161 elements of 43 pages in Settings' Add Language list (iOS 26.5 Simulator, decision
/// D962). What a row off the screen holds is off the screen.
fn off_with_their_row(tree: &mut RawTree, screen: Rect) {
    let mut gone = vec![false; tree.nodes.len()];
    for i in 0..tree.nodes.len() {
        let Some(p) = tree.nodes[i].parent else {
            continue;
        };
        let row = &tree.nodes[p];
        gone[i] = gone[p]
            || row.role == Role::Cell
                && row.bounds.area() > 0.0
                && row.bounds.clip(screen).is_none();
        if gone[i] {
            tree.nodes[i]
                .flags
                .remove(NodeFlags::VISIBLE | NodeFlags::VISIBLE_TO_USER);
        }
    }
}

/// iOS 26 draws the keyboard on a glass panel that starts above the keys' frame and runs to the bottom of the screen
/// (iPhone 17 Simulator, iOS 26.5: keys from y 583, panel from y 566). A row in that band shows through the glass
/// but a tap there lands on the panel.
const KEYBOARD_GLASS: f32 = 18.0;

/// The top and bottom of each `inputView`, read before `tidy` drops it with the keyboard's window.
fn input_views(reply: &Value) -> Vec<(f32, f32)> {
    reply["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|n| n["id"] == "inputView")
        .filter_map(|n| Some((n["b"][1].as_f64()? as f32, n["b"][3].as_f64()? as f32)))
        .collect()
}

/// The top of the keyboard's `inputView`, the container of its keys and of the bar of suggestions and AutoFill on
/// them: a touch there goes to the keyboard. The container started at y 539 over keys from 583 on an iOS 26.5
/// Simulator and at 546 over keys from 590 on iOS 27.0, where the bar's own identifier was not the same in two reads
/// (decision D886).
fn input_view_top(views: &[(f32, f32)], keys_top: f32) -> Option<f32> {
    views
        .iter()
        .filter(|(top, bottom)| *top < keys_top && *bottom > keys_top)
        .map(|(top, _)| *top)
        .min_by(f32::total_cmp)
}

/// SpringBoard's alerts (permission prompts, "Allow Paste") come in `alerts`, one node list each, because the
/// foreground app's snapshot does not hold them. Each becomes a window of kind `alert` in front of the app.
fn add_alerts(tree: &mut RawTree, alerts: Option<Value>) -> Result<(), Error> {
    let Some(Value::Array(alerts)) = alerts else {
        return Ok(());
    };
    let mut windows = Vec::new();
    let mut front: Vec<RawNode> = Vec::new();
    for (k, nodes) in alerts.into_iter().enumerate() {
        let alert = Value::Object([("nodes".to_string(), nodes)].into_iter().collect());
        let part = RawTree::from_ios_value(alert).map_err(|e| Error::Transport {
            detail: format!("the runner sent an alert that does not parse: {e}"),
        })?;
        let Some(first) = part.nodes.first() else {
            continue;
        };
        let id = -2 - k as i32;
        windows.push(RawWindow {
            title: None,
            id,
            kind: "alert".into(),
            package: Some("com.apple.springboard".into()),
            layer: 2,
            bounds: first.bounds,
        });
        let base = front.len();
        for mut n in part.nodes {
            n.window = id;
            n.parent = n.parent.map(|p| p + base);
            front.push(n);
        }
    }
    let shift = front.len();
    for n in &mut tree.nodes {
        n.parent = n.parent.map(|p| p + shift);
    }
    front.append(&mut tree.nodes);
    tree.nodes = front;
    windows.append(&mut tree.windows);
    tree.windows = windows;
    Ok(())
}

/// XCUI exposes each scroll view's indicators as an "Other" element labeled "Vertical scroll bar, 2 pages" with a
/// percentage value. They are never a target, and as the only labeled child of a multi-line field they became its
/// label. The label is localized; this matches the English one the Simulator uses.
fn scroll_indicator(n: &Value) -> bool {
    n["cls"] == "XCUIElementTypeOther"
        && n["text"]
            .as_str()
            .is_some_and(|t| t.contains("scroll bar, "))
        && n["sd"].as_str().is_some_and(|v| v.ends_with('%'))
}

/// Which way an indicator runs, how many pages its scroll view has, and where it is, as `(vertical, pages, percent)`.
fn scroll_position(n: &Value) -> Option<(bool, u32, f32)> {
    let text = n["text"].as_str()?;
    let (axis, rest) = text.split_once(" scroll bar, ")?;
    let pages = rest.split_whitespace().next()?.parse().ok()?;
    let percent = n["sd"].as_str()?.trim_end_matches('%').parse().ok()?;
    Some((axis == "Vertical", pages, percent))
}

/// A list XCUI gives no vertical scroll bar for still scrolls the way its rows are cut off by its edge or the
/// screen's: Contacts never had one, 0 reads of 9 over 4 s, and Settings' and the testbed's lists had none in the
/// first reads after the runner started (iPhone 17 Pro Simulator, iOS 26.5, decision D312). A row is a `Cell` whose
/// nearest table, collection view or scroll view is the list.
fn cut_off_rows_scroll(nodes: &mut [Value], barred: &[bool]) {
    let parent = |n: &Value| usize::try_from(n["p"].as_i64().unwrap_or(-1)).ok();
    let ltrb = |n: &Value| -> Option<[f64; 4]> {
        let b = n["b"].as_array()?;
        Some([
            b.first()?.as_f64()?,
            b.get(1)?.as_f64()?,
            b.get(2)?.as_f64()?,
            b.get(3)?.as_f64()?,
        ])
    };
    let list = |n: &Value| {
        matches!(
            n["cls"].as_str(),
            Some(
                "XCUIElementTypeTable"
                    | "XCUIElementTypeCollectionView"
                    | "XCUIElementTypeScrollView"
            )
        )
    };
    let Some(screen) = nodes.first().and_then(ltrb) else {
        return;
    };
    let mut ways = vec![(false, false); nodes.len()];
    for n in nodes.iter().filter(|n| n["cls"] == "XCUIElementTypeCell") {
        let mut at = parent(n);
        while let Some(a) = at.filter(|&a| !list(&nodes[a])) {
            at = parent(&nodes[a]);
        }
        let Some(owner) = at.filter(|&o| !barred[o]) else {
            continue;
        };
        let (Some(row), Some(seen)) = (ltrb(n), ltrb(&nodes[owner])) else {
            continue;
        };
        let (top, bottom) = (seen[1].max(screen[1]), seen[3].min(screen[3]));
        ways[owner].0 |= row[1] < top - 1.0;
        ways[owner].1 |= row[3] > bottom + 1.0;
    }
    for (owner, (up, down)) in ways.into_iter().enumerate() {
        for name in [(up, "scroll_up"), (down, "scroll_down")]
            .into_iter()
            .filter_map(|(wanted, name)| wanted.then_some(name))
        {
            if !nodes[owner]["a"].is_array() {
                nodes[owner]["a"] = json!([]);
            }
            let actions = nodes[owner]["a"].as_array_mut().expect("set above");
            if !actions.iter().any(|a| a == name) {
                actions.push(name.into());
            }
        }
    }
}

/// Removes scroll indicators and inner switches with their subtrees from the runner's preorder node list,
/// renumbering parents. The window that holds the keyboard keeps only the `Keyboard` node (now a child of the
/// application): its keys and its Emoji and Dictate buttons are the keyboard, and typing is `type`. A scroll view
/// has no scroll actions in XCUI, but its indicator says where it is, so the indicator becomes `scroll_up` and
/// `scroll_down` (or left and right) on its owner and `N pages` as its value. A toggle row is a labeled switch the
/// width of the row holding an unlabeled switch, the control itself (Settings and SwiftUI `Toggle`); a tap at the row's center does not toggle it, so the row takes
/// the inner switch's bounds and the inner switch goes. A SwiftUI menu `Picker` in a form is a button `Size, Medium` the
/// width of its row that opens only under its value, so it takes the bounds of its text `Medium`.
fn tidy(reply: &mut Value) {
    // Seen on an iOS 26.5 simulator, 2026-11-16: with SpringBoard itself in front, its permission prompt is in the
    // app's tree and in `alerts` both, so each button was listed twice and `tap "Don’t Allow"` matched two elements.
    let prompt_listed_apart = reply["app"]["bundle_id"] == "com.apple.springboard"
        && reply["alerts"].as_array().is_some_and(|a| !a.is_empty());
    let Some(nodes) = reply["nodes"].as_array_mut() else {
        return;
    };
    for (i, n) in nodes.iter_mut().enumerate() {
        if n["p"].as_i64().is_some_and(|p| p >= i as i64) {
            n["p"] = (-1).into();
        }
    }
    let parent = |n: &Value| usize::try_from(n["p"].as_i64().unwrap_or(-1)).ok();
    let is_switch = |n: &Value| n["cls"] == "XCUIElementTypeSwitch";
    let mut drop: Vec<bool> = nodes
        .iter()
        .map(|n| scroll_indicator(n) || (prompt_listed_apart && n["cls"] == "XCUIElementTypeAlert"))
        .collect();
    let mut barred = vec![false; nodes.len()];
    for n in nodes.iter() {
        if scroll_indicator(n)
            && let Some(p) = parent(n)
            && scroll_position(n).is_some_and(|(vertical, ..)| vertical)
        {
            barred[p] = true;
        }
    }
    let mut has_children = vec![false; nodes.len()];
    for n in nodes.iter() {
        if let Some(p) = parent(n) {
            has_children[p] = true;
        }
    }
    for i in 0..nodes.len() {
        // A SwiftUI `ProgressView` came as an activity indicator holding another of the same frame, with no
        // identifier or text, which simio reads as one (iPhone 17 Pro Simulator, iOS 26.5, decision D322).
        if let Some(p) = parent(&nodes[i])
            && !has_children[i]
            && nodes[i]["cls"] == nodes[p]["cls"]
            && nodes[i]["b"] == nodes[p]["b"]
            && nodes[i]["id"].is_null()
            && nodes[i]["text"].is_null()
        {
            drop[i] = true;
        }
        if drop[i]
            && let Some(p) = parent(&nodes[i])
            && let Some((vertical, pages, percent)) = scroll_position(&nodes[i])
            && pages > 1
        {
            let (back, forward) = if vertical {
                ("scroll_up", "scroll_down")
            } else {
                ("scroll_left", "scroll_right")
            };
            let owner = &mut nodes[p];
            if !owner["a"].is_array() {
                owner["a"] = json!([]);
            }
            let actions = owner["a"].as_array_mut().expect("set above");
            for (wanted, name) in [(percent > 0.0, back), (percent < 100.0, forward)] {
                if wanted && !actions.iter().any(|a| a == name) {
                    actions.push(name.into());
                }
            }
            if vertical && owner["sd"].is_null() {
                owner["sd"] = format!("{pages} pages").into();
            }
        }
        if let Some(p) = parent(&nodes[i])
            && is_switch(&nodes[i])
            && is_switch(&nodes[p])
        {
            nodes[p]["b"] = nodes[i]["b"].clone();
            drop[i] = true;
        }
        if let Some(p) = parent(&nodes[i])
            && nodes[i]["cls"] == "XCUIElementTypeStaticText"
            && nodes[p]["cls"] == "XCUIElementTypeButton"
            && let (Some(value), Some(name)) =
                (nodes[i]["text"].as_str(), nodes[p]["text"].as_str())
            && name.ends_with(&format!(", {value}"))
        {
            nodes[p]["b"] = nodes[i]["b"].clone();
        }
    }
    cut_off_rows_scroll(nodes, &barred);
    if let Some(k) = nodes
        .iter()
        .position(|n| n["cls"] == "XCUIElementTypeKeyboard")
    {
        let mut window = k;
        while let Some(p) = parent(&nodes[window]).filter(|&p| p != 0) {
            window = p;
        }
        for (i, dropped) in drop.iter_mut().enumerate() {
            let mut at = Some(i);
            while let Some(a) = at {
                if a == window {
                    *dropped = i != k;
                    break;
                }
                at = parent(&nodes[a]);
            }
        }
        nodes[k]["p"] = 0.into();
    }
    let mut index: Vec<Option<i64>> = Vec::with_capacity(nodes.len());
    let mut kept = Vec::with_capacity(nodes.len());
    for (i, mut n) in std::mem::take(nodes).into_iter().enumerate() {
        let new_parent = match parent(&n) {
            Some(p) => index.get(p).copied().flatten(),
            None => Some(-1),
        };
        match new_parent {
            Some(p) if !drop[i] => {
                n["p"] = p.into();
                index.push(Some(kept.len() as i64));
                kept.push(n);
            }
            _ => index.push(None),
        }
    }
    *nodes = kept;
}

/// XCTest sends no touch-moved event for a point that does not move, so UIKit keeps the velocity of the last real
/// move and a scroll that held still before lifting still flung Safari 143 to 194 pt further. Half a point back and
/// forth on each still sample reads as stopped (0 pt of drift in the same test).
pub(crate) const STILL_WIGGLE: f32 = 0.5;
/// XCTest moves the finger in a straight line between the points it is given, and each point costs time: a 400 ms
/// path of 17 points took 1,240 ms to play and one of 5 points 870 to 950 ms, scrolling as far.
const STILL_STEP_MS: u32 = 50;

fn for_xctest(path: &[TimedPoint]) -> Vec<Value> {
    let still = |i: usize| i > 0 && path[i - 1].at == path[i].at && path[i - 1].t_ms < path[i].t_ms;
    let straight = |i: usize| {
        let (a, b, c) = (&path[i - 1], &path[i], &path[i + 1]);
        let (t0, t1, t2) = (a.t_ms as f32, b.t_ms as f32, c.t_ms as f32);
        if t2 <= t0 || b.at == c.at || a.at == b.at {
            return false;
        }
        let f = (t1 - t0) / (t2 - t0);
        let x = a.at.x + (c.at.x - a.at.x) * f;
        let y = a.at.y + (c.at.y - a.at.y) * f;
        (x - b.at.x).abs() < 0.01 && (y - b.at.y).abs() < 0.01
    };
    let round = |v: f32| (v * 100.0).round() / 100.0;
    let mut out = Vec::new();
    let mut last_kept = 0u32;
    let mut wiggles = 0u32;
    for (i, p) in path.iter().enumerate() {
        let end = i + 1 == path.len();
        let y = if still(i) {
            if !end && p.t_ms < last_kept + STILL_STEP_MS {
                continue;
            }
            wiggles += 1;
            if wiggles % 2 == 1 {
                STILL_WIGGLE
            } else {
                -STILL_WIGGLE
            }
        } else {
            if i > 0 && !end && straight(i) {
                continue;
            }
            0.0
        };
        last_kept = p.t_ms;
        out.push(json!({"x": round(p.at.x), "y": round(p.at.y + y), "t_ms": p.t_ms}));
    }
    out
}

/// The runner waits for a notification banner to leave before a gesture that starts this near the top
/// (`PUBannerZone` in Gesture.m); a touch through the Simulator's HID port there first asks simio's hit test whether
/// one covers its point.
pub const BANNER_ZONE: f32 = 200.0;

/// Whether a finger's path can go through the Simulator's HID port (decision D93): its points are the display's
/// portrait points, which are the app's while the app stands upright.
pub fn hid_reaches(path: &[TimedPoint], screen: Size) -> bool {
    !path.is_empty() && screen.w < screen.h
}

/// A path whose points all share one time is a tap, and its lift is moved to [`crate::touch::TAP_HOLD_MS`]: XCTest
/// then lifts about 8 ms after the press, and a SwiftUI `Toggle` took 3 of 7 such taps (iPhone 13 Pro Max,
/// iOS 27.0.1).
pub fn gesture_request(g: &Gesture) -> Value {
    let mut request = pointers_request(g);
    if lifts_at_once(g) {
        request["early"] = true.into();
    }
    request
}

/// The longest a finger stays down, and the latest the last one lifts, in a gesture the runner answers at its lift
/// rather than when XCTest is done with it (decision D672). A finger held longer on a screen that stays still
/// would let settle end while it is down.
const EARLY_HOLD_MS: u32 = 100;
const EARLY_END_MS: u32 = 300;

fn lifts_at_once(g: &Gesture) -> bool {
    g.fingers.iter().all(|path| {
        path.first().zip(path.last()).is_some_and(|(down, up)| {
            up.t_ms - down.t_ms <= EARLY_HOLD_MS
                && up.t_ms <= EARLY_END_MS
                && path.iter().all(|p| p.at == down.at)
        })
    })
}

fn pointers_request(g: &Gesture) -> Value {
    let pointers: Vec<Value> = g
        .fingers
        .iter()
        .map(|path| {
            let mut points = for_xctest(path);
            if points.len() > 1 && path.iter().all(|p| p.t_ms == path[0].t_ms) {
                let last = points.len() - 1;
                points[last]["t_ms"] = json!(path[0].t_ms + crate::touch::TAP_HOLD_MS);
            }
            json!({"path": points})
        })
        .collect();
    json!({"op": "gesture", "pointers": pointers})
}

/// XCTest's `XCUIKeyboardKey` strings.
pub fn key_string(k: Key) -> &'static str {
    match k {
        Key::Enter => "\r",
        Key::Backspace => "\u{8}",
        Key::Tab => "\t",
        Key::Escape => "\u{1b}",
        Key::ArrowUp => "\u{F700}",
        Key::ArrowDown => "\u{F701}",
        Key::ArrowLeft => "\u{F702}",
        Key::ArrowRight => "\u{F703}",
    }
}

/// The center of the navigation bar's back button. UIKit and SwiftUI both name it `BackButton`.
pub fn back_button(tree: &RawTree) -> Option<Point> {
    tree.nodes
        .iter()
        .find(|n| {
            n.role == Role::Button
                && n.resource_id.as_deref() == Some("BackButton")
                && n.bounds.area() > 0.0
        })
        .map(|n| n.bounds.center())
}

/// A link or button inside a web view that the page names `Back` or `Go back`, arrows aside: a page's own way back,
/// since a web view on an iOS 26.5 Simulator does not go back from the edge swipe (decision D260).
pub fn page_back(tree: &RawTree) -> Option<Point> {
    let in_web_view = |mut i: usize| {
        while let Some(p) = tree.nodes[i].parent {
            if tree.nodes[p].role == Role::WebView {
                return true;
            }
            i = p;
        }
        false
    };
    tree.nodes
        .iter()
        .enumerate()
        .find(|(i, n)| {
            matches!(n.role, Role::Link | Role::Button)
                && n.bounds.area() > 0.0
                && n.label.as_deref().is_some_and(|l| {
                    let l = l
                        .trim_matches(|c: char| !c.is_alphanumeric())
                        .to_lowercase();
                    l == "back" || l == "go back"
                })
                && in_web_view(*i)
        })
        .map(|(_, n)| n.bounds.center())
}

/// How to close the on-screen keyboard.
#[derive(Debug, Clone, PartialEq)]
pub enum HidePlan {
    /// A "Hide keyboard" key (iPad keyboards have one).
    Tap(Point),
    /// The Done button on the bar right above the keyboard (Safari's form bar).
    Done(Point),
    /// Drag the content above the keyboard up: forms that dismiss on drag (Contacts, Settings) hide it. A drag down
    /// would also dismiss a sheet such as Contacts' New Contact, and lose its draft.
    Drag(Gesture),
}

impl HidePlan {
    /// The touch that carries the plan out, and its name for the reply.
    pub fn gesture(self) -> (Gesture, &'static str) {
        match self {
            HidePlan::Tap(at) => (phonedriver_core::gesture::tap(at, 1, None), "hide-key"),
            HidePlan::Done(at) => (phonedriver_core::gesture::tap(at, 1, None), "done"),
            HidePlan::Drag(g) => (g, "drag"),
        }
    }
}

/// Reads the runner's snapshot, keys included, and plans how to hide the keyboard; `None` when none is shown.
/// How far above the keyboard's top a Done button may end and still be on the keyboard's own bar, in points. Safari's
/// bar ends 32 pt above the keys on an iPhone 17 (iOS 26.5) and 59 pt above them on an iOS 27.0 Simulator (D876).
const DONE_BAR_GAP: f32 = 64.0;

pub fn hide_keyboard_plan(reply: &Value, screen: Size) -> Option<HidePlan> {
    let nodes = reply["nodes"].as_array()?;
    let keyboard = nodes
        .iter()
        .find(|n| n["cls"] == "XCUIElementTypeKeyboard")?;
    let bounds = |n: &Value| -> Option<[f32; 4]> {
        let a = n["b"].as_array()?;
        Some([
            a.first()?.as_f64()? as f32,
            a.get(1)?.as_f64()? as f32,
            a.get(2)?.as_f64()? as f32,
            a.get(3)?.as_f64()? as f32,
        ])
    };
    let hide_key = nodes.iter().find(|n| {
        n["cls"] == "XCUIElementTypeButton"
            && n["text"]
                .as_str()
                .is_some_and(|t| t.eq_ignore_ascii_case("hide keyboard"))
    });
    if let Some([left, top, right, bottom]) = hide_key.and_then(bounds) {
        return Some(HidePlan::Tap(Point {
            x: (left + right) / 2.0,
            y: (top + bottom) / 2.0,
        }));
    }
    let [_, top, _, _] = bounds(keyboard)?;
    // Safari keeps the keyboard through the drag (run i8f), and puts Previous, Next and Done on a bar right above it.
    let done = nodes.iter().find_map(|n| {
        let b = bounds(n)?;
        (n["cls"] == "XCUIElementTypeButton"
            && n["text"]
                .as_str()
                .is_some_and(|t| t.eq_ignore_ascii_case("done"))
            && b[3] <= top + 1.0
            && b[3] >= top - DONE_BAR_GAP)
            .then_some(b)
    });
    if let Some([left, t, right, bottom]) = done {
        return Some(HidePlan::Done(Point {
            x: (left + right) / 2.0,
            y: (t + bottom) / 2.0,
        }));
    }
    // A tab bar rises above the keyboard with it, and a drag that goes down on the bar moves nothing (the test iPhone's
    // testbed: from 40 points above the keyboard 0 of 10 hid it, from 160 or more above 10 of 10).
    // A drag that goes down in a text field moves the text, not the form: the start is the nearest height to the
    // middle that is not inside one.
    let typing: Vec<(f32, f32)> = nodes
        .iter()
        .filter(|n| {
            n["cls"].as_str().is_some_and(|c| {
                matches!(
                    c,
                    "XCUIElementTypeTextField"
                        | "XCUIElementTypeTextView"
                        | "XCUIElementTypeSecureTextField"
                        | "XCUIElementTypeSearchField"
                )
            })
        })
        .filter_map(|n| bounds(n).map(|[_, t, _, b]| (t, b)))
        .collect();
    let middle = top / 2.0;
    let start = (0..=((top - 100.0 - middle).max(0.0) / 10.0) as i32)
        .flat_map(|k| [middle + k as f32 * 10.0, middle - k as f32 * 10.0])
        .find(|y| {
            *y > screen.h * 0.1
                && *y < top - 100.0
                && !typing
                    .iter()
                    .any(|(t, b)| (*t - 8.0..=*b + 8.0).contains(y))
        })
        .unwrap_or(middle);
    let from = Point {
        x: screen.w / 2.0,
        y: start,
    };
    let to = Point {
        x: screen.w / 2.0,
        y: (from.y - 160.0).max(screen.h * 0.1),
    };
    Some(HidePlan::Drag(swipe(from, to, 300)))
}

fn swipe(from: Point, to: Point, ms: u32) -> Gesture {
    let steps = 10;
    let path = (0..=steps)
        .map(|s| {
            let f = s as f32 / steps as f32;
            TimedPoint {
                at: Point {
                    x: from.x + (to.x - from.x) * f,
                    y: from.y + (to.y - from.y) * f,
                },
                t_ms: ms * s / steps,
            }
        })
        .collect();
    Gesture {
        fingers: vec![path],
    }
}

/// Whether a failed tree read is an app that is still starting (kAXErrorServerNotFound) or going away: on the iOS 26.5
/// Simulator, Photos crashed at every launch, and reads failed with kAXErrorCannotComplete until the home screen was in
/// front again; the first read after `launch --restart` failed with kAXErrorInvalidUIElement naming an element of one
/// process (2 of about 50, 2026-12-02). Calendar's first `launch` on a new Simulator failed with `Failed to get
/// matching snapshot`: the runner asks for an alert's texts and buttons one query at a time, and the alert changed
/// between two (decision D848). All pass once the screen has one app in front.
pub fn app_not_readable_yet(e: &Error) -> bool {
    matches!(e, Error::Transport { detail }
        if ["kAXErrorServerNotFound", "kAXErrorCannotComplete", "kAXErrorInvalidUIElement", "Failed to get matching snapshot"]
            .iter()
            .any(|said| detail.contains(said)))
}

/// Whether a failed tree read is the app's accessibility server not answering yet, which an app that just started does
/// and one that never answers does for good.
pub fn app_server_not_found(e: &Error) -> bool {
    matches!(e, Error::Transport { detail } if detail.contains("kAXErrorServerNotFound"))
}

/// Whether an app of the Simulator `udid` started less than `within` seconds ago, from the Mac's
/// `ps -axo pid=,ppid=,etime=,command=`: an executable inside a `.app`, a child of that Simulator's `launchd_sim`.
pub fn an_app_started_within(ps: &str, udid: &str, within: u64) -> bool {
    let rows: Vec<(&str, &str, &str, String)> = ps
        .lines()
        .filter_map(|l| {
            let mut words = l.split_whitespace();
            Some((
                words.next()?,
                words.next()?,
                words.next()?,
                words.collect::<Vec<_>>().join(" "),
            ))
        })
        .collect();
    let device = format!("/Devices/{udid}/");
    let launchd: Vec<&str> = rows
        .iter()
        .filter(|(_, _, _, c)| c.starts_with("launchd_sim") && c.contains(&device))
        .map(|(pid, ..)| *pid)
        .collect();
    rows.iter().any(|(_, ppid, etime, c)| {
        launchd.contains(ppid)
            && c.contains(".app/")
            && elapsed_secs(etime).is_some_and(|s| s < within)
    })
}

/// `ps`'s `etime`: `[[dd-]hh:]mm:ss`.
fn elapsed_secs(etime: &str) -> Option<u64> {
    let (days, rest) = match etime.split_once('-') {
        Some((d, r)) => (d.parse::<u64>().ok()?, r),
        None => (0, etime),
    };
    let mut secs = 0;
    for part in rest.split(':') {
        secs = secs * 60 + part.parse::<u64>().ok()?;
    }
    Some(days * 86_400 + secs)
}

/// An `open` the system answered with `LSApplicationWorkspaceErrorDomain error 115` (`nope://x` on a Simulator): no app
/// handles the link, which `connection error ... run doctor` did not say.
pub fn unhandled_url(e: Error, url: &str) -> Error {
    match e {
        Error::Transport { detail } if detail.contains("url is not a valid URL") => {
            Error::Refused {
                detail: format!("{url} is not a valid URL, so this device cannot open it"),
            }
        }
        Error::Transport { detail }
            if detail.contains("Failed to open the default app for a URL")
                && (detail.contains("error 115")
                    || detail.contains("OSStatus error -50") && !url.contains(':')) =>
        {
            Error::Refused {
                detail: format!("no app on this device opens {url}"),
            }
        }
        other => other,
    }
}

/// The app a link opens in, where it is certain: on the Simulator, http and https links open in Safari, because
/// no other browser can be installed there from the App Store. A physical iPhone may have another default browser.
pub fn url_handler(url: &str, simulator: bool) -> Option<AppId> {
    let scheme = url.split_once(':')?.0.to_ascii_lowercase();
    (simulator && matches!(scheme.as_str(), "http" | "https"))
        .then(|| AppId("com.apple.mobilesafari".into()))
}

/// The pid of `bundle`'s process in a Simulator's `launchctl list`, when it runs.
pub fn pid_of(launchctl: &str, bundle: &str) -> Option<u32> {
    launchctl.lines().find_map(|line| {
        let mut fields = line.split('\t');
        let pid = fields.next()?.parse::<u32>().ok()?;
        let label = fields.nth(1)?;
        label
            .strip_prefix("UIKitApplication:")?
            .strip_prefix(bundle)?
            .starts_with('[')
            .then_some(pid)
    })
}

/// Whether a Simulator's `launchctl list` holds a process of `bundle`: a line `<pid>\t<status>\tUIKitApplication:
/// <bundle>[<id>]...`, where an app that is not running has `-` for its pid or no line.
pub fn has_process(launchctl: &str, bundle: &str) -> bool {
    launchctl.lines().any(|line| {
        let mut fields = line.split('\t');
        let pid = fields.next().unwrap_or_default();
        let label = fields.nth(1).unwrap_or_default();
        pid.parse::<u32>().is_ok()
            && label
                .strip_prefix("UIKitApplication:")
                .and_then(|l| l.strip_prefix(bundle))
                .is_some_and(|rest| rest.starts_with('['))
    })
}

/// Whether a WebKit content process runs for the Simulator `udid`, from the Mac's `ps -axo pid=,ppid=,command=`;
/// `None` when the listing holds no `launchd_sim` for that Simulator, so it cannot say. On iOS 26.5 it is the
/// ExtensionKit `WebContentExtension`, a child of that Simulator's `launchd_sim`, and `launchctl list` inside the
/// Simulator does not list it (decisions D258, D327).
pub fn web_content_in(ps: &str, udid: &str) -> Option<bool> {
    let rows: Vec<(&str, &str, String)> = ps
        .lines()
        .filter_map(|l| {
            let mut words = l.split_whitespace();
            Some((
                words.next()?,
                words.next()?,
                words.collect::<Vec<_>>().join(" "),
            ))
        })
        .collect();
    let device = format!("/Devices/{udid}/");
    let launchd: Vec<&str> = rows
        .iter()
        .filter(|(_, _, c)| c.starts_with("launchd_sim") && c.contains(&device))
        .map(|(pid, _, _)| *pid)
        .collect();
    if launchd.is_empty() {
        return None;
    }
    Some(
        rows.iter()
            .any(|(_, ppid, c)| launchd.contains(ppid) && c.contains("WebContent")),
    )
}

/// iOS's interactive pop: a drag from the left edge to past the middle.
pub fn back_swipe(screen: Size) -> Gesture {
    let y = screen.h / 2.0;
    swipe(
        Point { x: 1.0, y },
        Point {
            x: screen.w * 0.7,
            y,
        },
        300,
    )
}

/// Notification Center opens with a drag down from the top edge, left of the notch.
pub fn notifications_swipe(screen: Size) -> Gesture {
    let x = screen.w * 0.2;
    swipe(
        Point { x, y: 1.0 },
        Point {
            x,
            y: screen.h * 0.6,
        },
        300,
    )
}

/// An app whose `SBAppTags` holds `hidden` is not on the home screen and is not one a person opens. Seen on an
/// iPhone with iOS 27.0.1: CarPlay's settings app is named "Settings" too, so `launch Settings` matched two apps.
pub fn hidden(tags: &[&str]) -> bool {
    tags.contains(&"hidden")
}

/// Parses `simctl listapps` output converted to JSON by `plutil`.
/// `CFBundleShortVersionString (CFBundleVersion)` from `simctl appinfo`.
pub fn build(json: &Value) -> Option<String> {
    let field = |name: &str| json[name].as_str().map(str::to_string);
    match (
        field("CFBundleShortVersionString"),
        field("CFBundleVersion"),
    ) {
        (Some(version), Some(build)) => Some(format!("{version} ({build})")),
        (version, build) => version.or(build),
    }
}

pub fn apps(json: &Value) -> Vec<App> {
    let mut out: Vec<App> = json
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(_, info)| {
            let tags: Vec<&str> = info["SBAppTags"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            !hidden(&tags)
        })
        .map(|(id, info)| App {
            id: AppId(id.clone()),
            name: info["CFBundleDisplayName"]
                .as_str()
                .or_else(|| info["CFBundleName"].as_str())
                .unwrap_or(id)
                .to_string(),
            system: info["ApplicationType"] == "System",
        })
        .collect();
    out.sort_by(|a, b| a.id.0.cmp(&b.id.0));
    out
}

/// Parses `devicectl device info apps --json-output`. An app the person cannot remove counts as a system app.
pub fn devicectl_apps(json: &Value) -> Vec<App> {
    let mut out: Vec<App> = json["result"]["apps"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|app| {
            let id = app["bundleIdentifier"].as_str()?;
            Some(App {
                id: AppId(id.to_string()),
                name: app["name"].as_str().unwrap_or(id).to_string(),
                system: app["removable"] == false,
            })
        })
        .collect();
    out.sort_by(|a, b| a.id.0.cmp(&b.id.0));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Settings > General > Language & Region > Add Language on an iOS 26.5 Simulator: XCTest marks a cell below the
    /// screen invisible, and puts what the cell holds at the list's top left corner, marked visible.
    #[test]
    fn a_reply_s_words_are_moved_into_the_tree_and_not_copied() {
        let reply = json!({
            "app": {"bundle_id": "dev.example"},
            "nodes": [{"p": -1, "cls": "XCUIElementTypeApplication", "text": "the app's label", "b": [0, 0, 402, 874], "f": "vVe"}],
            "alerts": [[{"p": -1, "cls": "XCUIElementTypeAlert", "text": "an alert's words", "b": [0, 0, 10, 10], "f": "vVe"}]],
        });
        let at = |v: &Value| v.as_str().unwrap().as_ptr();
        let alert = at(&reply["alerts"][0][0]["text"]);
        let label = at(&reply["nodes"][0]["text"]);
        let tree = raw_tree(reply, Size { w: 402.0, h: 874.0 }).unwrap();
        let mut kept = Vec::new();
        for n in &tree.nodes {
            if let Some(label) = &n.label {
                kept.push(label.as_ptr());
            }
        }
        assert_eq!(kept, [alert, label]);
        assert_eq!(tree.windows.len(), 2);
        assert_eq!(tree.windows[1].package.as_deref(), Some("dev.example"));
    }

    #[test]
    fn a_parent_number_outside_the_list_is_no_parent() {
        let mut reply = json!({
            "app": {"bundle_id": "dev.example"},
            "nodes": [
                {"p": -1, "cls": "XCUIElementTypeApplication", "b": [0, 0, 402, 874], "f": "vVe"},
                {"p": 0, "cls": "XCUIElementTypeCell", "text": "Row", "b": [0, 100, 402, 150], "f": "vVe"},
                {"p": 99, "cls": "XCUIElementTypeOther", "text": "Vertical scroll bar, 2 pages", "sd": "0%", "b": [0, 0, 4, 4], "f": "vVe"},
                {"p": 7, "cls": "XCUIElementTypeButton", "text": "Orphan", "b": [0, 0, 40, 40], "f": "vVe"},
                {"p": 0, "cls": "XCUIElementTypeKeyboard", "b": [0, 500, 402, 874], "f": "vVe"}
            ]
        });
        tidy(&mut reply);
        let nodes = reply["nodes"].as_array().unwrap();
        let parents: Vec<i64> = nodes.iter().map(|n| n["p"].as_i64().unwrap()).collect();
        assert_eq!(parents, [-1, 0, -1, 0]);
        assert_eq!(nodes[2]["text"], "Orphan");
    }

    #[test]
    fn a_parent_that_is_the_node_itself_or_comes_after_it_is_no_parent() {
        let reply = json!({
            "app": {"bundle_id": "dev.example"},
            "nodes": [
                {"p": -1, "cls": "XCUIElementTypeApplication", "b": [0, 0, 402, 874], "f": "vVe"},
                {"p": 2, "cls": "XCUIElementTypeKeyboard", "b": [0, 500, 402, 874], "f": "vVe"},
                {"p": 2, "cls": "XCUIElementTypeOther", "text": "Itself", "b": [0, 0, 40, 40], "f": "vVe"},
                {"p": 4, "cls": "XCUIElementTypeButton", "text": "Later", "b": [0, 0, 40, 40], "f": "vVe"},
                {"p": 0, "cls": "XCUIElementTypeCell", "text": "Row", "b": [0, 100, 402, 150], "f": "vVe"}
            ]
        });
        let (done, result) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut reply = reply;
            tidy(&mut reply);
            let _ = done.send(reply);
        });
        let reply = result
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("tidy did not return in 5 s");
        let nodes = reply["nodes"].as_array().unwrap();
        let parents: Vec<i64> = nodes.iter().map(|n| n["p"].as_i64().unwrap()).collect();
        assert_eq!(parents, [-1, 0, -1, -1, 0]);
    }

    #[test]
    fn what_a_row_off_the_screen_holds_is_off_the_screen() {
        let node = |p: i32, cls: &str, text: Option<&str>, b: [f32; 4], f: &str| {
            let mut n = json!({"p": p, "cls": format!("XCUIElementType{cls}"), "b": b, "f": f});
            if let Some(t) = text {
                n["text"] = t.into();
            }
            if cls == "Cell" {
                n["a"] = json!(["tap"]);
            }
            n
        };
        let reply = json!({
            "app": {"bundle_id": "com.apple.Preferences"},
            "nodes": [
                node(-1, "Application", Some("Settings"), [0.0, 0.0, 402.0, 874.0], "vVe"),
                node(0, "Table", None, [0.0, 62.0, 402.0, 874.0], "vVeS"),
                node(1, "Cell", None, [20.0, 187.33, 382.0, 249.33], "vVe"),
                node(2, "StaticText", Some("Deutsch"), [36.0, 258.33, 366.0, 278.67], "vVe"),
                node(1, "Cell", None, [20.0, 27764.0, 382.0, 27826.0], "e"),
                node(4, "Other", None, [0.0, 132.0, 362.0, 194.0], "vVe"),
                node(5, "StaticText", Some("Zulu"), [0.0, 132.0, 30.33, 150.0], "vVe"),
                node(4, "StaticText", Some("isiZulu"), [0.0, 132.0, 330.0, 152.33], "vVe"),
                node(1, "Cell", None, [20.0, 849.0, 382.0, 911.0], "vVe"),
                node(8, "StaticText", Some("Italian"), [36.0, 858.0, 366.0, 878.0], "vVe"),
            ]
        });
        let tree = raw_tree(reply, Size { w: 402.0, h: 874.0 }).unwrap();
        let labels: Vec<_> = phonedriver_core::prune::prune(&tree)
            .iter()
            .filter_map(|n| n.label.clone())
            .collect();
        assert!(labels.contains(&"Deutsch".to_string()), "{labels:?}");
        assert!(
            labels.contains(&"Italian".to_string()),
            "a row the screen's edge cuts: {labels:?}"
        );
        assert!(
            !labels.iter().any(|l| l.contains("Zulu")),
            "a row far below the screen is shown: {labels:?}"
        );
    }

    #[test]
    fn an_address_the_runner_cannot_parse_is_refused_by_name() {
        let e = unhandled_url(
            Error::Transport {
                detail: "runner open_url: url is not a valid URL".into(),
            },
            "putb://%zz",
        );
        assert!(
            matches!(&e, Error::Refused { detail } if detail == "putb://%zz is not a valid URL, so this device cannot open it"),
            "{e:?}"
        );
    }

    #[test]
    fn a_web_content_extension_counts_for_the_simulator_whose_launchd_started_it() {
        let ps = "\
  101     1 launchd_sim /Users/me/Library/Developer/CoreSimulator/Devices/1C03E52B-3EB8-43B5-A584-1A6891B02A5F/data/var/run/launchd_bootstrap.plist
  202     1 launchd_sim /Users/me/Library/Developer/CoreSimulator/Devices/0B93C4E1-9EAD-4693-81D4-79A3D6889529/data/var/run/launchd_bootstrap.plist
  303   101 /Library/Developer/CoreSimulator/Volumes/iOS_23F73/RuntimeRoot/System/Library/ExtensionKit/Extensions/WebContentExtension.app/WebContentExtension
  404   202 /Library/Developer/CoreSimulator/Volumes/iOS_23F73/RuntimeRoot/System/Library/Frameworks/UIKit.framework/Support/backboardd
";
        assert_eq!(
            web_content_in(ps, "1C03E52B-3EB8-43B5-A584-1A6891B02A5F"),
            Some(true)
        );
        assert_eq!(
            web_content_in(ps, "0B93C4E1-9EAD-4693-81D4-79A3D6889529"),
            Some(false)
        );
    }

    #[test]
    fn a_listing_without_the_simulators_launchd_cannot_say_there_is_no_web_content() {
        let ps = "\
  202     1 launchd_sim /Users/me/Library/Developer/CoreSimulator/Devices/0B93C4E1-9EAD-4693-81D4-79A3D6889529/data/var/run/launchd_bootstrap.plist
  303   202 /Library/Developer/CoreSimulator/Volumes/iOS_23F73/RuntimeRoot/System/Library/ExtensionKit/Extensions/WebContentExtension.app/WebContentExtension
";
        assert_eq!(
            web_content_in(ps, "6B865035-D417-4801-999C-E0D10119B4C7"),
            None
        );
        assert_eq!(
            web_content_in("", "6B865035-D417-4801-999C-E0D10119B4C7"),
            None
        );
    }

    #[test]
    fn a_simulator_app_has_a_process_only_with_a_pid_on_its_own_line() {
        let list = "35127\t0\tUIKitApplication:dev.phonedriver.testbed[c5f8][rb-legacy]\n-\t0\tUIKitApplication:com.apple.mobilesafari[1a2b][rb-legacy]\n34749\t0\tUIKitApplication:com.apple.Spotlight[8fb3][rb-legacy]\n";
        assert!(has_process(list, "dev.phonedriver.testbed"));
        assert!(!has_process(list, "com.apple.mobilesafari"));
        assert!(!has_process(list, "dev.phonedriver"));
        assert!(!has_process(list, "com.apple.Maps"));
    }

    #[test]
    fn hid_takes_an_upright_screen_and_leaves_a_turned_one_to_the_runner() {
        let at = |x, y| {
            vec![TimedPoint {
                at: Point { x, y },
                t_ms: 0,
            }]
        };
        let portrait = Size { w: 402.0, h: 874.0 };
        let landscape = Size { w: 874.0, h: 402.0 };
        assert!(hid_reaches(&at(201.0, 350.0), portrait));
        assert!(hid_reaches(&back_swipe(portrait).fingers[0], portrait));
        assert!(!hid_reaches(&at(201.0, 350.0), landscape));
        assert!(!hid_reaches(&[], portrait));
    }

    #[test]
    fn devicectl_apps_are_sorted_by_id_and_an_app_that_cannot_be_removed_is_a_system_app() {
        let json = json!({"result": {"apps": [
            {"bundleIdentifier": "dev.phonedriver.testbed", "name": "Testbed", "removable": true},
            {"bundleIdentifier": "com.apple.Preferences", "name": "Settings", "removable": false},
            {"name": "no id"},
        ]}});
        assert_eq!(
            devicectl_apps(&json),
            vec![
                App {
                    id: AppId("com.apple.Preferences".into()),
                    name: "Settings".into(),
                    system: true
                },
                App {
                    id: AppId("dev.phonedriver.testbed".into()),
                    name: "Testbed".into(),
                    system: false
                },
            ]
        );
    }

    const TESTBED_MAIN: &str = include_str!("../../core/tests/fixtures/ios/testbed_main.json");
    const SCREEN: Size = Size { w: 402.0, h: 874.0 };

    #[test]
    fn an_app_that_started_a_moment_ago_is_told_from_one_that_runs_for_long() {
        let udid = "AAAA-1111";
        let ps = |etime: &str, command: &str| {
            format!(
                "100 1 17:53:47 launchd_sim /Users/x/Library/Developer/CoreSimulator/Devices/{udid}/data/var/run/launchd_bootstrap.plist\n 200 100 {etime} {command}\n 300 999 00:01 /Applications/Other.app/Other\n"
            )
        };
        let app = "/Applications/Preferences.app/Preferences";
        assert!(an_app_started_within(&ps("00:07", app), udid, 20));
        assert!(!an_app_started_within(&ps("00:45", app), udid, 20));
        assert!(!an_app_started_within(&ps("02:00:07", app), udid, 20));
        assert!(!an_app_started_within(&ps("1-02:00:07", app), udid, 20));
        assert!(!an_app_started_within(
            &ps("00:07", "/usr/libexec/backboardd"),
            udid,
            20
        ));
        assert!(!an_app_started_within(&ps("00:07", app), "BBBB-2222", 20));
    }

    #[test]
    fn a_link_no_app_handles_is_refused_in_words_and_any_other_failure_is_left_alone() {
        let said = |d: &str| Error::Transport { detail: d.into() };
        let e = unhandled_url(
            said(
                "runner open_url: Failed to open the default app for a URL: The operation couldn’t be completed. (LSApplicationWorkspaceErrorDomain error 115.)",
            ),
            "nope://x",
        );
        assert!(
            matches!(&e, Error::Refused { detail } if detail == "no app on this device opens nope://x"),
            "{e:?}"
        );
        let bare = unhandled_url(
            said(
                "runner open_url: Failed to open the default app for a URL: The operation couldn’t be completed. (OSStatus error -50.)",
            ),
            "example.com",
        );
        assert!(
            matches!(&bare, Error::Refused { detail } if detail == "no app on this device opens example.com"),
            "{bare:?}"
        );
        let other = unhandled_url(said("runner open_url: the runner is gone"), "nope://x");
        assert!(matches!(other, Error::Transport { .. }), "{other:?}");
    }

    #[test]
    fn only_an_accessibility_server_that_is_not_found_is_told_from_a_read_that_cannot_complete() {
        let read = |d: &str| Error::Transport { detail: d.into() };
        assert!(app_server_not_found(&read(
            "runner tree: Error getting main window kAXErrorServerNotFound"
        )));
        assert!(!app_server_not_found(&read(
            "runner tree: kAXErrorCannotComplete"
        )));
    }

    #[test]
    fn a_read_of_an_app_that_starts_or_crashed_is_told_apart_from_a_lost_runner() {
        let read = |detail: &str| Error::Transport {
            detail: detail.into(),
        };
        assert!(app_not_readable_yet(&read(
            "runner tree: Error getting main window kAXErrorCannotComplete"
        )));
        assert!(app_not_readable_yet(&read(
            "runner tree: kAXErrorServerNotFound"
        )));
        assert!(app_not_readable_yet(&read(
            "runner tree: Failed to resolve query: Failed to resolve remote element AX element pid: 89450. (Underlying Error: Error kAXErrorInvalidUIElement getting snapshot for element)"
        )));
        assert!(app_not_readable_yet(&read(
            "runner tree: Failed to get matching snapshot: No matches found for Element at index 2 from input {("
        )));
        assert!(!app_not_readable_yet(&read(
            "the runner closed the connection"
        )));
    }

    #[test]
    fn a_web_link_on_the_simulator_opens_in_safari_and_nothing_else_is_known() {
        let safari = Some(AppId("com.apple.mobilesafari".into()));
        assert_eq!(url_handler("https://example.com", true), safari);
        assert_eq!(url_handler("HTTP://example.com/a?b=c", true), safari);
        assert_eq!(url_handler("https://example.com", false), None);
        assert_eq!(url_handler("maps://?q=cafe", true), None);
        assert_eq!(url_handler("tel:123", true), None);
    }

    #[test]
    fn the_screen_is_the_application_frame() {
        let reply: Value = serde_json::from_str(TESTBED_MAIN).unwrap();
        assert_eq!(screen_of(&reply), Some(SCREEN));
        let landscape = json!({"nodes": [{"cls": "XCUIElementTypeApplication", "p": -1, "b": [0, 0, 1376, 1032]}]});
        assert_eq!(
            screen_of(&landscape),
            Some(Size {
                w: 1376.0,
                h: 1032.0
            })
        );
        assert_eq!(screen_of(&json!({"nodes": []})), None);
    }

    #[test]
    fn the_status_bar_springboard_reported_is_kept_with_the_tree() {
        let mut reply: Value = serde_json::from_str(TESTBED_MAIN).unwrap();
        assert_eq!(raw_tree(reply.clone(), SCREEN).unwrap().status_bar, None);
        reply["bar"] = json!(62);
        assert_eq!(raw_tree(reply, SCREEN).unwrap().status_bar, Some(62.0));
    }

    #[test]
    fn a_tree_the_runner_could_not_read_whole_is_marked_cut() {
        let mut reply: Value = serde_json::from_str(TESTBED_MAIN).unwrap();
        assert!(!raw_tree(reply.clone(), SCREEN).unwrap().cut);
        reply["cut"] = json!(true);
        assert!(raw_tree(reply, SCREEN).unwrap().cut);
    }

    #[test]
    fn a_prompt_of_springboard_in_front_is_listed_once() {
        let prompt = |parent: i64| {
            json!([
                {"p": parent, "cls": "XCUIElementTypeAlert", "text": "Allow “Maps” to use your location?", "b": [41, 268, 361, 634], "f": "vVe"},
                {"p": parent + 1, "cls": "XCUIElementTypeButton", "text": "Don’t Allow", "b": [57, 570, 345, 618], "f": "vVe", "a": ["tap"]}
            ])
        };
        let mut nodes = vec![
            json!({"p": -1, "cls": "XCUIElementTypeApplication", "text": " ", "b": [0, 0, 402, 874], "f": "vVe"}),
            json!({"p": 0, "cls": "XCUIElementTypeButton", "text": "Maps", "b": [20, 100, 80, 160], "f": "vVe", "a": ["tap"]}),
        ];
        nodes.extend(prompt(0).as_array().unwrap().iter().cloned().map(|mut n| {
            if n["cls"] == "XCUIElementTypeButton" {
                n["p"] = 2.into();
            }
            n
        }));
        let listed = |bundle: &str| {
            let reply = json!({"app": {"bundle_id": bundle, "pid": 1}, "nodes": nodes, "alerts": [prompt(-1)]});
            let tree = raw_tree(reply, SCREEN).unwrap();
            phonedriver_core::prune::prune(&tree)
                .iter()
                .filter(|n| n.label.as_deref() == Some("Don’t Allow"))
                .count()
        };
        assert_eq!(listed("com.apple.springboard"), 1);
        assert_eq!(
            listed("com.example.app"),
            2,
            "an app's own alert is not SpringBoard's"
        );
    }

    #[test]
    fn a_springboard_alert_becomes_an_alert_window_in_front_of_the_app() {
        let mut reply: Value = serde_json::from_str(TESTBED_MAIN).unwrap();
        reply["alerts"] = json!([[
            {"p": -1, "cls": "XCUIElementTypeAlert", "text": "Allow “Testbed” to use your location?", "b": [51, 300, 351, 500], "f": "vVe"},
            {"p": 0, "cls": "XCUIElementTypeStaticText", "text": "Allow “Testbed” to use your location?", "b": [60, 310, 340, 350], "f": "vVe"},
            {"p": 0, "cls": "XCUIElementTypeButton", "text": "Allow While Using App", "b": [60, 420, 340, 460], "f": "vVe", "a": ["tap"]}
        ]]);
        let tree = raw_tree(reply, SCREEN).unwrap();
        assert_eq!(tree.windows[0].kind, "alert");
        assert_eq!(tree.windows[1].kind, "application");
        let alerts = phonedriver_core::alert::find(&tree, SCREEN);
        assert_eq!(alerts.len(), 1);
        assert_eq!(alerts[0].1.package, "com.apple.springboard");
        assert_eq!(
            alerts[0].1.title.as_deref(),
            Some("Allow “Testbed” to use your location?")
        );
        let nodes = phonedriver_core::prune::prune(&tree);
        let first = &tree.nodes[nodes[0].raw];
        assert_eq!(first.role, Role::Alert);
        assert!(
            nodes
                .iter()
                .any(|n| n.label.as_deref() == Some("Allow While Using App") && n.parent.is_some())
        );
    }

    #[test]
    fn the_foreground_app_becomes_the_application_window() {
        let reply: Value = serde_json::from_str(TESTBED_MAIN).unwrap();
        let tree = raw_tree(reply, SCREEN).unwrap();
        assert_eq!(tree.windows.len(), 1);
        assert_eq!(tree.windows[0].kind, "application");
        assert_eq!(
            tree.windows[0].package.as_deref(),
            Some("dev.phonedriver.testbed")
        );
        assert_eq!(tree.windows[0].bounds.w, 402.0);
    }

    #[test]
    fn an_on_screen_keyboard_becomes_the_input_method_window() {
        let reply = json!({"app": {"bundle_id": "x", "pid": 1}, "nodes": [
            {"p": -1, "cls": "XCUIElementTypeApplication", "b": [0, 0, 402, 874], "f": "vVe"},
            {"p": 0, "cls": "XCUIElementTypeKeyboard", "b": [0, 574, 402, 874], "f": "vVe"}
        ]});
        let tree = raw_tree(reply, SCREEN).unwrap();
        let kb = tree
            .windows
            .iter()
            .find(|w| w.kind == "input_method")
            .unwrap();
        assert_eq!(kb.bounds.y, 574.0 - KEYBOARD_GLASS);
        assert_eq!(kb.bounds.h, 300.0 + KEYBOARD_GLASS);
    }

    /// Seen on the testbed's Text tab (iOS 26.5 Simulator): after a field took focus the runner listed a keyboard
    /// frame wholly below the screen (y 952 of 874), and `press hide-keyboard` answered `this screen kept the
    /// keyboard` for a keyboard nobody could see (3 of 12).
    #[test]
    fn a_keyboard_frame_below_the_screens_edge_is_not_a_keyboard_in_front() {
        let reply = json!({"app": {"bundle_id": "x", "pid": 1}, "nodes": [
            {"p": -1, "cls": "XCUIElementTypeApplication", "b": [0, 0, 402, 874], "f": "vVe"},
            {"p": 0, "cls": "XCUIElementTypeKeyboard", "b": [0, 952, 402, 1203], "f": "vVe"}
        ]});
        let tree = raw_tree(reply, SCREEN).unwrap();
        assert!(tree.windows.iter().all(|w| w.kind != "input_method"));
    }

    #[test]
    fn the_keyboard_window_covers_the_glass_panel_around_the_keys_down_to_the_screen_edge() {
        let reply = json!({"app": {"bundle_id": "x", "pid": 1}, "nodes": [
            {"p": -1, "cls": "XCUIElementTypeApplication", "b": [0, 0, 402, 874], "f": "vVe"},
            {"p": 0, "cls": "XCUIElementTypeKeyboard", "b": [0, 583, 402, 816], "f": "vVe"}
        ]});
        let tree = raw_tree(reply, SCREEN).unwrap();
        let kb = tree
            .windows
            .iter()
            .find(|w| w.kind == "input_method")
            .unwrap();
        assert!(
            kb.bounds.y <= 566.0,
            "the panel is drawn from y 566: {:?}",
            kb.bounds
        );
        assert_eq!(kb.bounds.y + kb.bounds.h, 874.0);
    }

    /// The testbed's Busy screen read by the runner (iPhone 17 Pro Simulator, iOS 26.5, decision D322): a SwiftUI
    /// `ProgressView` comes as an activity indicator holding another of the same frame, with no identifier or text.
    #[test]
    fn an_element_inside_its_twin_is_listed_once() {
        let reply = json!({"app": {"bundle_id": "x", "pid": 1}, "nodes": [
            {"p": -1, "cls": "XCUIElementTypeApplication", "b": [0, 0, 402, 874], "f": "vVe"},
            {"p": 0, "cls": "XCUIElementTypeActivityIndicator", "id": "busy.progress", "sd": "1", "b": [191, 346.33, 211, 366.33], "f": "vVe"},
            {"p": 1, "cls": "XCUIElementTypeActivityIndicator", "sd": "1", "b": [191, 346.33, 211, 366.33], "f": "vVe"},
            {"p": 0, "cls": "XCUIElementTypeImage", "id": "busy.spinner", "text": "Syncing", "b": [150.9, 376.9, 251.44, 476.43], "f": "vVe"},
            {"p": 0, "cls": "XCUIElementTypeButton", "text": "OK", "a": ["tap"], "b": [10, 500, 110, 540], "f": "vVe"},
            {"p": 4, "cls": "XCUIElementTypeButton", "text": "OK", "a": ["tap"], "b": [10, 500, 110, 540], "f": "vVe"}
        ]});
        let tree = raw_tree(reply, SCREEN).unwrap();
        let classes: Vec<&str> = tree.nodes.iter().map(|n| n.class.as_str()).collect();
        assert_eq!(
            classes
                .iter()
                .filter(|c| c.ends_with("ActivityIndicator"))
                .count(),
            1,
            "{classes:?}"
        );
        assert_eq!(
            tree.nodes
                .iter()
                .filter(|n| n.label.as_deref() == Some("OK"))
                .count(),
            2,
            "a twin with its own text is not dropped"
        );
    }

    fn keyboard_reply() -> Value {
        json!({"app": {"bundle_id": "x", "pid": 1}, "nodes": [
            {"p": -1, "cls": "XCUIElementTypeApplication", "b": [0, 0, 402, 874], "f": "vVe"},
            {"p": 0, "cls": "XCUIElementTypeWindow", "b": [0, 0, 402, 874], "f": "vVe"},
            {"p": 1, "cls": "XCUIElementTypeTextField", "text": "Plain", "a": ["tap"], "b": [32, 112, 370, 134], "f": "vVeFE"},
            {"p": 0, "cls": "XCUIElementTypeWindow", "b": [0, 0, 402, 874], "f": "vVe"},
            {"p": 3, "cls": "XCUIElementTypeOther", "b": [0, 566, 402, 874], "f": "vVe"},
            {"p": 4, "cls": "XCUIElementTypeKeyboard", "b": [0, 583, 402, 816], "f": "vVe"},
            {"p": 5, "cls": "XCUIElementTypeButton", "text": "Q", "a": ["tap"], "b": [4, 700, 40, 750], "f": "vVe"},
            {"p": 5, "cls": "XCUIElementTypeButton", "text": "return", "a": ["tap"], "b": [300, 752, 399, 806], "f": "vVe"},
            {"p": 4, "cls": "XCUIElementTypeOther", "b": [0, 583, 402, 874], "f": "vVe"},
            {"p": 8, "cls": "XCUIElementTypeButton", "text": "Emoji", "a": ["tap"], "b": [8, 805, 76, 874], "f": "vVe"},
            {"p": 8, "cls": "XCUIElementTypeButton", "text": "Dictate", "a": ["tap"], "b": [325, 805, 393, 874], "f": "vVe"}
        ]})
    }

    #[test]
    fn the_keyboard_window_is_one_keyboard_node_without_keys_or_accessory_buttons() {
        let tree = raw_tree(keyboard_reply(), SCREEN).unwrap();
        let roles: Vec<Role> = tree.nodes.iter().map(|n| n.role).collect();
        assert_eq!(
            roles.iter().filter(|r| **r == Role::Keyboard).count(),
            1,
            "{roles:?}"
        );
        assert!(
            tree.nodes
                .iter()
                .all(|n| n.label.as_deref() == Some("Plain") || n.label.is_none()),
            "{:?}",
            tree.nodes.iter().map(|n| &n.label).collect::<Vec<_>>()
        );
        let kept = phonedriver_core::prune::prune(&tree);
        let shown: Vec<Role> = kept.iter().map(|n| n.role).collect();
        assert_eq!(shown, [Role::TextField, Role::Keyboard]);
        let kb = tree
            .windows
            .iter()
            .find(|w| w.kind == "input_method")
            .unwrap();
        assert_eq!(
            (kb.bounds.y, kb.bounds.h),
            (583.0 - KEYBOARD_GLASS, 874.0 - 583.0 + KEYBOARD_GLASS)
        );
    }

    /// iOS 27 Safari: a tap on a field under the suggestions took a suggestion, which was typed into the field that
    /// had focus (decision D886).
    #[test]
    fn the_keyboard_window_reaches_up_over_its_bar_of_suggestions() {
        let mut reply = keyboard_reply();
        let nodes = reply["nodes"].as_array_mut().unwrap();
        nodes.push(json!({
            "p": 3, "cls": "XCUIElementTypeOther", "id": "inputView", "b": [0, 539, 402, 874], "f": "vVe"}));
        nodes.push(json!({
            "p": 11, "cls": "XCUIElementTypeOther", "id": "inputAssistantView", "b": [0, 539, 402, 583],
            "f": "vVe"}));
        nodes.push(json!({
            "p": 12, "cls": "XCUIElementTypeButton", "text": "hello", "a": ["tap"],
            "b": [0, 539, 134, 583], "f": "vVe"}));
        nodes.push(json!({
            "p": 11, "cls": "XCUIElementTypeOther", "id": "inputView", "b": [0, 583, 402, 816], "f": "vVe"}));
        let tree = raw_tree(reply, SCREEN).unwrap();
        let kb = tree
            .windows
            .iter()
            .find(|w| w.kind == "input_method")
            .unwrap();
        assert_eq!((kb.bounds.y, kb.bounds.h), (539.0, 874.0 - 539.0));
        let shown: Vec<Role> = phonedriver_core::prune::prune(&tree)
            .iter()
            .map(|n| n.role)
            .collect();
        assert_eq!(shown, [Role::TextField, Role::Keyboard]);
    }

    #[test]
    fn the_drag_that_hides_the_keyboard_starts_clear_of_a_tab_bar_that_rose_above_it() {
        let mut reply = keyboard_reply();
        reply["nodes"].as_array_mut().unwrap().push(json!({
            "p": 1, "cls": "XCUIElementTypeButton", "text": "Taps", "a": ["tap"],
            "b": [0, 535, 80, 580], "f": "vVe"}));
        let HidePlan::Drag(g) = hide_keyboard_plan(&reply, SCREEN).unwrap() else {
            panic!("no drag")
        };
        let start = g.fingers[0][0].at.y;
        assert!(
            start < 535.0 - 40.0,
            "starts at {start}, on or beside the bar"
        );
    }

    #[test]
    fn the_drag_that_hides_the_keyboard_does_not_start_in_a_text_field() {
        let mut reply = keyboard_reply();
        reply["nodes"].as_array_mut().unwrap().push(json!({
            "p": 1, "cls": "XCUIElementTypeTextView", "text": "Notes", "a": ["tap"],
            "b": [32, 160, 370, 440], "f": "vVeF"}));
        let HidePlan::Drag(g) = hide_keyboard_plan(&reply, SCREEN).unwrap() else {
            panic!("no drag")
        };
        let start = g.fingers[0][0].at.y;
        assert!(
            !(160.0..=440.0).contains(&start),
            "starts at {start}, inside the text view"
        );
        assert!(
            start < 583.0 - 100.0,
            "starts at {start}, near the keyboard"
        );
    }

    #[test]
    fn hiding_the_keyboard_taps_a_hide_key_when_there_is_one_and_otherwise_drags_the_form_up() {
        assert_eq!(hide_keyboard_plan(&json!({"nodes": []}), SCREEN), None);
        let drag = hide_keyboard_plan(&keyboard_reply(), SCREEN).unwrap();
        let HidePlan::Drag(g) = drag else {
            panic!("{drag:?}")
        };
        let path = &g.fingers[0];
        assert!(path[0].at.y < 583.0, "starts above the keyboard: {path:?}");
        assert!(
            path.last().unwrap().at.y < path[0].at.y,
            "moves up, never down: a drag down dismisses a sheet and loses its draft"
        );
        let mut with_key = keyboard_reply();
        with_key["nodes"].as_array_mut().unwrap().push(json!({
            "p": 5, "cls": "XCUIElementTypeButton", "text": "Hide keyboard", "a": ["tap"],
            "b": [340, 760, 400, 810], "f": "vVe"}));
        assert_eq!(
            hide_keyboard_plan(&with_key, SCREEN),
            Some(HidePlan::Tap(Point { x: 370.0, y: 785.0 }))
        );
    }

    #[test]
    fn hiding_the_keyboard_taps_done_on_the_bar_above_it_and_not_a_done_elsewhere() {
        let mut nav = keyboard_reply();
        nav["nodes"].as_array_mut().unwrap().push(json!({
            "p": 0, "cls": "XCUIElementTypeButton", "text": "Done", "a": ["tap"],
            "b": [340, 50, 400, 90], "f": "vVe"}));
        assert!(matches!(
            hide_keyboard_plan(&nav, SCREEN),
            Some(HidePlan::Drag(_))
        ));
        let mut bar = nav.clone();
        bar["nodes"].as_array_mut().unwrap().push(json!({
            "p": 0, "cls": "XCUIElementTypeButton", "text": "Done", "a": ["tap"],
            "b": [341, 513, 381, 551], "f": "vVe"}));
        assert_eq!(
            hide_keyboard_plan(&bar, SCREEN),
            Some(HidePlan::Done(Point { x: 361.0, y: 532.0 }))
        );
    }

    /// Safari on an iOS 27.0 Simulator, read through XCTest: the bar ends 59 pt above the keys, the drag leaves the
    /// keyboard up and `press hide-keyboard` failed (decision D876).
    #[test]
    fn hiding_the_keyboard_taps_done_on_the_taller_bar_of_ios_27() {
        let mut reply = keyboard_reply();
        reply["nodes"][5]["b"] = json!([0, 590, 402, 816]);
        reply["nodes"].as_array_mut().unwrap().push(json!({
            "p": 0, "cls": "XCUIElementTypeButton", "text": "Done", "a": ["tap"],
            "b": [341, 493, 381, 531], "f": "vVe"}));
        assert_eq!(
            hide_keyboard_plan(&reply, SCREEN),
            Some(HidePlan::Done(Point { x: 361.0, y: 512.0 }))
        );
    }

    fn scrolled(bar: &str, percent: &str) -> Vec<phonedriver_core::prune::Node> {
        let reply = json!({"app": {"bundle_id": "x", "pid": 1}, "nodes": [
            {"p": -1, "cls": "XCUIElementTypeApplication", "b": [0, 0, 402, 874], "f": "vVe"},
            {"p": 0, "cls": "XCUIElementTypeTable", "b": [0, 0, 402, 874], "f": "vVeS"},
            {"p": 1, "cls": "XCUIElementTypeCell", "text": "Row", "a": ["tap"], "b": [0, 100, 402, 150], "f": "vVe"},
            {"p": 1, "cls": "XCUIElementTypeOther", "text": bar, "sd": percent, "b": [369, 62, 399, 791], "f": "vVe"}
        ]});
        phonedriver_core::prune::prune(&raw_tree(reply, SCREEN).unwrap())
    }

    #[test]
    fn a_list_scroll_bar_says_which_way_the_list_scrolls_and_how_many_pages_it_has() {
        use phonedriver_core::element::Actions;
        let list = |bar, pct| scrolled(bar, pct).remove(0);
        let top = list("Vertical scroll bar, 2 pages", "0%");
        assert_eq!(top.actions, Actions::SCROLL_DOWN);
        assert_eq!(top.value.as_deref(), Some("2 pages"));
        let middle = list("Vertical scroll bar, 3 pages", "48%");
        assert_eq!(middle.actions, Actions::SCROLL_UP | Actions::SCROLL_DOWN);
        let bottom = list("Vertical scroll bar, 2 pages", "100%");
        assert_eq!(bottom.actions, Actions::SCROLL_UP);
        let one_page = list("Vertical scroll bar, 1 page", "0%");
        assert_eq!(one_page.actions, Actions::empty());
        assert_eq!(one_page.value, None);
        let sideways = list("Horizontal scroll bar, 2 pages", "0%");
        assert_eq!(sideways.actions, Actions::SCROLL_RIGHT);
    }

    fn cells(rows: &[(f64, f64)], bar: Option<&str>) -> phonedriver_core::element::Actions {
        let mut nodes = vec![
            json!({"p": -1, "cls": "XCUIElementTypeApplication", "b": [0, 0, 402, 874], "f": "vVe"}),
            json!({"p": 0, "cls": "XCUIElementTypeCollectionView", "b": [0, 0, 402, 874], "f": "vVe"}),
        ];
        for (i, (top, bottom)) in rows.iter().enumerate() {
            nodes.push(json!({"p": 1, "cls": "XCUIElementTypeCell", "text": format!("Row {i}"), "a": ["tap"],
                "b": [2, top, 386, bottom], "f": "vVe"}));
        }
        if let Some(bar) = bar {
            nodes.push(json!({"p": 1, "cls": "XCUIElementTypeOther", "text": bar, "sd": "0%", "b": [369, 62, 399, 791], "f": "vVe"}));
        }
        let reply = json!({"app": {"bundle_id": "x", "pid": 1}, "nodes": nodes});
        let tree = raw_tree(reply, SCREEN).unwrap();
        assert_eq!(tree.nodes[1].class, "XCUIElementTypeCollectionView");
        tree.nodes[1].actions
    }

    #[test]
    fn a_list_without_a_scroll_bar_scrolls_the_way_its_rows_are_cut_off() {
        use phonedriver_core::element::Actions;
        let contacts = cells(&[(154.0, 214.0), (792.0, 852.0), (852.0, 912.0)], None);
        assert_eq!(contacts, Actions::SCROLL_DOWN);
        let middle = cells(&[(-40.0, 20.0), (400.0, 460.0), (852.0, 912.0)], None);
        assert_eq!(middle, Actions::SCROLL_UP | Actions::SCROLL_DOWN);
        let whole = cells(&[(154.0, 214.0), (214.0, 274.0)], None);
        assert_eq!(whole, Actions::empty());
        let one_page = cells(
            &[(154.0, 214.0), (852.0, 912.0)],
            Some("Vertical scroll bar, 1 page"),
        );
        assert_eq!(one_page, Actions::empty());
    }

    #[test]
    fn scroll_indicators_are_dropped_and_do_not_name_their_field() {
        let reply = json!({"app": {"bundle_id": "x", "pid": 1}, "nodes": [
            {"p": -1, "cls": "XCUIElementTypeApplication", "b": [0, 0, 402, 874], "f": "vVe"},
            {"p": 0, "cls": "XCUIElementTypeTextField", "id": "text.multi", "hint": "Multiline", "a": ["tap"], "b": [32, 164, 370, 228], "f": "vVeE"},
            {"p": 1, "cls": "XCUIElementTypeOther", "text": "Horizontal scroll bar, 1 page", "sd": "0%", "b": [32, 195, 370, 225], "f": "vVe"},
            {"p": 2, "cls": "XCUIElementTypeOther", "b": [32, 195, 370, 225], "f": "vVe"},
            {"p": 0, "cls": "XCUIElementTypeOther", "text": "Vertical scroll bar, 2 pages", "sd": "0%", "b": [369, 62, 399, 791], "f": "vVe"},
            {"p": 4, "cls": "XCUIElementTypeOther", "b": [369, 62, 399, 791], "f": "vVe"},
            {"p": 0, "cls": "XCUIElementTypeButton", "text": "Done", "a": ["tap"], "b": [0, 300, 60, 340], "f": "vVe"}
        ]});
        let tree = raw_tree(reply, SCREEN).unwrap();
        let labels: Vec<Option<&str>> = tree.nodes.iter().map(|n| n.label.as_deref()).collect();
        assert_eq!(labels, vec![None, None, Some("Done")]);
        assert_eq!(tree.nodes[1].parent, Some(0));
        assert_eq!(tree.nodes[2].parent, Some(0));
    }

    #[test]
    fn a_switch_row_takes_the_bounds_of_the_switch_inside_it() {
        let reply = json!({"app": {"bundle_id": "x", "pid": 1}, "nodes": [
            {"p": -1, "cls": "XCUIElementTypeApplication", "b": [0, 0, 402, 874], "f": "vVe"},
            {"p": 0, "cls": "XCUIElementTypeSwitch", "id": "UIAppearanceSettings", "text": "Dark Appearance", "sd": "0", "a": ["tap"], "f": "vVec", "b": [36, 184, 366, 212]},
            {"p": 1, "cls": "XCUIElementTypeButton", "id": "UIAppearanceSettings", "text": "Dark Appearance", "a": ["tap"], "f": "vVe", "b": [36, 187.67, 168.33, 208]},
            {"p": 1, "cls": "XCUIElementTypeSwitch", "sd": "0", "a": ["tap"], "f": "vVec", "b": [305, 184, 368, 212]},
            {"p": 0, "cls": "XCUIElementTypeButton", "text": "Done", "a": ["tap"], "b": [0, 300, 60, 340], "f": "vVe"}
        ]});
        let tree = raw_tree(reply, SCREEN).unwrap();
        let switches: Vec<_> = tree
            .nodes
            .iter()
            .filter(|n| n.role == Role::Switch)
            .collect();
        assert_eq!(switches.len(), 1);
        assert_eq!(switches[0].label.as_deref(), Some("Dark Appearance"));
        assert_eq!(switches[0].bounds.center(), Point { x: 336.5, y: 198.0 });
        assert_eq!(tree.nodes.len(), 4);
        assert_eq!(tree.nodes[3].parent, Some(0));
    }

    #[test]
    fn a_menu_picker_that_spans_its_row_takes_the_bounds_of_the_text_that_shows_its_value() {
        let reply = json!({"app": {"bundle_id": "x", "pid": 1}, "nodes": [
            {"p": -1, "cls": "XCUIElementTypeApplication", "b": [0, 0, 402, 874], "f": "vVe"},
            {"p": 0, "cls": "XCUIElementTypeButton", "id": "form.size", "text": "Size, Medium", "a": ["tap"], "f": "vVe", "b": [32, 332, 370, 366.33]},
            {"p": 1, "cls": "XCUIElementTypeStaticText", "text": "Medium", "f": "vVe", "b": [292, 339, 353.67, 359.33]}
        ]});
        let tree = raw_tree(reply, SCREEN).unwrap();
        let menu = tree.nodes.iter().find(|n| n.role == Role::Button).unwrap();
        assert_eq!(menu.label.as_deref(), Some("Size, Medium"));
        assert!(
            (menu.bounds.center().x - 322.84).abs() < 0.01,
            "{:?}",
            menu.bounds
        );
    }

    #[test]
    fn only_a_gesture_that_taps_asks_for_a_reply_at_its_lift() {
        use phonedriver_core::error::Direction;
        use phonedriver_core::gesture;
        let at = Point { x: 100.0, y: 300.0 };
        let area = phonedriver_core::geometry::Rect {
            x: 0.0,
            y: 100.0,
            w: 400.0,
            h: 600.0,
        };
        for tap in [
            gesture::tap(at, 1, None),
            gesture::tap(at, 2, None),
            gesture::tap(at, 1, Some(80)),
        ] {
            assert_eq!(gesture_request(&tap)["early"], true, "{tap:?}");
        }
        for other in [
            gesture::tap(at, 1, Some(600)),
            gesture::tap(at, 5, None),
            gesture::swipe(area, Direction::Up, 0.5, true),
            gesture::scroll(area, Direction::Down),
            gesture::press_drag(at, Point { x: 100.0, y: 500.0 }),
            gesture::pinch(at, area, false, 0.5),
        ] {
            assert_eq!(gesture_request(&other).get("early"), None, "{other:?}");
        }
    }

    #[test]
    fn gestures_stay_in_points() {
        let g = Gesture {
            fingers: vec![vec![
                TimedPoint {
                    at: Point { x: 10.5, y: 20.0 },
                    t_ms: 0,
                },
                TimedPoint {
                    at: Point { x: 30.0, y: 40.0 },
                    t_ms: 120,
                },
            ]],
        };
        assert_eq!(
            gesture_request(&g),
            json!({"op": "gesture", "pointers": [{"path": [
                {"x": 10.5, "y": 20.0, "t_ms": 0}, {"x": 30.0, "y": 40.0, "t_ms": 120}]}]})
        );
    }

    #[test]
    fn a_tap_holds_the_finger_down_long_enough_for_a_switch_to_take_it() {
        let at = |t_ms| TimedPoint {
            at: Point { x: 313.7, y: 160.0 },
            t_ms,
        };
        let request = gesture_request(&Gesture {
            fingers: vec![vec![at(0), at(0)], vec![at(80), at(80)]],
        });
        let lifts: Vec<&Value> = request["pointers"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| &p["path"][1]["t_ms"])
            .collect();
        assert_eq!(
            lifts,
            [
                &json!(crate::touch::TAP_HOLD_MS),
                &json!(80 + crate::touch::TAP_HOLD_MS)
            ]
        );
    }

    #[test]
    fn a_scroll_goes_to_xctest_as_one_straight_move_and_a_still_hold_that_wiggles() {
        let area = phonedriver_core::geometry::Rect {
            x: 0.0,
            y: 100.0,
            w: 400.0,
            h: 700.0,
        };
        let g = phonedriver_core::gesture::scroll(area, phonedriver_core::error::Direction::Down);
        let sent: Vec<(f64, u64)> = gesture_request(&g)["pointers"][0]["path"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| (p["y"].as_f64().unwrap(), p["t_ms"].as_u64().unwrap()))
            .collect();
        assert_eq!(
            sent,
            [
                (660.0, 0),
                (240.0, 250),
                (240.5, 300),
                (239.5, 350),
                (240.5, 400)
            ]
        );
        let at = Point { x: 200.0, y: 180.0 };
        let tap = Gesture {
            fingers: vec![vec![TimedPoint { at, t_ms: 0 }, TimedPoint { at, t_ms: 0 }]],
        };
        assert_eq!(
            gesture_request(&tap)["pointers"][0]["path"],
            json!([{"x": 200.0, "y": 180.0, "t_ms": 0}, {"x": 200.0, "y": 180.0, "t_ms": crate::touch::TAP_HOLD_MS}])
        );
    }

    #[test]
    fn a_page_back_link_is_a_link_or_button_named_back_inside_a_web_view() {
        let reply = json!({"app": {"bundle_id": "x", "pid": 1}, "nodes": [
            {"p": -1, "cls": "XCUIElementTypeApplication", "b": [0, 0, 402, 874], "f": "vVe"},
            {"p": 0, "cls": "XCUIElementTypeButton", "text": "Back", "a": ["tap"], "b": [0, 800, 60, 840], "f": "vVe"},
            {"p": 0, "cls": "XCUIElementTypeWebView", "b": [0, 62, 402, 780], "f": "vVe"},
            {"p": 2, "cls": "XCUIElementTypeLink", "text": "Details", "a": ["tap"], "b": [16, 100, 80, 120], "f": "vVe"},
            {"p": 2, "cls": "XCUIElementTypeLink", "text": "\u{2039} Back", "a": ["tap"], "b": [16, 200, 80, 220], "f": "vVe"}
        ]});
        assert_eq!(
            page_back(&raw_tree(reply, SCREEN).unwrap()),
            Some(Point { x: 48.0, y: 210.0 })
        );
        let none = json!({"app": {"bundle_id": "x", "pid": 1}, "nodes": [
            {"p": -1, "cls": "XCUIElementTypeApplication", "b": [0, 0, 402, 874], "f": "vVe"},
            {"p": 0, "cls": "XCUIElementTypeButton", "text": "Back", "a": ["tap"], "b": [0, 800, 60, 840], "f": "vVe"},
            {"p": 0, "cls": "XCUIElementTypeWebView", "b": [0, 62, 402, 780], "f": "vVe"},
            {"p": 2, "cls": "XCUIElementTypeLink", "text": "Backpacks", "a": ["tap"], "b": [16, 100, 80, 120], "f": "vVe"}
        ]});
        assert_eq!(page_back(&raw_tree(none, SCREEN).unwrap()), None);
    }

    #[test]
    fn the_back_button_is_the_one_named_back_button() {
        let reply = json!({"app": {"bundle_id": "x", "pid": 1}, "nodes": [
            {"p": -1, "cls": "XCUIElementTypeApplication", "b": [0, 0, 402, 874], "f": "vVe"},
            {"p": 0, "cls": "XCUIElementTypeNavigationBar", "id": "Level 2", "b": [0, 62, 402, 168], "f": "vVe"},
            {"p": 1, "cls": "XCUIElementTypeButton", "text": "Menu", "a": ["tap"], "b": [0, 62, 10, 106], "f": "vVe"},
            {"p": 1, "cls": "XCUIElementTypeButton", "id": "BackButton", "text": "Level 1", "a": ["tap"], "b": [16, 62, 60, 106], "f": "vVe"},
            {"p": 0, "cls": "XCUIElementTypeButton", "text": "Elsewhere", "a": ["tap"], "b": [0, 300, 60, 340], "f": "vVe"}
        ]});
        let tree = raw_tree(reply, SCREEN).unwrap();
        assert_eq!(back_button(&tree), Some(Point { x: 38.0, y: 84.0 }));
        let none = json!({"app": {"bundle_id": "x", "pid": 1}, "nodes": [
            {"p": -1, "cls": "XCUIElementTypeApplication", "b": [0, 0, 402, 874], "f": "vVe"},
            {"p": 0, "cls": "XCUIElementTypeButton", "text": "Elsewhere", "a": ["tap"], "b": [0, 300, 60, 340], "f": "vVe"}
        ]});
        assert_eq!(back_button(&raw_tree(none, SCREEN).unwrap()), None);
    }

    #[test]
    fn the_back_swipe_starts_at_the_left_edge_and_crosses_the_middle() {
        let g = back_swipe(SCREEN);
        let path = &g.fingers[0];
        assert!(path[0].at.x <= 2.0);
        assert!(path.last().unwrap().at.x > SCREEN.w / 2.0);
        assert!(path.windows(2).all(|w| w[1].t_ms >= w[0].t_ms));
    }

    #[test]
    fn an_app_ios_hides_from_the_home_screen_is_not_listed() {
        let json = json!({
            "com.apple.Preferences": {"CFBundleDisplayName": "Settings", "ApplicationType": "System", "SBAppTags": []},
            "com.apple.CarPlaySettings": {"CFBundleDisplayName": "Settings", "ApplicationType": "System", "SBAppTags": ["hidden"]}
        });
        let ids: Vec<String> = apps(&json).into_iter().map(|a| a.id.0).collect();
        assert_eq!(ids, ["com.apple.Preferences"]);
    }

    #[test]
    fn appinfo_gives_the_version_and_the_build() {
        let info = json!({"CFBundleIdentifier": "com.example", "CFBundleShortVersionString": "2.1", "CFBundleVersion": "214"});
        assert_eq!(build(&info).as_deref(), Some("2.1 (214)"));
        assert_eq!(build(&json!({})), None);
    }

    #[test]
    fn listapps_names_and_system_flag() {
        let json = json!({
            "com.apple.Preferences": {"CFBundleDisplayName": "Settings", "ApplicationType": "System"},
            "dev.phonedriver.testbed": {"CFBundleName": "Testbed", "ApplicationType": "User"}
        });
        assert_eq!(
            apps(&json),
            vec![
                App {
                    id: AppId("com.apple.Preferences".into()),
                    name: "Settings".into(),
                    system: true
                },
                App {
                    id: AppId("dev.phonedriver.testbed".into()),
                    name: "Testbed".into(),
                    system: false
                },
            ]
        );
    }
}
