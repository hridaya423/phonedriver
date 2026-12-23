//! Translation between the `Device` port's types and the runner's wire format (protocol section 3).

use phonedriver_core::device::{App, AppId, Gesture, Key, TimedPoint};
use phonedriver_core::element::Role;
use phonedriver_core::error::Error;
use phonedriver_core::geometry::{Point, Rect, Size};
use phonedriver_core::raw::{NodeFlags, RawNode, RawTree, RawWindow};
use serde_json::{Value, json};

use crate::simtree::PARALLAX;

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
    let arriving = reply["arriving"] == true;
    let mut tree = RawTree::from_ios_value(reply).map_err(|e| Error::Transport {
        detail: format!("the runner sent a snapshot that does not parse: {e}"),
    })?;
    tree.arriving = arriving;
    without_the_leaving_page(&mut tree, screen);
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

/// While a page slides in over another, XCTest lists both, as the translator does: the new one where it comes to rest,
/// the old one [`PARALLAX`] of the screen's width to the side until the slide is over, about 0.6 s after the tap
/// (iOS 26.5, decision D1374).
fn without_the_leaving_page(tree: &mut RawTree, screen: Size) {
    let leaves = |b: Rect| {
        (b.x.abs() - PARALLAX as f32 * screen.w).abs() <= 1.5
            && (b.w - screen.w).abs() <= 1.0
            && (b.h - screen.h).abs() <= 1.0
    };
    let page = (0..tree.nodes.len()).filter(|&i| leaves(tree.nodes[i].bounds));
    let page: Vec<usize> = page.collect();
    if !page.is_empty() {
        tree.remove(&page);
        tree.arriving = true;
    }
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
    // The list each node sits in, in one pass: a node's parent comes before it, so the list that holds the parent is
    // already known, where walking up from each of a long list's rows read the same parents again.
    let mut lists: Vec<Option<usize>> = Vec::with_capacity(nodes.len());
    for (i, n) in nodes.iter().enumerate() {
        let found = match parent(n) {
            Some(p) if p < i => match list(&nodes[p]) {
                true => Some(p),
                false => lists[p],
            },
            Some(_) => {
                let mut at = parent(n);
                while let Some(a) = at.filter(|&a| !list(&nodes[a])) {
                    at = parent(&nodes[a]);
                }
                at
            }
            None => None,
        };
        lists.push(found);
    }
    let mut ways = vec![(false, false); nodes.len()];
    for (i, n) in nodes.iter().enumerate() {
        if n["cls"] != "XCUIElementTypeCell" {
            continue;
        }
        let Some(owner) = lists[i].filter(|&o| !barred[o]) else {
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

/// The class of a node, by the number `tidy` tells apart: every rule asked a node for its `cls` again, and a list of
/// 2,710 rows answered nine times a row. `NONE_CLASS` is every other class, which the one rule that compares two
/// nodes' classes settles by their own values.
const NONE_CLASS: u8 = 0;
const SWITCH_CLASS: u8 = 1;
const STATIC_TEXT_CLASS: u8 = 2;
const BUTTON_CLASS: u8 = 3;
const ALERT_CLASS: u8 = 4;
const KEYBOARD_CLASS: u8 = 5;

fn class_of(cls: Option<&str>) -> u8 {
    match cls {
        Some("XCUIElementTypeSwitch") => SWITCH_CLASS,
        Some("XCUIElementTypeStaticText") => STATIC_TEXT_CLASS,
        Some("XCUIElementTypeButton") => BUTTON_CLASS,
        Some("XCUIElementTypeAlert") => ALERT_CLASS,
        Some("XCUIElementTypeKeyboard") => KEYBOARD_CLASS,
        _ => NONE_CLASS,
    }
}

/// Sets a key of a node, keeping the map's own key when it has one: `node[key] = value` builds a new key string for
/// every write, and `tidy` renumbers a parent on every node of the screen.
fn put(n: &mut Value, key: &str, value: Value) {
    let Some(m) = n.as_object_mut() else {
        // A node that is not an object is one the wire cannot hold: `node[key] = value` is what says so.
        n[key] = value;
        return;
    };
    match m.get_mut(key) {
        Some(slot) => *slot = value,
        None => {
            m.insert(key.to_string(), value);
        }
    }
}

/// A node's actions, made and kept as the list `tidy` adds scroll ways to.
fn actions_of(n: &mut Value) -> &mut Vec<Value> {
    if !n["a"].is_array() {
        n["a"] = json!([]);
    }
    n["a"].as_array_mut().expect("set above")
}

/// Whether a detail's text is the last of its button's name, `Av, Medium` under a `Picker` row's `Av`: the row takes
/// the bounds of the text it opens under. Answered without building the `, ` and the text as a string to compare.
fn names_its_detail(detail: &Value, button: &Value) -> bool {
    let (Some(text), Some(name)) = (detail["text"].as_str(), button["text"].as_str()) else {
        return false;
    };
    name.strip_suffix(text)
        .is_some_and(|rest| rest.ends_with(", "))
}

/// `tidy` of the node list, over what one read of each node tells it.
fn tidy_nodes(nodes: &mut Vec<Value>, prompt_listed_apart: bool) {
    let parent = |n: &Value| usize::try_from(n["p"].as_i64().unwrap_or(-1)).ok();
    for (i, n) in nodes.iter_mut().enumerate() {
        if n["p"].as_i64().is_some_and(|p| p >= i as i64) {
            put(n, "p", (-1).into());
        }
    }
    // What no rule changes: each node's parent, its class, whether it repeats its parent's class, and the scroll
    // position its indicator tells. Read once, because each was a map lookup per rule.
    let mut parents: Vec<Option<usize>> = Vec::with_capacity(nodes.len());
    let mut classes: Vec<u8> = Vec::with_capacity(nodes.len());
    let mut same_class: Vec<bool> = Vec::with_capacity(nodes.len());
    let mut drop = vec![false; nodes.len()];
    let mut barred = vec![false; nodes.len()];
    let mut has_children = vec![false; nodes.len()];
    let mut keyboard = None;
    for (i, n) in nodes.iter().enumerate() {
        let p = parent(n);
        let cls = n["cls"].as_str();
        let class = class_of(cls);
        // Two nodes of no class the rules name are still the same class when the wire says the same of them.
        let repeats = match p {
            Some(p) => match n["cls"].as_str().zip(nodes[p]["cls"].as_str()) {
                Some((mine, theirs)) => mine == theirs,
                None => n["cls"] == nodes[p]["cls"],
            },
            None => false,
        };
        let indicator = scroll_indicator(n);
        // The indicator's own position says which way its owner scrolls, and its owner is the node's parent.
        if indicator
            && let Some(owner) = p
            && scroll_position(n).is_some_and(|(vertical, ..)| vertical)
        {
            barred[owner] = true;
        }
        drop[i] = indicator || (prompt_listed_apart && class == ALERT_CLASS);
        if class == KEYBOARD_CLASS && keyboard.is_none() {
            keyboard = Some(i);
        }
        if let Some(p) = p {
            has_children[p] = true;
        }
        parents.push(p);
        classes.push(class);
        same_class.push(repeats);
    }
    for i in 0..nodes.len() {
        let p = parents[i];
        // A SwiftUI `ProgressView` came as an activity indicator holding another of the same frame, with no
        // identifier or text, which simio reads as one (iPhone 17 Pro Simulator, iOS 26.5, decision D322).
        if let Some(p) = p
            && !has_children[i]
            && same_class[i]
            && nodes[i]["b"] == nodes[p]["b"]
            && nodes[i]["id"].is_null()
            && nodes[i]["text"].is_null()
        {
            drop[i] = true;
        }
        if drop[i]
            && let Some(p) = p
            && let Some((vertical, pages, percent)) = scroll_position(&nodes[i])
            && pages > 1
        {
            let (back, forward) = if vertical {
                ("scroll_up", "scroll_down")
            } else {
                ("scroll_left", "scroll_right")
            };
            let actions = actions_of(&mut nodes[p]);
            for (wanted, name) in [(percent > 0.0, back), (percent < 100.0, forward)] {
                if wanted && !actions.iter().any(|a| a == name) {
                    actions.push(name.into());
                }
            }
            if vertical && nodes[p]["sd"].is_null() {
                put(&mut nodes[p], "sd", format!("{pages} pages").into());
            }
        }
        if let Some(p) = p
            && classes[i] == SWITCH_CLASS
            && classes[p] == SWITCH_CLASS
        {
            let b = nodes[i]["b"].clone();
            put(&mut nodes[p], "b", b);
            drop[i] = true;
        }
        if let Some(p) = p
            && classes[i] == STATIC_TEXT_CLASS
            && classes[p] == BUTTON_CLASS
            && names_its_detail(&nodes[i], &nodes[p])
        {
            let b = nodes[i]["b"].clone();
            put(&mut nodes[p], "b", b);
        }
    }
    cut_off_rows_scroll(nodes, &barred);
    if let Some(k) = keyboard {
        let mut window = k;
        while let Some(p) = parent(&nodes[window]).filter(|&p| p != 0) {
            window = p;
        }
        // The keyboard's window and what it holds, in one pass: the walk up from each node re-read its parents.
        let mut inside = vec![false; nodes.len()];
        for i in 0..nodes.len() {
            let here = i == window || parents[i].is_some_and(|p| inside[p]);
            inside[i] = here;
        }
        for (i, dropped) in drop.iter_mut().enumerate() {
            if inside[i] {
                *dropped = i != k;
            }
        }
        put(&mut nodes[k], "p", 0.into());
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
                put(&mut n, "p", p.into());
                index.push(Some(kept.len() as i64));
                kept.push(n);
            }
            _ => index.push(None),
        }
    }
    *nodes = kept;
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
    tidy_nodes(nodes, prompt_listed_apart);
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

/// A drag that rests before its lift, answered at the lift: the list is where it stays from then on, and XCTest is done
/// about 205 ms later (decision D1374).
pub fn scroll_request(g: Gesture) -> Value {
    let mut request = pointers_request(&g);
    request["early"] = true.into();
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

/// The WebKit content processes of a Simulator, as the Mac's `ps` shows them.
#[derive(Debug, PartialEq, Eq)]
pub enum WebContent {
    None,
    /// Their process ids. Which app each belongs to, only that app's launchd domain says ([`web_content_of`]).
    Runs(Vec<String>),
    /// One may belong to a service that shows its page inside another app, as `SafariViewService` does.
    Hosted,
}

/// The WebKit content processes that run for the Simulator `udid`, from the Mac's `ps -axo pid=,ppid=,command=`;
/// `None` when the listing holds no `launchd_sim` for that Simulator, so it cannot say. On iOS 26.5 one is the
/// ExtensionKit `WebContentExtension`, a child of that Simulator's `launchd_sim`, and `launchctl list` inside the
/// Simulator does not list it (decisions D258, D327).
pub fn web_content_in(ps: &str, udid: &str) -> Option<WebContent> {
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
    let ours = || rows.iter().filter(|(_, ppid, _)| launchd.contains(ppid));
    let web: Vec<String> = ours()
        .filter(|(_, _, c)| c.contains("WebContent"))
        .map(|(pid, _, _)| pid.to_string())
        .collect();
    let hosts = |c: &str| c.contains("ViewService") || c.contains("CompositionService");
    Some(match web.is_empty() {
        true => WebContent::None,
        false if ours().any(|(_, _, c)| hosts(c)) => WebContent::Hosted,
        false => WebContent::Runs(web),
    })
}

/// Whether an app has a WebKit content process of its own, from `launchctl print pid/<app>` inside its Simulator, whose
/// `services` hold a line of process id, status and name for each; `None` when it says nothing of that app.
pub fn web_content_of(domain: &str) -> Option<bool> {
    let (_, services) = domain.split_once("services = {")?;
    Some(services.lines().any(|l| {
        let mut words = l.split_whitespace();
        words
            .next()
            .is_some_and(|pid| pid.parse::<u32>().is_ok_and(|pid| pid > 0))
            && words
                .nth(1)
                .is_some_and(|name| name.starts_with("com.apple.WebKit.WebContent"))
    }))
}

/// iOS's interactive pop: a drag from the left edge to past the middle. An iPhone 13 Pro Max (iOS 27.0.1) went back 8
/// of 8 times on one of 150 ms and 1 of 5 on one of 300 (decision D1390).
pub fn back_swipe(screen: Size) -> Gesture {
    let y = screen.h / 2.0;
    swipe(
        Point { x: 1.0, y },
        Point {
            x: screen.w * 0.7,
            y,
        },
        150,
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

    /// XCTest's own nesting: the pages are twelve levels down, not children of the application (iOS 26.5).
    #[test]
    fn a_page_that_slides_in_is_read_without_the_one_it_covers() {
        let page = |x: f64| [x, 0.0, x + 402.0, 874.0];
        let node = |p: i64, cls: &str, text: &str, b: [f64; 4]| json!({"p": p, "cls": format!("XCUIElementType{cls}"), "text": text, "b": b, "f": "vVe"});
        let reply = json!({"app": {"bundle_id": "com.apple.Preferences", "pid": 1}, "nodes": [
            node(-1, "Application", "Settings", page(0.0)),
            node(0, "Other", "", page(0.0)),
            node(1, "Other", "", page(-120.67)),
            node(2, "Button", "Bluetooth", [-105.0, 300.0, 265.0, 352.0]),
            node(1, "Other", "", page(0.0)),
            node(4, "Button", "About", [16.0, 300.0, 386.0, 352.0]),
        ]});
        let tree = raw_tree(reply, Size { w: 402.0, h: 874.0 }).unwrap();
        let named: Vec<_> = tree
            .nodes
            .iter()
            .filter_map(|n| n.label.as_deref())
            .collect();
        assert_eq!(named, ["Settings", "About"]);
        assert!(tree.arriving);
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

    /// A row is a `Cell` whose nearest list is the one that scrolls, however deep the cells of a form sit: Settings'
    /// rows come under an `Other` of the table, and Contacts' under the table itself.
    #[test]
    fn a_row_two_levels_below_its_list_that_is_cut_off_says_the_list_scrolls() {
        use phonedriver_core::element::Actions;
        let reply = json!({"app": {"bundle_id": "x", "pid": 1}, "nodes": [
            {"p": -1, "cls": "XCUIElementTypeApplication", "b": [0, 0, 402, 874], "f": "vVe"},
            {"p": 0, "cls": "XCUIElementTypeTable", "b": [0, 62, 402, 402], "f": "vVeS"},
            {"p": 1, "cls": "XCUIElementTypeOther", "b": [0, 62, 402, 402], "f": "vVe"},
            {"p": 2, "cls": "XCUIElementTypeCell", "b": [0, 380, 402, 420], "f": "vVe"},
            {"p": 3, "cls": "XCUIElementTypeButton", "text": "Row", "a": ["tap"], "b": [0, 380, 402, 420], "f": "vVe"}
        ]});
        let nodes = phonedriver_core::prune::prune(&raw_tree(reply, SCREEN).unwrap());
        let list = nodes.iter().find(|n| n.role == Role::List).unwrap();
        assert!(
            list.actions.contains(Actions::SCROLL_DOWN),
            "a row cut off by its list's edge: {:?}",
            list.actions
        );
        assert!(
            !list.actions.contains(Actions::SCROLL_UP),
            "{:?}",
            list.actions
        );
    }

    /// A SwiftUI menu `Picker` in a form is a button `Size, Medium` the width of its row that opens only under its
    /// value, so it takes the bounds of its text `Medium`.
    #[test]
    fn a_row_takes_the_bounds_of_the_text_its_name_ends_with() {
        let row = |name: &str, text: &str| {
            json!({"app": {"bundle_id": "x", "pid": 1}, "nodes": [
                {"p": -1, "cls": "XCUIElementTypeApplication", "b": [0, 0, 402, 874], "f": "vVe"},
                {"p": 0, "cls": "XCUIElementTypeButton", "text": name, "a": ["tap"], "b": [16, 100, 386, 140], "f": "vVe"},
                {"p": 1, "cls": "XCUIElementTypeStaticText", "text": text, "b": [300, 104, 380, 136], "f": "vVe"}
            ]})
        };
        let button = |reply| {
            let tree = raw_tree(reply, SCREEN).unwrap();
            tree.nodes
                .iter()
                .find(|n| n.role == Role::Button)
                .unwrap()
                .bounds
        };
        assert_eq!(
            button(row("About, Version", "Version")),
            Rect {
                x: 300.0,
                y: 104.0,
                w: 80.0,
                h: 32.0
            }
        );
        assert_eq!(
            button(row("About, Version", "About")),
            Rect {
                x: 16.0,
                y: 100.0,
                w: 370.0,
                h: 40.0
            },
            "a text the name does not end with leaves the row's own bounds"
        );
    }

    /// `ps` and `launchctl print` as an iOS 26.5 Simulator gave them with Safari open and Calendar in front.
    #[test]
    fn a_web_page_is_only_the_apps_that_has_its_process_unless_a_service_shows_it() {
        let ps = |extra: &str| {
            format!(
                "73080 1 launchd_sim /x/Devices/U-1/data/launchd_bootstrap.plist\n\
                 40535 73080 /x/WebContentExtension.appex/com.apple.WebKit.WebContent -LaunchArguments\n\
                 72058 1 /System/x/com.apple.WebKit.WebContent\n{extra}"
            )
        };
        assert_eq!(
            web_content_in(&ps(""), "U-1"),
            Some(WebContent::Runs(vec!["40535".into()]))
        );
        assert_eq!(
            web_content_in(
                &ps("41000 73080 /x/SafariViewService.app/SafariViewService"),
                "U-1"
            ),
            Some(WebContent::Hosted)
        );
        let domain = |line: &str| format!("pid/9 = {{\n\tservices = {{\n\t\t{line}\n\t}}\n}}");
        let page = "40535      - \tcom.apple.WebKit.WebContent.15C0E99B";
        assert_eq!(web_content_of(&domain(page)), Some(true));
        assert_eq!(
            web_content_of(&domain("0      - \tcom.apple.WebKit.WebContent")),
            Some(false)
        );
        assert_eq!(web_content_of("Could not find domain for pid 9"), None);
    }
}
