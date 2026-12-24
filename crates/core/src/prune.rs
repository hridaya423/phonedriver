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
    let keyboard_windows: std::collections::HashSet<i32> = tree
        .windows
        .iter()
        .filter(|w| w.kind == "input_method")
        .map(|w| w.id)
        .collect();
    // The WebView nearest above each node, read once per node instead of walked per candidate: a web page is deep, and
    // every block of it asks.
    let mut web_above: Vec<Option<usize>> = vec![None; n];
    for i in 0..n {
        web_above[i] = match tree.nodes[i].parent {
            Some(p) if tree.nodes[p].role == Role::WebView => Some(p),
            Some(p) => web_above[p],
            None => None,
        };
    }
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
        // A list that takes a long press is no control named by its rows (Loop Habit Tracker).
        if node.collection.is_some() && !node.actions.contains(Actions::TAP) {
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

    let in_keyboard = |i: usize| keyboard_windows.contains(&tree.nodes[i].window);
    let mut out: Vec<Node> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    // The nearest ancestor each node has among the nodes kept so far. A screen is read once, and its depth is walked
    // per node otherwise.
    let mut kept_above: Vec<Option<usize>> = vec![None; n];
    for i in reading_order(tree, &children) {
        let node = &tree.nodes[i];
        let parent = node.parent.and_then(|p| kept_above[p]);
        kept_above[i] = parent;
        let Some(bounds) = clipped[i] else { continue };
        if absorbed_by[i].is_some() || dissolved[i] {
            continue;
        }
        if in_keyboard(i) {
            // Typing is `type`, not tapping keys, and sixty key nodes turn every typed character into a new screen.
            if node.parent.is_none() {
                kept_above[i] = Some(out.len());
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
        let state_word = |l: &Option<String>| {
            node.flags.contains(NodeFlags::CHECKABLE)
                && l.as_deref().is_some_and(|l| {
                    let l = l.trim();
                    l.eq_ignore_ascii_case("on") || l.eq_ignore_ascii_case("off")
                })
        };
        let mut texts = merged[i]
            .iter()
            .filter_map(|&d| tree.nodes[d].label.as_deref());
        // Contacts puts the letter a row is filed under before its name.
        let letter = merged[i].iter().copied().take(2).collect::<Vec<_>>();
        if let [first, name] = letter.as_slice()
            && let (Some(first), Some(name)) = (&tree.nodes[*first].label, &tree.nodes[*name].label)
            && first.chars().count() == 1
            && name.chars().count() > 1
            && name.to_lowercase().starts_with(&first.to_lowercase())
        {
            texts.next();
        }
        let (label, hint) = match texts.next() {
            Some(first) => {
                let mut hints: Vec<&str> = Vec::new();
                for h in node.hint.as_deref().into_iter().chain(texts) {
                    if h != first && !hints.contains(&h) {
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
        let label = label.map(|l| glyph(&l).unwrap_or(l));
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
            || fixed_bar(tree, &children, &clipped, &web_above, i);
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
        let key = (
            parent,
            role,
            label.clone(),
            [bounds.x, bounds.y, bounds.w, bounds.h].map(f32::to_bits),
        );
        if label.is_some() && !seen.insert(key) {
            continue;
        }
        kept_above[i] = Some(out.len());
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
            } else if role == Role::Slider && node.range.is_some_and(|r| r.cur < r.max) {
                state_of(node.flags) | ElementState::BELOW_MAX
            } else if node.class == "android.widget.CheckedTextView"
                && let Some(p) = node.parent
                && tree.nodes[p].class == "android.widget.Spinner"
                && children[p].as_slice() == [i]
            {
                state_of(node.flags) | ElementState::SPINNER_SELECTION
            } else {
                state_of(node.flags)
            },
            actions: node.actions,
            position: node.item,
            collection: node.collection,
            absorbed: merged[i].clone(),
        });
    }
    web_link_names(web_forms(name_buttons(fold_wrappers(drop_echoes(out)))))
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
fn fixed_bar(
    tree: &RawTree,
    children: &[Vec<usize>],
    clipped: &[Option<Rect>],
    web_above: &[Option<usize>],
    i: usize,
) -> bool {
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
    let Some(web) = web_above[i].and_then(|p| clipped[p]) else {
        return false;
    };
    if !page_bar(bounds, web) {
        return false;
    }
    let mut below = children[i].clone();
    while let Some(c) = below.pop() {
        if !tree.nodes[c].flags.contains(NodeFlags::VISIBLE_TO_USER) {
            return false;
        }
        below.extend(&children[c]);
    }
    true
}

/// Whether a web view is above each node, read in one pass for the whole screen: a page is deep, and every node of it
/// asks.
fn within_web(nodes: &[Node]) -> Vec<bool> {
    let mut web_at_or_above = vec![false; nodes.len()];
    let mut above = vec![false; nodes.len()];
    for i in 0..nodes.len() {
        above[i] = nodes[i].parent.is_some_and(|p| web_at_or_above[p]);
        web_at_or_above[i] = nodes[i].role == Role::WebView || above[i];
    }
    above
}

/// Chrome names a link that has no text by its address: Hacker News's vote arrows read
/// `vote?id=50427362&how=up&goto=news`. The path before the query names it as well in fewer tokens.
fn web_link_names(mut nodes: Vec<Node>) -> Vec<Node> {
    let in_web = within_web(&nodes);
    for i in 0..nodes.len() {
        let n = &mut nodes[i];
        if !in_web[i] || !n.actions.contains(Actions::TAP) {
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

/// The name a label is compared by: its case, the space around it and a trailing colon name nothing more.
fn normalize(label: &str) -> String {
    label.trim().trim_end_matches(':').trim().to_lowercase()
}

/// The scroll bars a page lists as elements of their own ("Scroll bar, vertical pages"), by their normalized name.
fn is_scroll_bar(normalized: &str) -> bool {
    normalized.contains(" scroll bar, ")
        && (normalized.ends_with(" page") || normalized.ends_with(" pages"))
}

/// The number a label was first seen under, so two labels are compared as numbers while the nodes may still be
/// relabelled in place.
fn numbered<'a>(names: &mut std::collections::HashMap<&'a str, u32>, name: &'a str) -> u32 {
    let next = names.len() as u32;
    *names.entry(name).or_insert(next)
}

/// Safari forms (run i8f): a radio button is a group whose value is "0" or "1" beside a text with its label, every
/// control (a time input is a group) has a text beside it that repeats its label (the page's `<label>`), a fieldset's legend repeats the group's
/// name, and the scroll bars are elements of their own. Chrome's labels repeat their field the same way.
fn web_forms(mut nodes: Vec<Node>) -> Vec<Node> {
    let in_web = within_web(&nodes);
    if !in_web.contains(&true) {
        // A screen with no page on it holds none of these forms, so it pays for none of them: only the scroll bars a
        // page lists as elements of their own.
        let drop: Vec<bool> = nodes
            .iter()
            .map(|n| {
                n.role == Role::Other
                    && n.actions.is_empty()
                    && n.label
                        .as_deref()
                        .is_some_and(|l| is_scroll_bar(&normalize(l)))
            })
            .collect();
        return remove(nodes, &drop);
    }
    let root = nodes.len();
    let mut kids: Vec<Vec<usize>> = vec![Vec::new(); root + 1];
    for (i, n) in nodes.iter().enumerate() {
        kids[n.parent.unwrap_or(root)].push(i);
    }
    // Every name is normalized once, so a sibling is compared by its name instead of being normalized again for each
    // node beside it.
    let norm: Vec<Option<String>> = nodes
        .iter()
        .map(|n| n.label.as_deref().map(normalize))
        .collect();
    let hint: Vec<Option<String>> = nodes
        .iter()
        .map(|n| n.hint.as_deref().map(normalize))
        .collect();
    let group: Vec<usize> = nodes.iter().map(|n| n.parent.unwrap_or(root)).collect();
    for i in 0..nodes.len() {
        let n = &nodes[i];
        let Some(label) = norm[i].as_deref() else {
            continue;
        };
        let radio = n.role == Role::Other
            && matches!(n.value.as_deref(), Some("0" | "1"))
            && in_web[i]
            && kids[group[i]].iter().any(|&j| {
                j != i && nodes[j].role == Role::Text && norm[j].as_deref() == Some(label)
            });
        if radio {
            let on = n.value.as_deref() == Some("1");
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
            let scroll_bar = n.role == Role::Other
                && n.actions.is_empty()
                && norm[i].as_deref().is_some_and(is_scroll_bar);
            let echo = n.role == Role::Text
                && n.actions.is_empty()
                && kids[i].is_empty()
                && in_web[i]
                && norm[i].as_deref().is_some_and(|label| {
                    n.parent.is_some_and(|p| norm[p].as_deref() == Some(label))
                        || kids[group[i]].iter().any(|&j| {
                            j != i
                                && !matches!(nodes[j].role, Role::Text | Role::Link | Role::Heading)
                                && norm[j].as_deref().or(hint[j].as_deref()) == Some(label)
                        })
                });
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

/// A node's label, by number, and its bounds as bits: what decides whether two nodes are the same control.
fn place(label: Option<u32>, bounds: Rect) -> (Option<u32>, [u32; 4]) {
    (
        label,
        [bounds.x, bounds.y, bounds.w, bounds.h].map(f32::to_bits),
    )
}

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
    // Each label is numbered once, and the page each node is in is read down the list, so neither is walked per node.
    let label_of: Vec<Option<u32>> = {
        let mut names: std::collections::HashMap<&str, u32> = std::collections::HashMap::new();
        nodes
            .iter()
            .map(|n| n.label.as_deref().map(|l| numbered(&mut names, l)))
            .collect()
    };
    let controls: std::collections::HashSet<_> = nodes
        .iter()
        .enumerate()
        .filter(|(_, n)| !n.actions.is_empty() && n.label.is_some())
        .map(|(i, n)| place(label_of[i], n.bounds))
        .collect();
    let mut in_page = vec![false; nodes.len()];
    for i in 0..nodes.len() {
        let n = &nodes[i];
        in_page[i] = n
            .parent
            .is_some_and(|p| (nodes[p].role == Role::WebView && !drop[p]) || in_page[p]);
        // Safari wraps its page in an unlabeled group and three web views; the one that scrolls carries the pages.
        if let [c] = kids[i][..]
            && n.actions.is_empty()
            && bare(n)
            && n.collection.is_none()
        {
            let wrapper = match n.role {
                Role::WebView => nodes[c].role == Role::WebView || in_page[i],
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
            && in_page[i]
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
            && place(label_of[c], nodes[c].bounds) == place(label_of[i], n.bounds)
        {
            drop[c] = true;
        }
        // iOS Settings: cell "On/Off Labels" (value "0") around switch "On/Off Labels"; link around a copy of itself.
        if let [c] = kids[i][..]
            && !drop[c]
            && tappable(n)
            && tappable(&nodes[c])
            && n.label.is_some()
            && label_of[c] == label_of[i]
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
            && controls.contains(&place(label_of[i], n.bounds))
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
            && label_of[c] == label_of[i]
        {
            drop[i] = true;
            continue;
        }
        let mut button = None;
        let mut buttons = 0;
        let mut echoes = true;
        for &c in &kids[i] {
            let child = &nodes[c];
            if tappable(child) && bare(child) && kids[c].is_empty() {
                buttons += 1;
                button = Some(c);
            } else if echoes {
                echoes = kids[c].is_empty()
                    && child.actions.is_empty()
                    && child.label.as_deref().is_some_and(|l| label.contains(l));
            }
        }
        let (Some(b), 1, true) = (button, buttons, echoes) else {
            continue;
        };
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
        for &c in &kids[i] {
            if c != b {
                drop[c] = true;
            }
        }
    }
    remove(nodes, &drop)
}

/// The text of an icon font: one private-use character, which shows as nothing in a line. Its code is what such fonts
/// are looked up by (Font Awesome's check mark is f00c).
fn glyph(label: &str) -> Option<String> {
    let mut chars = label.trim().chars();
    let one = chars.next().filter(|_| chars.next().is_none())?;
    matches!(one, '\u{e000}'..='\u{f8ff}' | '\u{f0000}'..='\u{ffffd}')
        .then(|| format!("icon {:x}", u32::from(one)))
}

/// The widest gap between an icon and the name under it, and how far off its middle the name may be.
const CAPTION: f32 = 12.0;
/// The tallest control that one text on it names: a player's whole surface is not named by its clock.
const NAMED: f32 = 96.0;

/// A button with no name whose name is a text beside it in the tree, not in it: drawn on it (Google Photos' `Edit`
/// group and button), or under each of two or more icons in a bar. The text goes and the button takes its name, so a
/// tap by that name lands on what takes it, and the guard judges the button by it.
fn name_buttons(mut nodes: Vec<Node>) -> Vec<Node> {
    let mut kids: std::collections::HashMap<Option<usize>, Vec<usize>> =
        std::collections::HashMap::new();
    for (i, n) in nodes.iter().enumerate() {
        kids.entry(n.parent).or_default().push(i);
    }
    let within = within_web(&nodes);
    let mut drop = vec![false; nodes.len()];
    let mut named: Vec<(usize, usize)> = Vec::new();
    let mut in_rows: Vec<(usize, usize, usize, usize)> = Vec::new();
    for all in kids.values() {
        let leaf = |i: usize| !kids.contains_key(&Some(i)) && !within[i];
        let only = |n: &Node| n.value.is_none() && n.hint.is_none() && n.collection.is_none();
        let buttons: Vec<usize> = all
            .iter()
            .copied()
            .filter(|&i| {
                let n = &nodes[i];
                leaf(i)
                    && only(n)
                    && n.label.is_none()
                    && n.bounds.h <= NAMED
                    && n.actions.contains(Actions::TAP)
                    && matches!(n.role, Role::Button | Role::Other | Role::Image)
            })
            .collect();
        if buttons.is_empty() {
            continue;
        }
        let texts: Vec<usize> = all
            .iter()
            .copied()
            .filter(|&i| {
                let n = &nodes[i];
                leaf(i) && only(n) && n.label.is_some() && n.actions.is_empty()
            })
            .collect();
        let on = |b: usize, t: usize| {
            let (b, t) = (nodes[b].bounds, nodes[t].bounds);
            b.contains_point(t.center()) || t.contains_point(b.center())
        };
        let under = |b: usize, t: usize| {
            let (b, t) = (nodes[b].bounds, nodes[t].bounds);
            let gap = t.y - (b.y + b.h);
            (-CAPTION..=CAPTION).contains(&gap) && (t.center().x - b.center().x).abs() <= CAPTION
        };
        let pairs = |near: &dyn Fn(usize, usize) -> bool| -> Vec<(usize, usize)> {
            let one = |mut found: std::vec::IntoIter<usize>| match (found.next(), found.next()) {
                (Some(one), None) => Some(one),
                _ => None,
            };
            buttons
                .iter()
                .filter_map(|&b| {
                    let of = |x: Vec<usize>| one(x.into_iter());
                    let t = of(texts.iter().copied().filter(|&t| near(b, t)).collect())?;
                    let back = of(buttons.iter().copied().filter(|&o| near(o, t)).collect())?;
                    (back == b).then_some((b, t))
                })
                .collect()
        };
        // A table drawn with no names in its cells: each is of the row whose text is before it.
        for &t in &texts {
            let row = nodes[t].bounds;
            let beside = |o: usize| {
                let b = nodes[o].bounds;
                o != t && (b.y..=b.y + b.h).contains(&row.center().y)
            };
            let mut cells: Vec<usize> = buttons
                .iter()
                .copied()
                .filter(|&b| beside(b) && nodes[b].bounds.x + 1.0 >= row.x + row.w)
                .collect();
            let first = cells.first().map(|&b| nodes[b].bounds);
            let even = first.is_some_and(|f| {
                cells.iter().all(|&b| {
                    let b = nodes[b].bounds;
                    (b.w - f.w).abs() < 2.0 && (b.h - f.h).abs() < 2.0
                })
            });
            if cells.len() < 3 || !even || texts.iter().any(|&o| beside(o)) {
                continue;
            }
            cells.sort_by(|&a, &b| nodes[a].bounds.x.total_cmp(&nodes[b].bounds.x));
            for (n, &b) in cells.iter().enumerate() {
                in_rows.push((b, t, n + 1, cells.len()));
            }
        }
        named.extend(pairs(&on));
        let bar = pairs(&under);
        if bar.len() >= 2 {
            named.extend(bar);
        }
    }
    for (b, t) in named {
        if drop[t] || nodes[b].label.is_some() {
            continue;
        }
        nodes[b].label = nodes[t].label.clone();
        nodes[b].role = Role::Button;
        let raw = nodes[t].raw;
        nodes[b].absorbed.push(raw);
        drop[t] = true;
    }
    for (b, t, n, of) in in_rows {
        if nodes[b].label.is_none()
            && let Some(row) = nodes[t].label.clone()
        {
            nodes[b].label = Some(format!("{row} {n} of {of}"));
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
    let control_label = label.to_lowercase();
    let mut stack: Vec<usize> = children[control].clone();
    while let Some(d) = stack.pop() {
        let child = &tree.nodes[d];
        let repeats = child.label.as_deref().is_some_and(|l| {
            let l = l.trim().to_lowercase();
            !l.is_empty() && control_label.contains(&l)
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
/// edge. The ids go into `ordered`, and `row` is scratch: a screen orders the children of every node it holds, and
/// three lists per node is three allocations each.
fn rows_then_columns(
    items: &mut Vec<(usize, Rect)>,
    row: &mut Vec<(usize, Rect)>,
    ordered: &mut Vec<usize>,
) {
    let center = |r: &Rect| r.y + r.h / 2.0;
    items.sort_by(|a, b| center(&a.1).total_cmp(&center(&b.1)));
    row.clear();
    for item in items.drain(..) {
        if row.first().is_some_and(|(_, first)| {
            let r = &item.1;
            let level = (r.y - first.y).abs() <= ROW_BAND_PT
                && r.h.max(first.h) <= ROW_HEIGHT_RATIO * r.h.min(first.h);
            center(r) - center(first) > ROW_BAND_PT && !level
        }) {
            sorted_row(row, ordered);
        }
        row.push(item);
    }
    sorted_row(row, ordered);
}

fn sorted_row(row: &mut Vec<(usize, Rect)>, ordered: &mut Vec<usize>) {
    row.sort_by(|a, b| a.1.x.total_cmp(&b.1.x));
    ordered.extend(row.drain(..).map(|r| r.0));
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
    let mut items: Vec<(usize, Rect)> = Vec::new();
    let mut row: Vec<(usize, Rect)> = Vec::new();
    let mut rowed: Vec<usize> = Vec::new();
    while let Some(i) = stack.pop() {
        order.push(i);
        match &children[i][..] {
            [] => {}
            [only] => stack.push(*only),
            kids => {
                items.clear();
                items.extend(kids.iter().map(|&k| (k, tree.nodes[k].bounds)));
                rowed.clear();
                rows_then_columns(&mut items, &mut row, &mut rowed);
                stack.extend(rowed.iter().rev().copied());
            }
        }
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
    use crate::element::Role;
    use crate::geometry::Scale;
    use crate::raw::RawTree;

    const FIXTURE: &str = include_str!("../tests/fixtures/android/handmade_settings.json");

    fn settings() -> Vec<Node> {
        prune(&RawTree::from_android_json(FIXTURE, Scale { density: 3.0 }).unwrap())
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

    fn labels_and_roles(nodes: &[Node]) -> Vec<(Role, String)> {
        nodes
            .iter()
            .map(|n| (n.role, n.label.clone().unwrap_or_default()))
            .collect()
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
}
