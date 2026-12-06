use bitflags::bitflags;
use serde::{Deserialize, Serialize};

use crate::element::{Actions, ItemPos, Role};
use crate::geometry::{Rect, Scale};

/// A platform-neutral UI tree: nodes in preorder, roles mapped, bounds in points.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RawTree {
    pub windows: Vec<RawWindow>,
    pub nodes: Vec<RawNode>,
    /// How far down the system's status bar reaches, in points, when the agent or runner saw one.
    pub status_bar: Option<f32>,
    /// Windows of apps outside the app scope that the daemon withheld; empty without a scope (decision D102).
    pub outside: Vec<crate::scope::Outside>,
    /// The device could not read the whole screen, so elements are missing (decisions D4, D243).
    pub cut: bool,
    /// The device read no elements because a service did not answer (decision D265).
    pub unread: Option<Unread>,
    /// The phone's own screen, which this tree was read from, was off.
    pub screen_off: bool,
}

/// Why an iPhone with nothing installed gave no elements: the accessibility service named the app in front and did
/// not answer for its elements, or the service answered nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Unread {
    App,
    /// The app in front stopped answering, and the service has answered nothing since.
    Stalled,
    Service,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RawWindow {
    pub id: i32,
    pub kind: String,
    pub package: Option<String>,
    pub layer: i32,
    pub bounds: Rect,
    /// The window's title, which the Android agent sends only for a window with no package.
    pub title: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RawNode {
    pub parent: Option<usize>,
    pub window: i32,
    pub resource_id: Option<String>,
    pub class: String,
    pub role: Role,
    pub label: Option<String>,
    pub value: Option<String>,
    pub hint: Option<String>,
    pub bounds: Rect,
    /// The view's own width, on Android, where `bounds` shows less of it: the platform clips a frame to the screen
    /// and to the views around it. `None` where all of it shows, and on iOS, whose frames are not clipped.
    pub own_width: Option<f32>,
    pub flags: NodeFlags,
    pub actions: Actions,
    pub range: Option<Range>,
    pub collection: Option<Collection>,
    pub item: Option<ItemPos>,
    /// Android `getSourceNodeId`; `None` on iOS and when reflection failed.
    pub source_id: Option<String>,
    /// Android `getDrawingOrder`: where the view is drawn among its siblings, which is also the order touches try
    /// them in, last first. `None` on iOS, which does not report one.
    pub drawing: Option<u32>,
}

bitflags! {
    /// The `f` letters of the device wire (`docs/protocol.md` section 2).
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
    pub struct NodeFlags: u16 {
        const VISIBLE = 1;
        const VISIBLE_TO_USER = 1 << 1;
        const CHECKABLE = 1 << 2;
        const CHECKED = 1 << 3;
        const ENABLED = 1 << 4;
        const EDITABLE = 1 << 5;
        const FOCUSED = 1 << 6;
        const SELECTED = 1 << 7;
        const PASSWORD = 1 << 8;
        const SCROLLABLE = 1 << 9;
        const HEADING = 1 << 10;
        const EXPANDED = 1 << 11;
        const COLLAPSED = 1 << 12;
        const SHOWING_HINT = 1 << 13;
        /// The value was cut by the device and ends with `…`. No wire letter names it.
        const CUT_VALUE = 1 << 14;
    }
}

impl NodeFlags {
    fn from_letter(c: char) -> Option<NodeFlags> {
        Some(match c {
            'v' => NodeFlags::VISIBLE,
            'V' => NodeFlags::VISIBLE_TO_USER,
            'c' => NodeFlags::CHECKABLE,
            'C' => NodeFlags::CHECKED,
            'e' => NodeFlags::ENABLED,
            'E' => NodeFlags::EDITABLE,
            'F' => NodeFlags::FOCUSED,
            's' => NodeFlags::SELECTED,
            'P' => NodeFlags::PASSWORD,
            'S' => NodeFlags::SCROLLABLE,
            'H' => NodeFlags::HEADING,
            'X' => NodeFlags::EXPANDED,
            'x' => NodeFlags::COLLAPSED,
            'h' => NodeFlags::SHOWING_HINT,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Range {
    pub min: f32,
    pub max: f32,
    pub cur: f32,
    #[serde(rename = "type")]
    pub kind: RangeKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RangeKind {
    Int,
    Float,
    Percent,
}

impl RawNode {
    /// Whether this node reports a range with room in it: a progress bar that shows an amount.
    pub fn shows_amount(&self) -> bool {
        self.range.is_some_and(|r| r.max > r.min)
    }
}

impl Range {
    fn display(&self) -> String {
        match self.kind {
            RangeKind::Int => format!("{}", self.cur.round() as i64),
            RangeKind::Percent => format!("{}%", self.cur.round() as i64),
            RangeKind::Float => format!("{}", self.cur),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Collection {
    pub rows: u32,
    pub cols: u32,
}

#[derive(Debug, thiserror::Error)]
pub enum ParseError {
    #[error("tree is not valid JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("unknown flag letter '{0}'")]
    UnknownFlag(char),
    #[error("unknown action {0:?}")]
    UnknownAction(String),
    #[error("node {index} names parent {parent}, which does not precede it")]
    BadParent { index: usize, parent: i64 },
}

/// The most nodes a tree holds, on the device and here. Real screens read 100 to 1,200; past this the screen is cut
/// and the reply says so (decision D1205).
pub const MAX_NODES: usize = 10_000;

/// The nodes of a wire tree, the first `MAX_NODES` of them: a longer list is not allocated for past that.
struct Nodes {
    kept: Vec<WireNode>,
    over: bool,
}

impl<'de> Deserialize<'de> for Nodes {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Kept;
        impl<'de> serde::de::Visitor<'de> for Kept {
            type Value = Nodes;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a list of nodes")
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<Nodes, A::Error> {
                let mut kept = Vec::new();
                while kept.len() < MAX_NODES {
                    match seq.next_element::<WireNode>()? {
                        Some(node) => kept.push(node),
                        None => return Ok(Nodes { kept, over: false }),
                    }
                }
                let mut over = false;
                while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {
                    over = true;
                }
                Ok(Nodes { kept, over })
            }
        }
        d.deserialize_seq(Kept)
    }
}

#[derive(Deserialize)]
struct WireTree {
    #[serde(default)]
    windows: Vec<WireWindow>,
    nodes: Nodes,
    #[serde(default)]
    bar: Option<f32>,
    #[serde(default)]
    cut: bool,
}

#[derive(Deserialize)]
struct WireWindow {
    id: i32,
    #[serde(rename = "type")]
    kind: String,
    package: Option<String>,
    #[serde(default)]
    layer: i32,
    bounds: [f32; 4],
    title: Option<String>,
}

#[derive(Deserialize)]
struct WireNode {
    p: i64,
    #[serde(default)]
    w: i32,
    id: Option<String>,
    #[serde(default)]
    cls: String,
    text: Option<String>,
    desc: Option<String>,
    hint: Option<String>,
    sd: Option<String>,
    rd: Option<String>,
    b: [f32; 4],
    ow: Option<f32>,
    #[serde(default)]
    f: String,
    #[serde(default)]
    a: Vec<String>,
    range: Option<Range>,
    coll: Option<Collection>,
    item: Option<ItemPos>,
    n: Option<String>,
    #[serde(default)]
    z: u32,
}

#[derive(Clone, Copy, PartialEq)]
enum Platform {
    Android,
    Ios,
}

impl RawTree {
    /// Node `i`'s place in the drawing order; `None` where the platform reports none for it or one around it.
    pub fn drawn(&self, i: usize) -> Option<crate::aim::Drawn> {
        let window = self.nodes[i].window;
        let layer = self
            .windows
            .iter()
            .find(|w| w.id == window)
            .map_or(i32::MIN, |w| w.layer);
        let mut out = Vec::new();
        let mut at = Some(i);
        while let Some(j) = at {
            out.push((i64::from(self.nodes[j].drawing?), j));
            at = self.nodes[j].parent;
        }
        out.push((i64::from(layer), window as usize));
        out.reverse();
        Some(out)
    }

    /// A progress indicator is visible, or a web view has no children yet.
    pub fn loading(&self) -> bool {
        self.web_view_pending()
            || self.progress_visible()
            || self.nothing_shown_yet()
            || self.list_filling()
    }

    /// A vertical list says it has more rows than it shows, and the space under its last row is empty. The Files
    /// grid was in this state after a cold open of the storage root (API 37 emulator, 3 of 5 runs): 6 of 22 rows'
    /// cards were in the tree, two reads 100 ms apart agreed, and the reply listed folders only up to "Documents".
    fn list_filling(&self) -> bool {
        self.nodes.iter().enumerate().any(|(i, list)| {
            let Some(c) = list.collection else {
                return false;
            };
            // A table on a web page (Hacker News: 92 rows) is not scrollable itself and lists 4 children.
            if !list.flags.contains(NodeFlags::VISIBLE_TO_USER)
                || !list.actions.contains(Actions::SCROLL_DOWN)
                || c.rows < 2
            {
                return false;
            }
            let rows: Vec<Rect> = self
                .children(i)
                .map(|k| self.nodes[k].bounds)
                .filter(|b| b.h > 0.0)
                .collect();
            let Some(last) = rows
                .iter()
                .max_by(|a, b| (a.y + a.h).total_cmp(&(b.y + b.h)))
            else {
                return false;
            };
            let shown = rows.len() as u32;
            let gap = list.bounds.y + list.bounds.h - (last.y + last.h);
            shown < c.rows * c.cols.max(1) && gap > 2.0 * last.h
        })
    }

    /// The tree holds texts or buttons, and none of them is visible to the user yet. Chrome's first-run screen was in
    /// this state for about a second after its spinner went (API 37 emulator): its title and buttons fade in.
    fn nothing_shown_yet(&self) -> bool {
        let mut content = self
            .nodes
            .iter()
            .filter(|n| n.label.is_some() || n.value.is_some() || n.actions.contains(Actions::TAP))
            .peekable();
        content.peek().is_some() && content.all(|n| !n.flags.contains(NodeFlags::VISIBLE_TO_USER))
    }

    /// A web view has no children yet: its page has not reached the accessibility tree. Chrome shows an empty node
    /// named "Web View" until its page arrives (seen on a Honor X8, Android 13, for over 1.7 s after opening a link).
    pub fn web_view_pending(&self) -> bool {
        self.nodes.iter().enumerate().any(|(i, n)| {
            let placeholder = n.role == Role::WebView || n.label.as_deref() == Some("Web View");
            placeholder && !self.nodes.iter().any(|c| c.parent == Some(i))
        })
    }

    /// A web view none of whose descendants on the screen has a label or a value: its page has not reached the
    /// accessibility tree. On an iOS 26.5 Simulator the runner's first read after accessibility came on held the
    /// testbed page's web view with one unlabeled text view and four zero-size scroll indicators named `0 pages`, and
    /// the page 675 ms later (decision D277).
    pub fn web_view_unreadable(&self) -> bool {
        let named = |n: &RawNode| {
            n.bounds.w > 0.0
                && n.bounds.h > 0.0
                && [&n.label, &n.value]
                    .iter()
                    .any(|v| v.as_deref().is_some_and(|t| !t.is_empty()))
        };
        let within = |mut j: usize, ancestor: usize| {
            while let Some(p) = self.nodes[j].parent {
                if p == ancestor {
                    return true;
                }
                j = p;
            }
            false
        };
        self.nodes.iter().enumerate().any(|(i, n)| {
            n.role == Role::WebView
                && !self
                    .nodes
                    .iter()
                    .enumerate()
                    .any(|(j, c)| within(j, i) && named(c))
        })
    }

    /// A progress indicator that reports a range shows an amount (the Clock timer's track, 52 of 100), not a page on
    /// its way: Chrome's page bar and spinners report none, or an empty one.
    fn progress_visible(&self) -> bool {
        self.nodes.iter().any(|n| {
            n.role == Role::ProgressIndicator
                && n.flags.contains(NodeFlags::VISIBLE_TO_USER)
                && !n.shows_amount()
        })
    }

    /// Parses an Android agent `tree` reply. Bounds arrive in pixels and leave in points.
    pub fn from_android_json(json: &str, scale: Scale) -> Result<RawTree, ParseError> {
        let wire: WireTree = serde_json::from_str(json)?;
        Self::from_wire(wire, scale, Platform::Android)
    }

    /// `from_android_json` of a reply already read as JSON, without writing it out and reading it again.
    pub fn from_android_value(
        value: &serde_json::Value,
        scale: Scale,
    ) -> Result<RawTree, ParseError> {
        let wire = WireTree::deserialize(value)?;
        Self::from_wire(wire, scale, Platform::Android)
    }

    /// A line per window, for the trace: package, kind, layer, bounds, how many nodes were read in it, and its title
    /// where the device sent one.
    pub fn window_list(&self) -> Vec<String> {
        self.windows
            .iter()
            .map(|w| {
                let nodes = self.nodes.iter().filter(|n| n.window == w.id).count();
                let title = w.title.as_ref().map(|t| format!(" {t:?}"));
                format!(
                    "{} {} layer {} [{:.0},{:.0},{:.0},{:.0}] {nodes} nodes{}",
                    w.package.as_deref().unwrap_or("-"),
                    w.kind,
                    w.layer,
                    w.bounds.x,
                    w.bounds.y,
                    w.bounds.x + w.bounds.w,
                    w.bounds.y + w.bounds.h,
                    title.unwrap_or_default()
                )
            })
            .collect()
    }

    /// Parses a runner `snapshot` reply. Bounds are already points.
    pub fn from_ios_json(json: &str) -> Result<RawTree, ParseError> {
        let wire: WireTree = serde_json::from_str(json)?;
        Self::from_wire(wire, Scale { density: 1.0 }, Platform::Ios)
    }

    /// [`RawTree::from_ios_json`] for a reply already parsed, whose strings move into the tree.
    pub fn from_ios_value(value: serde_json::Value) -> Result<RawTree, ParseError> {
        let wire = WireTree::deserialize(value)?;
        Self::from_wire(wire, Scale { density: 1.0 }, Platform::Ios)
    }

    fn from_wire(wire: WireTree, scale: Scale, platform: Platform) -> Result<RawTree, ParseError> {
        let windows = wire
            .windows
            .into_iter()
            .map(|w| RawWindow {
                id: w.id,
                kind: w.kind,
                package: w.package,
                title: w.title,
                layer: w.layer,
                bounds: ltrb(w.bounds, scale),
            })
            .collect();
        let over = wire.nodes.over;
        let mut wire_nodes = wire.nodes.kept;
        // Compose puts a toggle's role description on a child of the node that is checkable and takes the tap.
        for i in 0..wire_nodes.len() {
            let Some(rd) = wire_nodes[i].rd.clone() else {
                continue;
            };
            if let Ok(p) = usize::try_from(wire_nodes[i].p)
                && p < i
                && wire_nodes[p].rd.is_none()
                && wire_nodes[p].f.contains('c')
            {
                wire_nodes[p].rd = Some(rd);
            }
        }
        let mut nodes: Vec<RawNode> = wire_nodes
            .into_iter()
            .enumerate()
            .map(|(i, n)| node(i, n, scale, platform))
            .collect::<Result<_, _>>()?;
        // RecyclerView attaches collection item info only to rows bound while an accessibility service was
        // connected, so rows created before the agent connected carry none: a text row of a list is a cell either way.
        for i in 0..nodes.len() {
            let in_list = nodes[i].parent.is_some_and(|p| nodes[p].role == Role::List);
            let pressable = nodes[i]
                .actions
                .intersects(Actions::TAP | Actions::LONG_PRESS);
            if in_list && !pressable && nodes[i].role == Role::Text {
                nodes[i].role = Role::Cell;
            }
        }
        Ok(RawTree {
            windows,
            nodes,
            status_bar: wire.bar.map(|b| b / scale.density),
            outside: Vec::new(),
            cut: wire.cut || over,
            unread: None,
            screen_off: false,
        })
    }

    pub fn children(&self, index: usize) -> impl Iterator<Item = usize> + '_ {
        self.nodes
            .iter()
            .enumerate()
            .skip(index + 1)
            .filter(move |(_, n)| n.parent == Some(index))
            .map(|(i, _)| i)
    }
}

fn ltrb(b: [f32; 4], scale: Scale) -> Rect {
    let d = scale.density;
    Rect {
        x: b[0] / d,
        y: b[1] / d,
        w: (b[2] - b[0]) / d,
        h: (b[3] - b[1]) / d,
    }
}

/// Bidi controls (U+200E, U+200F, U+202A to U+202E, U+2066 to U+2069) only steer how text is drawn; a weather widget
/// wraps its digits in them.
fn non_empty(s: Option<String>) -> Option<String> {
    let bidi = |c: char| matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
    s.map(|s| {
        if s.contains(bidi) {
            s.replace(bidi, "")
        } else {
            s
        }
    })
    .filter(|s| !s.is_empty())
}

/// The Play Store names a result card with its fields on separate lines; a reply line holds them with ` · `, the
/// separator hints already use. A field's text keeps its newlines: they are what `type` would have to reproduce.
/// Android's Clock spaces "8:30 AM" with U+200A and iOS spaces times with U+202F; agents search with a plain space.
fn one_line(s: String) -> String {
    let odd_space = |c: char| c.is_whitespace() && !matches!(c, ' ' | '\n' | '\r');
    let s = if s.contains(odd_space) {
        s.replace(odd_space, " ")
    } else {
        s
    };
    if !s.contains(['\n', '\r']) {
        return s;
    }
    s.split(['\n', '\r'])
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
}

fn node(
    index: usize,
    n: WireNode,
    scale: Scale,
    platform: Platform,
) -> Result<RawNode, ParseError> {
    let parent = match n.p {
        -1 => None,
        p if p >= 0 && (p as usize) < index => Some(p as usize),
        p => return Err(ParseError::BadParent { index, parent: p }),
    };
    let mut flags = NodeFlags::empty();
    for c in n.f.chars() {
        flags |= NodeFlags::from_letter(c).ok_or(ParseError::UnknownFlag(c))?;
    }
    // Compose's `horizontalScroll` has no collection: it names `scroll_right` beside `scroll_fwd`, as a column
    // names `scroll_down` (the testbed's row of tabs, API 37 emulator).
    let names = |axis: [&str; 2]| n.a.iter().any(|a| axis.contains(&a.as_str()));
    let horizontal = n.coll.is_some_and(|c| c.cols > c.rows)
        || names(["scroll_left", "scroll_right"]) && !names(["scroll_up", "scroll_down"]);
    let mut actions = Actions::empty();
    for a in &n.a {
        actions |= match a.as_str() {
            "tap" => Actions::TAP,
            "long_tap" => Actions::LONG_PRESS,
            "set_text" => Actions::EDIT,
            "scroll_up" => Actions::SCROLL_UP,
            "scroll_down" => Actions::SCROLL_DOWN,
            "scroll_left" => Actions::SCROLL_LEFT,
            "scroll_right" => Actions::SCROLL_RIGHT,
            "scroll_fwd" if horizontal => Actions::SCROLL_RIGHT,
            "scroll_fwd" => Actions::SCROLL_DOWN,
            "scroll_back" if horizontal => Actions::SCROLL_LEFT,
            "scroll_back" => Actions::SCROLL_UP,
            other => return Err(ParseError::UnknownAction(other.to_string())),
        };
    }

    let mut role = match platform {
        Platform::Android => Role::from_android_class(&n.cls),
        Platform::Ios => Role::from_xcui(&n.cls),
    };
    if role == Role::Other && n.coll.is_some_and(|c| c.rows > 0 || c.cols > 0) {
        role = Role::List;
    }
    let pressable = actions.intersects(Actions::TAP | Actions::LONG_PRESS);
    if n.item.is_some() && !pressable && matches!(role, Role::Text | Role::Other) {
        role = Role::Cell;
    }
    if flags.contains(NodeFlags::PASSWORD) && matches!(role, Role::TextField | Role::Other) {
        role = Role::SecureField;
    }
    if flags.contains(NodeFlags::HEADING) && matches!(role, Role::Text | Role::Other) {
        role = Role::Heading;
    }
    if role == Role::Other
        && let Some(r) = n.rd.as_deref().and_then(Role::from_role_description)
    {
        role = r;
    }
    // A SeekBar names `scroll_fwd` and `scroll_back` for a step of its value; nothing in it scrolls.
    if role == Role::Slider {
        actions.remove(Actions::SCROLL);
    }

    let text = non_empty(n.text);
    let desc = non_empty(n.desc);
    let state = non_empty(n.sd);
    let range_text = n.range.map(|r| r.display());
    let (label, value) = match platform {
        Platform::Android => {
            let editable = flags.contains(NodeFlags::EDITABLE);
            let shows_hint = flags.contains(NodeFlags::SHOWING_HINT);
            let label = desc.or_else(|| text.clone().filter(|_| !editable));
            let field_text = text.filter(|_| editable && !shows_hint);
            let value = if editable {
                field_text
            } else {
                state.or(range_text)
            };
            (label, value)
        }
        Platform::Ios => (text.or(desc), state.or(range_text)),
    };
    let (value, cut) = match value {
        Some(v) if platform == Platform::Ios && v.encode_utf16().count() == IOS_VALUE_UNITS => {
            let kept = v.strip_suffix(char::REPLACEMENT_CHARACTER).unwrap_or(&v);
            (Some(format!("{kept}…")), true)
        }
        value => (value, false),
    };
    flags.set(NodeFlags::CUT_VALUE, cut);
    // Flutter's Slider says its value only in its description (`30%`, Flutter 3.50 on API 37).
    let (label, value) = match (label, value) {
        (Some(l), None) if role == Role::Slider && amount(&l) => (None, Some(l)),
        other => other,
    };

    let label = label.map(one_line).filter(|s| !s.is_empty());
    Ok(RawNode {
        parent,
        window: n.w,
        resource_id: non_empty(n.id),
        class: n.cls,
        role,
        label,
        value,
        hint: non_empty(n.hint).map(one_line).filter(|s| !s.is_empty()),
        bounds: ltrb(n.b, scale),
        own_width: n.ow.map(|w| w / scale.density),
        flags,
        actions,
        range: n.range,
        collection: n.coll,
        item: n.item,
        source_id: non_empty(n.n),
        drawing: (platform == Platform::Android).then_some(n.z),
    })
}

/// The UTF-16 units iOS gives of an element's value. Seen on the iOS 26.5 Simulator, through the accessibility
/// translator and through XCTest: a longer value arrives cut there with nothing to say so, while a label arrives
/// whole (decision D802). A value of exactly this length is taken for cut: without the mark, the part of a secret
/// before the cut passes every mask.
pub const IOS_VALUE_UNITS: usize = 512;

fn amount(text: &str) -> bool {
    let t = text.trim();
    t.strip_suffix('%')
        .unwrap_or(t)
        .trim()
        .parse::<f32>()
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::element::{Actions, ElementState, Role};
    use crate::geometry::{Rect, Scale};

    const FIXTURE: &str = include_str!("../tests/fixtures/android/handmade_settings.json");

    fn settings() -> RawTree {
        RawTree::from_android_json(FIXTURE, Scale { density: 3.0 }).unwrap()
    }

    #[test]
    fn a_reply_read_as_json_parses_as_its_text_does() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/android");
        let mut count = 0;
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|e| e != "json") {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            let value: serde_json::Value = serde_json::from_str(&text).unwrap();
            let scale = Scale { density: 2.625 };
            let (a, b) = (
                RawTree::from_android_json(&text, scale).map_err(|e| e.to_string()),
                RawTree::from_android_value(&value, scale).map_err(|e| e.to_string()),
            );
            assert_eq!(a, b, "{}", path.display());
            count += 1;
        }
        assert!(count >= 20, "{count} fixtures");
    }

    /// The runner's first read of the testbed's web tab after accessibility came on, and the page 675 ms later
    /// (decision D277).
    #[test]
    fn a_web_view_with_nothing_readable_in_it_is_unreadable_until_its_page_arrives() {
        let tree = |inside: &str| {
            RawTree::from_ios_json(&format!(
                r#"{{"app":{{"bundle_id":"a.b","pid":1}},"nodes":[
                {{"p":-1,"cls":"XCUIElementTypeApplication","b":[0,0,402,874],"f":"vVe"}},
                {{"p":0,"cls":"XCUIElementTypeWebView","b":[0,62,402,792],"f":"vVe"}}{inside},
                {{"p":0,"cls":"XCUIElementTypeButton","text":"Taps","b":[0,796,44,840],"f":"vVe","a":["tap"]}}]}}"#
            ))
            .unwrap()
        };
        let field = r#",{"p":1,"cls":"XCUIElementTypeTextView","b":[0,62,402,792],"f":"vVeE","a":["tap"]},
            {"p":1,"cls":"XCUIElementTypeOther","text":"0 pages","b":[0,0,0,0],"f":"e"}"#;
        assert!(tree(field).web_view_unreadable());
        let page = r#",{"p":1,"cls":"XCUIElementTypeTextField","text":"Name","b":[16,120,386,160],"f":"vVe"}"#;
        assert!(!tree(page).web_view_unreadable());
        assert!(tree("").web_view_unreadable());
    }

    #[test]
    fn a_tree_over_the_node_limit_keeps_the_first_nodes_and_is_marked_cut() {
        let tree = |n: usize| {
            let children: String = (1..n)
                .map(|i| format!(r#",{{"p":0,"cls":"android.widget.Button","text":"b{i}","b":[0,0,10,10],"f":"vV"}}"#))
                .collect();
            format!(
                r#"{{"nodes":[{{"p":-1,"cls":"android.widget.FrameLayout","b":[0,0,10,10],"f":"vV"}}{children}]}}"#
            )
        };
        let whole = RawTree::from_android_json(&tree(MAX_NODES), Scale { density: 1.0 }).unwrap();
        assert_eq!((whole.nodes.len(), whole.cut), (MAX_NODES, false));
        let big =
            RawTree::from_android_json(&tree(MAX_NODES + 500), Scale { density: 1.0 }).unwrap();
        assert_eq!((big.nodes.len(), big.cut), (MAX_NODES, true));
        assert_eq!(
            big.nodes[MAX_NODES - 1].label.as_deref(),
            Some(&*format!("b{}", MAX_NODES - 1))
        );
        let value: serde_json::Value = serde_json::from_str(&tree(MAX_NODES + 1)).unwrap();
        let big = RawTree::from_android_value(&value, Scale { density: 1.0 }).unwrap();
        assert_eq!((big.nodes.len(), big.cut), (MAX_NODES, true));
    }

    #[test]
    fn an_ios_value_of_512_utf16_units_is_marked_as_cut() {
        let read = |value: &str| {
            let tree = RawTree::from_ios_json(&format!(
                r#"{{"nodes":[{{"p":-1,"cls":"XCUIElementTypeTextField","text":"Note","sd":{},"b":[0,0,100,40],"f":"vVeE"}}]}}"#,
                serde_json::json!(value)
            ))
            .unwrap();
            let node = tree.nodes[0].clone();
            let element = crate::prune::prune(&tree)[0].state;
            assert_eq!(
                node.flags.contains(NodeFlags::CUT_VALUE),
                element.contains(ElementState::CUT)
            );
            (
                node.value.unwrap(),
                node.flags.contains(NodeFlags::CUT_VALUE),
            )
        };
        let a = |n: usize| "a".repeat(n);
        assert_eq!(read(&a(511)), (a(511), false));
        assert_eq!(read(&a(512)), (format!("{}…", a(512)), true));
        let pair = format!("{}\u{1f600}", a(510));
        assert_eq!(read(&pair), (format!("{pair}…"), true));
        let halved = format!("{}\u{fffd}", a(511));
        assert_eq!(read(&halved), (format!("{}…", a(511)), true));
        // Seen on the iOS 26.5 Simulator through the translator: an emoji lying across units 511 and 512 came whole.
        assert_eq!(read(&a(618)), (a(618), false));
        let android = RawTree::from_android_json(
            &format!(
                r#"{{"windows":[],"nodes":[{{"p":-1,"w":1,"cls":"android.widget.EditText","text":"{}","b":[0,0,100,40],"f":"vVeE"}}]}}"#,
                a(512)
            ),
            Scale { density: 1.0 },
        )
        .unwrap();
        assert_eq!(android.nodes[0].value, Some(a(512)));
    }

    #[test]
    fn the_status_bar_the_agent_left_out_is_kept_as_its_bottom_edge_in_points() {
        let tree = |bar: &str| {
            let json = format!(r#"{{"windows":[]{bar},"nodes":[]}}"#);
            RawTree::from_android_json(&json, Scale { density: 2.5 })
                .unwrap()
                .status_bar
        };
        assert_eq!(tree(r#","bar":130"#), Some(52.0));
        assert_eq!(tree(""), None);
    }

    #[test]
    fn a_progress_bar_that_shows_an_amount_is_not_loading_and_a_spinner_is() {
        let with = |range: &str| {
            let json = format!(
                r#"{{"windows":[],"nodes":[{{"p":-1,"w":1,"cls":"android.widget.ProgressBar","b":[0,0,100,100],"f":"vVe"{range}}}]}}"#
            );
            RawTree::from_android_json(&json, Scale { density: 1.0 })
                .unwrap()
                .loading()
        };
        assert!(with(""), "Chrome's page bar has no range");
        assert!(
            with(r#","range":{"cur":0,"max":0,"min":0,"type":"float"}"#),
            "a spinner"
        );
        assert!(
            !with(r#","range":{"cur":52,"max":100,"min":0,"type":"int"}"#),
            "the Clock timer's track"
        );
    }

    #[test]
    fn a_screen_whose_texts_and_buttons_are_all_still_invisible_is_loading() {
        let with = |flags: &str| {
            let json = format!(
                r#"{{"windows":[],"nodes":[
                {{"p":-1,"w":1,"cls":"androidx.recyclerview.widget.RecyclerView","b":[0,0,360,800],"f":"vVeS","a":["scroll_fwd"]}},
                {{"p":0,"w":1,"cls":"android.widget.TextView","text":"Make Chrome your own","b":[0,100,360,160],"f":"ve"}},
                {{"p":0,"w":1,"cls":"android.widget.Button","text":"Stay signed out","b":[0,200,360,260],"f":"{flags}","a":["tap"]}}]}}"#
            );
            RawTree::from_android_json(&json, Scale { density: 1.0 })
                .unwrap()
                .loading()
        };
        assert!(with("ve"));
        assert!(!with("vVe"), "one visible button is a screen to act on");
    }

    #[test]
    fn a_list_with_more_rows_than_it_shows_and_empty_space_below_them_is_loading() {
        let with = |rows: u32, cards: u32| {
            let mut nodes = vec![format!(
                r#"{{"p":-1,"w":1,"cls":"android.widget.GridView","b":[0,142,1080,2424],"f":"vVeS","a":["scroll_fwd"],"coll":{{"rows":{rows},"cols":2}}}}"#
            )];
            for k in 0..cards {
                let (x, y) = (64 + 487 * (k % 2), 689 + 149 * (k / 2));
                nodes.push(format!(
                    r#"{{"p":0,"w":1,"cls":"androidx.cardview.widget.CardView","b":[{x},{y},{},{}],"f":"vVe","a":["tap"]}}"#,
                    x + 465,
                    y + 127
                ));
            }
            let json = format!(r#"{{"windows":[],"nodes":[{}]}}"#, nodes.join(","));
            RawTree::from_android_json(&json, Scale { density: 1.0 })
                .unwrap()
                .loading()
        };
        assert!(
            with(22, 6),
            "6 cards of 44, and 1,310 px of nothing below them"
        );
        assert!(!with(22, 24), "the cards reach the bottom of the list");
        assert!(!with(3, 6), "a short list that shows every row");
        let table = RawTree::from_android_json(
            include_str!("../tests/fixtures/android/hn_front_page.json"),
            Scale { density: 2.625 },
        )
        .unwrap();
        assert!(!table.loading(), "a web table");
    }

    #[test]
    fn a_node_whose_class_the_platform_did_not_report_is_still_read() {
        let json = r#"{"windows":[],"nodes":[
            {"p":-1,"w":1,"b":[0,0,360,800],"f":"vVe"},
            {"p":0,"w":1,"cls":"android.widget.Button","text":"Settings","b":[0,100,360,160],"f":"vVe","a":["tap"]}]}"#;
        let t = RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap();
        assert_eq!(t.nodes[0].role, Role::Other);
        assert_eq!(t.nodes[1].label.as_deref(), Some("Settings"));
    }

    #[test]
    fn a_compose_view_with_a_role_description_takes_that_role() {
        let json = r#"{"windows":[],"nodes":[
            {"p":-1,"w":1,"cls":"android.view.View","id":"compose_switch","sd":"Off","b":[0,437,137,563],"f":"vVce","a":["tap"]},
            {"p":0,"w":1,"cls":"android.view.View","rd":"Switch","b":[0,458,137,542],"f":"vVe"},
            {"p":-1,"w":1,"cls":"android.view.View","id":"plain","b":[0,0,10,10],"f":"vVe","a":["tap"]}
        ]}"#;
        let t = RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap();
        assert_eq!(t.nodes[0].role, Role::Switch);
        assert_eq!(t.nodes[0].value.as_deref(), Some("Off"));
        assert_eq!(t.nodes[2].role, Role::Other);
    }

    #[test]
    fn a_flutter_slider_shows_the_share_its_description_says() {
        let tree = RawTree::from_android_json(
            r#"{"windows":[],"nodes":[
            {"p":-1,"w":1,"cls":"android.widget.SeekBar","desc":"30%","b":[305,909,431,1035],"f":"vVe","a":["tap","scroll_fwd","scroll_back"]},
            {"p":-1,"w":1,"cls":"android.widget.SeekBar","desc":"Volume","b":[0,0,360,50],"f":"vVe"},
            {"p":-1,"w":1,"cls":"android.widget.SeekBar","desc":"Volume","sd":"30%","b":[0,60,360,110],"f":"vVe"}
            ]}"#,
            Scale { density: 1.0 },
        )
        .unwrap();
        let said = |i: usize| {
            (
                tree.nodes[i].label.as_deref(),
                tree.nodes[i].value.as_deref(),
            )
        };
        assert_eq!(said(0), (None, Some("30%")));
        assert_eq!(said(1), (Some("Volume"), None));
        assert_eq!(said(2), (Some("Volume"), Some("30%")));
    }

    #[test]
    fn an_editable_field_shows_its_text_and_not_its_state_description() {
        let json = r#"{"windows":[],"nodes":[
            {"p":-1,"w":1,"cls":"android.widget.EditText","text":"","sd":"Empty","b":[0,0,360,50],"f":"vVeEF"},
            {"p":-1,"w":1,"cls":"android.widget.EditText","text":"Empty","sd":"Empty","b":[0,60,360,110],"f":"vVeE"},
            {"p":-1,"w":1,"cls":"android.widget.EditText","text":"Search","sd":"Empty","b":[0,120,360,170],"f":"vVeEh"},
            {"p":-1,"w":1,"cls":"android.widget.Switch","sd":"Empty","b":[0,180,360,230],"f":"vVce"}
        ]}"#;
        let t = RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap();
        let values: Vec<_> = t.nodes.iter().map(|n| n.value.as_deref()).collect();
        assert_eq!(values, [None, Some("Empty"), None, Some("Empty")]);
    }

    #[test]
    fn parses_handmade_settings() {
        let t = settings();
        assert_eq!(t.nodes.len(), 18);
        assert_eq!(t.windows.len(), 1);
        let w = &t.windows[0];
        assert_eq!(
            (w.id, w.kind.as_str(), w.package.as_deref(), w.layer),
            (12, "application", Some("com.android.settings"), 0)
        );
        assert_eq!(
            w.bounds,
            Rect {
                x: 0.0,
                y: 0.0,
                w: 360.0,
                h: 800.0
            }
        );

        let parents: Vec<Option<usize>> = t.nodes.iter().map(|n| n.parent).collect();
        assert_eq!(
            parents,
            [
                None,
                Some(0),
                Some(0),
                Some(0),
                Some(3),
                Some(4),
                Some(4),
                Some(3),
                Some(7),
                Some(7),
                Some(3),
                Some(10),
                Some(10),
                Some(3),
                Some(13),
                Some(13),
                Some(13),
                Some(0)
            ]
            .to_vec()
        );
        assert_eq!(t.children(3).collect::<Vec<_>>(), [4, 7, 10, 13]);
    }

    #[test]
    fn decodes_every_key() {
        let t = settings();
        let heading = &t.nodes[1];
        assert_eq!(heading.role, Role::Heading);
        assert_eq!(heading.label.as_deref(), Some("Settings"));
        assert!(
            heading
                .flags
                .contains(NodeFlags::HEADING | NodeFlags::VISIBLE_TO_USER)
        );

        let search = &t.nodes[2];
        assert_eq!(search.role, Role::SearchField);
        assert_eq!(
            search.resource_id.as_deref(),
            Some("com.android.settings:id/search_src_text")
        );
        assert_eq!(search.label, None, "text shown as hint is not a label");
        assert_eq!(search.value, None);
        assert_eq!(search.hint.as_deref(), Some("Search settings"));
        assert_eq!(search.actions, Actions::TAP | Actions::EDIT);
        assert!(
            search
                .flags
                .contains(NodeFlags::EDITABLE | NodeFlags::SHOWING_HINT)
        );

        let list = &t.nodes[3];
        assert_eq!(list.role, Role::List);
        assert_eq!(list.class, "androidx.recyclerview.widget.RecyclerView");
        assert_eq!(list.actions, Actions::SCROLL_DOWN);
        assert_eq!(list.collection, Some(Collection { rows: 12, cols: 1 }));
        assert_eq!(
            list.bounds,
            Rect {
                x: 0.0,
                y: 144.0,
                w: 360.0,
                h: 576.0
            }
        );
        assert_eq!(list.window, 12);
        assert_eq!(list.source_id.as_deref(), Some("103"));

        let row = &t.nodes[13];
        assert_eq!(row.role, Role::Other);
        assert_eq!(row.label, None);
        assert_eq!(row.actions, Actions::TAP | Actions::LONG_PRESS);
        assert_eq!(row.item, Some(ItemPos { row: 3, col: 0 }));

        let switch = &t.nodes[16];
        assert_eq!(switch.role, Role::Switch);
        assert_eq!(switch.label.as_deref(), Some("Dark theme"));
        assert_eq!(switch.value.as_deref(), Some("On"));
        assert!(
            switch
                .flags
                .contains(NodeFlags::CHECKABLE | NodeFlags::CHECKED | NodeFlags::ENABLED)
        );

        let slider = &t.nodes[17];
        assert_eq!(slider.role, Role::Slider);
        assert_eq!(slider.value.as_deref(), Some("64%"));
        assert_eq!(
            slider.range,
            Some(Range {
                min: 0.0,
                max: 100.0,
                cur: 64.0,
                kind: RangeKind::Percent
            })
        );
        assert_eq!(slider.actions, Actions::empty());
        assert!(slider.flags.contains(NodeFlags::FOCUSED));
    }

    #[test]
    fn decodes_every_flag_letter() {
        let json = r#"{"windows":[],"nodes":[{"p":-1,"w":1,"cls":"android.widget.EditText","b":[0,0,10,10],"f":"vVcCeEFsPSHXxh"}]}"#;
        let t = RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap();
        assert_eq!(t.nodes[0].flags, NodeFlags::all() - NodeFlags::CUT_VALUE);
        assert_eq!(t.nodes[0].role, Role::SecureField);
    }

    #[test]
    fn unknown_flag_letter_is_an_error_naming_it() {
        let json = r#"{"windows":[],"nodes":[{"p":-1,"w":1,"cls":"x","b":[0,0,1,1],"f":"vZ"}]}"#;
        let err = RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap_err();
        assert!(matches!(err, ParseError::UnknownFlag('Z')), "{err:?}");
        assert!(err.to_string().contains("'Z'"));
    }

    #[test]
    fn unknown_action_is_an_error_naming_it() {
        let json = r#"{"windows":[],"nodes":[{"p":-1,"w":1,"cls":"x","b":[0,0,1,1],"a":["fly"]}]}"#;
        let err = RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap_err();
        assert!(err.to_string().contains("fly"));
    }

    #[test]
    fn parent_after_child_is_an_error() {
        let json = r#"{"windows":[],"nodes":[{"p":1,"w":1,"cls":"x","b":[0,0,1,1]},{"p":-1,"w":1,"cls":"x","b":[0,0,1,1]}]}"#;
        let err = RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap_err();
        assert!(
            matches!(
                err,
                ParseError::BadParent {
                    index: 0,
                    parent: 1
                }
            ),
            "{err:?}"
        );
    }

    #[test]
    fn bidi_marks_are_not_part_of_a_label() {
        let json = r#"{"windows":[],"nodes":[{"p":-1,"w":1,"cls":"android.widget.TextView","text":"\u202a6\u202cCelsius","desc":"\u200e\u2066","b":[0,0,1,1],"f":"vVe"}]}"#;
        let t = RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap();
        assert_eq!(t.nodes[0].label.as_deref(), Some("6Celsius"));
    }

    #[test]
    fn a_label_spaces_with_plain_spaces_and_a_field_keeps_its_own() {
        let json = r#"{"windows":[],"nodes":[
            {"p":-1,"w":1,"cls":"android.widget.TextView","text":"8:30\u200aAM\u00a0\u202fdaily","b":[0,0,1,1],"f":"vVe"},
            {"p":-1,"w":1,"cls":"android.widget.EditText","text":"6:45\u202fPM ","b":[0,0,1,1],"f":"vVeE"}
        ]}"#;
        let t = RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap();
        assert_eq!(t.nodes[0].label.as_deref(), Some("8:30 AM  daily"));
        assert_eq!(t.nodes[1].value.as_deref(), Some("6:45\u{202f}PM "));
    }

    #[test]
    fn a_label_on_several_lines_is_one_line_and_a_field_keeps_its_newlines() {
        let json = r#"{"windows":[],"nodes":[
            {"p":-1,"w":1,"cls":"android.view.View","desc":"Wikipedia\nWikimedia Foundation\n\nStar rating: 4.0\n","b":[0,0,1,1],"f":"vVe"},
            {"p":-1,"w":1,"cls":"android.widget.EditText","text":"Dear Sam,\nThanks","b":[0,0,1,1],"f":"vVeE"}
        ]}"#;
        let t = RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap();
        assert_eq!(
            t.nodes[0].label.as_deref(),
            Some("Wikipedia · Wikimedia Foundation · Star rating: 4.0")
        );
        assert_eq!(t.nodes[1].value.as_deref(), Some("Dear Sam,\nThanks"));
    }

    #[test]
    fn compose_lazy_list_with_collection_info_is_a_list() {
        let json = r#"{"windows":[],"nodes":[{"p":-1,"w":1,"cls":"android.view.View","b":[0,0,1,1],"f":"vVeS","a":["scroll_down","scroll_fwd"],"coll":{"rows":31,"cols":1}},{"p":0,"w":1,"cls":"android.view.View","b":[0,0,1,1],"f":"vVe","a":["tap"]}]}"#;
        let t = RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap();
        assert_eq!(t.nodes[0].role, Role::List);
        assert_eq!(t.nodes[1].role, Role::Other);
    }

    #[test]
    fn horizontal_collection_maps_forward_to_right() {
        let json = r#"{"windows":[],"nodes":[{"p":-1,"w":1,"cls":"androidx.recyclerview.widget.RecyclerView","b":[0,0,1,1],"a":["scroll_fwd"],"coll":{"rows":1,"cols":8}}]}"#;
        let t = RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap();
        assert_eq!(t.nodes[0].actions, Actions::SCROLL_RIGHT);
    }

    #[test]
    fn forward_on_a_node_that_names_only_sideways_scrolls_is_right() {
        let node = |actions: &str| {
            let json = format!(
                r#"{{"windows":[],"nodes":[{{"p":-1,"w":1,"cls":"android.view.View","b":[0,0,1,1],"f":"vVeS","a":[{actions}]}}]}}"#
            );
            RawTree::from_android_json(&json, Scale { density: 1.0 })
                .unwrap()
                .nodes[0]
                .actions
        };
        assert_eq!(
            node(r#""scroll_fwd","scroll_right""#),
            Actions::SCROLL_RIGHT
        );
        assert_eq!(
            node(r#""scroll_back","scroll_fwd","scroll_left","scroll_right""#),
            Actions::SCROLL_LEFT | Actions::SCROLL_RIGHT
        );
        assert_eq!(node(r#""scroll_down","scroll_fwd""#), Actions::SCROLL_DOWN);
        assert_eq!(
            node(r#""scroll_down","scroll_fwd","scroll_right""#),
            Actions::SCROLL_DOWN | Actions::SCROLL_RIGHT
        );
    }

    #[test]
    fn ios_snapshot_uses_points_and_xcui_roles() {
        let json = r#"{"app":{"bundle_id":"com.apple.Preferences","pid":7},"nodes":[
            {"p":-1,"cls":"XCUIElementTypeApplication","text":"Settings","b":[0,0,393,852],"f":"vVe"},
            {"p":0,"cls":"XCUIElementTypeSwitch","text":"Airplane Mode","sd":"0","id":"airplane","b":[16,200,377,244],"f":"vVec","a":["tap"]}
        ]}"#;
        let t = RawTree::from_ios_json(json).unwrap();
        assert_eq!(t.nodes[1].role, Role::Switch);
        assert_eq!(t.nodes[1].label.as_deref(), Some("Airplane Mode"));
        assert_eq!(t.nodes[1].value.as_deref(), Some("0"));
        assert_eq!(t.nodes[1].resource_id.as_deref(), Some("airplane"));
        assert_eq!(
            t.nodes[1].bounds,
            Rect {
                x: 16.0,
                y: 200.0,
                w: 361.0,
                h: 44.0
            }
        );
        assert_eq!(t.nodes[1].source_id, None);
    }

    #[test]
    fn an_ios_tree_read_from_a_parsed_value_is_the_tree_read_from_its_text() {
        let fixtures = [
            include_str!("../tests/fixtures/ios/safari_form.json"),
            include_str!("../tests/fixtures/ios/safari_hn.json"),
            include_str!("../tests/fixtures/ios/settings_autolock_ios27.json"),
            include_str!("../tests/fixtures/ios/testbed_form.json"),
            include_str!("../tests/fixtures/ios/testbed_main.json"),
            r#"{"nodes":[{"p":-1,"cls":"XCUIElementTypeButton","text":"x","b":[0.1,20.333,44.5,10.75],"f":"vVe"}]}"#,
        ];
        for json in fixtures {
            let value: serde_json::Value = serde_json::from_str(json).unwrap();
            assert_eq!(
                RawTree::from_ios_value(value).unwrap(),
                RawTree::from_ios_json(json).unwrap()
            );
        }
        let bad = serde_json::json!({"nodes": [{"p": 3, "b": [0, 0, 1, 1]}]});
        assert!(matches!(
            RawTree::from_ios_value(bad),
            Err(ParseError::BadParent { .. })
        ));
        assert!(RawTree::from_ios_value(serde_json::json!({"nodes": 7})).is_err());
    }
}
