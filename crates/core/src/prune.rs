use crate::element::{Actions, ElementState, ItemPos, Role};
use crate::geometry::Rect;
use crate::raw::{NodeFlags, RawTree};

/// A node that survives pruning (architecture 4.4 rules 1 to 4), before it has a ref.
#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    /// Index of the source node in `RawTree::nodes`.
    pub raw: usize,
    /// Index of the nearest kept ancestor in the pruned list.
    pub parent: Option<usize>,
    pub depth: usize,
    pub role: Role,
    pub label: Option<String>,
    pub value: Option<String>,
    pub hint: Option<String>,
    pub id: Option<String>,
    pub bounds: Rect,
    pub state: ElementState,
    pub actions: Actions,
    pub position: Option<ItemPos>,
    pub collection: Option<crate::raw::Collection>,
    /// Raw indices of inert text descendants merged into this node's label and hint.
    pub absorbed: Vec<usize>,
}

/// The system's "Content copied" confirmation: our paste sets the clipboard, so every typed text raises it.
fn says_copied(tree: &RawTree, children: &[Vec<usize>], root: usize) -> bool {
    let mut stack = children[root].clone();
    while let Some(d) = stack.pop() {
        if tree.nodes[d]
            .label
            .as_deref()
            .is_some_and(|l| l.ends_with(" copied"))
        {
            return true;
        }
        stack.extend(&children[d]);
    }
    false
}

/// Prunes a raw tree into the nodes a snapshot shows, in preorder.
pub fn prune(tree: &RawTree) -> Vec<Node> {
    let n = tree.nodes.len();
    let screen = tree
        .windows
        .iter()
        .map(|w| w.bounds)
        .reduce(|a, b| a.union(b))
        .or_else(|| tree.nodes.first().map(|r| r.bounds));
    let mut children = vec![Vec::new(); n];
    for (i, node) in tree.nodes.iter().enumerate() {
        if let Some(p) = node.parent {
            children[p].push(i);
        }
    }
    let keyboard = tree
        .windows
        .iter()
        .find(|w| w.kind == "input_method")
        .map(|w| w.bounds);
    let mut clipped: Vec<Option<Rect>> = tree
        .nodes
        .iter()
        .map(|node| {
            // The platform calls a view covered by the keyboard invisible to the user; the agent still needs to
            // know it exists (and that the keyboard hides it).
            let covered = node.flags.contains(NodeFlags::VISIBLE)
                && keyboard.is_some_and(|k| k.contains(node.bounds));
            let visible = (node.flags.contains(NodeFlags::VISIBLE_TO_USER) || covered)
                && node.bounds.area() > 0.0;
            let bounds = match screen {
                Some(s) => node.bounds.clip(s),
                None => Some(node.bounds),
            };
            bounds.filter(|_| visible)
        })
        .collect();

    for i in 0..n {
        if tree.nodes[i].label.as_deref() == Some("Clipboard") && says_copied(tree, &children, i) {
            let mut stack = vec![i];
            while let Some(d) = stack.pop() {
                clipped[d] = None;
                stack.extend(&children[d]);
            }
        }
    }

    let mut absorbed_by: Vec<Option<usize>> = vec![None; n];
    let mut merged: Vec<Vec<usize>> = vec![Vec::new(); n];
    for i in 0..n {
        let node = &tree.nodes[i];
        let pressable = node.actions.intersects(Actions::TAP | Actions::LONG_PRESS);
        if clipped[i].is_none() || !pressable || absorbed_by[i].is_some() {
            continue;
        }
        if let Some(label) = &node.label {
            hide_repeats(tree, &children, i, label, &mut absorbed_by);
            continue;
        }
        let mut stack: Vec<usize> = children[i].iter().rev().copied().collect();
        while let Some(d) = stack.pop() {
            let child = &tree.nodes[d];
            if !child.actions.is_empty() {
                continue;
            }
            // An iOS form row (`XCUIElementTypeCell`) holds its slider, which XCTest reports with no action.
            if clipped[d].is_some()
                && child.label.is_some()
                && !child.role.is_text_entry()
                && child.role != Role::Slider
            {
                absorbed_by[d] = Some(i);
                merged[i].push(d);
            }
            stack.extend(children[d].iter().rev());
        }
    }

    let mut dissolved = vec![false; n];
    let tappable = |i: usize| {
        tree.nodes[i]
            .actions
            .intersects(Actions::TAP | Actions::LONG_PRESS)
    };
    for i in 0..n {
        let node = &tree.nodes[i];
        if clipped[i].is_none() || !tappable(i) || absorbed_by[i].is_some() {
            continue;
        }
        let wrapper = matches!(node.role, Role::Cell | Role::Other);
        let mut stack: Vec<usize> = children[i].clone();
        let mut twins = Vec::new();
        while let Some(d) = stack.pop() {
            let child = &tree.nodes[d];
            let same = match &node.label {
                Some(label) => child.label.as_ref() == Some(label),
                None => child.label.is_some() && child.flags.contains(NodeFlags::ENABLED),
            };
            if child.role == Role::Button
                && tappable(d)
                && same
                && clipped[d].is_some()
                && absorbed_by[d].is_none()
            {
                twins.push(d);
            }
            stack.extend(&children[d]);
        }
        let plain_wrapper = node.label.is_some() || merged[i].is_empty();
        match twins.as_slice() {
            [_] if wrapper && plain_wrapper => dissolved[i] = true,
            [d] if node.label.is_some() => absorbed_by[*d] = Some(i),
            _ => {}
        }
    }

    let in_keyboard = |i: usize| {
        let w = tree.nodes[i].window;
        tree.windows
            .iter()
            .any(|win| win.id == w && win.kind == "input_method")
    };
    let mut out: Vec<Node> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut kept_as: Vec<Option<usize>> = vec![None; n];
    for i in reading_order(tree, &children) {
        let node = &tree.nodes[i];
        let Some(bounds) = clipped[i] else { continue };
        if absorbed_by[i].is_some() || dissolved[i] {
            continue;
        }
        if in_keyboard(i) {
            // Typing is `type`, not tapping keys, and sixty key nodes turn every typed character into a new screen.
            if node.parent.is_none() {
                kept_as[i] = Some(out.len());
                out.push(Node {
                    raw: i,
                    parent: None,
                    depth: 0,
                    role: Role::Keyboard,
                    label: None,
                    value: None,
                    hint: None,
                    id: None,
                    bounds,
                    state: state_of(node.flags),
                    actions: Actions::empty(),
                    position: None,
                    collection: None,
                    absorbed: Vec::new(),
                });
            }
            continue;
        }
        let texts: Vec<&str> = merged[i]
            .iter()
            .filter_map(|&d| tree.nodes[d].label.as_deref())
            .collect();
        let state_word = |l: &Option<String>| {
            node.flags.contains(NodeFlags::CHECKABLE)
                && l.as_deref()
                    .is_some_and(|l| matches!(l.trim().to_lowercase().as_str(), "on" | "off"))
        };
        let (label, hint) = match texts.split_first() {
            Some((first, rest)) => {
                let mut hints: Vec<&str> = Vec::new();
                for h in node.hint.as_deref().into_iter().chain(rest.iter().copied()) {
                    if h != *first && !hints.contains(&h) {
                        hints.push(h);
                    }
                }
                (
                    Some(first.to_string()),
                    (!hints.is_empty()).then(|| hints.join(" · ")),
                )
            }
            None => (node.label.clone(), node.hint.clone()),
        };
        let label = if state_word(&label) { None } else { label };
        let scrollable =
            node.actions.intersects(Actions::SCROLL) || node.flags.contains(NodeFlags::SCROLLABLE);
        let separator = node.actions.is_empty()
            && node.value.is_none()
            && hint.is_none()
            && label.as_deref().is_some_and(is_separator);
        let keep = !node.actions.is_empty()
            || (label.is_some() && !separator)
            || node.value.is_some()
            || hint.is_some()
            || node.role.is_text_entry()
            || node.role == Role::ProgressIndicator
            || node.role == Role::Keyboard
            || node.role == Role::WebView
            || scrollable
            || fixed_bar(tree, &children, &clipped, i);
        // The header's `app` line names the app, so iOS's application node, whose label is that name, says nothing.
        if !keep || (node.class == "XCUIElementTypeApplication" && node.actions.is_empty()) {
            continue;
        }
        // iOS lists every disabled row chevron as a button named "chevron" after its row.
        if node.role == Role::Button
            && !node.flags.contains(NodeFlags::ENABLED)
            && label.as_deref() == Some("chevron")
        {
            continue;
        }
        let mut role = node.role;
        if role == Role::Other && node.actions.intersects(Actions::TAP | Actions::LONG_PRESS) {
            role = Role::Button;
        }
        let parent =
            std::iter::successors(node.parent, |&p| tree.nodes[p].parent).find_map(|p| kept_as[p]);
        let key = (
            parent,
            role,
            label.clone(),
            [bounds.x, bounds.y, bounds.w, bounds.h].map(f32::to_bits),
        );
        if label.is_some() && !seen.insert(key) {
            continue;
        }
        kept_as[i] = Some(out.len());
        out.push(Node {
            raw: i,
            parent,
            depth: parent.map_or(0, |p| out[p].depth + 1),
            role,
            label,
            value: node.value.clone(),
            hint,
            id: node
                .resource_id
                .clone()
                .or_else(|| match merged[i].as_slice() {
                    [only] => tree.nodes[*only].resource_id.clone(),
                    _ => None,
                })
                .or_else(|| wrapper_id(tree, &children, i)),
            bounds,
            state: if role == Role::ProgressIndicator && node.shows_amount() {
                state_of(node.flags) | ElementState::DETERMINATE
            } else {
                state_of(node.flags)
            },
            actions: node.actions,
            position: node.item,
            collection: node.collection,
            absorbed: merged[i].clone(),
        });
    }
    web_link_names(web_forms(fold_wrappers(drop_echoes(out))))
}

/// Flutter's `Semantics(identifier:)` around a button gives the id to a node of its own, with the button's bounds and
/// the button as its only child, which says nothing else (decision D272). The control takes the id of the nearest such
/// wrapper.
fn wrapper_id(tree: &RawTree, children: &[Vec<usize>], i: usize) -> Option<String> {
    let bounds = tree.nodes[i].bounds;
    let mut at = i;
    while let Some(p) = tree.nodes[at].parent {
        let w = &tree.nodes[p];
        if w.bounds != bounds
            || children[p].len() != 1
            || w.label.is_some()
            || w.value.is_some()
            || w.hint.is_some()
            || !w.actions.is_empty()
        {
            return None;
        }
        if w.resource_id.is_some() {
            return w.resource_id.clone();
        }
        at = p;
    }
    None
}

const BAR_EDGE: f32 = 1.0;

/// A page's fixed bar (Instagram's tab bar in Chrome, a site's header): as wide as the web view at least `BAR_WIDTH` of
/// it, no taller than `BAR_HEIGHT` of it, and flush with its bottom or its top. Chrome lists it as ordinary nodes, with
/// no draw order, so its bounds are the only record of what it covers.
pub fn page_bar(bar: Rect, web: Rect) -> bool {
    const BAR_WIDTH: f32 = 0.8;
    const BAR_HEIGHT: f32 = 0.5;
    bar.w >= web.w * BAR_WIDTH
        && bar.h <= web.h * BAR_HEIGHT
        && ((bar.y + bar.h - (web.y + web.h)).abs() <= BAR_EDGE || page_head(bar, web))
}

/// Whether `bar` starts at the top of the web view `web`.
pub fn page_head(bar: Rect, web: Rect) -> bool {
    (bar.y - web.y).abs() <= BAR_EDGE
}

/// Whether node `i` is a page's fixed bar, kept for its bounds; it prints no line of its own. A block of the page that
/// an edge of the web view cuts off is flush with it too, but parts of it are off screen, while all of a fixed bar
/// shows (Wikipedia's main page in Chrome).
fn fixed_bar(tree: &RawTree, children: &[Vec<usize>], clipped: &[Option<Rect>], i: usize) -> bool {
    let node = &tree.nodes[i];
    let Some(bounds) = clipped[i] else {
        return false;
    };
    if node.role != Role::Other
        || node.label.is_some()
        || !node.actions.is_empty()
        || children[i].is_empty()
    {
        return false;
    }
    let mut below = children[i].clone();
    while let Some(c) = below.pop() {
        if !tree.nodes[c].flags.contains(NodeFlags::VISIBLE_TO_USER) {
            return false;
        }
        below.extend(&children[c]);
    }
    std::iter::successors(node.parent, |&p| tree.nodes[p].parent)
        .find(|&p| tree.nodes[p].role == Role::WebView)
        .and_then(|p| clipped[p])
        .is_some_and(|web| page_bar(bounds, web))
}

/// Chrome names a link that has no text by its address: Hacker News's vote arrows read
/// `vote?id=50427362&how=up&goto=news`. The path before the query names it as well in fewer tokens.
fn web_link_names(mut nodes: Vec<Node>) -> Vec<Node> {
    for i in 0..nodes.len() {
        let in_web = std::iter::successors(nodes[i].parent, |&p| nodes[p].parent)
            .any(|p| nodes[p].role == Role::WebView);
        let n = &mut nodes[i];
        if !in_web || !n.actions.contains(Actions::TAP) {
            continue;
        }
        let Some((path, query)) = n.label.as_deref().and_then(|l| l.split_once('?')) else {
            continue;
        };
        let address = !path.is_empty()
            && query.contains('=')
            && !path.contains(char::is_whitespace)
            && !query.contains(char::is_whitespace);
        if address {
            n.label = Some(path.to_string());
        }
    }
    nodes
}

/// Safari forms (run i8f): a radio button is a group whose value is "0" or "1" beside a text with its label, every
/// control (a time input is a group) has a text beside it that repeats its label (the page's `<label>`), a fieldset's legend repeats the group's
/// name, and the scroll bars are elements of their own. Chrome's labels repeat their field the same way.
fn web_forms(mut nodes: Vec<Node>) -> Vec<Node> {
    let key = |l: &str| l.trim().trim_end_matches(':').trim().to_lowercase();
    let mut kids: Vec<Vec<usize>> = vec![Vec::new(); nodes.len() + 1];
    for (i, n) in nodes.iter().enumerate() {
        kids[n.parent.unwrap_or(nodes.len())].push(i);
    }
    let in_web = |nodes: &[Node], i: usize| {
        std::iter::successors(nodes[i].parent, |&p| nodes[p].parent)
            .any(|p| nodes[p].role == Role::WebView)
    };
    let siblings = |nodes: &[Node], i: usize| kids[nodes[i].parent.unwrap_or(nodes.len())].clone();
    for i in 0..nodes.len() {
        let n = &nodes[i];
        let Some(label) = n.label.as_deref().map(key) else {
            continue;
        };
        let radio = n.role == Role::Other
            && matches!(n.value.as_deref(), Some("0" | "1"))
            && in_web(&nodes, i)
            && siblings(&nodes, i).iter().any(|&j| {
                j != i
                    && nodes[j].role == Role::Text
                    && nodes[j].label.as_deref().map(key).as_deref() == Some(label.as_str())
            });
        if radio {
            let on = nodes[i].value.as_deref() == Some("1");
            let m = &mut nodes[i];
            m.role = Role::Radio;
            m.value = None;
            m.state.insert(ElementState::CHECKABLE);
            m.state.set(ElementState::CHECKED, on);
        }
    }
    let drop: Vec<bool> = (0..nodes.len())
        .map(|i| {
            let n = &nodes[i];
            let Some(label) = n.label.as_deref().map(key) else {
                return false;
            };
            let scroll_bar = n.role == Role::Other
                && n.actions.is_empty()
                && label.contains(" scroll bar, ")
                && (label.ends_with(" page") || label.ends_with(" pages"));
            let echo = n.role == Role::Text
                && n.actions.is_empty()
                && kids[i].is_empty()
                && in_web(&nodes, i)
                && (n.parent.is_some_and(|p| {
                    nodes[p].label.as_deref().map(key).as_deref() == Some(label.as_str())
                }) || siblings(&nodes, i).iter().any(|&j| {
                    j != i
                        && !matches!(nodes[j].role, Role::Text | Role::Link | Role::Heading)
                        && nodes[j]
                            .label
                            .as_deref()
                            .or(nodes[j].hint.as_deref())
                            .map(key)
                            .as_deref()
                            == Some(label.as_str())
                }));
            scroll_bar || echo
        })
        .collect();
    remove(nodes, &drop)
}

/// A leaf with no action that only repeats its parent's label (MagicOS Settings nests a toolbar named "Settings" in an
/// app bar named "Settings") says nothing new, and neither does a text inside a field that repeats what the field holds
/// (Safari puts the text typed into a page's search field in a text of its own), and neither does the row a closed
/// dropdown draws to show its choice (an Android `Spinner` whose adapter draws the dropdown's own checkable row there:
/// the testbed's and MagicOS's read `checkbox "Pro" off` inside `menu "Plan" "Pro"`).
fn drop_echoes(nodes: Vec<Node>) -> Vec<Node> {
    let mut has_child = vec![false; nodes.len()];
    for n in &nodes {
        if let Some(p) = n.parent {
            has_child[p] = true;
        }
    }
    let echo: Vec<bool> = nodes
        .iter()
        .enumerate()
        .map(|(i, n)| {
            !has_child[i]
                && n.actions.is_empty()
                && (n.value.is_none() || n.value == n.label)
                && n.hint.is_none()
                && n.label.is_some()
                && n.parent.is_some_and(|p| {
                    let parent = &nodes[p];
                    (parent.label == n.label && parent.actions.is_empty())
                        || ((parent.role.is_text_entry() || parent.role == Role::Menu)
                            && parent.value == n.label)
                })
        })
        .collect();
    remove(nodes, &echo)
}

/// Drops the marked nodes; their children move up to the nearest kept ancestor.
fn remove(nodes: Vec<Node>, drop: &[bool]) -> Vec<Node> {
    if !drop.contains(&true) {
        return nodes;
    }
    let mut index: Vec<Option<usize>> = vec![None; nodes.len()];
    let mut up: Vec<Option<usize>> = vec![None; nodes.len()];
    let mut out: Vec<Node> = Vec::with_capacity(nodes.len());
    for (i, mut n) in nodes.into_iter().enumerate() {
        let parent = n.parent.and_then(|p| index[p].or(up[p]));
        if drop[i] {
            up[i] = parent;
            continue;
        }
        n.parent = parent;
        n.depth = parent.map_or(0, |p| out[p].depth + 1);
        index[i] = Some(out.len());
        out.push(n);
    }
    out
}

/// Points of a scrolled-off row that can still show; less than any tap target.
const SLIVER: f32 = 12.0;

/// MagicOS wraps one control in unlabeled tappable layouts (three around the Settings search box) and names a card
/// on the layout around its unlabeled button (the Light and Dark cards, "Dark,Selected"). Either way the screen holds
/// one control, and so is a group named like its only child or an inert copy lying on a control. An unlabeled row the list has almost scrolled away shows a few points of nothing.
fn fold_wrappers(mut nodes: Vec<Node>) -> Vec<Node> {
    let mut kids: Vec<Vec<usize>> = vec![Vec::new(); nodes.len()];
    for (i, n) in nodes.iter().enumerate() {
        if let Some(p) = n.parent {
            kids[p].push(i);
        }
    }
    let tappable = |n: &Node| n.actions.intersects(Actions::TAP | Actions::LONG_PRESS);
    let bare = |n: &Node| n.label.is_none() && n.value.is_none() && n.hint.is_none();
    let mut drop = vec![false; nodes.len()];
    let place = |n: &Node| {
        (
            n.label.clone(),
            [n.bounds.x, n.bounds.y, n.bounds.w, n.bounds.h].map(f32::to_bits),
        )
    };
    let controls: std::collections::HashSet<_> = nodes
        .iter()
        .filter(|n| !n.actions.is_empty() && n.label.is_some())
        .map(place)
        .collect();
    for i in 0..nodes.len() {
        let n = &nodes[i];
        // Safari wraps its page in an unlabeled group and three web views; the one that scrolls carries the pages.
        if let [c] = kids[i][..]
            && n.actions.is_empty()
            && bare(n)
            && n.collection.is_none()
        {
            let in_page = std::iter::successors(n.parent, |&p| nodes[p].parent)
                .any(|p| nodes[p].role == Role::WebView && !drop[p]);
            let wrapper = match n.role {
                Role::WebView => nodes[c].role == Role::WebView || in_page,
                Role::Other => true,
                _ => false,
            };
            if wrapper {
                drop[i] = true;
                continue;
            }
        }
        // Safari, Hacker News: a time's `title` names a group around its one link ("2026-11-09T16:00:45" around
        // "2 hours ago"); the group split the row's line of text and links in two and printed the title besides.
        if let [c] = kids[i][..]
            && n.role == Role::Other
            && n.actions.is_empty()
            && n.value.is_none()
            && n.hint.is_none()
            && n.collection.is_none()
            && tappable(&nodes[c])
            && nodes[c].label.is_some()
            && kids[c].is_empty()
            && std::iter::successors(n.parent, |&p| nodes[p].parent)
                .any(|p| nodes[p].role == Role::WebView)
        {
            drop[i] = true;
            continue;
        }
        // iOS Contacts: button "Message" holds an unlabeled button that takes the name of its "Message" icon.
        if let [c] = kids[i][..]
            && !n.actions.is_empty()
            && n.label.is_some()
            && kids[c].is_empty()
            && nodes[c].value.is_none()
            && place(&nodes[c]) == place(n)
        {
            drop[c] = true;
        }
        // iOS Settings: cell "On/Off Labels" (value "0") around switch "On/Off Labels"; link around a copy of itself.
        if let [c] = kids[i][..]
            && !drop[c]
            && tappable(n)
            && tappable(&nodes[c])
            && n.label.is_some()
            && nodes[c].label == n.label
            && (n.value.is_none() || nodes[c].value == n.value)
            && (n.hint.is_none() || nodes[c].hint == n.hint)
        {
            drop[i] = true;
            continue;
        }
        if n.actions.is_empty()
            && kids[i].is_empty()
            && n.value.is_none()
            && n.hint.is_none()
            && n.label.is_some()
            && controls.contains(&place(n))
        {
            drop[i] = true;
            continue;
        }
        let plain = n.collection.is_none()
            && n.value.is_none()
            && n.hint.is_none()
            && !n.role.is_text_entry()
            && matches!(n.role, Role::Button | Role::Other | Role::Cell);
        if !plain {
            continue;
        }
        if n.label.is_none()
            && n.actions
                .difference(Actions::TAP | Actions::LONG_PRESS)
                .is_empty()
        {
            let sliver = n.bounds.h.min(n.bounds.w) < SLIVER
                && kids[i].is_empty()
                && n.parent
                    .is_some_and(|p| nodes[p].actions.intersects(Actions::SCROLL));
            if sliver {
                drop[i] = true;
                continue;
            }
            if let [c] = kids[i][..]
                && (tappable(&nodes[c])
                    || nodes[c].role.is_text_entry()
                    || nodes[c].role == Role::Slider)
            {
                drop[i] = true;
            }
            continue;
        }
        let Some(label) = n.label.clone() else {
            continue;
        };
        if !n.actions.is_empty() {
            continue;
        }
        if let [c] = kids[i][..]
            && nodes[c].label.as_ref() == Some(&label)
        {
            drop[i] = true;
            continue;
        }
        let (buttons, rest): (Vec<usize>, Vec<usize>) = kids[i]
            .iter()
            .partition(|&&c| tappable(&nodes[c]) && bare(&nodes[c]) && kids[c].is_empty());
        let echoes = rest.iter().all(|&c| {
            kids[c].is_empty()
                && nodes[c].actions.is_empty()
                && nodes[c].label.as_deref().is_some_and(|l| label.contains(l))
        });
        let [b] = buttons[..] else { continue };
        if !echoes {
            continue;
        }
        let (name, selected) = match label.rsplit_once(',') {
            Some((name, flag)) if flag.trim().eq_ignore_ascii_case("selected") => {
                (name.trim().to_string(), true)
            }
            _ => (label, false),
        };
        let button = &mut nodes[b];
        button.label = Some(name);
        if selected {
            button.state |= ElementState::SELECTED;
        }
        if matches!(button.role, Role::Other | Role::Image) {
            button.role = Role::Button;
        }
        drop[i] = true;
        for &c in &rest {
            drop[c] = true;
        }
    }
    remove(nodes, &drop)
}

/// A labeled control is one element to a screen reader: its icons and the texts its label already holds add nothing.
/// A text node that is only the punctuation a page puts between inline elements (`,`, ` · `, `• `): it tells a model
/// nothing and costs a line.
fn is_separator(label: &str) -> bool {
    label.chars().all(|c| {
        c.is_whitespace()
            || matches!(
                c,
                '·' | '•' | ',' | '.' | ';' | ':' | '|' | '/' | '-' | '–' | '—'
            )
    })
}

fn hide_repeats(
    tree: &RawTree,
    children: &[Vec<usize>],
    control: usize,
    label: &str,
    absorbed_by: &mut [Option<usize>],
) {
    let mut stack: Vec<usize> = children[control].clone();
    while let Some(d) = stack.pop() {
        let child = &tree.nodes[d];
        let repeats = child.label.as_deref().is_some_and(|l| {
            let l = l.trim().to_lowercase();
            !l.is_empty() && label.to_lowercase().contains(&l)
        });
        // Android rows put a tappable TextView over the row's own label (the Clock alarm's time); it is the row.
        if !child.actions.is_empty() && !(child.role == Role::Text && repeats) {
            continue;
        }
        if child.role == Role::Image || repeats {
            absorbed_by[d] = Some(control);
        }
        stack.extend(&children[d]);
    }
}

/// Siblings whose vertical centers fall in the same band this tall, in points, read as one row.
const ROW_BAND_PT: f32 = 8.0;
/// Siblings whose tops line up within `ROW_BAND_PT` also read as one row while neither is this much taller.
const ROW_HEIGHT_RATIO: f32 = 1.5;

/// Orders `(id, bounds)` items top to bottom, then left to right inside a row. A row starts at the first item whose
/// center is more than `ROW_BAND_PT` below the row's first center, unless it is a tile of about the same height whose
/// top lines up with the first's (decision D878); fixed bands would split two controls whose centers straddle a band
/// edge.
fn rows_then_columns(mut items: Vec<(usize, Rect)>) -> Vec<usize> {
    let center = |r: &Rect| r.y + r.h / 2.0;
    items.sort_by(|a, b| center(&a.1).total_cmp(&center(&b.1)));
    let mut ordered = Vec::with_capacity(items.len());
    let mut row: Vec<(usize, Rect)> = Vec::new();
    for item in items {
        if row.first().is_some_and(|(_, first)| {
            let r = &item.1;
            let level = (r.y - first.y).abs() <= ROW_BAND_PT
                && r.h.max(first.h) <= ROW_HEIGHT_RATIO * r.h.min(first.h);
            center(r) - center(first) > ROW_BAND_PT && !level
        }) {
            row.sort_by(|a, b| a.1.x.total_cmp(&b.1.x));
            ordered.extend(row.drain(..).map(|r| r.0));
        }
        row.push(item);
    }
    row.sort_by(|a, b| a.1.x.total_cmp(&b.1.x));
    ordered.extend(row.into_iter().map(|r| r.0));
    ordered
}

/// Preorder with siblings top to bottom by center, then left to right (the agent lists a window's views in z
/// order, which puts an app bar after the list it overlaps), and the keyboard window last.
fn reading_order(tree: &RawTree, children: &[Vec<usize>]) -> Vec<usize> {
    let is_keyboard = |i: &usize| {
        let w = tree.nodes[*i].window;
        tree.windows
            .iter()
            .any(|win| win.id == w && win.kind == "input_method")
    };
    let mut roots: Vec<usize> = (0..tree.nodes.len())
        .filter(|&i| tree.nodes[i].parent.is_none())
        .collect();
    roots.sort_by_key(is_keyboard);
    let mut order = Vec::with_capacity(tree.nodes.len());
    let mut stack: Vec<usize> = roots.into_iter().rev().collect();
    while let Some(i) = stack.pop() {
        order.push(i);
        let kids = rows_then_columns(
            children[i]
                .iter()
                .map(|&k| (k, tree.nodes[k].bounds))
                .collect(),
        );
        stack.extend(kids.into_iter().rev());
    }
    order
}

fn state_of(f: NodeFlags) -> ElementState {
    let pairs = [
        (NodeFlags::ENABLED, ElementState::ENABLED),
        (NodeFlags::FOCUSED, ElementState::FOCUSED),
        (NodeFlags::SELECTED, ElementState::SELECTED),
        (NodeFlags::CHECKED, ElementState::CHECKED),
        (NodeFlags::CHECKABLE, ElementState::CHECKABLE),
        (NodeFlags::EXPANDED, ElementState::EXPANDED),
        (NodeFlags::COLLAPSED, ElementState::COLLAPSED),
        (NodeFlags::PASSWORD, ElementState::PASSWORD),
        (NodeFlags::CUT_VALUE, ElementState::CUT),
    ];
    pairs
        .iter()
        .filter(|(nf, _)| f.contains(*nf))
        .fold(ElementState::empty(), |s, (_, es)| s | *es)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::element::{Actions, Role};
    use crate::geometry::Scale;
    use crate::raw::RawTree;

    const FIXTURE: &str = include_str!("../tests/fixtures/android/handmade_settings.json");

    fn settings() -> Vec<Node> {
        prune(&RawTree::from_android_json(FIXTURE, Scale { density: 3.0 }).unwrap())
    }

    #[test]
    fn a_web_view_without_a_title_is_kept_so_what_is_in_it_is_known_to_be_web() {
        let json = r#"{"density":1.0,"windows":[],"nodes":[
            {"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,400,800],"f":"vVe"},
            {"p":0,"w":1,"cls":"android.webkit.WebView","b":[0,100,400,800],"f":"vVe"},
            {"p":1,"w":1,"cls":"android.widget.CheckBox","text":"Bacon","b":[10,200,40,230],"f":"vVe","a":["tap"]}
        ]}"#;
        let nodes = prune(&RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap());
        let roles: Vec<Role> = nodes.iter().map(|n| n.role).collect();
        assert_eq!(roles, [Role::WebView, Role::Checkbox]);
        assert_eq!(nodes[1].parent, Some(0));
    }

    #[test]
    fn text_made_only_of_separators_is_dropped_and_words_around_it_stay() {
        let json = r#"{"density":1.0,"windows":[],"nodes":[
            {"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,400,800],"f":"vVe"},
            {"p":0,"w":1,"cls":"android.widget.TextView","text":"the ","b":[0,10,40,30],"f":"vVe"},
            {"p":0,"w":1,"cls":"android.widget.TextView","text":" · ","b":[40,10,50,30],"f":"vVe"},
            {"p":0,"w":1,"cls":"android.widget.TextView","text":",","b":[50,10,60,30],"f":"vVe"},
            {"p":0,"w":1,"cls":"android.view.View","text":"• ","b":[0,40,20,60],"f":"vVe"},
            {"p":0,"w":1,"cls":"android.widget.TextView","text":"★","b":[0,70,20,90],"f":"vVe"},
            {"p":0,"w":1,"cls":"android.widget.TextView","text":"-","b":[0,100,20,120],"f":"vVe","a":["tap"]},
            {"p":0,"w":1,"cls":"android.widget.TextView","text":"7","b":[0,130,20,150],"f":"vVe"}
        ]}"#;
        let nodes = prune(&RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap());
        let labels: Vec<&str> = nodes.iter().filter_map(|n| n.label.as_deref()).collect();
        assert_eq!(labels, ["the ", "★", "-", "7"]);
    }

    #[test]
    fn controls_whose_centers_straddle_a_band_edge_still_read_left_to_right() {
        let at = |center: f32, x: f32| Rect {
            x,
            y: center - 20.0,
            w: 40.0,
            h: 40.0,
        };
        let row = vec![
            (7, at(186.7, 104.4)),
            (5, at(190.5, 0.0)),
            (6, at(186.7, 52.2)),
        ];
        assert_eq!(rows_then_columns(row), [5, 6, 7]);
        let two_rows = vec![
            (1, at(300.0, 0.0)),
            (2, at(100.0, 200.0)),
            (3, at(100.0, 10.0)),
        ];
        assert_eq!(rows_then_columns(two_rows), [3, 2, 1]);
    }

    /// Maps' Map Modes sheet in landscape on an iOS 26.5 Simulator: the two-line `Public Transport` put its center 9
    /// pt below the row's first, and it read after `Satellite`, which is to its right (decision D878).
    #[test]
    fn a_tile_made_taller_by_a_second_line_still_reads_in_its_row() {
        let json = r#"{"density":1.0,"windows":[],"nodes":[
            {"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,874,402],"f":"vVe"},
            {"p":0,"w":1,"cls":"android.widget.Button","text":"Explore","b":[31,225,112,313],"f":"vVe","a":["tap"]},
            {"p":0,"w":1,"cls":"android.widget.Button","text":"Driving","b":[100,224,192,313],"f":"vVe","a":["tap"]},
            {"p":0,"w":1,"cls":"android.widget.Button","text":"Satellite","b":[249,224,341,313],"f":"vVe","a":["tap"]},
            {"p":0,"w":1,"cls":"android.widget.Button","text":"Public Transport","b":[174,224,266,331],"f":"vVe","a":["tap"]},
            {"p":0,"w":1,"cls":"android.widget.Button","text":"Below","b":[31,340,112,400],"f":"vVe","a":["tap"]}
        ]}"#;
        let nodes = prune(&RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap());
        let labels: Vec<&str> = nodes.iter().filter_map(|n| n.label.as_deref()).collect();
        assert_eq!(
            labels,
            [
                "Explore",
                "Driving",
                "Public Transport",
                "Satellite",
                "Below"
            ]
        );
    }

    #[test]
    fn keeps_only_meaningful_nodes_in_preorder() {
        let nodes = settings();
        let raws: Vec<usize> = nodes.iter().map(|n| n.raw).collect();
        assert_eq!(raws, [1, 2, 3, 4, 7, 10, 13, 16, 17]);
        let parents: Vec<Option<usize>> = nodes.iter().map(|n| n.parent).collect();
        assert_eq!(
            parents,
            [
                None,
                None,
                None,
                Some(2),
                Some(2),
                Some(2),
                Some(2),
                Some(6),
                None
            ]
        );
        let depths: Vec<usize> = nodes.iter().map(|n| n.depth).collect();
        assert_eq!(depths, [0, 0, 0, 1, 1, 1, 1, 2, 0]);
    }

    #[test]
    fn rows_take_their_label_from_inert_text_children() {
        let nodes = settings();
        let row = &nodes[3];
        assert_eq!(row.role, Role::Button);
        assert_eq!(row.label.as_deref(), Some("Network & internet"));
        assert_eq!(row.hint.as_deref(), Some("Mobile, Wi‑Fi, hotspot"));
        assert_eq!(row.absorbed, [5, 6]);
        let dark = &nodes[6];
        assert_eq!(dark.label.as_deref(), Some("Dark theme"));
        assert_eq!(
            dark.hint.as_deref(),
            Some("Will turn on automatically at sunset")
        );
        assert_eq!(nodes[7].role, Role::Switch);
        assert!(nodes[7].state.contains(ElementState::CHECKED));
    }

    #[test]
    fn scroll_only_containers_do_not_absorb_text() {
        let json = r#"{"windows":[],"nodes":[
            {"p":-1,"w":1,"cls":"android.widget.ScrollView","b":[0,0,100,100],"f":"vVeS","a":["scroll_down"]},
            {"p":0,"w":1,"cls":"android.widget.TextView","text":"Terms","b":[0,0,100,20],"f":"vVe"}
        ]}"#;
        let nodes = prune(&RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap());
        assert_eq!(nodes.len(), 2);
        assert_eq!(nodes[0].label, None);
        assert_eq!(nodes[0].actions, Actions::SCROLL_DOWN);
        assert_eq!(nodes[1].label.as_deref(), Some("Terms"));
    }

    #[test]
    fn an_app_bar_listed_after_its_list_prints_first_and_a_row_reads_left_to_right() {
        let json = r#"{"windows":[{"id":1,"type":"application","bounds":[0,0,100,300]}],"nodes":[
            {"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,100,300],"f":"vVe"},
            {"p":0,"w":1,"cls":"android.widget.ListView","b":[0,100,100,300],"f":"vVeS","a":["scroll_down"]},
            {"p":1,"w":1,"cls":"android.widget.TextView","text":"Row","b":[0,100,100,150],"f":"vVe"},
            {"p":0,"w":1,"cls":"android.widget.TextView","text":"Right","b":[60,10,100,40],"f":"vVe"},
            {"p":0,"w":1,"cls":"android.widget.TextView","text":"Left","b":[0,11,40,41],"f":"vVe"},
            {"p":0,"w":1,"cls":"android.widget.TextView","text":"Title","b":[0,0,100,10],"f":"vVe"}
        ]}"#;
        let nodes = prune(&RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap());
        let labels: Vec<_> = nodes
            .iter()
            .map(|n| n.label.as_deref().unwrap_or("-"))
            .collect();
        assert_eq!(labels, ["Title", "Left", "Right", "-", "Row"]);
        assert_eq!(nodes[4].parent, Some(3));
    }

    #[test]
    fn the_keyboard_window_prints_after_the_windows_it_covers() {
        let json = r#"{"windows":[
            {"id":2,"type":"input_method","bounds":[0,200,100,300]},
            {"id":1,"type":"application","bounds":[0,0,100,300]}],"nodes":[
            {"p":-1,"w":2,"cls":"android.widget.FrameLayout","text":"keys","b":[0,200,100,300],"f":"vVe"},
            {"p":-1,"w":1,"cls":"android.widget.TextView","text":"app","b":[0,0,100,20],"f":"vVe"}
        ]}"#;
        let nodes = prune(&RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap());
        let labels: Vec<_> = nodes
            .iter()
            .map(|n| n.label.as_deref().unwrap_or("-"))
            .collect();
        assert_eq!(labels, ["app", "-"]);
        assert_eq!(nodes[1].role, Role::Keyboard);
    }

    #[test]
    fn the_keyboard_window_is_one_node_without_its_keys() {
        let json = r#"{"windows":[
            {"id":2,"type":"input_method","bounds":[0,200,100,300]},
            {"id":1,"type":"application","bounds":[0,0,100,300]}],"nodes":[
            {"p":-1,"w":2,"cls":"android.widget.FrameLayout","b":[0,200,100,300],"f":"vVe"},
            {"p":0,"w":2,"cls":"android.widget.Button","text":"q","b":[0,200,10,220],"f":"vVe","a":["tap"]},
            {"p":0,"w":2,"cls":"android.widget.Button","text":"w","b":[10,200,20,220],"f":"vVe","a":["tap"]},
            {"p":-1,"w":1,"cls":"android.widget.TextView","text":"app","b":[0,0,100,20],"f":"vVe"}
        ]}"#;
        let nodes = prune(&RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap());
        assert_eq!(nodes.len(), 2);
        assert_eq!(nodes[1].role, Role::Keyboard);
        assert_eq!(nodes[1].bounds.y, 200.0);
    }

    #[test]
    fn a_node_the_platform_calls_invisible_only_because_the_keyboard_covers_it_is_kept() {
        let json = r#"{"windows":[
            {"id":2,"type":"input_method","bounds":[0,200,100,300]},
            {"id":1,"type":"application","bounds":[0,0,100,300]}],"nodes":[
            {"p":-1,"w":2,"cls":"android.widget.FrameLayout","b":[0,200,100,300],"f":"vVe"},
            {"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,100,300],"f":"vVe"},
            {"p":1,"w":1,"cls":"android.widget.Button","text":"Send","b":[0,230,100,260],"f":"ve","a":["tap"]},
            {"p":1,"w":1,"cls":"android.widget.Button","text":"Hidden","b":[0,100,100,130],"f":"ve","a":["tap"]}
        ]}"#;
        let nodes = prune(&RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap());
        let labels: Vec<_> = nodes.iter().filter_map(|n| n.label.as_deref()).collect();
        assert_eq!(labels, ["Send"]);
    }

    #[test]
    fn texts_that_repeat_in_a_merged_label_are_said_once() {
        let json = r#"{"windows":[{"id":1,"type":"application","bounds":[0,0,400,200]}],"nodes":[
            {"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,400,200],"f":"vVe"},
            {"p":0,"w":1,"cls":"android.widget.Button","hint":"Go forward","b":[0,0,100,50],"f":"vVe","a":["tap"]},
            {"p":1,"w":1,"cls":"android.widget.TextView","text":"Go forward","b":[0,0,50,50],"f":"vVe"},
            {"p":1,"w":1,"cls":"android.widget.TextView","text":"Go forward","b":[50,0,100,50],"f":"vVe"},
            {"p":0,"w":1,"cls":"android.widget.Button","b":[0,100,100,150],"f":"vVe","a":["tap"]},
            {"p":4,"w":1,"cls":"android.widget.TextView","text":"Home","b":[0,100,50,150],"f":"vVe"},
            {"p":4,"w":1,"cls":"android.widget.TextView","text":"News","b":[50,100,100,150],"f":"vVe"},
            {"p":4,"w":1,"cls":"android.widget.TextView","text":"News","b":[50,120,100,150],"f":"vVe"}
        ]}"#;
        let nodes = prune(&RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap());
        let said: Vec<_> = nodes
            .iter()
            .map(|n| (n.label.as_deref(), n.hint.as_deref()))
            .collect();
        assert_eq!(
            said,
            [(Some("Go forward"), None), (Some("Home"), Some("News"))]
        );
    }

    #[test]
    fn a_labeled_button_hides_its_icon_and_the_text_that_repeats_its_label() {
        let json = r#"{"app":{"bundle_id":"x","pid":1},"nodes":[
            {"p":-1,"cls":"XCUIElementTypeOther","b":[0,0,100,100],"f":"vVe"},
            {"p":0,"cls":"XCUIElementTypeButton","text":"Taps","a":["tap"],"b":[0,50,40,90],"f":"vVes"},
            {"p":1,"cls":"XCUIElementTypeImage","text":"hand.tap","b":[10,55,30,70],"f":"vVe"},
            {"p":1,"cls":"XCUIElementTypeStaticText","text":"Taps","b":[10,75,30,85],"f":"vVe"},
            {"p":0,"cls":"XCUIElementTypeButton","text":"Wi-Fi","a":["tap"],"b":[40,50,100,90],"f":"vVe"},
            {"p":4,"cls":"XCUIElementTypeStaticText","text":"Connected","b":[50,75,90,85],"f":"vVe"}
        ]}"#;
        let nodes = prune(&RawTree::from_ios_json(json).unwrap());
        let labels: Vec<_> = nodes
            .iter()
            .map(|n| n.label.as_deref().unwrap_or("-"))
            .collect();
        assert_eq!(labels, ["Taps", "Wi-Fi", "Connected"]);
    }

    #[test]
    fn a_labeled_button_hides_texts_its_label_already_holds() {
        let json = r#"{"app":{"bundle_id":"x","pid":1},"nodes":[
            {"p":-1,"cls":"XCUIElementTypeOther","b":[0,0,400,200],"f":"vVe"},
            {"p":0,"cls":"XCUIElementTypeButton","text":"Apple Account, Sign in to iCloud.","a":["tap"],"b":[0,0,400,80],"f":"vVe"},
            {"p":1,"cls":"XCUIElementTypeStaticText","text":"Apple Account","b":[10,10,200,30],"f":"vVe"},
            {"p":1,"cls":"XCUIElementTypeStaticText","text":"Sign in to iCloud.","b":[10,40,300,60],"f":"vVe"}
        ]}"#;
        let nodes = prune(&RawTree::from_ios_json(json).unwrap());
        assert_eq!(nodes.len(), 1, "{nodes:#?}");
    }

    #[test]
    fn drops_invisible_and_offscreen_and_zero_area() {
        let json = r#"{"windows":[{"id":1,"type":"application","bounds":[0,0,100,200]}],"nodes":[
            {"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,100,200],"f":"vVe"},
            {"p":0,"w":1,"cls":"android.widget.TextView","text":"hidden","b":[0,0,100,20],"f":"ve"},
            {"p":0,"w":1,"cls":"android.widget.TextView","text":"below","b":[0,300,100,320],"f":"vVe"},
            {"p":0,"w":1,"cls":"android.widget.TextView","text":"flat","b":[0,50,100,50],"f":"vVe"},
            {"p":0,"w":1,"cls":"android.widget.TextView","text":"half","b":[0,190,100,210],"f":"vVe"}
        ]}"#;
        let nodes = prune(&RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap());
        assert_eq!(nodes.len(), 1);
        assert_eq!(nodes[0].label.as_deref(), Some("half"));
        assert_eq!(nodes[0].bounds.h, 10.0, "clipped to the screen");
    }

    #[test]
    fn the_clipboard_confirmation_our_own_paste_raises_is_not_part_of_the_screen() {
        let json = r#"{"windows":[{"id":1,"type":"application","bounds":[0,0,400,800]}],"nodes":[
            {"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,400,800],"f":"vVe"},
            {"p":0,"w":1,"cls":"android.widget.Button","text":"Save","a":["tap"],"b":[0,100,100,160],"f":"vVe"},
            {"p":0,"w":1,"cls":"android.view.ViewGroup","desc":"Clipboard","b":[0,700,400,800],"f":"vVe"},
            {"p":2,"w":1,"cls":"android.widget.Button","desc":"Clipboard","a":["tap"],"b":[0,700,100,800],"f":"vVe"},
            {"p":2,"w":1,"cls":"android.view.ViewGroup","desc":"Content copied","b":[100,700,400,800],"f":"vVe"},
            {"p":0,"w":1,"cls":"android.view.ViewGroup","desc":"Clipboard","b":[0,300,400,400],"f":"vVe"},
            {"p":5,"w":1,"cls":"android.widget.Button","text":"Clipboard","a":["tap"],"b":[0,300,100,400],"f":"vVe"}
        ]}"#;
        let nodes = prune(&RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap());
        let labels: Vec<_> = nodes.iter().filter_map(|n| n.label.as_deref()).collect();
        let kept: Vec<_> = nodes
            .iter()
            .filter(|n| n.label.as_deref() == Some("Clipboard"))
            .collect();
        assert_eq!(kept.len(), 1, "{labels:?}");
        assert_eq!((kept[0].role, kept[0].bounds.y), (Role::Button, 300.0));
        assert!(!labels.contains(&"Content copied"), "{labels:?}");
    }

    fn labels_and_roles(nodes: &[Node]) -> Vec<(Role, String)> {
        nodes
            .iter()
            .map(|n| (n.role, n.label.clone().unwrap_or_default()))
            .collect()
    }

    #[test]
    fn the_ios_application_node_is_not_listed_because_the_header_names_the_app() {
        let json = r#"{"app":{"bundle_id":"x","pid":1},"nodes":[
            {"p":-1,"cls":"XCUIElementTypeApplication","text":"Demo","b":[0,0,400,800],"f":"vVe"},
            {"p":0,"cls":"XCUIElementTypeStaticText","text":"Sign In","b":[16,100,200,140],"f":"vVe"},
            {"p":0,"cls":"XCUIElementTypeOther","text":"Tab Bar","b":[0,700,400,800],"f":"vVe"},
            {"p":2,"cls":"XCUIElementTypeButton","text":"Login","a":["tap"],"b":[100,710,200,790],"f":"vVe"}
        ]}"#;
        let nodes = prune(&RawTree::from_ios_json(json).unwrap());
        let shape: Vec<(&str, usize, Option<usize>)> = nodes
            .iter()
            .map(|n| (n.label.as_deref().unwrap_or_default(), n.depth, n.parent))
            .collect();
        assert_eq!(
            shape,
            [
                ("Sign In", 0, None),
                ("Tab Bar", 0, None),
                ("Login", 1, Some(1))
            ]
        );
    }

    #[test]
    fn a_row_named_by_one_text_has_that_texts_id() {
        let json = r#"{"app":{"bundle_id":"x","pid":1},"nodes":[
            {"p":-1,"cls":"XCUIElementTypeOther","b":[0,0,400,800],"f":"vVe"},
            {"p":0,"cls":"XCUIElementTypeCell","a":["tap"],"b":[0,100,400,150],"f":"vVe"},
            {"p":1,"cls":"XCUIElementTypeStaticText","id":"status","text":"Not signed in","b":[16,100,350,150],"f":"vVe"},
            {"p":0,"cls":"XCUIElementTypeCell","a":["tap"],"b":[0,200,400,250],"f":"vVe"},
            {"p":3,"cls":"XCUIElementTypeStaticText","id":"title","text":"Wi-Fi","b":[16,200,200,250],"f":"vVe"},
            {"p":3,"cls":"XCUIElementTypeStaticText","id":"detail","text":"Home","b":[200,200,350,250],"f":"vVe"},
            {"p":0,"cls":"XCUIElementTypeCell","id":"row","a":["tap"],"b":[0,300,400,350],"f":"vVe"},
            {"p":6,"cls":"XCUIElementTypeStaticText","id":"name","text":"About","b":[16,300,350,350],"f":"vVe"}
        ]}"#;
        let nodes = prune(&RawTree::from_ios_json(json).unwrap());
        let ids: Vec<(&str, Option<&str>)> = nodes
            .iter()
            .map(|n| (n.label.as_deref().unwrap_or_default(), n.id.as_deref()))
            .collect();
        assert_eq!(
            ids,
            [
                ("Not signed in", Some("status")),
                ("Wi-Fi", None),
                ("About", Some("row"))
            ]
        );
    }

    #[test]
    fn an_ios_cell_and_its_same_label_button_are_one_button() {
        let json = r#"{"app":{"bundle_id":"x","pid":1},"nodes":[
            {"p":-1,"cls":"XCUIElementTypeOther","b":[0,0,400,800],"f":"vVe"},
            {"p":0,"cls":"XCUIElementTypeTable","b":[0,0,400,800],"f":"vVeS","a":["scroll_down"]},
            {"p":1,"cls":"XCUIElementTypeCell","text":"Display & Text Size","a":["tap"],"b":[0,100,400,150],"f":"vVe"},
            {"p":2,"cls":"XCUIElementTypeButton","text":"Display & Text Size","a":["tap"],"b":[16,100,350,150],"f":"vVe"}
        ]}"#;
        let nodes = prune(&RawTree::from_ios_json(json).unwrap());
        assert_eq!(
            labels_and_roles(&nodes),
            [
                (Role::List, String::new()),
                (Role::Button, "Display & Text Size".to_string())
            ]
        );
        assert_eq!(nodes[1].parent, Some(0));
        assert_eq!(
            nodes[1].bounds.w, 334.0,
            "the inner button is what is tapped"
        );
    }

    #[test]
    fn an_android_clickable_row_and_its_same_label_button_are_one_button() {
        let json = r#"{"windows":[{"id":1,"type":"application","bounds":[0,0,400,800]}],"nodes":[
            {"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,400,800],"f":"vVe"},
            {"p":0,"w":1,"cls":"android.view.ViewGroup","desc":"Wi-Fi","b":[0,100,400,150],"f":"vVe","a":["tap"]},
            {"p":1,"w":1,"cls":"android.widget.Button","text":"Wi-Fi","b":[16,100,350,150],"f":"vVe","a":["tap"]}
        ]}"#;
        let nodes = prune(&RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap());
        assert_eq!(
            labels_and_roles(&nodes),
            [(Role::Button, "Wi-Fi".to_string())]
        );
    }

    #[test]
    fn a_switch_keeps_its_state_and_absorbs_the_same_label_button_inside_it() {
        let json = r#"{"app":{"bundle_id":"x","pid":1},"nodes":[
            {"p":-1,"cls":"XCUIElementTypeOther","b":[0,0,400,800],"f":"vVe"},
            {"p":0,"cls":"XCUIElementTypeSwitch","text":"Dark Appearance","a":["tap"],"b":[0,100,400,150],"f":"vVeC"},
            {"p":1,"cls":"XCUIElementTypeButton","text":"Dark Appearance","a":["tap"],"b":[0,100,400,150],"f":"vVe"}
        ]}"#;
        let nodes = prune(&RawTree::from_ios_json(json).unwrap());
        assert_eq!(
            labels_and_roles(&nodes),
            [(Role::Switch, "Dark Appearance".to_string())]
        );
    }

    #[test]
    fn two_different_buttons_that_share_a_label_stay_two() {
        let json = r#"{"windows":[{"id":1,"type":"application","bounds":[0,0,400,800]}],"nodes":[
            {"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,400,800],"f":"vVe"},
            {"p":0,"w":1,"cls":"android.widget.Button","text":"Edit","b":[0,100,100,150],"f":"vVe","a":["tap"]},
            {"p":0,"w":1,"cls":"android.widget.Button","text":"Edit","b":[0,200,100,250],"f":"vVe","a":["tap"]}
        ]}"#;
        let nodes = prune(&RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap());
        assert_eq!(nodes.len(), 2);
    }

    #[test]
    fn an_unlabeled_ios_cell_around_one_enabled_button_is_that_button() {
        let json = r#"{"app":{"bundle_id":"x","pid":1},"nodes":[
            {"p":-1,"cls":"XCUIElementTypeOther","b":[0,0,400,800],"f":"vVe"},
            {"p":0,"cls":"XCUIElementTypeTable","b":[0,0,400,800],"f":"vVeS","a":["scroll_down"]},
            {"p":1,"cls":"XCUIElementTypeCell","a":["tap"],"b":[0,100,400,150],"f":"vVe"},
            {"p":2,"cls":"XCUIElementTypeButton","text":"General","a":["tap"],"b":[0,100,350,150],"f":"vVe"},
            {"p":3,"cls":"XCUIElementTypeStaticText","text":"General","b":[16,110,100,140],"f":"vVe"},
            {"p":2,"cls":"XCUIElementTypeButton","text":"chevron","a":["tap"],"b":[360,110,380,140],"f":"vV"}
        ]}"#;
        let nodes = prune(&RawTree::from_ios_json(json).unwrap());
        let shown = labels_and_roles(&nodes);
        assert!(!shown.iter().any(|(r, _)| *r == Role::Cell), "{shown:?}");
        assert_eq!(
            shown.iter().filter(|(_, l)| l == "General").count(),
            1,
            "{shown:?}"
        );
    }

    #[test]
    fn a_cell_with_two_enabled_buttons_or_with_its_own_text_stays() {
        let two = r#"{"app":{"bundle_id":"x","pid":1},"nodes":[
            {"p":-1,"cls":"XCUIElementTypeTable","b":[0,0,400,800],"f":"vVeS","a":["scroll_down"]},
            {"p":0,"cls":"XCUIElementTypeCell","a":["tap"],"b":[0,100,400,150],"f":"vVe"},
            {"p":1,"cls":"XCUIElementTypeButton","text":"Reply","a":["tap"],"b":[0,100,100,150],"f":"vVe"},
            {"p":1,"cls":"XCUIElementTypeButton","text":"Delete","a":["tap"],"b":[200,100,300,150],"f":"vVe"}
        ]}"#;
        let nodes = prune(&RawTree::from_ios_json(two).unwrap());
        assert!(nodes.iter().any(|n| n.role == Role::Cell));
        let text = r#"{"windows":[{"id":1,"type":"application","bounds":[0,0,400,800]}],"nodes":[
            {"p":-1,"w":1,"cls":"android.view.ViewGroup","b":[0,100,400,150],"f":"vVe","a":["tap"]},
            {"p":0,"w":1,"cls":"android.widget.TextView","text":"Backup is on","b":[0,100,200,150],"f":"vVe"},
            {"p":0,"w":1,"cls":"android.widget.Button","text":"Turn off","b":[200,100,300,150],"f":"vVe","a":["tap"]}
        ]}"#;
        let nodes = prune(&RawTree::from_android_json(text, Scale { density: 1.0 }).unwrap());
        assert_eq!(nodes.len(), 2, "{:?}", labels_and_roles(&nodes));
        assert_eq!(nodes[0].label.as_deref(), Some("Backup is on"));
    }

    #[test]
    fn an_unlabeled_android_wrapper_around_one_button_is_that_button() {
        let json = r#"{"windows":[{"id":1,"type":"application","bounds":[0,0,400,800]}],"nodes":[
            {"p":-1,"w":1,"cls":"android.view.ViewGroup","b":[0,100,400,150],"f":"vVe","a":["tap"]},
            {"p":0,"w":1,"cls":"android.widget.Button","text":"Buy","b":[0,100,400,150],"f":"vVe","a":["tap"]}
        ]}"#;
        let nodes = prune(&RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap());
        assert_eq!(
            labels_and_roles(&nodes),
            [(Role::Button, "Buy".to_string())]
        );
    }

    #[test]
    fn unlabeled_tappable_wrappers_around_a_search_box_are_the_search_box() {
        let json = r#"{"windows":[{"id":1,"type":"application","bounds":[0,0,400,800]}],"nodes":[
            {"p":-1,"w":1,"cls":"android.widget.LinearLayout","b":[0,100,400,160],"f":"vVe","a":["tap"]},
            {"p":0,"w":1,"cls":"android.widget.LinearLayout","b":[0,100,400,160],"f":"vVe","a":["tap"]},
            {"p":1,"w":1,"cls":"android.widget.LinearLayout","b":[10,105,390,155],"f":"vVe","a":["tap"]},
            {"p":2,"w":1,"cls":"android.widget.EditText","hint":"Search query","b":[20,110,380,150],"f":"vVe","a":["tap","set_text"]},
            {"p":-1,"w":1,"cls":"android.widget.LinearLayout","b":[0,200,400,260],"f":"vVe","a":["tap"]},
            {"p":4,"w":1,"cls":"android.widget.ImageView","b":[0,200,60,260],"f":"vVe","a":["tap"]},
            {"p":4,"w":1,"cls":"android.widget.ImageView","b":[300,200,360,260],"f":"vVe","a":["tap"]}
        ]}"#;
        let nodes = prune(&RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap());
        assert_eq!(nodes[0].role, Role::TextField);
        assert_eq!(nodes[0].parent, None);
        assert_eq!(
            nodes.len(),
            4,
            "a wrapper around two controls stays: {nodes:#?}"
        );
    }

    #[test]
    fn a_labeled_card_around_one_unlabeled_button_is_that_button_and_says_it_is_selected() {
        let json = r#"{"windows":[{"id":1,"type":"application","bounds":[0,0,400,800]}],"nodes":[
            {"p":-1,"w":1,"cls":"android.widget.LinearLayout","desc":"Light","b":[0,100,190,300],"f":"vVe"},
            {"p":0,"w":1,"cls":"android.widget.ImageView","b":[10,110,180,250],"f":"vVe","a":["tap"]},
            {"p":-1,"w":1,"cls":"android.widget.LinearLayout","desc":"Dark,Selected","b":[200,100,390,300],"f":"vVe"},
            {"p":2,"w":1,"cls":"android.widget.ImageView","b":[210,110,380,250],"f":"vVe","a":["tap"]},
            {"p":2,"w":1,"cls":"android.widget.TextView","text":"Dark","b":[210,260,380,290],"f":"vVe"}
        ]}"#;
        let nodes = prune(&RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap());
        assert_eq!(
            labels_and_roles(&nodes),
            [
                (Role::Button, "Light".to_string()),
                (Role::Button, "Dark".to_string())
            ]
        );
        assert!(!nodes[0].state.contains(ElementState::SELECTED));
        assert!(nodes[1].state.contains(ElementState::SELECTED));
        assert!(nodes.iter().all(|n| n.parent.is_none()));
    }

    #[test]
    fn an_unlabeled_row_scrolled_almost_out_of_its_list_is_not_listed() {
        let json = r#"{"windows":[{"id":1,"type":"application","bounds":[0,0,400,800]}],"nodes":[
            {"p":-1,"w":1,"cls":"androidx.recyclerview.widget.RecyclerView","b":[0,100,400,800],"f":"vVeS","a":["scroll_fwd"]},
            {"p":0,"w":1,"cls":"android.widget.LinearLayout","b":[0,100,400,108],"f":"vVe","a":["tap"]},
            {"p":0,"w":1,"cls":"android.widget.LinearLayout","text":"Wi-Fi","b":[0,110,400,118],"f":"vVe","a":["tap"]},
            {"p":0,"w":1,"cls":"android.widget.ImageButton","b":[0,120,400,170],"f":"vVe","a":["tap"]}
        ]}"#;
        let nodes = prune(&RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap());
        let shown: Vec<_> = nodes
            .iter()
            .map(|n| (n.role, n.label.clone(), n.bounds.y))
            .collect();
        assert_eq!(nodes.len(), 3, "{shown:?}");
        assert_eq!(nodes[1].label.as_deref(), Some("Wi-Fi"));
        assert_eq!(nodes[2].bounds.y, 120.0);
    }

    #[test]
    fn a_group_named_like_its_only_control_is_that_control() {
        let json = r#"{"windows":[{"id":1,"type":"application","bounds":[0,0,400,800]}],"nodes":[
            {"p":-1,"w":1,"cls":"android.view.View","desc":"Play trailer","b":[0,100,400,300],"f":"vVe"},
            {"p":0,"w":1,"cls":"android.widget.Button","desc":"Play trailer","b":[150,150,250,250],"f":"vVe","a":["tap"]}
        ]}"#;
        let nodes = prune(&RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap());
        assert_eq!(
            labels_and_roles(&nodes),
            [(Role::Button, "Play trailer".to_string())]
        );
        assert_eq!(nodes[0].parent, None);
    }

    #[test]
    fn an_inert_copy_of_a_control_in_the_same_place_is_not_listed() {
        let json = r#"{"windows":[{"id":1,"type":"application","bounds":[0,0,400,800]}],"nodes":[
            {"p":-1,"w":1,"cls":"android.widget.HorizontalScrollView","b":[0,100,400,300],"f":"vVeS","a":["scroll_fwd"]},
            {"p":0,"w":1,"cls":"android.view.View","desc":"Play trailer","b":[300,150,340,190],"f":"vVe"},
            {"p":0,"w":1,"cls":"android.view.View","desc":"Play trailer","b":[300,150,340,190],"f":"vVe","a":["tap"]},
            {"p":0,"w":1,"cls":"android.widget.TextView","text":"Play trailer","b":[0,200,100,240],"f":"vVe"}
        ]}"#;
        let nodes = prune(&RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap());
        let shown: Vec<_> = nodes
            .iter()
            .map(|n| (n.role, n.label.clone(), n.bounds.y))
            .collect();
        assert_eq!(nodes.len(), 3, "{shown:?}");
        assert_eq!(nodes[1].role, Role::Button);
        assert_eq!(nodes[2].bounds.y, 200.0, "the same words elsewhere stay");
    }

    #[test]
    fn a_button_holding_its_own_copy_is_one_button() {
        let json = r#"{"app":{"bundle_id":"x","pid":1},"nodes":[
            {"p":-1,"cls":"XCUIElementTypeOther","b":[16,433,386,515],"f":"vVe"},
            {"p":0,"cls":"XCUIElementTypeButton","text":"Message","b":[55,442,119,506],"f":"vVe","a":["tap"]},
            {"p":1,"cls":"XCUIElementTypeButton","b":[55,442,119,506],"f":"vVe","a":["tap"]},
            {"p":2,"cls":"XCUIElementTypeImage","text":"Message","b":[55,442,119,506],"f":"vVe"},
            {"p":0,"cls":"XCUIElementTypeButton","text":"Call","b":[131,442,195,506],"f":"vVe","a":["tap"]},
            {"p":4,"cls":"XCUIElementTypeButton","b":[131,442,195,506],"f":"vVe","a":["tap"]},
            {"p":5,"cls":"XCUIElementTypeImage","text":"Call","b":[131,442,195,506],"f":"vVe"}
        ]}"#;
        let nodes = prune(&RawTree::from_ios_json(json).unwrap());
        let shown: Vec<_> = nodes.iter().filter_map(|n| n.label.clone()).collect();
        assert_eq!(shown, ["Message", "Call"], "{nodes:#?}");
    }

    #[test]
    fn a_row_or_link_around_a_control_with_its_own_name_is_that_control() {
        let json = r#"{"app":{"bundle_id":"com.apple.Preferences","pid":1},"nodes":[
            {"p":-1,"cls":"XCUIElementTypeTable","b":[0,0,402,874],"f":"vVeS","a":["scroll_down"]},
            {"p":0,"cls":"XCUIElementTypeCell","text":"On/Off Labels","sd":"0","b":[20,292.67,382,344.67],"f":"vVe","a":["tap"]},
            {"p":1,"cls":"XCUIElementTypeStaticText","text":"On/Off Labels","b":[36,308.67,141.33,329],"f":"vVe"},
            {"p":1,"cls":"XCUIElementTypeSwitch","text":"On/Off Labels","sd":"0","b":[299,304.67,362,332.67],"f":"vVec","a":["tap"]},
            {"p":0,"cls":"XCUIElementTypeLink","text":"What’s new","b":[35,349.67,367,383.67],"f":"vVe","a":["tap"]},
            {"p":4,"cls":"XCUIElementTypeLink","text":"What’s new","b":[35,356.67,248.33,376.33],"f":"vVe","a":["tap"]},
            {"p":0,"cls":"XCUIElementTypeCell","text":"Larger Text","b":[20,400,382,450],"f":"vVe","a":["tap"]},
            {"p":6,"cls":"XCUIElementTypeButton","text":"Info","b":[340,410,370,440],"f":"vVe","a":["tap"]}
        ]}"#;
        let nodes = prune(&RawTree::from_ios_json(json).unwrap());
        let shown: Vec<_> = nodes
            .iter()
            .filter_map(|n| n.label.clone().map(|l| (n.role, l)))
            .collect();
        assert_eq!(
            shown,
            [
                (Role::Switch, "On/Off Labels".to_string()),
                (Role::Link, "What’s new".to_string()),
                (Role::Cell, "Larger Text".to_string()),
                (Role::Button, "Info".to_string())
            ],
            "{nodes:#?}"
        );
    }

    #[test]
    fn a_safari_page_keeps_one_webview_and_no_bare_wrappers_around_it() {
        let json = r#"{"app":{"bundle_id":"com.apple.mobilesafari","pid":1},"nodes":[
            {"p":-1,"cls":"XCUIElementTypeApplication","text":"Safari","b":[0,0,402,874],"f":"vVe"},
            {"p":0,"cls":"XCUIElementTypeOther","b":[0,0,402,874],"f":"vVeS"},
            {"p":1,"cls":"XCUIElementTypeWebView","id":"WebView","b":[0,0,402,874],"f":"vVe"},
            {"p":2,"cls":"XCUIElementTypeWebView","sd":"8 pages","b":[0,0,402,874],"f":"vVeS","a":["scroll_down"]},
            {"p":3,"cls":"XCUIElementTypeWebView","b":[0,0,402,874],"f":"vVe"},
            {"p":4,"cls":"XCUIElementTypeOther","text":"Ada Lovelace - Wikipedia","b":[0,62,402,812],"f":"vVe"},
            {"p":5,"cls":"XCUIElementTypeStaticText","text":"Augusta Ada King","b":[16,300,300,320],"f":"vVe"},
            {"p":0,"cls":"XCUIElementTypeButton","text":"Back","b":[30,800,80,840],"f":"vVe","a":["tap"]}
        ]}"#;
        let nodes = prune(&RawTree::from_ios_json(json).unwrap());
        let shown: Vec<_> = nodes
            .iter()
            .map(|n| (n.depth, n.role, n.label.clone().unwrap_or_default()))
            .collect();
        assert_eq!(
            shown,
            [
                (0, Role::WebView, String::new()),
                (1, Role::Other, "Ada Lovelace - Wikipedia".to_string()),
                (2, Role::Text, "Augusta Ada King".to_string()),
                (0, Role::Button, "Back".to_string())
            ],
            "{nodes:#?}"
        );
        assert_eq!(nodes[0].value.as_deref(), Some("8 pages"));
    }

    #[test]
    fn a_text_inside_a_field_that_repeats_what_the_field_holds_is_dropped() {
        let json = r#"{"app":{"bundle_id":"com.apple.mobilesafari","pid":1},"nodes":[
            {"p":-1,"cls":"XCUIElementTypeOther","text":"form","b":[0,62,402,812],"f":"vVe"},
            {"p":0,"cls":"XCUIElementTypeSearchField","text":"Search Wikipedia","sd":"Grace Hopper","b":[0,100,400,140],"f":"vVeEF","a":["tap"]},
            {"p":1,"cls":"XCUIElementTypeStaticText","text":"Grace Hopper","sd":"Grace Hopper","b":[10,105,200,135],"f":"vVeF"},
            {"p":0,"cls":"XCUIElementTypeStaticText","text":"Grace Hopper","b":[0,200,400,240],"f":"vVe"}
        ]}"#;
        let nodes = prune(&RawTree::from_ios_json(json).unwrap());
        let texts = nodes.iter().filter(|n| n.role == Role::Text).count();
        assert_eq!(
            texts, 1,
            "only the copy outside the field stays: {nodes:#?}"
        );
    }

    #[test]
    fn a_short_page_whose_web_views_carry_no_pages_still_keeps_one() {
        let json = r#"{"app":{"bundle_id":"com.apple.mobilesafari","pid":1},"nodes":[
            {"p":-1,"cls":"XCUIElementTypeApplication","text":"Safari","b":[0,0,402,874],"f":"vVe"},
            {"p":0,"cls":"XCUIElementTypeWebView","id":"WebView","b":[0,0,402,874],"f":"vVe"},
            {"p":1,"cls":"XCUIElementTypeWebView","b":[0,0,402,874],"f":"vVe"},
            {"p":2,"cls":"XCUIElementTypeWebView","b":[0,0,402,874],"f":"vVe"},
            {"p":3,"cls":"XCUIElementTypeOther","text":"form","b":[0,62,402,812],"f":"vVe"},
            {"p":4,"cls":"XCUIElementTypeTextField","text":"Customer name:","b":[88,95,315,125],"f":"vVeE","a":["tap"]}
        ]}"#;
        let nodes = prune(&RawTree::from_ios_json(json).unwrap());
        let webviews = nodes.iter().filter(|n| n.role == Role::WebView).count();
        assert_eq!(webviews, 1, "{nodes:#?}");
        let field = nodes.iter().position(|n| n.role.is_text_entry()).unwrap();
        let in_page = std::iter::successors(nodes[field].parent, |&p| nodes[p].parent)
            .any(|p| nodes[p].role == Role::WebView);
        assert!(in_page, "{nodes:#?}");
    }

    #[test]
    fn a_disabled_chevron_is_dropped_and_an_exact_duplicate_sibling_is_dropped() {
        let json = r#"{"app":{"bundle_id":"x","pid":1},"nodes":[
            {"p":-1,"cls":"XCUIElementTypeTable","b":[0,0,400,800],"f":"vVeS","a":["scroll_down"]},
            {"p":0,"cls":"XCUIElementTypeButton","text":"General","a":["tap"],"b":[0,100,350,150],"f":"vVe"},
            {"p":0,"cls":"XCUIElementTypeButton","text":"chevron","a":["tap"],"b":[360,110,380,140],"f":"vV"},
            {"p":0,"cls":"XCUIElementTypeButton","text":"Dictate","a":["tap"],"b":[300,200,350,250],"f":"vVe"},
            {"p":0,"cls":"XCUIElementTypeButton","text":"Dictate","a":["tap"],"b":[300,200,350,250],"f":"vVe"},
            {"p":0,"cls":"XCUIElementTypeButton","text":"Dictate","a":["tap"],"b":[300,300,350,350],"f":"vVe"}
        ]}"#;
        let nodes = prune(&RawTree::from_ios_json(json).unwrap());
        let shown: Vec<String> = nodes.iter().filter_map(|n| n.label.clone()).collect();
        assert_eq!(shown, ["General", "Dictate", "Dictate"]);
        assert_eq!(nodes[3].bounds.y, 300.0, "the same label elsewhere stays");
    }
}
