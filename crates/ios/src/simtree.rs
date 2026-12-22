//! The Simulator's accessibility tree as simio reads it through `AXPTranslator` (decision D156), turned into the
//! runner's snapshot wire (`docs/protocol.md` section 3), so that `map::raw_tree`, the pruning and the rendering are
//! the code the runner's tree goes through. The tree is the accessibility hierarchy, not XCUI's view hierarchy: what
//! it lacks is listed in `docs/spikes/ios.md` P4, and `translate` refuses a screen that shows one of those gaps so
//! that the runner reads it instead.

use serde_json::{Map, Value, json};

const TYPES: [&str; 83] = [
    "Any",
    "Other",
    "Application",
    "Group",
    "Window",
    "Sheet",
    "Drawer",
    "Alert",
    "Dialog",
    "Button",
    "RadioButton",
    "RadioGroup",
    "CheckBox",
    "DisclosureTriangle",
    "PopUpButton",
    "ComboBox",
    "MenuButton",
    "ToolbarButton",
    "Popover",
    "Keyboard",
    "Key",
    "NavigationBar",
    "TabBar",
    "TabGroup",
    "Toolbar",
    "StatusBar",
    "Table",
    "TableRow",
    "TableColumn",
    "Outline",
    "OutlineRow",
    "Browser",
    "CollectionView",
    "Slider",
    "PageIndicator",
    "ProgressIndicator",
    "ActivityIndicator",
    "SegmentedControl",
    "Picker",
    "PickerWheel",
    "Switch",
    "Toggle",
    "Link",
    "Image",
    "Icon",
    "SearchField",
    "ScrollView",
    "ScrollBar",
    "StaticText",
    "TextField",
    "SecureTextField",
    "DatePicker",
    "TextView",
    "Menu",
    "MenuItem",
    "MenuBar",
    "MenuBarItem",
    "Map",
    "WebView",
    "IncrementArrow",
    "DecrementArrow",
    "Timeline",
    "RatingIndicator",
    "ValueIndicator",
    "SplitGroup",
    "Splitter",
    "RelevanceIndicator",
    "ColorWell",
    "HelpTag",
    "Matte",
    "DockItem",
    "Ruler",
    "RulerMarker",
    "Grid",
    "LevelIndicator",
    "Cell",
    "LayoutArea",
    "LayoutItem",
    "Handle",
    "Stepper",
    "Tab",
    "TouchBar",
    "StatusItem",
];

const ANY: i64 = 0;
const KEYBOARD: i64 = 19;
const KEY: i64 = 20;
const NAVIGATION_BAR: i64 = 21;
const TAB_BAR: i64 = 22;
const TOOLBAR: i64 = 24;
const SWITCH: i64 = 40;
const TOGGLE: i64 = 41;
const ICON: i64 = 44;
const STATIC_TEXT: i64 = 48;
const SLIDER: i64 = 33;
const SEGMENTED_CONTROL: i64 = 37;
const PICKER_WHEEL: i64 = 39;
const BUTTON: i64 = 9;
const WEB_VIEW: i64 = 58;
const SEARCH_FIELD: i64 = 45;
const TABLE: i64 = 26;
const COLLECTION_VIEW: i64 = 32;
const SCROLL_VIEW: i64 = 46;

/// The translator's role number of a text field (`AXTextField`). Safari's address field has element type 0 and this
/// role, where XCUI calls it a text field.
const ROLE_TEXT_FIELD: i64 = 15;

/// A switch is 63 by 28 points on the iOS 26 Simulator, centred on its activation point. The runner reports that
/// control inside the row's own element; the translator reports the row, with the control's centre as the
/// activation point.
const SWITCH_W: f64 = 63.0;
const SWITCH_H: f64 = 28.0;

/// A keyboard has at least this many keys; fewer are not taken for one.
const KEYS_OF_A_KEYBOARD: usize = 10;

/// The runner's keyboard element starts 7 points above its top row of keys and ends 10 below its bottom row
/// (iPhone 17 Simulator, iOS 26.5: keys 590 to 806, element 583 to 816), across the screen's width.
const KEYBOARD_TOP_PAD: f64 = 7.0;
const KEYBOARD_BOTTOM_PAD: f64 = 10.0;

/// `UIAccessibilityTraitKeyboardKey`.
const KEYBOARD_KEY: u64 = 0x20;

/// The system alert's box around its text and buttons, in points on each side.
const ALERT_PADDING: f64 = 16.0;

const SPRINGBOARD: &str = "com.apple.springboard";
/// The region that closes a SwiftUI sheet, which is how a sheet shows in both trees (decision D190).
const DISMISS_REGION: &str = "PopoverDismissRegion";

/// The status bar's elements end 47 points from the top (iPhone 17 Pro Simulator, iOS 26.5).
const STATUS_BAR_BOTTOM: f64 = 60.0;

/// A screen the translator's tree does not show as the runner's would, so the runner has to read it.
#[derive(Debug, PartialEq, Eq)]
pub enum Unfit {
    /// What was found.
    Why(&'static str),
    /// What was found on a read that may only have come too early: the app has not answered with its elements yet.
    NotYet(&'static str),
    /// What was found on a read that may have caught the screen on its way in.
    Moving(&'static str),
}

/// A tree turned into the runner's wire, and whether the middle of the screen shows nothing, which is how web
/// content looks (it is not in the tree at all).
#[derive(Debug)]
pub struct Translated {
    pub wire: Value,
    pub middle_empty: bool,
}

/// A node of the translator's read, its strings borrowed from the reply: a read of a long list holds thousands of
/// these, and copying each label into the node and out again into the wire was a third of the read's cost.
struct Node<'a> {
    parent: i64,
    kind: i64,
    role: i64,
    label: Option<&'a str>,
    value: Option<&'a str>,
    id: Option<&'a str>,
    hint: Option<&'a str>,
    frame: [f64; 4],
    enabled: bool,
    selected: bool,
    focused: bool,
    at: Option<[f64; 2]>,
    traits: u64,
    window: u64,
    /// A scroll view's content size, which the translator gives in place of a scroll bar.
    content: Option<[f64; 2]>,
}

fn text(v: &Value) -> Option<&str> {
    v.as_str().filter(|s| !s.is_empty())
}

fn parse(read: &Value) -> Result<Vec<Node<'_>>, Unfit> {
    let nodes = read["nodes"]
        .as_array()
        .ok_or(Unfit::Why("the tree has no nodes"))?;
    let mut out = Vec::with_capacity(nodes.len());
    for n in nodes {
        let b = n["b"].as_array().filter(|b| b.len() == 4);
        let frame = b.map(|b| {
            [
                b[0].as_f64().unwrap_or(0.0),
                b[1].as_f64().unwrap_or(0.0),
                b[2].as_f64().unwrap_or(0.0),
                b[3].as_f64().unwrap_or(0.0),
            ]
        });
        out.push(Node {
            parent: n["p"].as_i64().unwrap_or(-1),
            kind: n["t"].as_i64().unwrap_or(ANY),
            role: n["r"].as_i64().unwrap_or(-1),
            label: text(&n["l"]),
            value: text(&n["v"]),
            id: text(&n["i"]),
            hint: text(&n["h"]),
            frame: frame.ok_or(Unfit::Why("a node has no frame"))?,
            enabled: n["e"].as_i64() == Some(1),
            selected: n["s"].as_i64() == Some(1),
            focused: n["f"].as_i64() == Some(1),
            at: n["a"]
                .as_array()
                .and_then(|a| Some([a.first()?.as_f64()?, a.get(1)?.as_f64()?])),
            traits: n["k"].as_u64().unwrap_or(0),
            window: n["w"].as_u64().unwrap_or(0),
            content: n["cs"]
                .as_array()
                .and_then(|c| Some([c.first()?.as_f64()?, c.get(1)?.as_f64()?])),
        });
    }
    Ok(out)
}

/// The translator gave a sheet's region twice, three screens wide around the screen (-402, -874, 1206 × 2622 on a
/// 402 × 874 iPhone 17 Pro Simulator, iOS 26.5, decision D313); the runner gives it once, as the screen. Such a region
/// straight under the app is kept once and cut to the screen; whether one was there is returned beside the nodes.
fn sheet_region<'a>(nodes: Vec<Node<'a>>) -> (Vec<Node<'a>>, bool) {
    let Some(screen) = nodes.first().map(|n| n.frame) else {
        return (nodes, false);
    };
    let covers = |f: [f64; 4]| {
        f[0] <= screen[0] + 1.0
            && f[1] <= screen[1] + 1.0
            && f[0] + f[2] >= screen[0] + screen[2] - 1.0
            && f[1] + f[3] >= screen[1] + screen[3] - 1.0
    };
    let is_region = |n: &Node<'_>| n.parent == 0 && n.id == Some(DISMISS_REGION) && covers(n.frame);
    if !nodes.iter().skip(1).any(is_region) {
        return (nodes, false);
    }
    let mut kept: Vec<Node> = Vec::with_capacity(nodes.len());
    let mut place = vec![0_i64; nodes.len()];
    let mut first = None;
    for (i, mut n) in nodes.into_iter().enumerate() {
        if i > 0 && is_region(&n) {
            if let Some(at) = first {
                place[i] = at;
                continue;
            }
            first = Some(kept.len() as i64);
            n.frame = screen;
        }
        if n.parent >= 0 {
            n.parent = place[n.parent as usize];
        }
        place[i] = kept.len() as i64;
        kept.push(n);
    }
    (kept, true)
}

fn hundredths(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn overlaps(a: [f64; 4], b: [f64; 4]) -> bool {
    a[0] < b[0] + b[2] && b[0] < a[0] + a[2] && a[1] < b[1] + b[3] && b[1] < a[1] + a[3]
}

/// The translator gives a row of a list that has not drawn it yet the frame `0,0` with its own size (Contacts'
/// edit form, `Delete Contact` below the fold, iOS 26.5): it is not on the screen, whatever the frame says. A row is
/// never half the screen tall; the sidebar of an iPad's Contacts is, and starts at `0,0` for real (D1237).
fn unplaced(frame: [f64; 4], screen: [f64; 4]) -> bool {
    frame[0] == 0.0 && frame[1] == 0.0 && frame[2] < screen[2] * 0.9 && frame[3] < screen[3] * 0.5
}

fn type_name(n: &Node) -> &'static str {
    if n.kind == ANY && n.role == ROLE_TEXT_FIELD {
        return "TextField";
    }
    usize::try_from(n.kind)
        .ok()
        .and_then(|k| TYPES.get(k))
        .copied()
        .unwrap_or("Other")
}

/// Why the runner has to read this screen, if it does. Each rule is an observed gap of the translator's tree
/// (`docs/spikes/ios.md` P4).
fn unfit(nodes: &[Node], children: &[bool], lists: &[Option<usize>]) -> Option<Unfit> {
    let root = nodes.first()?;
    if root.parent != -1 || root.frame[2] <= 0.0 || root.frame[3] <= 0.0 {
        return Some(Unfit::NotYet(
            "the application has no frame: accessibility is not on in the Simulator yet",
        ));
    }
    if nodes.len() == 1 && root.label != Some(" ") {
        return Some(Unfit::Why(
            "the tree holds the application and nothing in it",
        ));
    }
    let screen = root.frame;
    for (i, n) in nodes.iter().enumerate().skip(1) {
        if n.kind == WEB_VIEW {
            return Some(Unfit::Why("a web view"));
        }
        let [x, y, w, h] = n.frame;
        if w > 0.0
            && h > 0.0
            && (x < screen[0] - 1.0
                || y < screen[1] - 1.0
                || x + w > screen[0] + screen[2] + 1.0
                || y + h > screen[1] + screen[3] + 1.0)
            && lists[i].is_none()
        {
            return Some(Unfit::Why(
                "an element is cut off by the screen's edge, so the screen scrolls",
            ));
        }
        if matches!(n.kind, TOOLBAR | NAVIGATION_BAR | TAB_BAR) && !children[i] {
            // A SwiftUI keyboard toolbar is listed before what it holds (decision D945).
            let why = "a bar with nothing in it";
            return Some(match nodes.iter().any(|n| n.kind == KEY) {
                true => Unfit::Moving(why),
                false => Unfit::Why(why),
            });
        }
        if n.kind == SEGMENTED_CONTROL && !children[i] {
            return Some(Unfit::Why("a segmented control without its segments"));
        }
        // A date wheel's value is its row on a wheel that loops (5005 for day 15, 4992 for January), not its text.
        if n.kind == PICKER_WHEEL {
            return Some(Unfit::Why(
                "a picker wheel, whose value the translator gives as a row number",
            ));
        }
    }
    None
}

fn descends(nodes: &[Node<'_>], mut k: usize, from: usize) -> bool {
    while let Ok(p) = usize::try_from(nodes[k].parent) {
        if p == from {
            return true;
        }
        k = p;
    }
    false
}

/// The translator lists a search field's Dictate button beside the field, where XCUI lists it inside (Settings'
/// search bar, iPhone 17 Pro Simulator, iOS 26.5): an element listed right after a search field, under its parent and
/// inside its frame, is the field's. The node order stays a preorder.
fn search_fields_hold_their_buttons(nodes: &mut [Node<'_>]) {
    let inside = |outer: [f64; 4], inner: [f64; 4]| {
        inner[0] >= outer[0] - 1.0
            && inner[1] >= outer[1] - 1.0
            && inner[0] + inner[2] <= outer[0] + outer[2] + 1.0
            && inner[1] + inner[3] <= outer[1] + outer[3] + 1.0
    };
    for i in 1..nodes.len() {
        if nodes[i].kind != SEARCH_FIELD {
            continue;
        }
        let mut end = i + 1;
        loop {
            while end < nodes.len() && descends(nodes, end, i) {
                end += 1;
            }
            if end < nodes.len()
                && nodes[end].parent == nodes[i].parent
                && inside(nodes[i].frame, nodes[end].frame)
            {
                nodes[end].parent = i as i64;
                end += 1;
            } else {
                break;
            }
        }
    }
}

fn is_list(n: &Node<'_>) -> bool {
    matches!(n.kind, TABLE | COLLECTION_VIEW | SCROLL_VIEW)
}

/// The nearest table, collection view or scroll view that holds node `i`.
fn list_of(nodes: &[Node<'_>], i: usize) -> Option<usize> {
    let mut at = usize::try_from(nodes[i].parent).ok();
    while let Some(a) = at {
        if is_list(&nodes[a]) {
            return Some(a);
        }
        at = usize::try_from(nodes[a].parent).ok();
    }
    None
}

/// `list_of` of every node in one pass: the nodes are a preorder, so a node's parent comes before it and the list that
/// holds the parent is known. A list of a long screen was reached by walking up from each of its thousands of rows.
fn lists_of(nodes: &[Node<'_>]) -> Vec<Option<usize>> {
    let mut lists: Vec<Option<usize>> = Vec::with_capacity(nodes.len());
    for (i, n) in nodes.iter().enumerate() {
        let found = match usize::try_from(n.parent) {
            Ok(p) if p < i => match is_list(&nodes[p]) {
                true => Some(p),
                false => lists[p],
            },
            // A parent that is not before the node is no preorder this pass can follow: ask the walk.
            Ok(_) => list_of(nodes, i),
            Err(_) => None,
        };
        lists.push(found);
    }
    lists
}

/// Which nodes hold a child, by index: a bar or a segmented control with nothing in it has none, and asking each of
/// them by scanning the whole screen made the check quadratic.
fn children_of(nodes: &[Node<'_>]) -> Vec<bool> {
    let mut children = vec![false; nodes.len()];
    for n in nodes {
        if let Ok(p) = usize::try_from(n.parent) {
            children[p] = true;
        }
    }
    children
}

/// The translator's tree has no scroll bars, so a list cut off by its edge or the screen's says which way it
/// scrolls through what it holds past them, and how many pages it has through its content size, as the runner's
/// scroll bar does (`map::tidy`): Settings' root list, 402 x 1,100 in a 874-point screen, is `2 pages` in both
/// (iPhone 17 Pro Simulator, iOS 26.5, decision D1156).
fn scroll_ways(nodes: &[Node<'_>], lists: &[Option<usize>], wire: &mut [Value], place: &[i64]) {
    let Some(screen) = nodes.first().map(|n| n.frame) else {
        return;
    };
    let mut ways = vec![[false; 4]; nodes.len()];
    for i in 1..nodes.len() {
        let Some(owner) = lists[i] else {
            continue;
        };
        let [x, y, w, h] = nodes[i].frame;
        if w <= 0.0 || h <= 0.0 {
            continue;
        }
        let seen = nodes[owner].frame;
        let top = seen[1].max(screen[1]);
        let bottom = (seen[1] + seen[3]).min(screen[1] + screen[3]);
        let left = seen[0].max(screen[0]);
        let right = (seen[0] + seen[2]).min(screen[0] + screen[2]);
        let way = &mut ways[owner];
        way[0] |= y < top - 1.0;
        way[1] |= y + h > bottom + 1.0;
        way[2] |= x < left - 1.0;
        way[3] |= x + w > right + 1.0;
    }
    for (owner, way) in ways.iter().enumerate() {
        let Some(out) = usize::try_from(place[owner])
            .ok()
            .and_then(|at| wire.get_mut(at))
        else {
            continue;
        };
        let names = ["scroll_up", "scroll_down", "scroll_left", "scroll_right"];
        let wanted: Vec<Value> = names
            .iter()
            .zip(way)
            .filter(|&(_, &w)| w)
            .map(|(name, _)| (*name).into())
            .collect();
        if wanted.is_empty() {
            continue;
        }
        let actions = out["a"].as_array().cloned().unwrap_or_default();
        out["a"] = actions.into_iter().chain(wanted).collect::<Vec<_>>().into();
        let frame = nodes[owner].frame;
        if (way[0] || way[1])
            && out["sd"].is_null()
            && let Some([_, content]) = nodes[owner].content
            && frame[3] > 0.0
        {
            let pages = (content / frame[3] - 0.01).ceil();
            if pages > 1.0 {
                out["sd"] = format!("{pages} pages").into();
            }
        }
    }
}

fn middle_empty(nodes: &[Node<'_>], children: &[bool]) -> bool {
    let root = nodes[0].frame;
    let middle = [
        root[0] + root[2] * 0.2,
        root[1] + root[3] * 0.3,
        root[2] * 0.6,
        root[3] * 0.2,
    ];
    // A web view whose page WebKit has not put in the tree yet is a bare `Any` over the page (iOS 26.5, D277).
    let holds_nothing = |i: usize, n: &Node<'_>| {
        [n.label, n.value, n.id]
            .iter()
            .all(|v| v.is_none_or(|s| s.is_empty()))
            && !children[i]
    };
    !nodes.iter().enumerate().skip(1).any(|(i, n)| {
        n.frame[2] > 0.0 && n.frame[3] > 0.0 && overlaps(n.frame, middle) && !holds_nothing(i, n)
    })
}

fn flags(n: &Node<'_>, kind: &str, screen: [f64; 4]) -> String {
    let entry = matches!(
        kind,
        "TextField" | "SecureTextField" | "SearchField" | "TextView"
    );
    let check = matches!(kind, "Switch" | "Toggle" | "CheckBox");
    let mut f = String::new();
    if overlaps(n.frame, screen) && !unplaced(n.frame, screen) {
        f.push_str("vV");
    }
    if n.enabled {
        f.push('e');
    }
    if n.selected {
        f.push('s');
    }
    if n.focused {
        f.push('F');
    }
    if check {
        f.push('c');
        if n.value == Some("1") {
            f.push('C');
        }
    }
    if entry {
        f.push('E');
    }
    if kind == "SecureTextField" {
        f.push('P');
    }
    if matches!(kind, "ScrollView" | "Table" | "CollectionView" | "WebView") {
        f.push('S');
    }
    f
}

fn tappable(kind: &str) -> bool {
    matches!(
        kind,
        "Button"
            | "Cell"
            | "Link"
            | "Switch"
            | "Toggle"
            | "CheckBox"
            | "RadioButton"
            | "Tab"
            | "MenuItem"
            | "Key"
            | "Icon"
            | "TextField"
            | "SecureTextField"
            | "SearchField"
            | "TextView"
    )
}

/// The translator gives a slider's value as a fraction of its track (`0.3`); XCTest and VoiceOver say `30%`.
fn shown_value(kind: i64, v: &str) -> String {
    match v.parse::<f64>() {
        Ok(f) if kind == SLIDER && (0.0..=1.0).contains(&f) => format!("{}%", (f * 100.0).round()),
        _ => v.to_string(),
    }
}

fn wire_node(n: &Node<'_>, parent: i64, screen: [f64; 4]) -> Value {
    let kind = if n.parent == -1 {
        "Application"
    } else {
        type_name(n)
    };
    let mut frame = n.frame;
    if matches!(n.kind, SWITCH | TOGGLE)
        && let Some([ax, ay]) = n.at
    {
        let (cx, cy) = (frame[0] + frame[2] / 2.0, frame[1] + frame[3] / 2.0);
        if (ax - cx).abs() > 1.0 || (ay - cy).abs() > 1.0 {
            frame = [ax - SWITCH_W / 2.0, ay - SWITCH_H / 2.0, SWITCH_W, SWITCH_H];
        }
    }
    // A SwiftUI menu `Picker` in a form is a button the width of its row that opens only under its value, where the
    // translator puts its activation point.
    if n.kind == BUTTON
        && let Some([ax, _]) = n.at
    {
        let half = (ax - frame[0]).min(frame[0] + frame[2] - ax);
        if half > 0.0 && (ax - (frame[0] + frame[2] / 2.0)).abs() > 1.0 {
            frame = [ax - half, frame[1], 2.0 * half, frame[3]];
        }
    }
    let entry = matches!(
        kind,
        "TextField" | "SecureTextField" | "SearchField" | "TextView"
    );
    // The keys go into a `Map` that keeps them in order, so inserting them in that order appends to its right edge
    // instead of rebalancing it, and the wire is the same either way.
    let mut m = Map::new();
    if tappable(kind) {
        m.insert("a".into(), json!(["tap"]));
    }
    m.insert(
        "b".into(),
        json!([
            hundredths(frame[0]),
            hundredths(frame[1]),
            hundredths(frame[0] + frame[2]),
            hundredths(frame[1] + frame[3])
        ]),
    );
    m.insert("cls".into(), format!("XCUIElementType{kind}").into());
    let f = flags(n, kind, screen);
    if !f.is_empty() {
        m.insert("f".into(), f.into());
    }
    if let Some(h) = n.hint {
        m.insert("hint".into(), h.into());
    }
    if let Some(i) = n.id {
        m.insert("id".into(), i.into());
    }
    m.insert("p".into(), parent.into());
    if let Some(v) = n.value
        && !(entry && n.hint == Some(v))
    {
        m.insert("sd".into(), shown_value(n.kind, v).into());
    }
    // XCUI names a search field by its placeholder; the translator gives the field no label.
    if let Some(l) = n.label.or(n.hint.filter(|_| n.kind == SEARCH_FIELD)) {
        m.insert("text".into(), l.into());
    }
    Value::Object(m)
}

fn union(nodes: impl Iterator<Item = [f64; 4]>) -> Option<[f64; 4]> {
    nodes.fold(None, |acc, f| {
        Some(match acc {
            None => f,
            Some(a) => {
                let (x0, y0) = (a[0].min(f[0]), a[1].min(f[1]));
                let (x1, y1) = (
                    (a[0] + a[2]).max(f[0] + f[2]),
                    (a[1] + a[3]).max(f[1] + f[3]),
                );
                [x0, y0, x1 - x0, y1 - y0]
            }
        })
    })
}

/// SpringBoard in front with a prompt's text and buttons and no icon: the runner reports the prompt as an
/// `Alert` window of SpringBoard's own, which the translator's tree does not have.
fn is_prompt(nodes: &[Node<'_>], bundle: &str) -> bool {
    bundle == SPRINGBOARD && prompt_shaped(nodes)
}

fn prompt_shaped(nodes: &[Node<'_>]) -> bool {
    nodes.len() <= 12
        && nodes.iter().skip(1).all(|n| n.parent == 0)
        && nodes.iter().any(|n| n.kind == BUTTON)
        && nodes.iter().any(|n| n.kind == STATIC_TEXT)
        && !nodes.iter().any(|n| n.kind == ICON)
}

/// Whether a read holds a table, a collection view or a scroll view: something that may scroll, though the
/// translator does not say how far it has (decision D312).
/// Whether a read shows the software keyboard while something still holds the focus, or nothing does: `None` while a
/// field is focused and its keyboard is not up.
pub fn keyboard_settled(read: &Value) -> Option<bool> {
    let nodes = read["nodes"].as_array()?;
    let keys = nodes.iter().filter(|n| n["t"] == KEY).count() >= KEYS_OF_A_KEYBOARD;
    let focus = nodes.iter().any(|n| n["f"] == true || n["f"] == 1);
    (keys || !focus).then_some(keys)
}

pub fn holds_a_list(read: &Value) -> bool {
    read["nodes"].as_array().is_some_and(|nodes| {
        nodes
            .iter()
            .any(|n| matches!(n["t"].as_i64(), Some(TABLE | COLLECTION_VIEW | SCROLL_VIEW)))
    })
}

/// The tree of one read as the runner's snapshot wire, or why the runner has to read this screen.
pub fn translate(read: &Value) -> Result<Translated, Unfit> {
    if read["cut"] == true {
        return Err(Unfit::Why("the tree was too large for simio to read whole"));
    }
    if read["unlisted"] == true {
        return Err(Unfit::Why(
            "something under a bar is not in the translator's tree",
        ));
    }
    let (mut nodes, sheet) = sheet_region(parse(read)?);
    search_fields_hold_their_buttons(&mut nodes);
    // Which nodes hold a child and which list holds each node, read once: every rule below and the scroll ways ask
    // them of thousands of nodes at a time.
    let children = children_of(&nodes);
    let lists = lists_of(&nodes);
    if let Some(why) = unfit(&nodes, &children, &lists) {
        return Err(why);
    }
    let bundle = read["app"]["bundle_id"].as_str().unwrap_or_default();
    // An app's own SwiftUI alert came as its title, message and buttons straight under the application, with
    // nothing to tell it from a plain screen of the same few elements; the runner reports the alert (iPhone 17
    // Simulator, iOS 26.5), and `dismiss:` taps only inside one. Texts and buttons beside a sheet's region are the
    // sheet's: an alert raised over a sheet came without the region (D313).
    if bundle != SPRINGBOARD && !sheet && prompt_shaped(&nodes) {
        return Err(Unfit::Why(
            "a few texts and buttons alone, which is how an app's alert looks without the alert around it",
        ));
    }
    // Face ID's prompt, up over an app, came as SpringBoard's status bar alone: four elements in the top 47 points
    // and none of the prompt's, which the runner read as an alert with its buttons (iPhone 17 Pro Simulator,
    // iOS 26.5, decision D250).
    if bundle == SPRINGBOARD
        && nodes.len() > 1
        && nodes
            .iter()
            .skip(1)
            .all(|n| n.frame[1] + n.frame[3] <= STATUS_BAR_BOTTOM)
    {
        return Err(Unfit::Why(
            "SpringBoard shows nothing but its status bar, which is how a system prompt such as Face ID's looks to the translator",
        ));
    }
    let screen = nodes[0].frame;
    let middle_empty = middle_empty(&nodes, &children);

    if is_prompt(&nodes, bundle) {
        let body: Vec<&Node> = nodes.iter().skip(1).collect();
        let bounds = union(body.iter().map(|n| n.frame)).unwrap_or(screen);
        let title = body
            .iter()
            .find(|n| n.kind == STATIC_TEXT)
            .and_then(|n| n.label);
        let mut alert = Map::new();
        alert.insert("p".into(), (-1).into());
        alert.insert("cls".into(), "XCUIElementTypeAlert".into());
        alert.insert(
            "b".into(),
            json!([
                hundredths(bounds[0] - ALERT_PADDING),
                hundredths(bounds[1] - ALERT_PADDING),
                hundredths(bounds[0] + bounds[2] + ALERT_PADDING),
                hundredths(bounds[1] + bounds[3] + ALERT_PADDING)
            ]),
        );
        if let Some(t) = title {
            alert.insert("text".into(), t.into());
        }
        alert.insert("f".into(), "vVe".into());
        let mut part = vec![Value::Object(alert)];
        part.extend(body.iter().map(|n| wire_node(n, 0, screen)));
        return Ok(Translated {
            wire: json!({
                "app": {"bundle_id": bundle, "pid": read["app"]["pid"]},
                "nodes": [wire_node(&nodes[0], -1, screen)],
                "alerts": [part],
            }),
            middle_empty,
        });
    }

    let keys: Vec<usize> = nodes
        .iter()
        .enumerate()
        .filter(|(_, n)| n.kind == KEY)
        .map(|(i, _)| i)
        .collect();
    let keyboard = (keys.len() >= KEYS_OF_A_KEYBOARD)
        .then(|| union(keys.iter().map(|&k| nodes[k].frame)))
        .flatten()
        .map(|keys| {
            let top = keys[1] - KEYBOARD_TOP_PAD;
            [
                screen[0],
                top,
                screen[2],
                keys[1] + keys[3] + KEYBOARD_BOTTOM_PAD - top,
            ]
        });
    let keys_bottom = keyboard.map_or(0.0, |k| k[1] + k[3] - KEYBOARD_BOTTOM_PAD);
    let on_keyboard = |n: &Node<'_>| {
        n.kind == KEY
            || (n.kind == BUTTON
                && n.parent == 0
                && (n.frame[1] >= keys_bottom - 5.0
                    || n.traits & KEYBOARD_KEY != 0 && n.frame[1] + n.frame[3] > keys_bottom))
    };
    // The keyboard's own bar (suggestions, AutoFill's "Passwords") comes as children of the app ending on the
    // keyboard's top edge, and the runner reads it in the keyboard's window and leaves it out (iPhone 17 Pro
    // Simulator, iOS 26.5, decision D322). The translator numbers each element's window: the bar shares the keys'
    // number, an app's own control and its input accessory view do not (D897).
    let keys_window = keys.first().map_or(0, |&k| nodes[k].window);
    let mut on_the_edge: Vec<usize> = Vec::new();
    if let Some(frame) = keyboard {
        for (i, n) in nodes.iter().enumerate().skip(1) {
            if n.kind == KEY || on_keyboard(n) || (n.frame[1] + n.frame[3] - frame[1]).abs() > 1.0 {
                continue;
            }
            let unnumbered = keys_window == 0 || n.window == 0;
            if !unnumbered && n.window != keys_window {
                continue;
            }
            if unnumbered || children[i] {
                return Err(Unfit::Why(
                    "something sits on the keyboard's top edge, where the keyboard's own bar and an app's controls look alike",
                ));
            }
            on_the_edge.push(i);
        }
    }
    let bar_top = on_the_edge
        .iter()
        .map(|&i| nodes[i].frame[1])
        .min_by(f64::total_cmp);
    let mut out: Vec<Value> = Vec::with_capacity(nodes.len() + 1);
    let mut place = vec![0_i64; nodes.len()];
    let mut keyboard_at = None;
    for (i, n) in nodes.iter().enumerate() {
        if on_the_edge.contains(&i) {
            continue;
        }
        if let Some(frame) = keyboard
            && keyboard_at.is_none()
            && on_keyboard(n)
        {
            keyboard_at = Some(out.len() as i64);
            let mut k = Map::new();
            k.insert("p".into(), 0.into());
            k.insert(
                "cls".into(),
                format!("XCUIElementType{}", TYPES[KEYBOARD as usize]).into(),
            );
            k.insert(
                "b".into(),
                json!([
                    hundredths(frame[0]),
                    hundredths(frame[1]),
                    hundredths(frame[0] + frame[2]),
                    hundredths(frame[1] + frame[3])
                ]),
            );
            k.insert("f".into(), "vVe".into());
            out.push(Value::Object(k));
            if let Some(top) = bar_top {
                out.push(json!({
                    "p": keyboard_at,
                    "cls": "XCUIElementTypeOther",
                    "id": "inputView",
                    "b": [
                        hundredths(frame[0]),
                        hundredths(top),
                        hundredths(frame[0] + frame[2]),
                        hundredths(screen[1] + screen[3])
                    ],
                    "f": "vVe",
                }));
            }
        }
        let parent = if n.parent < 0 {
            -1
        } else if keyboard_at.is_some() && on_keyboard(n) {
            keyboard_at.unwrap_or(0)
        } else {
            place[n.parent as usize]
        };
        place[i] = out.len() as i64;
        out.push(wire_node(n, parent, screen));
    }
    for &i in &on_the_edge {
        place[i] = -1;
    }
    scroll_ways(&nodes, &lists, &mut out, &place);
    Ok(Translated {
        wire: json!({
            "app": {"bundle_id": bundle, "pid": read["app"]["pid"]},
            "nodes": out,
        }),
        middle_empty,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(p: i64, t: i64, label: &str, b: [f64; 4]) -> Value {
        json!({"p": p, "t": t, "r": 0, "l": label, "b": b, "e": 1, "s": 0, "f": 0, "k": 0})
    }

    fn read(bundle: &str, nodes: Vec<Value>) -> Value {
        json!({"app": {"bundle_id": bundle, "pid": 1}, "nodes": nodes})
    }

    fn app() -> Value {
        node(-1, 1, "App", [0.0, 0.0, 400.0, 800.0])
    }

    #[test]
    fn a_button_becomes_a_tappable_runner_node_with_its_frame_as_left_top_right_bottom() {
        let r = read(
            "a.b",
            vec![app(), node(0, 9, "OK", [10.0, 20.5, 100.0, 40.0])],
        );
        let t = translate(&r).unwrap();
        let n = &t.wire["nodes"][1];
        assert_eq!(n["cls"], "XCUIElementTypeButton");
        assert_eq!(n["b"], json!([10.0, 20.5, 110.0, 60.5]));
        assert_eq!(n["text"], "OK");
        assert_eq!(n["a"], json!(["tap"]));
        assert_eq!(n["f"], "vVe");
        assert_eq!(t.wire["nodes"][0]["cls"], "XCUIElementTypeApplication");
    }

    #[test]
    fn a_row_the_list_has_not_drawn_has_a_frame_at_the_origin_and_is_not_on_screen() {
        let r = read(
            "a.b",
            vec![
                app(),
                node(0, 48, "Delete Contact", [0.0, 0.0, 330.0, 21.33]),
                node(0, 48, "Name", [16.0, 100.0, 330.0, 21.33]),
            ],
        );
        let t = translate(&r).unwrap();
        assert!(!t.wire["nodes"][1]["f"].as_str().unwrap().contains('v'));
        assert!(t.wire["nodes"][2]["f"].as_str().unwrap().contains('v'));
    }

    /// The keys of `pd-v3-demo`'s keyboard (iPhone 17 Pro Simulator, iOS 26.5): rows from y 590, so the keyboard's
    /// top edge is at 583.
    fn with_keys(mut nodes: Vec<Value>) -> Vec<Value> {
        for row in 0..3 {
            for i in 0..10 {
                let key = node(
                    0,
                    20,
                    "k",
                    [5.0 + i as f64 * 39.5, 590.0 + row as f64 * 54.0, 39.0, 54.0],
                );
                nodes.push(in_window(KEYS_WINDOW, key));
            }
        }
        nodes
    }

    const KEYS_WINDOW: u64 = 5;

    fn in_window(window: u64, mut n: Value) -> Value {
        n["w"] = window.into();
        n
    }

    fn on_the_keys_edge(window: u64, label: &str, x: f64, w: f64) -> Value {
        in_window(window, node(0, 9, label, [x, 539.0, w, 44.0]))
    }

    /// The word suggestions and AutoFill's "Passwords" on the keys, which the runner leaves out of the app's list:
    /// the keyboard reaches over them (decisions D886, D894, D897).
    #[test]
    fn a_bar_in_the_keys_own_window_is_left_out_and_the_keyboard_reaches_over_it() {
        let words = [("“he”", 0.0), ("hey", 133.0), ("he", 266.0)]
            .map(|(l, x)| on_the_keys_edge(KEYS_WINDOW, l, x, 133.0))
            .to_vec();
        let passwords = vec![on_the_keys_edge(KEYS_WINDOW, "Passwords", 30.0, 342.0)];
        for bar in [words, passwords] {
            let mut nodes = vec![app(), node(0, 49, "", [32.0, 112.0, 338.0, 22.0])];
            nodes.extend(bar);
            let t = translate(&read("dev.phonedriver.testbed", with_keys(nodes))).unwrap();
            let wire = t.wire.to_string();
            assert!(
                !wire.contains("hey") && !wire.contains("Passwords"),
                "{wire}"
            );
            let tree = crate::map::raw_tree(
                t.wire,
                phonedriver_core::geometry::Size { w: 400.0, h: 800.0 },
            )
            .unwrap();
            let keyboard = tree
                .windows
                .iter()
                .find(|w| w.kind == "input_method")
                .unwrap();
            assert_eq!(keyboard.bounds.y, 539.0);
        }
    }

    /// Without a window number for it or for the keys, nothing tells the keyboard's bar from an app's control on
    /// the edge (decision D322), and a bar that holds other elements was never seen to be the keyboard's.
    #[test]
    fn a_node_on_the_keyboards_top_edge_with_nothing_to_tell_whose_it_is_sends_the_screen_to_the_runner()
     {
        let field = node(0, 49, "", [32.0, 112.0, 338.0, 22.0]);
        let unnumbered = vec![
            app(),
            field.clone(),
            node(0, 9, "Passwords", [30.0, 539.0, 342.0, 44.0]),
        ];
        let mut keys_unnumbered = with_keys(vec![app(), field.clone()]);
        for n in &mut keys_unnumbered {
            n.as_object_mut().unwrap().remove("w");
        }
        keys_unnumbered.push(on_the_keys_edge(9, "Passwords", 30.0, 342.0));
        let holding = vec![
            app(),
            field,
            on_the_keys_edge(KEYS_WINDOW, "bar", 0.0, 400.0),
            node(2, 9, "Inside", [8.0, 545.0, 60.0, 30.0]),
        ];
        for nodes in [with_keys(unnumbered), keys_unnumbered, with_keys(holding)] {
            let r = read("dev.phonedriver.testbed", nodes);
            assert_eq!(
                translate(&r).unwrap_err(),
                Unfit::Why(
                    "something sits on the keyboard's top edge, where the keyboard's own bar and an app's controls look alike"
                )
            );
        }
    }

    #[test]
    fn a_screen_the_translator_shows_with_a_gap_is_left_to_the_runner() {
        let why = |nodes: Vec<Value>| match translate(&read("a.b", nodes)) {
            Err(Unfit::Why(w) | Unfit::NotYet(w) | Unfit::Moving(w)) => w,
            Ok(_) => "fit",
        };
        assert!(why(vec![app(), node(0, 9, "Row", [0.0, 780.0, 400.0, 52.0])]).contains("cut off"));
        assert_eq!(
            why(vec![app(), node(0, 58, "Page", [0.0, 100.0, 400.0, 600.0])]),
            "a web view"
        );
        assert_eq!(
            why(vec![
                app(),
                node(0, 24, "Toolbar", [0.0, 700.0, 400.0, 100.0])
            ]),
            "a bar with nothing in it"
        );
        let over_the_keys = vec![
            app(),
            node(0, 24, "Toolbar", [0.0, 524.0, 400.0, 48.0]),
            node(0, 20, "1", [5.0, 596.0, 132.0, 54.0]),
        ];
        assert_eq!(
            translate(&read("a.b", over_the_keys)).unwrap_err(),
            Unfit::Moving("a bar with nothing in it")
        );
        assert!(why(vec![app()]).contains("nothing in it"));
        assert!(
            why(vec![node(-1, 1, "App", [0.0, 0.0, 0.0, 0.0])]).contains("accessibility is not on")
        );
        assert_eq!(
            why(vec![app(), node(0, 9, "OK", [10.0, 20.0, 100.0, 40.0])]),
            "fit"
        );
    }

    /// Settings' root list as simio reads it, the shape a long list repeats (iPhone 17 Pro Simulator, iOS 26.5).
    fn recorded(name: &str) -> Value {
        let path = format!(
            "{}/tests/fixtures/axp/{name}.axp.json",
            env!("CARGO_MANIFEST_DIR")
        );
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    /// A collection view of `rows` rows, each a cell holding a button and the button's text, as a long list reads.
    fn long_list(rows: usize) -> Value {
        let mut nodes = vec![
            node(-1, 1, "App", [0.0, 0.0, 402.0, 874.0]),
            json!({"p": 0, "t": 32, "r": 5, "k": 8589934592u64, "e": 1, "s": 0, "f": 0, "b": [0.0, 0.0, 402.0, 874.0],
                   "cs": [402.0, 88.0 * rows as f64]}),
        ];
        for i in 0..rows {
            let y = 100.0 + i as f64 * 44.0;
            let cell = nodes.len() as i64;
            nodes.push(node(1, 2, "", [0.0, y, 402.0, 44.0]));
            nodes.push(json!({"p": cell, "t": 9, "r": 0, "l": format!("Row {i}"), "b": [16.0, y + 4.0, 370.0, 36.0],
                              "a": [200.0, y + 22.0], "e": 1, "s": 0, "f": 0, "k": 0}));
            nodes.push(node(
                cell + 1,
                48,
                &format!("Row {i}"),
                [16.0, y + 8.0, 300.0, 22.0],
            ));
        }
        read("com.apple.Preferences", nodes)
    }

    /// The list that holds each node is the one a walk up from it finds, read in one pass; the nodes hold a child
    /// where a scan of the screen finds one.
    #[test]
    fn the_list_and_the_children_of_a_node_are_what_a_walk_finds() {
        let reads = [
            recorded("settings_list"),
            recorded("taps"),
            recorded("keyboard"),
            long_list(40),
        ];
        for read in &reads {
            let nodes = parse(read).unwrap();
            let lists = lists_of(&nodes);
            let children = children_of(&nodes);
            for (i, n) in nodes.iter().enumerate() {
                assert_eq!(lists[i], list_of(&nodes, i), "the list of node {i}");
                assert_eq!(
                    children[i],
                    nodes.iter().any(|c| c.parent == i as i64),
                    "the children of node {i} ({:?})",
                    n.label
                );
            }
        }
    }

    /// A long list reads row by row into the runner's wire: every row's text keeps its own frame and its own button,
    /// and the list says which way it scrolls and how many pages it has.
    #[test]
    fn a_long_list_is_translated_row_by_row_with_its_page_count() {
        let t = translate(&long_list(400)).unwrap();
        let out = t.wire["nodes"].as_array().unwrap();
        assert_eq!(
            out.len(),
            2 + 400 * 3,
            "the app, the list, and each row's cell, button and text"
        );
        assert_eq!(out[0]["cls"], "XCUIElementTypeApplication");
        assert_eq!(out[1]["cls"], "XCUIElementTypeCollectionView");
        assert_eq!(
            out[1]["a"],
            json!(["scroll_down"]),
            "a list cut off by the screen's edge"
        );
        // 88 points a row of the 400 rows, over the 874 points the list is tall: 41 pages, as its scroll bar says.
        assert_eq!(out[1]["sd"], "41 pages");
        let last = out.len() - 1;
        assert_eq!(out[last]["text"], "Row 399");
        assert_eq!(
            out[last]["p"],
            json!(3 + 3 * 399),
            "the last text's parent is its own row's button"
        );
        assert_eq!(out[last]["b"], json!([16.0, 17664.0, 316.0, 17686.0]));
    }
}
