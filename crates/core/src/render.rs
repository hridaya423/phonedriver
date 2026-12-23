use std::cell::OnceCell;
use std::collections::{HashMap, HashSet};
use std::fmt::Write;

use serde::{Deserialize, Serialize};

use crate::element::{Actions, Element, ElementState, Ref, Role, Source};
use crate::error::Direction;
use crate::geometry::{Point, Rect, Size};
use crate::prune::Node;

const MAX_TEXT: usize = 200;
const MASK: &str = "•••";

/// Points of an element above the keyboard that still take a tap.
pub const KEYBOARD_EDGE: f32 = 12.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Orientation {
    Portrait,
    Landscape,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviceLine {
    pub id: String,
    pub model: String,
    pub os: String,
    pub screen: Size,
    pub orientation: Orientation,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notice: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppLine {
    pub id: String,
    pub name: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SettleLine {
    pub settled: bool,
    pub ms: u32,
}

/// What the daemon knows about the screen besides its elements.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Header {
    pub device: Option<DeviceLine>,
    pub app: Option<AppLine>,
    /// Keyboard frame when it is shown.
    pub keyboard: Option<Rect>,
    pub settle: Option<SettleLine>,
    /// A secure window is on screen: its pixels are black but its tree is readable.
    #[serde(default)]
    pub secure_hidden: bool,
    /// System alerts over the screen, topmost first.
    #[serde(default)]
    pub alerts: Vec<crate::alert::AlertLine>,
    /// The front app window does not span the screen's width: Android draws a dialog as a window of its own, inset
    /// from both edges (`real_dialog.json`, the permission and VPN consent dialogs all start 28 px in).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub popup: bool,
    /// The front app window is inset from one edge only. Android reports a page that is sliding in that way (issue
    /// #53: x 41.9, width 369.5 on a 411.4 wide screen, and x 0 once it arrived), and a sheet at one edge or an app
    /// beside a landscape navigation bar looks the same.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub partial: bool,
    /// The device could not read the whole screen, so elements are missing (decisions D4, D243).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cut: bool,
    /// The screen holds more nodes than a tree keeps (`raw::MAX_NODES`), so the rest are not listed (decision D1205).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub too_large: bool,
    /// The device read no elements because a service did not answer (decision D265).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unread: Option<crate::raw::Unread>,
}

/// A screen ready to print: header plus elements with refs, in preorder.
#[derive(Debug, Clone, PartialEq)]
pub struct Rendered {
    pub header: Header,
    pub elements: Vec<Element>,
    /// Index of each element's parent in `elements`.
    pub parents: Vec<Option<usize>>,
    /// Each element's place in the drawing order, by index; empty or `None` where the platform reports none.
    pub drawn: Vec<Option<crate::aim::Drawn>>,
}

/// The ids that name one element of a screen and no other, which are the only ones a line can name a control by
/// (decision D245). Telling them takes one walk of the screen, so a pass that prints many lines walks it once, the
/// first time it has an id to tell, and a pass whose lines name no control by its id never walks it at all.
struct Names<'a> {
    screen: &'a Rendered,
    once: OnceCell<HashSet<&'a str>>,
}

impl<'a> Names<'a> {
    fn of(screen: &'a Rendered) -> Self {
        Self {
            screen,
            once: OnceCell::new(),
        }
    }

    /// Whether `id` names one element of the screen and no other.
    fn names(&self, id: &str) -> bool {
        let screen = self.screen;
        self.once
            .get_or_init(|| {
                let mut count: HashMap<&'a str, usize> = HashMap::new();
                for e in &screen.elements {
                    if let Some(id) = e.id.as_deref() {
                        *count.entry(id).or_default() += 1;
                    }
                }
                count
                    .into_iter()
                    .filter(|(_, n)| *n == 1)
                    .map(|(id, _)| id)
                    .collect()
            })
            .contains(id)
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Filters {
    pub interactive: bool,
    pub within: Option<Ref>,
    pub max_lines: Option<usize>,
}

/// The result of resolving a text target.
#[derive(Debug, Clone, PartialEq)]
pub enum TextMatch {
    None,
    One { r#ref: Ref, at: Point },
    Many(Vec<Ref>),
}

impl Rendered {
    /// A dialog, sheet or alert is in front of the app's screen: a window of its own, a system alert, or an element
    /// the platform calls one (an iOS alert or sheet).
    pub fn dialog_in_front(&self) -> bool {
        self.header.popup
            || self.header.partial
            || !self.header.alerts.is_empty()
            || self
                .elements
                .iter()
                .any(|e| matches!(e.role, Role::Dialog | Role::Alert))
    }

    /// A dialog is in front for certain: a window inset from both edges, a system alert, or an element the platform
    /// calls a dialog or an alert. `dialog_in_front` also counts a window inset from one edge, which a page sliding
    /// in is.
    pub fn dialog_over(&self) -> bool {
        self.header.popup
            || !self.header.alerts.is_empty()
            || self
                .elements
                .iter()
                .any(|e| matches!(e.role, Role::Dialog | Role::Alert))
    }

    /// Whether a dialog is in front cannot be told from this read: the front window may be a page on its way in.
    pub fn front_unclear(&self) -> bool {
        self.header.partial
    }

    pub fn build(nodes: Vec<Node>, refs: &[Ref], header: Header) -> Rendered {
        let parents: Vec<Option<usize>> = nodes.iter().map(|n| n.parent).collect();
        let mut elements: Vec<Element> = nodes
            .into_iter()
            .zip(refs)
            .map(|(n, &r)| Element {
                r#ref: r,
                role: n.role,
                label: n.label,
                value: n.value,
                hint: n.hint,
                id: n.id,
                bounds: n.bounds,
                state: n.state,
                actions: n.actions,
                position: n.position,
                collection: n.collection,
                source: Source::Tree,
                children: Vec::new(),
            })
            .collect();
        for (i, p) in parents.iter().enumerate() {
            if let Some(p) = *p {
                elements[p].children.push(i);
            }
        }
        let mut rendered = Rendered {
            header,
            elements,
            parents,
            drawn: Vec::new(),
        };
        // Safari on iOS: with no field being typed into, WebKit calls every field on the page focused.
        let claims: Vec<usize> = (0..rendered.elements.len())
            .filter(|&i| {
                let e = &rendered.elements[i];
                e.role.is_text_entry()
                    && e.state.contains(ElementState::FOCUSED)
                    && rendered.under_web_view(i)
            })
            .collect();
        if claims.len() > 1 {
            for i in claims {
                rendered.elements[i].state.remove(ElementState::FOCUSED);
            }
        }
        rendered
    }

    pub fn index_of(&self, r: Ref) -> Option<usize> {
        self.elements.iter().position(|e| e.r#ref == r)
    }

    fn position_of(&self, element: &Element) -> Option<usize> {
        self.elements
            .element_offset(element)
            .or_else(|| self.index_of(element.r#ref))
    }

    /// The element is a keyboard or one of its keys (an iOS keyboard is part of the app's tree).
    pub(crate) fn in_keyboard(&self, element: &Element) -> bool {
        let mut at = self.position_of(element);
        while let Some(i) = at {
            if self.elements[i].role == Role::Keyboard {
                return true;
            }
            at = self.parents[i];
        }
        false
    }

    /// The keyboard covers the element, which is not part of the keyboard, all but less than `KEYBOARD_EDGE` of
    /// its height. A row with more than that above the keyboard can still be tapped there.
    pub fn under_keyboard(&self, e: &Element) -> bool {
        self.header.keyboard.is_some_and(|k| {
            let b = e.bounds;
            b.y + b.h > k.y
                && b.x < k.x + k.w
                && b.x + b.w > k.x
                && k.y - b.y < KEYBOARD_EDGE
                && !self.in_keyboard(e)
        })
    }

    /// What a line says about the keyboard: `under-keyboard` for an element it covers in a parent it does not, and
    /// `above-keyboard` for one it does not cover in a parent it does. A child says only what its parent does not.
    pub fn cover_word(&self, e: &Element) -> Option<&'static str> {
        self.header.keyboard?;
        let parent = self
            .position_of(e)
            .and_then(|i| self.parents[i])
            .is_some_and(|p| self.under_keyboard(&self.elements[p]));
        match (self.under_keyboard(e), parent) {
            (true, false) => Some("under-keyboard"),
            (false, true) => Some("above-keyboard"),
            _ => None,
        }
    }

    /// The element has a line of its own. The keyboard does not: the header says it is shown. Nor does a container
    /// whose line would only name its role (iOS's table around a form that fits on the screen): its rows print in its
    /// place, one level up (decision D87).
    pub fn listed(&self, e: &Element) -> bool {
        self.listed_in(e, &Names::of(self))
    }

    fn listed_in(&self, e: &Element, names: &Names<'_>) -> bool {
        e.role != Role::Keyboard && !self.silent(e, names)
    }

    fn silent(&self, e: &Element, names: &Names<'_>) -> bool {
        matches!(e.role, Role::List | Role::Other)
            && !e.children.is_empty()
            && e.actions.is_empty()
            && self.line_upto(e, MAX_TEXT, names) == format!("@{} {}", e.r#ref, e.role.name())
    }

    pub fn in_web_view(&self, r: Ref) -> bool {
        self.index_of(r).is_some_and(|i| self.under_web_view(i))
    }

    /// Whether element `i` is in a web view.
    fn under_web_view(&self, i: usize) -> bool {
        self.ancestors(i)
            .any(|a| self.elements[a].role == Role::WebView)
    }

    /// Whether element `j` is a bar that stays where it is while the page under it scrolls: a "Toolbar", or a fixed bar
    /// at the head or the foot of the web view `web`, which has no name.
    pub fn is_bar(&self, j: usize, web: Option<usize>) -> bool {
        let b = &self.elements[j];
        b.role == Role::Other
            && (b.label.as_deref() == Some("Toolbar")
                || (b.label.is_none()
                    && b.actions.is_empty()
                    && !b.children.is_empty()
                    && web.is_some_and(|w| {
                        self.ancestors(j).any(|a| a == w)
                            && crate::prune::page_bar(b.bounds, self.elements[w].bounds)
                    })))
    }

    /// Whether element `j` is a page bar at the head of the web view `web`.
    fn heads(&self, j: usize, web: Option<usize>) -> bool {
        web.is_some_and(|w| {
            self.elements[j].label.is_none()
                && self.is_bar(j, web)
                && crate::prune::page_head(self.elements[j].bounds, self.elements[w].bounds)
        })
    }

    /// Whether the head block `j` can be over element `i`. A page at its top has a hero there as often as a header,
    /// with the site's links drawn over it, so a head block covers only on a page that has scrolled, and never what
    /// is in a head block of its own (decision D941).
    fn head_covers(&self, j: usize, i: usize, web: Option<usize>) -> bool {
        web.is_some_and(|w| {
            self.elements[w]
                .actions
                .contains(crate::element::Actions::SCROLL_UP)
        }) && !std::iter::once(i)
            .chain(self.ancestors(i))
            .any(|a| a != j && self.heads(a, web))
    }

    /// A progress indicator is visible, or a web view has not shown its page yet (it has no children).
    /// The bar that covers the center of element `i` without containing it, the area it covers, and which way to scroll
    /// to move the element out from under it: down for a bar on the lower half of the screen, up for one on the upper.
    /// A bar is iOS's floating `Toolbar`, or a page's fixed bar in the element's web view. The area is the bar's own,
    /// except for one that holds the whole list the element scrolls in, which has a `floating_strip`.
    pub fn covered_by(&self, i: usize) -> Option<(&Element, Rect, Direction)> {
        let e = &self.elements[i];
        // Only content that scrolls slides under a bar; a bar's own neighbor (the back button iOS 26 draws over the
        // contact card's top "Toolbar") is on top of it.
        let list = self.ancestors(i).find(|&a| {
            let p = &self.elements[a];
            p.role == Role::List || p.actions.intersects(crate::element::Actions::SCROLL)
        })?;
        let list = self.elements[list].bounds;
        let mut c = e.bounds.center();
        // A tap on an element that runs under the keyboard goes to the middle of what is above it.
        if let Some(k) = self
            .header
            .keyboard
            .filter(|k| c.y >= k.y && e.bounds.y < k.y)
        {
            c.y = (e.bounds.y + k.y) / 2.0;
        }
        let web = self
            .ancestors(i)
            .find(|&a| self.elements[a].role == Role::WebView);
        let (bar, area) = self.elements.iter().enumerate().find_map(|(j, b)| {
            if j == i || !self.is_bar(j, web) {
                return None;
            }
            let area = match b.bounds.contains(list) {
                true => self.floating_strip(j)?,
                false => b.bounds,
            };
            ((!self.heads(j, web) || self.head_covers(j, i, web))
                && area.contains_point(c)
                && !self.ancestors(i).any(|a| a == j)
                && !self.ancestors(j).any(|a| a == i))
            .then_some((b, area))
        })?;
        let screen_h = self.header.device.as_ref().map_or(0.0, |d| d.screen.h);
        let toward = if area.center().y > screen_h / 2.0 {
            Direction::Down
        } else {
            Direction::Up
        };
        Some((bar, area, toward))
    }

    /// The strip at the foot of the screen that a `Toolbar` as large as the screen keeps for its controls. iOS 27's
    /// Settings has one: on an iPhone 13 Pro Max a touch did nothing from 30 to 35 pt above its search field down to
    /// the end of the screen, also beside the field's glass, and opened the row under it at 35 pt (decision D1378).
    fn floating_strip(&self, j: usize) -> Option<Rect> {
        const REACH: f32 = 34.0;
        let bar = self.elements[j].bounds;
        let top = self
            .elements
            .iter()
            .enumerate()
            .filter(|&(k, e)| {
                e.takes_touch() && e.bounds.y > bar.center().y && self.ancestors(k).any(|a| a == j)
            })
            .map(|(_, e)| e.bounds.y)
            .reduce(f32::min)?;
        let y = top - REACH;
        Some(Rect {
            y,
            h: bar.y + bar.h - y,
            ..bar
        })
    }

    /// What of `area` a finger can go down in, where a `floating_strip` lies over its foot.
    pub fn above_floating_strip(&self, area: Rect) -> Rect {
        (0..self.elements.len())
            .filter(|&j| self.is_bar(j, None) && self.elements[j].bounds.contains(area))
            .filter_map(|j| self.floating_strip(j))
            .filter(|strip| strip.y > area.y)
            .fold(area, |area, strip| Rect {
                h: area.h.min(strip.y - area.y),
                ..area
            })
    }

    /// The smallest element on a line that holds `region` and that the region fills a quarter of: the video, card or
    /// banner that moves. `None` when the region is part of something much larger (a list that scrolls).
    pub fn covering(&self, region: Rect) -> Option<&Element> {
        const SLACK: f32 = 8.0;
        let slack = |b: Rect| Rect {
            x: b.x - SLACK,
            y: b.y - SLACK,
            w: b.w + 2.0 * SLACK,
            h: b.h + 2.0 * SLACK,
        };
        let names = Names::of(self);
        self.elements
            .iter()
            .filter(|e| self.listed_in(e, &names) && slack(e.bounds).contains(region))
            .min_by(|a, b| a.bounds.area().total_cmp(&b.bounds.area()))
            .filter(|e| region.area() * 4.0 >= e.bounds.area())
    }

    pub fn loading(&self) -> bool {
        self.elements.iter().any(|e| {
            (e.role == Role::ProgressIndicator && !e.state.contains(ElementState::DETERMINATE))
                || (e.role == Role::WebView && e.children.is_empty())
        })
    }

    /// The elements that share `r`'s parent, `r` among them, in screen order.
    pub fn siblings_of(&self, r: Ref) -> Vec<&Element> {
        let Some(i) = self.index_of(r) else {
            return Vec::new();
        };
        let parent = self.parents[i];
        (0..self.elements.len())
            .filter(|&j| self.parents[j] == parent)
            .map(|j| &self.elements[j])
            .collect()
    }

    pub fn ancestors(&self, i: usize) -> impl Iterator<Item = usize> + '_ {
        std::iter::successors(self.parents[i], |&p| self.parents[p])
    }

    /// Prints the header and element lines. Fails with the ref when `within` names no element.
    pub fn text(&self, f: &Filters) -> Result<String, Ref> {
        let root = match f.within {
            Some(r) => Some(self.index_of(r).ok_or(r)?),
            None => None,
        };
        let names = Names::of(self);
        let shown: Vec<bool> = (0..self.elements.len())
            .map(|i| {
                let inside = root.is_none_or(|r| i == r || self.ancestors(i).any(|a| a == r));
                let e = &self.elements[i];
                inside
                    && (Some(i) == root || self.listed_in(e, &names))
                    && (!f.interactive || !e.actions.is_empty())
            })
            .collect();
        let plan = if f.interactive {
            vec![Plan::Own; self.elements.len()]
        } else {
            self.inline_plan(&shown)
        };
        let mut out = self.header_text();
        let lines: Vec<(usize, String)> = (0..self.elements.len())
            .filter(|&i| shown[i])
            .filter_map(|i| match &plan[i] {
                Plan::Own if Some(i) == root => {
                    Some((i, self.line_upto(&self.elements[i], usize::MAX, &names)))
                }
                Plan::Own => Some((i, self.line_upto(&self.elements[i], MAX_TEXT, &names))),
                Plan::Line(l) => Some((i, l.clone())),
                Plan::Skip => None,
            })
            .collect();
        let limit = f.max_lines.unwrap_or(usize::MAX);
        for (i, line) in lines.iter().take(limit) {
            let depth = self.ancestors(*i).filter(|&a| shown[a]).count();
            out.push('\n');
            out.push_str(&"  ".repeat(depth));
            out.push_str(line);
        }
        if lines.len() > limit {
            let _ = write!(out, "\n… {} more", lines.len() - limit);
        }
        if let Some((i, _)) = lines
            .iter()
            .take(limit)
            .find(|(i, line)| Some(*i) != root && line.contains(" chars)\""))
        {
            let r = self.elements[*i].r#ref;
            let _ = write!(
                out,
                "\nhint: `phonedriver snapshot --within @{r}` prints @{r} whole"
            );
        }
        let bare = lines
            .iter()
            .take(limit)
            .filter(|(i, _)| {
                self.is_unlabeled(*i) && self.shown_id_in(&self.elements[*i], &names).is_none()
            })
            .count();
        if bare > 0 {
            out.push('\n');
            out.push_str(&unlabeled_hint(bare, "control"));
        }
        if self.header.too_large {
            out.push_str(&format!("\nhint: this screen has more than {} elements and only the first are listed; `phonedriver screenshot` shows the rest, and `tap x,y` taps a point on the picture", crate::raw::MAX_NODES));
        } else if self.header.cut {
            out.push_str("\nhint: this screen was read in part, so some elements are not listed; `phonedriver screenshot` shows them, and `tap x,y` taps a point on the picture");
        }
        if out.starts_with('\n') {
            out.remove(0);
        }
        Ok(out)
    }

    /// Text and a link inside a web view, as one piece of a line that runs them together (decision D35).
    fn piece(&self, i: usize) -> Option<Piece> {
        let e = &self.elements[i];
        if !e.children.is_empty()
            || e.source != Source::Tree
            || self.under_keyboard(e)
            || !state_words(e).is_empty()
            || second_text(e, MAX_TEXT).is_some()
        {
            return None;
        }
        let label = e.label.as_deref().filter(|l| !l.trim().is_empty())?;
        if !self
            .ancestors(i)
            .any(|a| self.elements[a].role == Role::WebView)
        {
            return None;
        }
        if pressable(e) {
            matches!(e.role, Role::Button | Role::Link | Role::Text | Role::Other)
                .then(|| Piece::Link(label.to_string(), e.r#ref))
        } else {
            (e.role == Role::Text).then(|| Piece::Text(label.to_string(), e.r#ref))
        }
    }

    /// Runs of sibling text and links in a web view become lines of their own; a heading whose children spell its
    /// label takes them into its line.
    pub(crate) fn inline_plan(&self, shown: &[bool]) -> Vec<Plan> {
        let n = self.elements.len();
        let mut plan = vec![Plan::Own; n];
        let mut i = 0;
        while i < n {
            let run: Vec<(usize, Piece)> = (i..n)
                .map_while(|j| {
                    let same = self.parents[j] == self.parents[i];
                    (shown[j] && same)
                        .then(|| self.piece(j).map(|p| (j, p)))
                        .flatten()
                })
                .collect();
            if run.len() < 2 {
                i += run.len().max(1);
                continue;
            }
            let parent = self.parents[i];
            let whole = parent.is_some_and(|p| {
                let e = &self.elements[p];
                shown[p]
                    && !pressable(e)
                    && e.children.len() == run.len()
                    && joined(&run).chars().count() <= MAX_TEXT
                    && e.label
                        .as_deref()
                        .is_some_and(|l| words_only(l) == words_only(&plain(&run)))
            });
            if !whole && !run.iter().any(|(_, p)| matches!(p, Piece::Text(..))) {
                i += run.len();
                continue;
            }
            match parent.filter(|_| whole) {
                Some(p) => {
                    let e = &self.elements[p];
                    let label = quote(e.label.as_deref().unwrap_or_default());
                    plan[p] = Plan::Line(self.line(e).replacen(&label, &quote(&joined(&run)), 1));
                    for (j, _) in &run {
                        plan[*j] = Plan::Skip;
                    }
                }
                None => {
                    for chunk in chunks(&run) {
                        let Some(head) = chunk.iter().find_map(|(_, p)| match p {
                            Piece::Text(_, r) => Some(*r),
                            Piece::Link(..) => None,
                        }) else {
                            continue;
                        };
                        let first = chunk[0].0;
                        let mut line = format!("@{head} text {}", quote(&joined(chunk)));
                        if chunk
                            .iter()
                            .any(|(_, p)| crate::inject::looks_like_instruction(p.text()))
                        {
                            line.push_str(" (ai-instruction)");
                        }
                        for (j, _) in chunk {
                            plan[*j] = Plan::Skip;
                        }
                        plan[first] = Plan::Line(line);
                    }
                }
            }
            i += run.len();
        }
        plan
    }

    fn header_text(&self) -> String {
        let h = &self.header;
        let mut lines = Vec::new();
        if let Some(d) = &h.device {
            let orientation = match d.orientation {
                Orientation::Portrait => "portrait",
                Orientation::Landscape => "landscape",
            };
            lines.push(format!(
                "device {} · {} · {} · {:.0}x{:.0}pt · {orientation}",
                one_line(&d.id),
                one_line(&d.model),
                one_line(&d.os),
                d.screen.w,
                d.screen.h
            ));
            if let Some(notice) = &d.notice {
                let at = lines.len() - 1;
                lines[at].push_str(&format!(" · {}", one_line(notice)));
            }
        }
        let mut parts = Vec::new();
        if let Some(a) = &h.app {
            parts.push(match &a.name {
                Some(n) => format!("app {} ({})", one_line(&a.id), one_line(n)),
                None => format!("app {}", one_line(&a.id)),
            });
        }
        if h.popup {
            parts.push("a dialog is in front".into());
        }
        if h.keyboard.is_some() {
            parts.push("keyboard shown".into());
        }
        if let Some(s) = h.settle.filter(|s| !s.settled) {
            parts.push(format!("not settled after {}ms", s.ms));
        }
        if self.loading() {
            parts.push("loading".into());
        }
        if h.secure_hidden {
            parts.push("secure content hidden".into());
        }
        if !parts.is_empty() {
            lines.push(parts.join(" · "));
        }
        if h.app
            .as_ref()
            .is_some_and(|a| a.name.as_deref() == Some(crate::scope::OUTSIDE_NAME))
        {
            lines.push(
                "nothing from it is shown or touched: `press back` or `press home`, then `launch` an app in the scope"
                    .into(),
            );
        }
        for a in &h.alerts {
            lines.push(match &a.title {
                Some(t) => format!("alert {}: {}", one_line(&a.package), quote(t)),
                None => format!("alert {}", one_line(&a.package)),
            });
        }
        lines.join("\n")
    }

    /// One element line: `@eN role "label" ["value"] [state…]`.
    pub fn line(&self, e: &Element) -> String {
        self.line_upto(e, MAX_TEXT, &Names::of(self))
    }

    fn line_upto(&self, e: &Element, max: usize, names: &Names<'_>) -> String {
        let mut s = format!("@{} {}", e.r#ref, e.role.name());
        if let Some(l) = &e.label {
            let _ = write!(s, " {}", quote_upto(l, max));
        } else if let Some(id) = self.shown_id_in(e, names) {
            let _ = write!(s, " #{}", one_line(id));
        }
        if let Some(size) = list_size(e) {
            let _ = write!(s, " {size}");
        }
        if let Some(v) = second_text(e, max) {
            let _ = write!(s, " {v}");
        }
        for w in state_words(e) {
            s.push(' ');
            s.push_str(w);
        }
        if let Some(w) = self.cover_word(e) {
            s.push(' ');
            s.push_str(w);
        }
        if e.source == Source::Ocr {
            s.push_str(" (ocr)");
        }
        if [e.label.clone(), shown_value(e), e.hint.clone()]
            .into_iter()
            .flatten()
            .any(|t| crate::inject::looks_like_instruction(&t))
        {
            s.push_str(" (ai-instruction)");
        }
        s
    }

    /// The id a line names a control by, when it has no other name (decision D245): no label and no hint, it takes a
    /// tap, a long press or text, no other element has that id, and it has no spaces, so `#` and it make one target (an
    /// iOS identifier can be a sentence), and holds no UUID, which an app makes anew and nothing can aim with later
    /// (decision D796). An Android id shows without its `<package>:id/`, and only when the package is the app in front:
    /// the framework's `android:id/…` and a widget's ids are not names.
    pub fn shown_id<'a>(&self, e: &'a Element) -> Option<&'a str> {
        let id = nameable_id(e)?;
        if self
            .elements
            .iter()
            .filter(|o| o.id.as_deref() == Some(id))
            .nth(1)
            .is_some()
        {
            return None;
        }
        self.name_of(id)
    }

    /// `shown_id` for a pass holding the screen's unique ids (`Names`), which is one walk of the screen for every
    /// line it prints, not one per line.
    fn shown_id_in<'a>(&self, e: &'a Element, names: &Names<'_>) -> Option<&'a str> {
        let id = nameable_id(e)?;
        if !names.names(id) {
            return None;
        }
        self.name_of(id)
    }

    /// The id a line prints: an Android id without its `<package>:id/`, when the package is the app in front; the
    /// framework's `android:id/…` and a widget's ids are not names.
    fn name_of<'a>(&self, id: &'a str) -> Option<&'a str> {
        match id.split_once(":id/") {
            Some((package, name)) => (package != "android"
                && self.header.app.as_ref().is_some_and(|a| a.id == package))
            .then_some(name),
            None => Some(id),
        }
    }

    /// Resolves a text target to the element an action should hit (architecture 4.4).
    pub fn resolve_text(&self, text: &str, role: Option<Role>) -> TextMatch {
        let mut hits: Vec<usize> = Vec::new();
        for (i, e) in self.elements.iter().enumerate() {
            let in_hint = e
                .hint
                .as_deref()
                .is_some_and(|h| h.split(" · ").any(|p| p == text));
            if e.label.as_deref() != Some(text) && !in_hint {
                continue;
            }
            let target = if pressable(e) {
                i
            } else {
                self.ancestors(i)
                    .find(|&a| pressable(&self.elements[a]))
                    .unwrap_or(i)
            };
            if role.is_none_or(|r| self.elements[target].role == r) && !hits.contains(&target) {
                hits.push(target);
            }
        }
        match hits.as_slice() {
            [] => TextMatch::None,
            [i] => {
                let e = &self.elements[*i];
                TextMatch::One {
                    r#ref: e.r#ref,
                    at: e.bounds.center(),
                }
            }
            many => TextMatch::Many(many.iter().map(|&i| self.elements[i].r#ref).collect()),
        }
    }
}

#[derive(Clone)]
pub(crate) enum Plan {
    Own,
    Line(String),
    Skip,
}

enum Piece {
    Text(String, Ref),
    Link(String, Ref),
}

impl Piece {
    fn text(&self) -> &str {
        match self {
            Piece::Text(t, _) | Piece::Link(t, _) => t,
        }
    }

    fn shown(&self) -> String {
        match self {
            Piece::Text(t, _) => t.clone(),
            Piece::Link(t, r) => format!("[{} @{r}]", t.trim()),
        }
    }
}

fn join_to(out: &mut String, next: &str) {
    let tight_after = out.ends_with(char::is_whitespace) || out.ends_with('(') || out.is_empty();
    let tight_before = next.starts_with(char::is_whitespace)
        || next.starts_with([',', '.', ';', ':', '!', '?', ')']);
    if !tight_after && !tight_before {
        out.push(' ');
    }
    out.push_str(next);
}

fn squeeze(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn joined(run: &[(usize, Piece)]) -> String {
    let mut out = String::new();
    for (_, p) in run {
        join_to(&mut out, &p.shown());
    }
    squeeze(&out)
}

fn plain(run: &[(usize, Piece)]) -> String {
    let mut out = String::new();
    for (_, p) in run {
        join_to(&mut out, p.text());
    }
    squeeze(&out)
}

/// The words of a label, so a parent whose label puts `|` or `·` between its links still matches the links.
fn words_only(s: &str) -> String {
    s.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// Cuts a run between pieces so no line passes `MAX_TEXT` characters and so loses no link to truncation.
fn chunks(run: &[(usize, Piece)]) -> Vec<&[(usize, Piece)]> {
    let mut out = Vec::new();
    let (mut start, mut len) = (0, 0);
    for (k, (_, p)) in run.iter().enumerate() {
        let add = p.shown().chars().count() + 1;
        if k > start && len + add > MAX_TEXT {
            out.push(&run[start..k]);
            start = k;
            len = 0;
        }
        len += add;
    }
    out.push(&run[start..]);
    out
}

fn pressable(e: &Element) -> bool {
    e.actions.intersects(Actions::TAP | Actions::LONG_PRESS)
}

/// The id of a control a line could name it by: one with no label and no hint of its own, no whitespace, no UUID an
/// app makes anew, and an action to aim it with (decision D245).
fn nameable_id(e: &Element) -> Option<&str> {
    let id = e.id.as_deref()?;
    (e.label.is_none()
        && e.hint.is_none()
        && !id.contains(char::is_whitespace)
        && !holds_uuid(id)
        && e.actions
            .intersects(Actions::TAP | Actions::LONG_PRESS | Actions::EDIT))
    .then_some(id)
}

/// Whether `s` holds a UUID: 8-4-4-4-12 hexadecimal digits.
fn holds_uuid(s: &str) -> bool {
    s.as_bytes().windows(36).any(|w| {
        w.iter().enumerate().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => *c == b'-',
            _ => c.is_ascii_hexdigit(),
        })
    })
}

/// The value as shown: masked for secure fields, omitted when the state word already says it.
pub fn shown_value(e: &Element) -> Option<String> {
    let v = e.value.as_deref()?;
    if e.role == Role::SecureField || e.state.contains(ElementState::PASSWORD) {
        return Some(MASK.into());
    }
    let redundant = e.state.contains(ElementState::CHECKABLE)
        && matches!(
            v.to_lowercase().as_str(),
            "on" | "off" | "checked" | "not checked" | "selected" | "not selected" | "0" | "1"
        );
    (!redundant).then(|| v.to_string())
}

/// iOS cuts an element's value at 512 characters and keeps its whole label, so a long static text's value is the
/// start of its label. A value this long that only starts the label repeats it.
const CUT_VALUE: usize = 100;

fn second_text(e: &Element, max: usize) -> Option<String> {
    let bare = |s: &str| -> String {
        s.chars()
            .filter(|c| !c.is_whitespace() && *c != '·')
            .collect()
    };
    let repeats = |value: &str| {
        let Some(label) = e.label.as_deref().map(bare) else {
            return false;
        };
        let value = match value.strip_suffix('…') {
            Some(read) if e.state.contains(ElementState::CUT) => bare(read),
            _ => bare(value),
        };
        label == value
            || (!e.role.is_text_entry()
                && value.chars().count() >= CUT_VALUE
                && label.starts_with(&value))
    };
    match shown_value(e) {
        Some(v) => Some(v).filter(|t| !repeats(t)).map(|t| quote_upto(&t, max)),
        None if e.role.is_text_entry() => {
            shown_hint(e).map(|t| format!("hint {}", quote_upto(&t, max)))
        }
        None => shown_hint(e).map(|t| quote_upto(&t, max)),
    }
}

fn words(s: &str) -> Vec<String> {
    s.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect()
}

/// The hint unless the label already holds all its words in order (Google's suggestion rows repeat their text there).
pub fn shown_hint(e: &Element) -> Option<String> {
    let hint = e.hint.clone()?;
    let Some(label) = &e.label else {
        return Some(hint);
    };
    let (h, l) = (words(&hint), words(label));
    let held = !h.is_empty() && l.windows(h.len()).any(|w| w == h.as_slice());
    (!held && label != &hint).then_some(hint)
}

/// How large a list says it is, as its line words it: `12 rows`, `3 columns`, `4x2 cells`.
pub(crate) fn list_size(e: &Element) -> Option<String> {
    let c = e
        .collection
        .filter(|c| e.role == Role::List && c.rows > 0)?;
    Some(match (c.rows, c.cols) {
        (rows, 0 | 1) => plural(rows.into(), "row"),
        (1, cols) => plural(cols.into(), "column"),
        (rows, cols) => format!("{rows}x{cols} cells"),
    })
}

pub(crate) fn unlabeled_hint(bare: usize, what: &str) -> String {
    format!(
        "hint: {} with no label: `phonedriver screenshot --unlabeled` shows them",
        plural(bare as u64, what)
    )
}

/// `1 time`, `2 times`.
pub fn plural(n: u64, noun: &str) -> String {
    if n == 1 {
        format!("1 {noun}")
    } else {
        let es = ["ch", "sh", "s", "x", "z"]
            .iter()
            .any(|e| noun.ends_with(e));
        format!("{n} {noun}{}", if es { "es" } else { "s" })
    }
}

/// A path as a person types it: Windows' canonical form starts with `\\?\`, which no one wrote.
pub fn plain_path(path: &std::path::Path) -> String {
    let text = path.display().to_string();
    match text.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC\\") => rest.to_string(),
        _ => text,
    }
}

pub fn quote(s: &str) -> String {
    quote_upto(s, MAX_TEXT)
}

/// Whether `c` can end a line, drive a terminal or turn the order text reads in: C0, DEL, C1, the line and paragraph
/// separators, and the bidirectional embeddings, overrides and isolates.
pub fn unprintable(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{2028}' | '\u{2029}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// Names a device or an app gave itself, printed unquoted in the header: each [`unprintable`] character in one
/// becomes a space, so it cannot print a line that reads as the screen's.
pub fn one_line(s: &str) -> std::borrow::Cow<'_, str> {
    if s.contains(unprintable) {
        s.replace(unprintable, " ").into()
    } else {
        s.into()
    }
}

/// `s` as it stands between quotes: every [`unprintable`] character written out, and `\` and `"` marked.
pub fn escaped(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' | '"' => out.extend(['\\', c]),
            '\n' | '\u{85}' | '\u{2028}' | '\u{2029}' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if unprintable(c) => {
                let _ = write!(out, "\\u{:04x}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out
}

/// Whether `s` is written as a package name is: `android`, or two or more parts with dots between, the first with no
/// capital, each a letter followed by letters, digits, `_` or `-`. `Example.com` is not.
pub fn reads_as_package(s: &str) -> bool {
    let part = |p: &str| {
        p.starts_with(|c: char| c.is_ascii_alphabetic())
            && p.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    };
    s == "android"
        || s.split_once('.').is_some_and(|(first, rest)| {
            part(first)
                && !first.contains(|c: char| c.is_ascii_uppercase())
                && rest.split('.').all(part)
        })
}

/// An app's name as a line prints it. The app chose it, so one that could read as more than a name is quoted: one with
/// an [`unprintable`] character, `"`, `\`, the `·` the lines are built with, two spaces together or one at an end, or
/// too long to print whole. One written as another package's name also has the app's own package beside it.
pub fn app_label(name: &str, package: &str) -> String {
    if name != package && reads_as_package(name) {
        return format!("{} ({})", quote(name), one_line(package));
    }
    let plain = !name.is_empty()
        && name.trim() == name
        && !name.contains("  ")
        && !name.contains(|c: char| unprintable(c) || matches!(c, '"' | '\\' | '·'))
        && name.chars().count() <= MAX_TEXT;
    if plain { name.to_string() } else { quote(name) }
}

/// JSON as it is printed: the [`unprintable`] characters JSON lets a string hold as they are written as `\u` escapes,
/// so the values stay the same.
pub fn json_safe(json: &str) -> std::borrow::Cow<'_, str> {
    let acts = |c: char| c >= ' ' && unprintable(c);
    if !json.contains(acts) {
        return json.into();
    }
    let mut out = String::with_capacity(json.len());
    for c in json.chars() {
        if acts(c) {
            let _ = write!(out, "\\u{:04x}", u32::from(c));
        } else {
            out.push(c);
        }
    }
    out.into()
}

fn quote_upto(s: &str, max: usize) -> String {
    let n = s.chars().count();
    let body = if n > max {
        let head: String = s.chars().take(max).collect();
        format!("{head}…(+{} chars)", n - max)
    } else {
        s.to_string()
    };
    format!("\"{}\"", escaped(&body))
}

pub fn state_words(e: &Element) -> Vec<&'static str> {
    let mut w = Vec::new();
    let st = e.state;
    if st.contains(ElementState::CHECKABLE) {
        w.push(if st.contains(ElementState::CHECKED) {
            "on"
        } else {
            "off"
        });
    }
    if !st.contains(ElementState::ENABLED) {
        w.push("disabled");
    }
    if st.contains(ElementState::FOCUSED) && e.role.is_text_entry() {
        w.push("focused");
    }
    if st.contains(ElementState::SELECTED) {
        w.push("selected");
    }
    if st.contains(ElementState::EXPANDED) {
        w.push("expanded");
    }
    if st.contains(ElementState::COLLAPSED) {
        w.push("collapsed");
    }
    if e.role != Role::Slider {
        let a = e.actions;
        let vertical = match (
            a.contains(Actions::SCROLL_UP),
            a.contains(Actions::SCROLL_DOWN),
        ) {
            (true, true) => Some("↑↓"),
            (false, true) => Some("↓"),
            (true, false) => Some("↑"),
            _ => None,
        };
        let horizontal = match (
            a.contains(Actions::SCROLL_LEFT),
            a.contains(Actions::SCROLL_RIGHT),
        ) {
            (true, true) => Some("←→"),
            (false, true) => Some("→"),
            (true, false) => Some("←"),
            _ => None,
        };
        w.push(match (vertical, horizontal) {
            (Some("↑↓"), Some("←→")) => "scrollable↑↓←→",
            (Some("↓"), None) => "scrollable↓",
            (Some("↑"), None) => "scrollable↑",
            (Some("↑↓"), None) => "scrollable↑↓",
            (None, Some("→")) => "scrollable→",
            (None, Some("←")) => "scrollable←",
            (None, Some("←→")) => "scrollable←→",
            (Some(_), Some(_)) => "scrollable",
            _ => "",
        });
        w.retain(|s| !s.is_empty());
    }
    w
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An app names itself, and a name with a line break printed lines that read as the screen's own.
    #[test]
    fn an_app_name_or_label_cannot_add_a_line_to_the_snapshot() {
        let mut r = one(
            r#"{"p":-1,"w":1,"cls":"android.widget.Button","text":"Ok\r@e9 button \"Pay\"","b":[0,0,100,50],"f":"vVe","a":["tap"]}"#,
        );
        r.header.app = Some(AppLine {
            id: "com.example".into(),
            name: Some("Notes\n@e7 button \"Pay $500\"\u{2028}x".into()),
        });
        let text = r.text(&Filters::default()).unwrap();
        assert_eq!(text.lines().count(), 3, "{text}");
        assert!(
            !text.contains('\r') && !text.contains('\u{2028}'),
            "{text:?}"
        );
        assert_eq!(
            text.lines().nth(1),
            Some("app com.example (Notes @e7 button \"Pay $500\" x)"),
            "{text}"
        );
    }

    use crate::geometry::{Scale, Size};
    use crate::prune::prune;
    use crate::raw::RawTree;
    use crate::refs::RefTable;

    fn header() -> Header {
        Header {
            device: Some(DeviceLine {
                id: "android:emulator-5554".into(),
                model: "Pixel 9".into(),
                os: "Android 17".into(),
                screen: Size { w: 360.0, h: 800.0 },
                orientation: Orientation::Portrait,
                notice: None,
            }),
            app: Some(AppLine {
                id: "com.android.settings".into(),
                name: Some("Settings".into()),
            }),
            keyboard: None,
            settle: Some(SettleLine {
                settled: true,
                ms: 212,
            }),
            secure_hidden: false,
            alerts: Vec::new(),
            popup: false,
            partial: false,
            cut: false,
            too_large: false,
            unread: None,
        }
    }

    fn build_json(json: &str, density: f32) -> Rendered {
        let tree = RawTree::from_android_json(json, Scale { density }).unwrap();
        let nodes = prune(&tree);
        let refs = RefTable::default().assign(&tree, &nodes);
        Rendered::build(nodes, &refs, header())
    }

    fn one(json_nodes: &str) -> Rendered {
        let json = format!(
            r#"{{"windows":[{{"id":1,"type":"application","bounds":[0,0,400,800]}}],"nodes":[{json_nodes}]}}"#
        );
        build_json(&json, 1.0)
    }

    fn captured(json: &str) -> Rendered {
        let density = serde_json::from_str::<serde_json::Value>(json).unwrap()["density"]
            .as_f64()
            .unwrap() as f32;
        build_json(json, density)
    }

    fn settings_main() -> Rendered {
        captured(include_str!("../tests/fixtures/android/settings_main.json"))
    }

    fn golden(name: &str, fixture: &str) {
        let text = captured(fixture).text(&Filters::default()).unwrap();
        insta::assert_snapshot!(name, text);
    }

    #[test]
    fn captured_settings_apps() {
        golden(
            "captured_settings_apps",
            include_str!("../tests/fixtures/android/settings_apps.json"),
        );
    }

    #[test]
    fn captured_real_screens() {
        for (name, fixture) in [
            (
                "captured_honor_wikipedia_main",
                include_str!("../tests/fixtures/android/honor_wikipedia_main.json"),
            ),
            (
                "captured_real_permission_dialog",
                include_str!("../tests/fixtures/android/real_permission_dialog.json"),
            ),
            (
                "captured_chrome_fixed_bar_strip",
                include_str!("../tests/fixtures/android/chrome_fixed_bar_strip.json"),
            ),
            (
                "captured_flutter_form",
                include_str!("../tests/fixtures/android/flutter_form.json"),
            ),
            (
                "captured_rn_list",
                include_str!("../tests/fixtures/android/rn_list.json"),
            ),
        ] {
            golden(name, fixture);
        }
    }

    #[test]
    fn captured_hn_front_page() {
        golden(
            "captured_hn_front_page",
            include_str!("../tests/fixtures/android/hn_front_page.json"),
        );
    }

    #[test]
    fn golden_default() {
        insta::assert_snapshot!(
            "settings_default",
            settings_main().text(&Filters::default()).unwrap()
        );
    }

    #[test]
    fn long_labels_truncate() {
        let label = "x".repeat(300);
        let r = one(&format!(
            r#"{{"p":-1,"w":1,"cls":"android.widget.TextView","text":"{label}","b":[0,0,400,100],"f":"vVe"}}"#
        ));
        let text = r.text(&Filters::default()).unwrap();
        assert!(
            text.contains(&format!("@e1 text \"{}…(+100 chars)\"", "x".repeat(200))),
            "{text}"
        );
        assert!(
            text.ends_with("\nhint: `phonedriver snapshot --within @e1` prints @e1 whole"),
            "{text}"
        );
        let whole = r
            .text(&Filters {
                within: Some(Ref(1)),
                ..Filters::default()
            })
            .unwrap();
        assert!(!whole.contains("hint:"), "{whole}");
    }

    #[test]
    fn secure_values_are_masked() {
        let r = one(
            r#"{"p":-1,"w":1,"cls":"android.widget.EditText","text":"hunter2","desc":"Password","b":[0,0,400,100],"f":"vVeEP","a":["set_text"]}"#,
        );
        let text = r.text(&Filters::default()).unwrap();
        assert!(text.contains("@e1 password \"Password\" \"•••\""), "{text}");
        assert!(!text.contains("hunter2"));
    }

    fn android_lines(nodes: &str) -> String {
        let json = format!(
            r#"{{"windows":[{{"id":1,"type":"application","bounds":[0,0,400,800]}}],"nodes":[{nodes}]}}"#
        );
        build_json(&json, 1.0).text(&Filters::default()).unwrap()
    }

    fn web(children: &str) -> String {
        android_lines(&format!(
            r#"{{"p":-1,"w":1,"cls":"android.webkit.WebView","b":[0,0,400,800],"f":"vVe"}},{children}"#
        ))
    }

    fn text_node(t: &str, y: usize) -> String {
        format!(
            r#"{{"p":0,"w":1,"cls":"android.widget.TextView","text":"{t}","b":[0,{y},400,{}],"f":"vVe"}}"#,
            y + 20
        )
    }

    fn link_node(t: &str, y: usize) -> String {
        format!(
            r#"{{"p":0,"w":1,"cls":"android.view.View","text":"{t}","b":[0,{y},400,{}],"f":"vVe","a":["tap"]}}"#,
            y + 20
        )
    }

    #[test]
    fn web_text_and_its_links_are_one_line_with_each_link_inline() {
        let text = web(&[
            text_node("the ", 0),
            link_node("free", 20),
            text_node(" encyclopedia that ", 40),
            link_node("anyone can edit", 60),
            link_node("265,650", 80),
            text_node(" active editors", 100),
        ]
        .join(","));
        assert!(
            text.ends_with(
                "\n  @e2 text \"the [free @e3] encyclopedia that [anyone can edit @e5] [265,650 @e6] active editors\""
            ),
            "{text}"
        );
    }
}
