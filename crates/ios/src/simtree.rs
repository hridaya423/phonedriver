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

struct Node {
    parent: i64,
    kind: i64,
    role: i64,
    label: Option<String>,
    value: Option<String>,
    id: Option<String>,
    hint: Option<String>,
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

fn text(v: &Value) -> Option<String> {
    v.as_str().filter(|s| !s.is_empty()).map(str::to_string)
}

fn parse(read: &Value) -> Result<Vec<Node>, Unfit> {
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
fn sheet_region(nodes: Vec<Node>) -> (Vec<Node>, bool) {
    let Some(screen) = nodes.first().map(|n| n.frame) else {
        return (nodes, false);
    };
    let covers = |f: [f64; 4]| {
        f[0] <= screen[0] + 1.0
            && f[1] <= screen[1] + 1.0
            && f[0] + f[2] >= screen[0] + screen[2] - 1.0
            && f[1] + f[3] >= screen[1] + screen[3] - 1.0
    };
    let is_region =
        |n: &Node| n.parent == 0 && n.id.as_deref() == Some(DISMISS_REGION) && covers(n.frame);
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
fn unfit(nodes: &[Node]) -> Option<Unfit> {
    let root = nodes.first()?;
    if root.parent != -1 || root.frame[2] <= 0.0 || root.frame[3] <= 0.0 {
        return Some(Unfit::NotYet(
            "the application has no frame: accessibility is not on in the Simulator yet",
        ));
    }
    if nodes.len() == 1 && root.label.as_deref() != Some(" ") {
        return Some(Unfit::Why(
            "the tree holds the application and nothing in it",
        ));
    }
    let screen = root.frame;
    let has_children = |i: usize| nodes.iter().any(|n| n.parent == i as i64);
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
            && list_of(nodes, i).is_none()
        {
            return Some(Unfit::Why(
                "an element is cut off by the screen's edge, so the screen scrolls",
            ));
        }
        if matches!(n.kind, TOOLBAR | NAVIGATION_BAR | TAB_BAR) && !has_children(i) {
            // A SwiftUI keyboard toolbar is listed before what it holds (decision D945).
            let why = "a bar with nothing in it";
            return Some(match nodes.iter().any(|n| n.kind == KEY) {
                true => Unfit::Moving(why),
                false => Unfit::Why(why),
            });
        }
        if n.kind == SEGMENTED_CONTROL && !has_children(i) {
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

fn descends(nodes: &[Node], mut k: usize, from: usize) -> bool {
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
fn search_fields_hold_their_buttons(nodes: &mut [Node]) {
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

fn is_list(n: &Node) -> bool {
    matches!(n.kind, TABLE | COLLECTION_VIEW | SCROLL_VIEW)
}

/// The nearest table, collection view or scroll view that holds node `i`.
fn list_of(nodes: &[Node], i: usize) -> Option<usize> {
    let mut at = usize::try_from(nodes[i].parent).ok();
    while let Some(a) = at {
        if is_list(&nodes[a]) {
            return Some(a);
        }
        at = usize::try_from(nodes[a].parent).ok();
    }
    None
}

/// The translator's tree has no scroll bars, so a list cut off by its edge or the screen's says which way it
/// scrolls through what it holds past them, and how many pages it has through its content size, as the runner's
/// scroll bar does (`map::tidy`): Settings' root list, 402 x 1,100 in a 874-point screen, is `2 pages` in both
/// (iPhone 17 Pro Simulator, iOS 26.5, decision D1156).
fn scroll_ways(nodes: &[Node], wire: &mut [Value], place: &[i64]) {
    let Some(screen) = nodes.first().map(|n| n.frame) else {
        return;
    };
    let mut ways = vec![[false; 4]; nodes.len()];
    for i in 1..nodes.len() {
        let Some(owner) = list_of(nodes, i) else {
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

fn middle_empty(nodes: &[Node]) -> bool {
    let root = nodes[0].frame;
    let middle = [
        root[0] + root[2] * 0.2,
        root[1] + root[3] * 0.3,
        root[2] * 0.6,
        root[3] * 0.2,
    ];
    // A web view whose page WebKit has not put in the tree yet is a bare `Any` over the page (iOS 26.5, D277).
    let holds_nothing = |i: usize, n: &Node| {
        [&n.label, &n.value, &n.id]
            .iter()
            .all(|v| v.as_deref().is_none_or(str::is_empty))
            && !nodes.iter().any(|c| c.parent == i as i64)
    };
    !nodes.iter().enumerate().skip(1).any(|(i, n)| {
        n.frame[2] > 0.0 && n.frame[3] > 0.0 && overlaps(n.frame, middle) && !holds_nothing(i, n)
    })
}

fn flags(n: &Node, kind: &str, screen: [f64; 4]) -> String {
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
        if n.value.as_deref() == Some("1") {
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

fn wire_node(n: &Node, parent: i64, screen: [f64; 4]) -> Value {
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
    let mut m = Map::new();
    m.insert("p".into(), parent.into());
    m.insert("cls".into(), format!("XCUIElementType{kind}").into());
    m.insert(
        "b".into(),
        json!([
            hundredths(frame[0]),
            hundredths(frame[1]),
            hundredths(frame[0] + frame[2]),
            hundredths(frame[1] + frame[3])
        ]),
    );
    // XCUI names a search field by its placeholder; the translator gives the field no label.
    if let Some(l) = n
        .label
        .as_ref()
        .or(n.hint.as_ref().filter(|_| n.kind == SEARCH_FIELD))
    {
        m.insert("text".into(), l.clone().into());
    }
    if let Some(i) = &n.id {
        m.insert("id".into(), i.clone().into());
    }
    let entry = matches!(
        kind,
        "TextField" | "SecureTextField" | "SearchField" | "TextView"
    );
    if let Some(v) = &n.value
        && !(entry && n.hint.as_ref() == Some(v))
    {
        m.insert("sd".into(), shown_value(n.kind, v).into());
    }
    if let Some(h) = &n.hint {
        m.insert("hint".into(), h.clone().into());
    }
    let f = flags(n, kind, screen);
    if !f.is_empty() {
        m.insert("f".into(), f.into());
    }
    if tappable(kind) {
        m.insert("a".into(), json!(["tap"]));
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
fn is_prompt(nodes: &[Node], bundle: &str) -> bool {
    bundle == SPRINGBOARD && prompt_shaped(nodes)
}

fn prompt_shaped(nodes: &[Node]) -> bool {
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
    if let Some(why) = unfit(&nodes) {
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
    let middle_empty = middle_empty(&nodes);

    if is_prompt(&nodes, bundle) {
        let body: Vec<&Node> = nodes.iter().skip(1).collect();
        let bounds = union(body.iter().map(|n| n.frame)).unwrap_or(screen);
        let title = body
            .iter()
            .find(|n| n.kind == STATIC_TEXT)
            .and_then(|n| n.label.clone());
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
    let on_keyboard = |n: &Node| {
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
            if unnumbered || nodes.iter().any(|c| c.parent == i as i64) {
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
    scroll_ways(&nodes, &mut out, &place);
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

    fn cls(wire: &Value) -> Vec<&str> {
        wire["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| {
                n["cls"]
                    .as_str()
                    .unwrap()
                    .trim_start_matches("XCUIElementType")
            })
            .collect()
    }

    #[test]
    fn a_collection_view_table_or_scroll_view_is_a_list_and_rows_alone_are_not() {
        let rows = vec![
            app(),
            node(0, 48, "Bababa", [16.0, 97.0, 370.0, 52.0]),
            node(0, 48, "Duleke", [16.0, 149.0, 370.0, 52.0]),
        ];
        assert!(!holds_a_list(&read("com.example", rows.clone())));
        for kind in [26, 32, 46] {
            let mut list = rows.clone();
            list.insert(1, node(0, kind, "", [0.0, 0.0, 400.0, 792.0]));
            assert!(holds_a_list(&read("com.example", list)), "{kind}");
        }
    }

    #[test]
    fn a_tree_simio_stopped_reading_is_left_to_the_runner() {
        let button = node(0, 9, "Save", [10.0, 100.0, 80.0, 40.0]);
        let mut r = read("com.example", vec![app(), button]);
        assert!(translate(&r).is_ok());
        r["cut"] = json!(true);
        assert_eq!(
            translate(&r).unwrap_err(),
            Unfit::Why("the tree was too large for simio to read whole")
        );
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

    #[test]
    fn a_list_that_fills_the_screen_height_at_the_corner_is_on_screen_and_the_rows_it_has_not_drawn_are_not()
     {
        let r = read(
            "a.b",
            vec![
                app(),
                node(0, 32, "", [0.0, 0.0, 320.0, 800.0]),
                node(0, 49, "Street", [0.0, 0.0, 177.33, 28.0]),
            ],
        );
        let t = translate(&r).unwrap();
        let f = |i: usize| t.wire["nodes"][i]["f"].as_str().unwrap().to_string();
        assert!(f(1).contains('v'), "the list at the corner: {}", f(1));
        assert!(!f(2).contains('v'), "the row not drawn: {}", f(2));
    }

    #[test]
    fn a_field_that_shows_its_placeholder_has_no_value() {
        let mut field = node(0, 49, "", [10.0, 100.0, 300.0, 30.0]);
        field["v"] = "Name".into();
        field["h"] = "Name".into();
        let t = translate(&read("a.b", vec![app(), field])).unwrap();
        let n = &t.wire["nodes"][1];
        assert_eq!(n["hint"], "Name");
        assert!(n.get("sd").is_none());
        assert_eq!(n["f"], "vVeE");
    }

    #[test]
    fn a_switch_row_takes_the_bounds_of_the_control_around_its_activation_point() {
        let mut row = node(0, 40, "Dark theme", [16.0, 235.0, 370.0, 28.0]);
        row["a"] = json!([356.5, 249.0]);
        row["v"] = "0".into();
        let t = translate(&read("a.b", vec![app(), row])).unwrap();
        let n = &t.wire["nodes"][1];
        assert_eq!(n["b"], json!([325.0, 235.0, 388.0, 263.0]));
        assert_eq!(n["f"], "vVec");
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

    /// A composer's button held on the keys by the app's own window, and a button of an input accessory view, which
    /// has a window of its own: both are the app's (decision D897).
    #[test]
    fn a_control_of_another_window_on_the_keyboards_top_edge_stays_the_apps() {
        let nodes = vec![
            app(),
            on_the_keys_edge(7, "Send", 350.0, 36.0),
            on_the_keys_edge(9, "Done", 300.0, 40.0),
            on_the_keys_edge(KEYS_WINDOW, "Passwords", 30.0, 200.0),
        ];
        let t = translate(&read("dev.phonedriver.testbed", with_keys(nodes))).unwrap();
        let listed = |label: &str| {
            t.wire["nodes"]
                .as_array()
                .unwrap()
                .iter()
                .any(|n| n["text"] == label && n["p"] == 0)
        };
        assert!(listed("Send") && listed("Done"), "{}", t.wire);
        assert!(!listed("Passwords"), "{}", t.wire);
    }

    /// On iOS 27.0 the keyboard's Emoji and Dictate started 5 points higher over its last keys than the rule that
    /// put them under it allowed, and were listed as the app's (decision D894).
    #[test]
    fn a_button_with_the_keyboard_key_trait_under_the_keys_is_the_keyboards() {
        let key_button = |label: &str, x: f64| {
            let mut n = node(0, 9, label, [x, 745.0, 68.0, 55.0]);
            n["k"] = 0x2_0000_0021_u64.into();
            n
        };
        let nodes = vec![
            app(),
            key_button("Emoji", 8.0),
            key_button("Dictate", 325.0),
        ];
        let t = translate(&read("dev.phonedriver.testbed", with_keys(nodes))).unwrap();
        let tree = crate::map::raw_tree(
            t.wire,
            phonedriver_core::geometry::Size { w: 400.0, h: 800.0 },
        )
        .unwrap();
        assert!(
            tree.nodes
                .iter()
                .all(|n| n.label.as_deref() != Some("Emoji")),
            "{:?}",
            tree.nodes
        );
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

    /// The testbed's composer held 4 points above the keyboard by the layout guide, with its tab bar beneath it
    /// crossing the row the bar uses when it shows (D322): both are the app's.
    #[test]
    fn the_apps_controls_above_the_keyboard_stay_on_the_fast_route() {
        let mut nodes = vec![
            app(),
            node(0, 49, "", [16.0, 478.0, 326.0, 36.0]),
            node(0, 9, "Send", [350.0, 478.0, 36.0, 36.0]),
        ];
        nodes.push(node(0, 9, "Taps", [0.0, 522.0, 45.0, 44.0]));
        nodes.push(node(0, 9, "Nav", [355.0, 522.0, 45.0, 44.0]));
        nodes.push(node(0, 9, "Composer row", [16.0, 543.0, 370.0, 36.0]));
        let t = translate(&read("dev.phonedriver.testbed", with_keys(nodes))).unwrap();
        assert!(
            t.wire["nodes"]
                .as_array()
                .unwrap()
                .iter()
                .any(|n| n["text"] == "Send" && n["p"] == 0)
        );
    }

    #[test]
    fn keys_and_the_buttons_under_them_are_put_under_a_keyboard_the_translator_does_not_report() {
        let mut nodes = vec![app()];
        for i in 0..12 {
            nodes.push(node(0, 20, "q", [i as f64 * 30.0, 600.0, 28.0, 50.0]));
        }
        nodes.push(node(0, 9, "Emoji", [8.0, 652.0, 70.0, 68.0]));
        nodes.push(node(0, 9, "Done", [8.0, 300.0, 70.0, 40.0]));
        let t = translate(&read("a.b", nodes)).unwrap();
        let classes = cls(&t.wire);
        assert_eq!(classes[1], "Keyboard");
        assert_eq!(classes.iter().filter(|c| **c == "Key").count(), 12);
        assert_eq!(t.wire["nodes"][2]["p"], 1);
        assert_eq!(t.wire["nodes"][1]["b"], json!([0.0, 593.0, 400.0, 660.0]));
        let parent_of = |label: &str| {
            t.wire["nodes"]
                .as_array()
                .unwrap()
                .iter()
                .find(|n| n["text"] == label)
                .map(|n| n["p"].clone())
        };
        assert_eq!(parent_of("Emoji"), Some(json!(1)));
        assert_eq!(parent_of("Done"), Some(json!(0)));
    }

    #[test]
    fn an_address_field_of_type_any_is_a_text_field() {
        let mut field = node(0, 0, "Address", [10.0, 100.0, 300.0, 30.0]);
        field["r"] = ROLE_TEXT_FIELD.into();
        let t = translate(&read("a.b", vec![app(), field])).unwrap();
        assert_eq!(t.wire["nodes"][1]["cls"], "XCUIElementTypeTextField");
        assert_eq!(t.wire["nodes"][1]["f"], "vVeE");
    }

    #[test]
    fn an_apps_alert_without_the_alert_around_it_goes_to_the_runner() {
        let nodes = vec![
            node(-1, 1, "Testbed", [0.0, 0.0, 402.0, 874.0]),
            node(0, 48, "Testbed alert", [71.0, 397.0, 260.0, 20.0]),
            node(0, 48, "Pick one", [71.0, 424.0, 260.0, 18.0]),
            node(0, 9, "Cancel", [57.0, 463.0, 140.0, 48.0]),
            node(0, 9, "OK", [205.0, 463.0, 140.0, 48.0]),
        ];
        assert!(matches!(
            translate(&read("dev.phonedriver.testbed", nodes)),
            Err(Unfit::Why(_))
        ));
    }

    fn region() -> Value {
        let mut n = node(0, 0, "dismiss popup", [-402.0, -874.0, 1206.0, 2622.0]);
        n["i"] = "PopoverDismissRegion".into();
        n
    }

    #[test]
    fn a_sheet_is_read_with_the_region_that_closes_it_once_and_inside_the_screen() {
        let nodes = vec![
            node(-1, 1, "Testbed", [0.0, 0.0, 402.0, 874.0]),
            region(),
            region(),
            node(0, 48, "Try the new layout?", [130.0, 551.0, 141.0, 20.0]),
            node(0, 9, "Not now", [171.0, 593.0, 61.0, 20.0]),
            node(0, 9, "Try it", [183.0, 636.0, 36.0, 20.0]),
        ];
        let wire = translate(&read("dev.phonedriver.testbed", nodes))
            .unwrap()
            .wire;
        let regions: Vec<&Value> = wire["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|n| n["id"] == "PopoverDismissRegion")
            .collect();
        assert_eq!(regions.len(), 1, "{wire}");
        assert_eq!(regions[0]["b"], json!([0.0, 0.0, 402.0, 874.0]), "{wire}");
    }

    #[test]
    fn an_apps_alert_over_a_sheet_goes_to_the_runner() {
        let nodes = vec![
            node(-1, 1, "Testbed", [0.0, 0.0, 402.0, 874.0]),
            node(0, 48, "Sheet alert", [71.0, 397.0, 260.0, 20.0]),
            node(0, 48, "Over the sheet", [71.0, 425.0, 260.0, 18.0]),
            node(0, 9, "Drop", [57.0, 463.0, 140.0, 48.0]),
            node(0, 9, "Keep", [205.0, 463.0, 140.0, 48.0]),
        ];
        assert!(matches!(
            translate(&read("dev.phonedriver.testbed", nodes)),
            Err(Unfit::Why(_))
        ));
    }

    #[test]
    fn a_region_that_does_not_cover_the_screen_is_cut_off_as_any_element() {
        let mut small = region();
        small["b"] = json!([-10.0, 600.0, 200.0, 100.0]);
        let nodes = vec![
            node(-1, 1, "Testbed", [0.0, 0.0, 402.0, 874.0]),
            small,
            node(0, 48, "Try the new layout?", [130.0, 551.0, 141.0, 20.0]),
            node(0, 9, "Not now", [171.0, 593.0, 61.0, 20.0]),
        ];
        assert!(matches!(
            translate(&read("dev.phonedriver.testbed", nodes)),
            Err(Unfit::Why(_))
        ));
    }

    #[test]
    fn a_prompt_in_springboard_is_an_alert_of_its_own_and_not_also_in_the_tree() {
        let nodes = vec![
            node(-1, 1, " ", [0.0, 0.0, 400.0, 800.0]),
            node(0, 48, "Allow notifications?", [70.0, 360.0, 260.0, 40.0]),
            node(0, 9, "Allow", [200.0, 490.0, 140.0, 48.0]),
        ];
        let t = translate(&read(SPRINGBOARD, nodes)).unwrap();
        assert_eq!(cls(&t.wire), ["Application"]);
        let alert = &t.wire["alerts"][0];
        assert_eq!(alert[0]["cls"], "XCUIElementTypeAlert");
        assert_eq!(alert[0]["text"], "Allow notifications?");
        assert_eq!(alert[1]["p"], 0);
        assert_eq!(alert[2]["cls"], "XCUIElementTypeButton");
        let home = vec![
            node(-1, 1, " ", [0.0, 0.0, 400.0, 800.0]),
            node(0, 44, "Maps", [20.0, 90.0, 70.0, 90.0]),
            node(0, 48, "Search", [160.0, 700.0, 80.0, 30.0]),
            node(0, 9, "Edit", [300.0, 700.0, 80.0, 30.0]),
        ];
        let t = translate(&read(SPRINGBOARD, home)).unwrap();
        assert!(t.wire.get("alerts").is_none());
    }

    #[test]
    fn springboard_with_nothing_below_its_status_bar_is_left_to_the_runner() {
        let face_id = vec![
            node(-1, 1, " ", [0.0, 0.0, 402.0, 874.0]),
            node(0, 48, "19:50", [51.33, 22.33, 45.67, 20.33]),
            node(0, 0, "Mobile Service", [288.33, 26.33, 19.33, 12.33]),
            node(0, 0, "", [315.0, 26.33, 17.0, 12.33]),
            node(0, 0, "100% battery power", [339.33, 26.0, 27.33, 13.0]),
        ];
        assert_eq!(
            translate(&read(SPRINGBOARD, face_id.clone())).err(),
            Some(Unfit::Why(
                "SpringBoard shows nothing but its status bar, which is how a system prompt such as Face ID's looks to the translator"
            ))
        );
        assert!(translate(&read("a.b", face_id)).is_ok());
        let home = vec![
            node(-1, 1, " ", [0.0, 0.0, 402.0, 874.0]),
            node(0, 48, "19:50", [51.33, 22.33, 45.67, 20.33]),
            node(0, 44, "Maps", [20.0, 90.0, 70.0, 90.0]),
        ];
        assert!(translate(&read(SPRINGBOARD, home)).is_ok());
    }

    #[test]
    fn a_list_cut_off_by_the_screen_is_read_with_the_ways_it_scrolls_and_its_pages() {
        let mut list = node(0, 32, "", [0.0, 0.0, 402.0, 874.0]);
        list["cs"] = json!([402.0, 1100.33]);
        let nodes = vec![
            node(-1, 1, "Settings", [0.0, 0.0, 402.0, 874.0]),
            list,
            node(1, 9, "General", [16.0, 293.33, 370.0, 52.0]),
            node(1, 9, "Passcode", [16.0, 831.33, 370.0, 52.0]),
        ];
        let t = translate(&read("com.apple.Preferences", nodes)).unwrap();
        let wire = &t.wire["nodes"][1];
        assert_eq!(wire["a"], json!(["scroll_down"]));
        assert_eq!(wire["sd"], "2 pages");

        let mut list = node(0, 32, "", [0.0, 0.0, 402.0, 874.0]);
        list["cs"] = json!([402.0, 3000.0]);
        let nodes = vec![
            node(-1, 1, "Settings", [0.0, 0.0, 402.0, 874.0]),
            list,
            node(1, 9, "Above", [16.0, -20.0, 370.0, 52.0]),
            node(1, 9, "Below", [16.0, 850.0, 370.0, 52.0]),
        ];
        let t = translate(&read("com.apple.Preferences", nodes)).unwrap();
        assert_eq!(t.wire["nodes"][1]["a"], json!(["scroll_up", "scroll_down"]));
        assert_eq!(t.wire["nodes"][1]["sd"], "4 pages");
    }

    #[test]
    fn a_list_that_fits_has_no_scroll_ways_and_a_carousel_scrolls_sideways() {
        let nodes = vec![
            app(),
            node(0, 26, "", [0.0, 0.0, 400.0, 800.0]),
            node(1, 9, "Row", [0.0, 100.0, 400.0, 52.0]),
            node(0, 46, "", [0.0, 300.0, 400.0, 100.0]),
            node(3, 9, "Card", [300.0, 300.0, 200.0, 100.0]),
        ];
        let t = translate(&read("a.b", nodes)).unwrap();
        assert!(t.wire["nodes"][1].get("sd").is_none());
        assert!(t.wire["nodes"][1]["a"].is_null());
        assert_eq!(t.wire["nodes"][3]["a"], json!(["scroll_right"]));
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

    #[test]
    fn a_button_pressed_away_from_its_centre_takes_bounds_around_its_activation_point() {
        let mut menu = node(0, 9, "Size, Medium", [32.0, 332.0, 338.0, 34.0]);
        menu["a"] = json!([325.0, 349.0]);
        let mut tab = node(0, 9, "Taps", [0.0, 700.0, 44.0, 44.0]);
        tab["a"] = json!([22.0, 722.0]);
        let t = translate(&read("a.b", vec![app(), menu, tab])).unwrap();
        assert_eq!(t.wire["nodes"][1]["b"], json!([280.0, 332.0, 370.0, 366.0]));
        assert_eq!(t.wire["nodes"][2]["b"], json!([0.0, 700.0, 44.0, 744.0]));
    }

    #[test]
    fn a_slider_shows_its_fraction_as_the_percentage_the_runner_shows() {
        let mut slider = node(0, 33, "Volume", [32.0, 216.0, 338.0, 31.0]);
        slider["v"] = "0.3".into();
        let t = translate(&read("a.b", vec![app(), slider])).unwrap();
        assert_eq!(t.wire["nodes"][1]["sd"], "30%");
    }

    /// Under a SwiftUI keyboard toolbar the translator's walk left out the app's tab bar, which a hit test along the
    /// toolbar still found (iOS 27.0, decision D945).
    #[test]
    fn a_tree_that_leaves_out_what_lies_under_a_bar_is_left_to_the_runner() {
        let mut r = read(
            "a.b",
            vec![app(), node(0, 9, "OK", [10.0, 200.0, 100.0, 40.0])],
        );
        assert!(translate(&r).is_ok());
        r["unlisted"] = true.into();
        assert_eq!(
            translate(&r).unwrap_err(),
            Unfit::Why("something under a bar is not in the translator's tree")
        );
    }

    #[test]
    fn segments_the_translator_leaves_out_and_wheels_it_counts_in_rows_are_left_to_the_runner() {
        let why = |nodes: Vec<Value>| match translate(&read("a.b", nodes)) {
            Err(Unfit::Why(w) | Unfit::NotYet(w) | Unfit::Moving(w)) => w,
            Ok(_) => "fit",
        };
        assert!(why(vec![app(), node(0, 37, "", [32.0, 277.0, 338.0, 31.0])]).contains("segment"));
        let mut wheel = node(0, 39, "", [59.0, 441.5, 49.0, 291.0]);
        wheel["v"] = "5005".into();
        assert!(why(vec![app(), wheel]).contains("wheel"));
    }

    #[test]
    fn the_middle_of_the_screen_is_empty_when_nothing_is_drawn_there() {
        let t = translate(&read(
            "a.b",
            vec![app(), node(0, 9, "Back", [0.0, 40.0, 80.0, 40.0])],
        ))
        .unwrap();
        assert!(t.middle_empty);
        let t = translate(&read(
            "a.b",
            vec![app(), node(0, 9, "Go", [100.0, 300.0, 200.0, 40.0])],
        ))
        .unwrap();
        assert!(!t.middle_empty);
    }

    /// The testbed's web tab read 2.4 s after its page showed: the web view is a bare `Any` over the page, which
    /// WebKit had not put in the tree yet (decision D277).
    #[test]
    fn an_element_that_holds_nothing_leaves_the_middle_empty() {
        let mut tabs: Vec<Value> = (0..9)
            .map(|i| node(0, 9, "Tab", [44.0 * i as f64, 740.0, 44.0, 44.0]))
            .collect();
        let mut nodes = vec![app(), node(0, 0, "", [0.0, 62.0, 400.0, 670.0])];
        nodes.append(&mut tabs);
        assert!(translate(&read("a.b", nodes)).unwrap().middle_empty);
    }
}
