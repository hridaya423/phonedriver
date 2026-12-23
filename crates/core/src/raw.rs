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
    /// The page in front is still being moved into place: Android does not list its window yet (decision D1364), or a
    /// Simulator still lists the page under it (decision D1368).
    pub arriving: bool,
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

impl RawNode {
    /// The same view in the same state, wherever it is and whatever holds it.
    pub fn says_the_same(&self, other: &RawNode) -> bool {
        let RawNode {
            parent: _,
            bounds: _,
            own_width: _,
            window,
            resource_id,
            class,
            role,
            label,
            value,
            hint,
            flags,
            actions,
            range,
            collection,
            item,
            source_id,
            drawing,
        } = self;
        *window == other.window
            && *role == other.role
            && *flags == other.flags
            && *actions == other.actions
            && *label == other.label
            && *value == other.value
            && *hint == other.hint
            && *class == other.class
            && *resource_id == other.resource_id
            && *range == other.range
            && *collection == other.collection
            && *item == other.item
            && *source_id == other.source_id
            && *drawing == other.drawing
    }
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
    #[serde(default)]
    arriving: bool,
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

    /// The tree with every window that is sliding in or out where it comes to rest: a window whose root covers the
    /// screen's size rests at the origin, and the platform reports all of its nodes moved by one offset until then
    /// (decision D1362). `None` when nothing is sliding.
    pub fn at_rest(&self) -> Option<RawTree> {
        let (w, h) = self
            .windows
            .iter()
            .fold((0.0f32, 0.0f32), |(w, h), window| {
                (w.max(window.bounds.w), h.max(window.bounds.h))
            });
        let off: Vec<(i32, f32, f32)> = self
            .nodes
            .iter()
            .filter(|n| n.parent.is_none())
            .filter(|n| (n.bounds.w - w).abs() <= 1.0 && (n.bounds.h - h).abs() <= 1.0)
            .filter(|n| n.bounds.x.abs() > 1.0 || n.bounds.y.abs() > 1.0)
            .map(|n| (n.window, n.bounds.x, n.bounds.y))
            .collect();
        if off.is_empty() {
            return None;
        }
        let mut tree = self.clone();
        let within =
            |r: Rect| r.x >= -1.0 && r.y >= -1.0 && r.x + r.w <= w + 1.0 && r.y + r.h <= h + 1.0;
        for &(id, x, y) in &off {
            // The parts of a tree are read one after the other, so a page can land between its root and its rows.
            let back = |r: &mut Rect| {
                let landed = Rect {
                    x: r.x - x,
                    y: r.y - y,
                    ..*r
                };
                if within(landed) || !within(*r) {
                    *r = landed;
                }
            };
            tree.nodes
                .iter_mut()
                .filter(|n| n.window == id)
                .for_each(|n| back(&mut n.bounds));
        }
        Some(tree)
    }

    /// A window is still on its way to where it rests, and Android may not give it a touch.
    pub fn moving_in(&self) -> bool {
        self.arriving || self.at_rest().is_some()
    }

    /// The same content in the same places, to within a point: a sliding window's edges are rounded as it moves.
    pub fn agrees(&self, other: &RawTree) -> bool {
        self.agrees_within(other, |_| 1.0)
    }

    /// The same content, each node in the same place to within the points `slack` gives it.
    pub fn agrees_within(&self, other: &RawTree, slack: impl Fn(usize) -> f32) -> bool {
        let near = |a: Rect, b: Rect, by: f32| {
            [(a.x, b.x), (a.y, b.y), (a.w, b.w), (a.h, b.h)]
                .iter()
                .all(|(a, b)| (a - b).abs() <= by)
        };
        self.windows.len() == other.windows.len()
            && self
                .windows
                .iter()
                .zip(&other.windows)
                .all(|(a, b)| a.id == b.id && a.kind == b.kind)
            && self.nodes.len() == other.nodes.len()
            && self
                .nodes
                .iter()
                .zip(&other.nodes)
                .enumerate()
                .all(|(i, (a, b))| {
                    near(a.bounds, b.bounds, slack(i)) && a.parent == b.parent && a.says_the_same(b)
                })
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
        let arriving = wire.windows.iter().any(|w| w.arriving);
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
            arriving,
        })
    }

    /// Takes these nodes out, and all they hold.
    pub fn remove(&mut self, roots: &[usize]) {
        let mut place: Vec<Option<usize>> = Vec::with_capacity(self.nodes.len());
        let mut kept = 0;
        for (i, n) in self.nodes.iter_mut().enumerate() {
            let parent = n.parent.map(|p| place[p]);
            let goes = roots.contains(&i) || parent == Some(None);
            place.push((!goes).then_some(kept));
            if !goes {
                n.parent = parent.flatten();
                kept += 1;
            }
        }
        let mut stay = place.iter();
        self.nodes
            .retain(|_| stay.next().is_some_and(Option::is_some));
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
    use crate::element::Role;
    use crate::geometry::{Rect, Scale};

    const FIXTURE: &str = include_str!("../tests/fixtures/android/handmade_settings.json");

    fn settings() -> RawTree {
        RawTree::from_android_json(FIXTURE, Scale { density: 3.0 }).unwrap()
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
    fn a_page_that_slides_in_reads_as_it_will_rest_and_a_window_smaller_than_the_screen_stays_where_it_is()
     {
        let rest = settings();
        let slid = |by: f32| {
            let mut tree = rest.clone();
            tree.nodes.iter_mut().for_each(|n| n.bounds.x += by);
            tree
        };
        assert_eq!(rest.at_rest(), None);
        for by in [360.0, -89.67] {
            let landed = slid(by).at_rest().expect("it slides");
            assert!(landed.agrees(&rest) && !slid(by).agrees(&rest), "{by}");
        }
        let mut landing = slid(360.0);
        landing.nodes[1..].clone_from_slice(&rest.nodes[1..]);
        let landed = landing.at_rest().expect("its root is still away");
        assert!(landed.agrees(&rest), "the rows were read after it landed");
        let mut dialog = slid(40.0);
        dialog.nodes[0].bounds.h -= 200.0;
        assert_eq!(dialog.at_rest(), None);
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
}
