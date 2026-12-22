use std::collections::{HashMap, HashSet};

use crate::element::{Actions, Ref, Role, Source};
use crate::geometry::{Point, Rect};
use crate::prune::Node;
use crate::raw::{RawNode, RawTree};
use crate::render::Rendered;

/// Bounds may move this far, in points, while a relabeled platform identity stays the same element.
const SAME_PLACE_PT: f32 = 8.0;

/// How many elements that left the screen stay claimable by the same element coming back.
const RETIRED_KEPT: usize = 400;

type Identity = (i32, String);

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct StructuralKey {
    role: Role,
    id: Option<String>,
    label: Option<String>,
    ancestor: Option<(Role, Option<String>, Option<String>)>,
}

#[derive(Debug, Clone)]
struct Seen {
    r: Ref,
    role: Role,
    key: StructuralKey,
    center: Point,
    bounds: Rect,
    window: i32,
    package: Option<String>,
    /// Index of the node this ref named in `RawTree::nodes`, as the read that assigned it had them.
    raw: usize,
}

/// The center or a corner stayed: a text as wide as its words grows or shrinks from the edge it is anchored to.
fn stayed(before: Rect, now: Rect) -> bool {
    let corners = |b: Rect| {
        [
            b.center(),
            Point { x: b.x, y: b.y },
            Point {
                x: b.x + b.w,
                y: b.y,
            },
            Point {
                x: b.x,
                y: b.y + b.h,
            },
            Point {
                x: b.x + b.w,
                y: b.y + b.h,
            },
        ]
    };
    corners(before)
        .iter()
        .zip(corners(now))
        .any(|(a, b)| a.distance(b) < SAME_PLACE_PT)
}

fn in_list(nodes: &[Node], i: usize) -> bool {
    std::iter::successors(nodes[i].parent, |&p| nodes[p].parent)
        .any(|p| nodes[p].role == Role::List)
}

/// The parts of a previous read's element that place a node: role, ids and label, and the ancestor's.
type Flat<'a> = (Role, Option<&'a str>, Option<&'a str>);
type Full<'a> = (
    Role,
    Option<&'a str>,
    Option<&'a str>,
    Option<(Role, Option<&'a str>, Option<&'a str>)>,
);
type Named<'a> = (Role, Option<&'a str>, Option<&'a str>);
type Labeled<'a> = (Role, Option<&'a str>, bool);

fn flat_of(key: &StructuralKey) -> Flat<'_> {
    (key.role, key.id.as_deref(), key.label.as_deref())
}

fn full_of(key: &StructuralKey) -> Full<'_> {
    (
        key.role,
        key.id.as_deref(),
        key.label.as_deref(),
        key.ancestor
            .as_ref()
            .map(|(role, id, label)| (*role, id.as_deref(), label.as_deref())),
    )
}

fn named_of(s: &Seen) -> Named<'_> {
    (s.role, s.key.id.as_deref(), s.package.as_deref())
}

fn labeled_of(s: &Seen) -> Labeled<'_> {
    (s.role, s.key.label.as_deref(), s.key.id.is_none())
}

/// The ids that name one element and no other.
fn once_only<'a>(ids: impl Iterator<Item = &'a str>) -> HashSet<&'a str> {
    let mut count: HashMap<&'a str, usize> = HashMap::new();
    for id in ids {
        *count.entry(id).or_default() += 1;
    }
    count
        .into_iter()
        .filter(|(_, c)| *c == 1)
        .map(|(id, _)| id)
        .collect()
}

/// Whether a pass should hash the read once instead of walking it whole per element left to place. Walking is cheap
/// per element (a key compares its role and ids and gives up), so a walk of the read only beats a bucket where most
/// of the read is still to place; a read too short to pay for the map is walked either way.
fn hashed(out: &[Option<Ref>], read: usize) -> bool {
    const SHORT: usize = 48;
    let misses = out.iter().filter(|r| r.is_none()).count();
    read >= SHORT && misses * 4 >= read
}

/// The last read's elements a pass places nodes on, in the order it read them: the whole read walked per node when a
/// pass has few to place, or one bucket of an index built the first time a pass needs it.
struct Slots<'a, K: Copy + Eq + std::hash::Hash> {
    seen: &'a [Seen],
    buckets: Option<HashMap<K, Vec<u32>>>,
}

impl<'a, K: Copy + Eq + std::hash::Hash> Slots<'a, K> {
    fn new(seen: &'a [Seen]) -> Self {
        Self {
            seen,
            buckets: None,
        }
    }

    /// The elements under `q`, in the read's order, or `None` while the read is walked whole.
    fn under(&mut self, indexed: bool, q: K, key: impl Fn(&'a Seen) -> K) -> Option<&[u32]> {
        if !indexed {
            return None;
        }
        let seen = self.seen;
        let buckets = self.buckets.get_or_insert_with(|| {
            let mut buckets: HashMap<K, Vec<u32>> = HashMap::new();
            for (j, s) in seen.iter().enumerate() {
                buckets.entry(key(s)).or_default().push(j as u32);
            }
            buckets
        });
        Some(buckets.get(&q).map_or(&[], |bucket| bucket.as_slice()))
    }
}

/// The candidate nearest `center`, and the first read of equal distances, which is what taking the least of a walk in
/// the read's order always chose.
fn nearest(
    seen: &[Seen],
    claimed: &[bool],
    center: Point,
    cands: impl Iterator<Item = usize>,
) -> Option<usize> {
    let mut best: Option<(f32, usize)> = None;
    for j in cands {
        if claimed[j] {
            continue;
        }
        let distance = seen[j].center.distance(center);
        if best.is_none_or(|(was, _)| distance.total_cmp(&was).is_lt()) {
            best = Some((distance, j));
        }
    }
    best.map(|(_, j)| j)
}

/// The first element of `retired` at `center` that no ref of this read took.
fn within(retired: &[Seen], taken: &HashSet<Ref>, j: usize, center: Point) -> bool {
    retired[j].center.distance(center) < SAME_PLACE_PT && !taken.contains(&retired[j].r)
}

/// Assigns session-stable refs to pruned nodes (architecture 4.3).
#[derive(Debug, Default, Clone)]
pub struct RefTable {
    next: u32,
    /// Where in `last` each identity of the last read is: a pruned node's window and platform id. A node the platform
    /// gave no identity of its own has no entry, and neither has one the read pruned out, so a duplicate of a kept
    /// identity among the pruned-away nodes of the raw tree is invisible here, and is guarded for where it matters.
    by_identity: HashMap<Identity, usize>,
    /// Where in `last` each ref of the last read is, so a ref names its element without a walk of the read.
    by_ref: HashMap<Ref, usize>,
    last: Vec<Seen>,
    retired: Vec<Seen>,
}

impl RefTable {
    /// A ref no tree element has, for an element that comes from pixels.
    pub fn fresh(&mut self) -> Ref {
        self.next += 1;
        Ref(self.next)
    }

    /// The element of the last read that `r` names.
    fn seen(&self, r: Ref) -> Option<&Seen> {
        self.by_ref.get(&r).map(|&i| &self.last[i])
    }

    /// The package of the window the element `r` names was in on the last read.
    pub fn package_of(&self, r: Ref) -> Option<&str> {
        self.seen(r).and_then(|s| s.package.as_deref())
    }

    /// The id of the window the element `r` names was in on the last read.
    pub fn window_of(&self, r: Ref) -> Option<i32> {
        self.seen(r).map(|s| s.window)
    }

    /// Whether this table has handed out `r`.
    pub fn issued(&self, r: Ref) -> bool {
        r.0 <= self.next
    }

    /// One ref per node, matched against the previous call's nodes.
    pub fn assign(&mut self, tree: &RawTree, nodes: &[Node]) -> Vec<Ref> {
        let keys: Vec<StructuralKey> = nodes
            .iter()
            .map(|n| StructuralKey {
                role: n.role,
                id: n.id.clone(),
                label: n.label.clone(),
                ancestor: n.parent.map(|p| {
                    let a = &nodes[p];
                    (a.role, a.id.clone(), a.label.clone())
                }),
            })
            .collect();
        let mut window_package: HashMap<i32, Option<&str>> =
            HashMap::with_capacity(tree.windows.len());
        for w in &tree.windows {
            window_package.entry(w.id).or_insert(w.package.as_deref());
        }
        let packages: Vec<Option<String>> = nodes
            .iter()
            .map(|n| {
                window_package
                    .get(&tree.nodes[n.raw].window)
                    .copied()
                    .flatten()
                    .map(str::to_string)
            })
            .collect();
        let identities: Vec<Option<Identity>> = nodes
            .iter()
            .map(|n| {
                let raw = &tree.nodes[n.raw];
                raw.source_id.clone().map(|s| (raw.window, s))
            })
            .collect();

        let mut out: Vec<Option<Ref>> = vec![None; nodes.len()];
        let mut claimed: Vec<bool> = vec![false; self.last.len()];

        for (i, n) in nodes.iter().enumerate() {
            let Some(&j) = identities[i]
                .as_ref()
                .and_then(|id| self.by_identity.get(id))
            else {
                continue;
            };
            let prev = &self.last[j];
            let same_place = stayed(prev.bounds, n.bounds);
            // A list recycles one view for many items, so an item at the old place with another label is another
            // item; elsewhere a new label at the old place is the same element changing (a counter, a clock).
            let continuous = prev.key.label == n.label || (same_place && !in_list(nodes, i));
            if prev.role == n.role && continuous && !claimed[j] {
                claimed[j] = true;
                out[i] = Some(prev.r);
            }
        }

        {
            let mut slots: Slots<Full<'_>> = Slots::new(&self.last);
            let indexed = hashed(&out, self.last.len());
            for (i, n) in nodes.iter().enumerate() {
                if out[i].is_some() {
                    continue;
                }
                let center = n.bounds.center();
                let q = full_of(&keys[i]);
                let found = match slots.under(indexed, q, |s| full_of(&s.key)) {
                    Some(bucket) => nearest(
                        &self.last,
                        &claimed,
                        center,
                        bucket.iter().map(|j| *j as usize),
                    ),
                    None => nearest(
                        &self.last,
                        &claimed,
                        center,
                        (0..self.last.len()).filter(|&j| full_of(&self.last[j].key) == q),
                    ),
                };
                if let Some(j) = found {
                    claimed[j] = true;
                    out[i] = Some(self.last[j].r);
                }
            }
        }

        {
            let mut slots: Slots<Flat<'_>> = Slots::new(&self.last);
            let indexed = hashed(&out, self.last.len());
            for (i, n) in nodes.iter().enumerate() {
                if out[i].is_some() {
                    continue;
                }
                let center = n.bounds.center();
                let q = flat_of(&keys[i]);
                let found = match slots.under(indexed, q, |s| flat_of(&s.key)) {
                    Some(bucket) => nearest(
                        &self.last,
                        &claimed,
                        center,
                        bucket.iter().map(|j| *j as usize),
                    ),
                    None => nearest(
                        &self.last,
                        &claimed,
                        center,
                        (0..self.last.len()).filter(|&j| flat_of(&self.last[j].key) == q),
                    ),
                };
                if let Some(j) = found {
                    claimed[j] = true;
                    out[i] = Some(self.last[j].r);
                }
            }
        }

        let now_unique = once_only(nodes.iter().filter_map(|n| n.id.as_deref()));
        let before_unique = once_only(self.last.iter().filter_map(|s| s.key.id.as_deref()));
        {
            let mut slots: Slots<Named<'_>> = Slots::new(&self.last);
            let indexed = hashed(&out, self.last.len());
            for (i, n) in nodes.iter().enumerate() {
                let Some(id) = n.id.as_deref().filter(|id| now_unique.contains(id)) else {
                    continue;
                };
                if out[i].is_some() || !before_unique.contains(id) {
                    continue;
                }
                let q = (n.role, Some(id), packages[i].as_deref());
                let found = match slots.under(indexed, q, |s| named_of(s)) {
                    Some(bucket) => bucket.first().map(|j| *j as usize),
                    None => self.last.iter().position(|s| named_of(s) == q),
                };
                if let Some(j) = found
                    && !claimed[j]
                {
                    claimed[j] = true;
                    out[i] = Some(self.last[j].r);
                }
            }
        }

        // Seen on an iOS 26.5 simulator, 2026-11-16: the buttons of a SwiftUI tab bar had no identifier in the first
        // read and `person` and `list.bullet`, the names of their images, after the first tap on an element.
        {
            let mut slots: Slots<Labeled<'_>> = Slots::new(&self.last);
            let indexed = hashed(&out, self.last.len());
            for (i, n) in nodes.iter().enumerate() {
                if out[i].is_some() || n.label.is_none() {
                    continue;
                }
                let center = n.bounds.center();
                let q = (n.role, n.label.as_deref(), n.id.is_some());
                let found = match slots.under(indexed, q, |s| labeled_of(s)) {
                    Some(bucket) => bucket.iter().map(|j| *j as usize).find(|&j| {
                        !claimed[j] && self.last[j].center.distance(center) < SAME_PLACE_PT
                    }),
                    None => (0..self.last.len()).find(|&j| {
                        let s = &self.last[j];
                        !claimed[j]
                            && labeled_of(s) == q
                            && s.center.distance(center) < SAME_PLACE_PT
                    }),
                };
                if let Some(j) = found {
                    claimed[j] = true;
                    out[i] = Some(self.last[j].r);
                }
            }
        }

        let mut taken: HashSet<Ref> = out.iter().flatten().copied().collect();
        {
            let mut slots: Slots<Full<'_>> = Slots::new(&self.retired);
            let indexed = hashed(&out, self.retired.len());
            for i in 0..nodes.len() {
                if out[i].is_some() {
                    continue;
                }
                let center = nodes[i].bounds.center();
                let q = full_of(&keys[i]);
                let found = match slots.under(indexed, q, |s| full_of(&s.key)) {
                    Some(bucket) => bucket
                        .iter()
                        .map(|j| *j as usize)
                        .find(|&j| within(&self.retired, &taken, j, center)),
                    None => (0..self.retired.len()).find(|&j| {
                        self.retired[j].key == keys[i] && within(&self.retired, &taken, j, center)
                    }),
                };
                if let Some(j) = found {
                    taken.insert(self.retired[j].r);
                    out[i] = Some(self.retired[j].r);
                }
            }
        }
        {
            let mut slots: Slots<Flat<'_>> = Slots::new(&self.retired);
            let indexed = hashed(&out, self.retired.len());
            for i in 0..nodes.len() {
                if out[i].is_some() {
                    continue;
                }
                let center = nodes[i].bounds.center();
                let q = flat_of(&keys[i]);
                let found = match slots.under(indexed, q, |s| flat_of(&s.key)) {
                    Some(bucket) => bucket
                        .iter()
                        .map(|j| *j as usize)
                        .find(|&j| within(&self.retired, &taken, j, center)),
                    None => (0..self.retired.len()).find(|&j| {
                        flat_of(&self.retired[j].key) == q
                            && within(&self.retired, &taken, j, center)
                    }),
                };
                if let Some(j) = found {
                    taken.insert(self.retired[j].r);
                    out[i] = Some(self.retired[j].r);
                }
            }
        }

        let refs: Vec<Ref> = out
            .into_iter()
            .map(|r| {
                r.unwrap_or_else(|| {
                    self.next += 1;
                    Ref(self.next)
                })
            })
            .collect();

        let kept: HashSet<Ref> = refs.iter().copied().collect();
        self.retired.retain(|s| !kept.contains(&s.r));
        let mut gone = std::mem::take(&mut self.last);
        self.by_ref.clear();
        gone.retain(|s| !kept.contains(&s.r));
        self.retired.append(&mut gone);
        let over = self.retired.len().saturating_sub(RETIRED_KEPT);
        self.retired.drain(..over);

        self.by_identity.clear();
        for (i, id) in identities.into_iter().enumerate() {
            if let Some(id) = id {
                self.by_identity.insert(id, i);
            }
        }
        self.last = nodes
            .iter()
            .zip(&refs)
            .zip(keys)
            .zip(packages)
            .map(|(((n, &r), key), package)| Seen {
                r,
                role: n.role,
                key,
                center: n.bounds.center(),
                bounds: n.bounds,
                window: tree.nodes[n.raw].window,
                package,
                raw: n.raw,
            })
            .collect();
        for (i, &r) in refs.iter().enumerate() {
            self.by_ref.entry(r).or_insert(i);
        }
        refs
    }

    /// The node of `tree` that `screen`'s ref `r` was drawn from, for the one action that asks the platform for a
    /// node instead of a point (decision D1328). `screen` is the screen drawn from `tree`, and its refs are the ones
    /// this table assigned on that read. The node named is the one the read's own identity gave it (`getSourceNodeId`,
    /// in its window): a read in which that identity belongs to another control, in another window, or to no node
    /// names nothing, and so does a screen this table has read past. Nothing is matched by how it looks, and a read
    /// that never asks keeps nothing per element but the index of its own node.
    pub fn raw_node<'a>(
        &self,
        screen: &Rendered,
        tree: &'a RawTree,
        r: Ref,
    ) -> Result<&'a RawNode, Unmapped> {
        let aimed = &screen.elements[screen.index_of(r).ok_or(Unmapped::Gone)?];
        if aimed.source != Source::Tree {
            return Err(Unmapped::Pixels);
        }
        // A row that offers no long press is refused before the read is judged, which is the order this path has
        // always answered in.
        if !aimed.actions.contains(Actions::LONG_PRESS) {
            return Err(Unmapped::Unsupported);
        }
        self.identified(screen, tree, r)
    }

    /// The node of `tree` that the read `screen` was drawn from gave ref `r`, for an answer that must hold on the
    /// platform's own identity of one node rather than on everything. It is the same lookup as `raw_node` — the index
    /// the read gave its own node, and its identity back in the read's identity map — with one more guard: the identity
    /// must name one node of the whole raw tree and no other, since a node the read pruned out is another node the
    /// platform could answer about. Nothing is matched by how it looks: an element's bounds are clipped to the screen,
    /// and its name may be a child's, so the raw node that drew it looks nothing like it.
    pub fn checked_node<'a>(
        &self,
        screen: &Rendered,
        tree: &'a RawTree,
        r: Ref,
    ) -> Result<&'a RawNode, Unmapped> {
        let node = self.identified(screen, tree, r)?;
        let id = node.source_id.as_deref().ok_or(Unmapped::Identity)?;
        let named = tree
            .nodes
            .iter()
            .filter(|n| n.window == node.window && n.source_id.as_deref() == Some(id))
            .count();
        if named != 1 {
            return Err(Unmapped::Changed);
        }
        Ok(node)
    }

    /// The node of `tree` the read `screen` was drawn from gave ref `r`: the element the screen names, the index of the
    /// raw node the read named it by, and the read's identity map, which must map that node's identity
    /// (`getSourceNodeId`, in its window) back to it. A read in which the identity belongs to another node, in another
    /// window, or to no node names nothing, and so does a screen this table has read past.
    fn identified<'a>(
        &self,
        screen: &Rendered,
        tree: &'a RawTree,
        r: Ref,
    ) -> Result<&'a RawNode, Unmapped> {
        let aimed = &screen.elements[screen.index_of(r).ok_or(Unmapped::Gone)?];
        if aimed.source != Source::Tree {
            return Err(Unmapped::Pixels);
        }
        if screen.header.cut || screen.header.too_large || screen.header.unread.is_some() {
            return Err(Unmapped::Partial);
        }
        let Some(at) = self.by_ref.get(&r).copied() else {
            return Err(Unmapped::Changed);
        };
        let seen = &self.last[at];
        if (seen.role, &seen.key.label, seen.bounds, &seen.key.id)
            != (aimed.role, &aimed.label, aimed.bounds, &aimed.id)
        {
            return Err(Unmapped::Changed);
        }
        let node = tree.nodes.get(seen.raw).ok_or(Unmapped::Changed)?;
        let Some(id) = node.source_id.as_deref() else {
            return Err(Unmapped::Identity);
        };
        if self.by_identity.get(&(node.window, id.to_string())) != Some(&at) {
            return Err(Unmapped::Changed);
        }
        Ok(node)
    }
}

/// Why a screen cannot name the node a ref was drawn from. Every arm means the platform was not asked for it and
/// nothing was sent (decision D1328).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unmapped {
    /// The ref is not one of this screen's elements.
    Gone,
    /// The element was read from the screen's pixels, so no node of the platform's own tree drew it.
    Pixels,
    /// The node does not advertise a long press.
    Unsupported,
    /// The device could not read the whole screen (`cut`, `too_large` or `unread`), so which node is under the
    /// element cannot be told.
    Partial,
    /// This read does not name the control the ref drew: what stands at that place is another control, in another
    /// window, or the screen has been read past since.
    Changed,
    /// The node carries no identity of its own (`getSourceNodeId`), so the platform cannot be asked for it.
    Identity,
}

impl Unmapped {
    /// The refusal as the agent reads it: the ref it aimed with, and the reason nothing was sent.
    pub fn say(self, r: Ref) -> String {
        match self {
            Unmapped::Gone => format!("@{r} names no element of this screen, so nothing was sent"),
            Unmapped::Pixels => format!(
                "@{r} was read from the screen's pixels, not from the platform's own tree, so no node of that tree is under it, and nothing was sent"
            ),
            Unmapped::Unsupported => {
                format!("@{r} does not offer a long press, so nothing was sent")
            }
            Unmapped::Partial => format!(
                "@{r} was named on a screen the device could not read whole, so which node is under it cannot be told, and nothing was sent"
            ),
            Unmapped::Changed => format!(
                "@{r} was drawn from another read: this one does not name the control it drew, so nothing was sent; `snapshot` names it again"
            ),
            Unmapped::Identity => format!(
                "@{r} has no identity of its own in the platform's tree, so the platform cannot be asked for it, and nothing was sent"
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{HashMap, HashSet};

    use proptest::prelude::*;

    use super::*;
    use crate::geometry::Scale;
    use crate::prune::prune;
    use crate::raw::RawTree;
    use crate::render::Header;

    fn android(rows: &[(&str, &str, f32)]) -> RawTree {
        android_in("androidx.recyclerview.widget.RecyclerView", rows)
    }

    fn android_in(container: &str, rows: &[(&str, &str, f32)]) -> RawTree {
        let mut nodes = vec![
            r#"{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,400,2000],"f":"vVe","n":"root"}"#.to_string(),
            format!(r#"{{"p":0,"w":1,"cls":"{container}","b":[0,0,400,2000],"f":"vVeS","a":["scroll_down"],"n":"list"}}"#),
        ];
        for (n, label, y) in rows {
            nodes.push(format!(
                r#"{{"p":1,"w":1,"cls":"android.widget.TextView","text":"{label}","b":[0,{y},400,{}],"f":"vVe","a":["tap"],"n":"{n}"}}"#,
                y + 50.0
            ));
        }
        let json = format!(r#"{{"windows":[],"nodes":[{}]}}"#, nodes.join(","));
        RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
    }

    fn refs(table: &mut RefTable, tree: &RawTree) -> Vec<String> {
        table
            .assign(tree, &prune(tree))
            .iter()
            .map(|r| r.to_string())
            .collect()
    }

    fn screen_of(table: &mut RefTable, tree: &RawTree) -> Rendered {
        let nodes = prune(tree);
        let refs = table.assign(tree, &nodes);
        Rendered::build(nodes, &refs, Header::default())
    }

    /// A read and the screen drawn from it, the way the daemon draws them (`actor::ops::rendered`), with the table
    /// the refs were assigned on.
    fn drawn(json: &str) -> (RefTable, Rendered, RawTree) {
        let density = serde_json::from_str::<serde_json::Value>(json).unwrap()["density"]
            .as_f64()
            .unwrap() as f32;
        let tree = RawTree::from_android_json(json, Scale { density }).unwrap();
        let mut table = RefTable::default();
        let screen = screen_of(&mut table, &tree);
        (table, screen, tree)
    }

    fn at(screen: &Rendered, label: &str) -> Ref {
        screen
            .elements
            .iter()
            .find(|e| e.label.as_deref() == Some(label))
            .unwrap_or_else(|| panic!("no {label:?} on {screen:?}"))
            .r#ref
    }

    /// The spike's hold screen (`spikes/025-long-click/targets/traces/pair-good.json`): one row that advertises a
    /// long press, one that advertises none, and a field.
    fn hold(hold: Option<&str>, quiet: Option<&str>) -> RawTree {
        let id = |id: Option<&str>| id.map(|i| format!(r#","n":"{i}""#)).unwrap_or_default();
        let json = format!(
            r#"{{"density":1,"windows":[{{"id":41,"type":"app","package":"dev.phonedriver.testbed","layer":0,"bounds":[0,0,1080,2400]}}],"nodes":[
                {{"p":-1,"w":41,"cls":"android.widget.LinearLayout","b":[0,0,1080,2400],"f":"vV"}},
                {{"p":0,"w":41,"cls":"android.widget.Button","text":"Hold row","b":[48,48,1032,180],"f":"vVe","a":["tap","long_tap"]{}}},
                {{"p":0,"w":41,"cls":"android.widget.Button","text":"Quiet row","b":[48,180,1032,312],"f":"vVe","a":["tap"]{}}},
                {{"p":0,"w":41,"cls":"android.widget.TextView","text":"state: none","b":[48,312,1032,380],"f":"vV"}}
            ]}}"#,
            id(hold),
            id(quiet)
        );
        RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
    }

    #[test]
    fn recycled_row_gets_a_new_ref() {
        let mut t = RefTable::default();
        let before = android(&[("7", "Row 12", 300.0), ("8", "Row 13", 400.0)]);
        assert_eq!(refs(&mut t, &before), ["e1", "e2", "e3"]);
        let after = android(&[("3", "Row 12", 100.0), ("7", "Row 20", 900.0)]);
        assert_eq!(
            refs(&mut t, &after),
            ["e1", "e2", "e4"],
            "Row 12 follows its label; Row 20 is new"
        );
    }

    /// Sixty rows of a page the list has never shown: enough that `assign` hashes the read instead of walking it per
    /// row (`hashed`), which is the path a page turn takes.
    fn page(page: u32) -> RawTree {
        let mut nodes = vec![
            r#"{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,400,4000],"f":"vVe"}"#
                .to_string(),
            r#"{"p":0,"w":1,"cls":"android.widget.LinearLayout","b":[0,0,400,4000],"f":"vVe"}"#
                .to_string(),
        ];
        for at in 0..60 {
            nodes.push(format!(
                r#"{{"p":1,"w":1,"cls":"android.widget.TextView","text":"Page {page} row {at}","b":[0,{},400,{}],"f":"vVe","a":["tap"],"n":"-{}{at:02}"}}"#,
                at * 50,
                at * 50 + 50,
                70_000 + page * 100
            ));
        }
        RawTree::from_android_json(
            &format!(r#"{{"windows":[],"nodes":[{}]}}"#, nodes.join(",")),
            Scale { density: 1.0 },
        )
        .unwrap()
    }

    /// A whole new page takes refs no element has had, and the page that left keeps its own for when the list comes
    /// back to it: nothing of the sixty rows of one page is handed to a row of the other.
    #[test]
    fn a_whole_new_page_takes_new_refs_and_the_page_that_left_keeps_its_own() {
        let mut table = RefTable::default();
        let (first, second) = (page(1), page(2));
        let was = refs(&mut table, &first);
        assert_eq!(was.len(), 60);

        let now = refs(&mut table, &second);
        assert_eq!(now.len(), 60);
        let issued: HashSet<&String> = was.iter().collect();
        assert!(
            now.iter().all(|r| !issued.contains(r)),
            "a row of the second page was handed a ref of the first: {now:?}"
        );

        assert_eq!(
            refs(&mut table, &first),
            was,
            "the first page did not come back on its own refs"
        );
    }

    #[derive(Debug, Clone)]
    enum Edit {
        Insert(usize),
        Delete(usize),
        Move(usize, usize),
        Relabel(usize),
    }

    fn edit() -> impl Strategy<Value = Edit> {
        prop_oneof![
            any::<usize>().prop_map(Edit::Insert),
            any::<usize>().prop_map(Edit::Delete),
            (any::<usize>(), any::<usize>()).prop_map(|(a, b)| Edit::Move(a, b)),
            any::<usize>().prop_map(Edit::Relabel),
        ]
    }

    fn tree_of(rows: &[(u32, String)]) -> RawTree {
        let owned: Vec<(String, String, f32)> = rows
            .iter()
            .enumerate()
            .map(|(i, (id, l))| (id.to_string(), l.clone(), i as f32 * 50.0))
            .collect();
        let borrowed: Vec<(&str, &str, f32)> = owned
            .iter()
            .map(|(a, b, y)| (a.as_str(), b.as_str(), *y))
            .collect();
        android_in("android.widget.LinearLayout", &borrowed)
    }

    proptest! {
        #[test]
        fn refs_are_stable_unique_and_never_reused(initial in 1usize..15, edits in prop::collection::vec(edit(), 0..12)) {
            let mut fresh = 0u32;
            let mut next_id = || { fresh += 1; fresh };
            let mut rows: Vec<(u32, String)> = (0..initial).map(|_| { let id = next_id(); (id, format!("Row {id}")) }).collect();
            let mut table = RefTable::default();
            let mut other = RefTable::default();
            let mut issued: HashSet<String> = HashSet::new();

            let tree = tree_of(&rows);
            let mut prev: HashMap<u32, String> = HashMap::new();
            let first = refs(&mut table, &tree);
            prop_assert_eq!(&first, &refs(&mut other, &tree), "deterministic");
            for (row, r) in rows.iter().zip(&first[1..]) { prev.insert(row.0, r.clone()); }
            issued.extend(first);

            for e in edits {
                let n = rows.len();
                match e {
                    Edit::Insert(at) => { let id = next_id(); rows.insert(at % (n + 1), (id, format!("Row {id}"))); }
                    Edit::Delete(at) if n > 0 => { rows.remove(at % n); }
                    Edit::Move(a, b) if n > 0 => { let r = rows.remove(a % n); rows.insert(b % n, r); }
                    Edit::Relabel(at) if n > 0 => { let id = next_id(); rows[at % n].1 = format!("Renamed {id}"); }
                    _ => {}
                }
                let tree = tree_of(&rows);
                let got = refs(&mut table, &tree);
                prop_assert_eq!(&got, &refs(&mut other, &tree), "deterministic");
                let unique: HashSet<&String> = got.iter().collect();
                prop_assert_eq!(unique.len(), got.len(), "no ref on two live elements: {:?}", got);
                prop_assert_eq!(&got[0], "e1", "the list keeps its ref");
                let mut next_prev = HashMap::new();
                for (row, r) in rows.iter().zip(&got[1..]) {
                    match prev.get(&row.0) {
                        Some(old) => prop_assert_eq!(old, r, "row {} kept its ref", row.0),
                        None => prop_assert!(!issued.contains(r), "new row got reused ref {}", r),
                    }
                    next_prev.insert(row.0, r.clone());
                }
                issued.extend(got);
                prev = next_prev;
            }
        }
    }

    #[test]
    fn a_dialog_button_of_another_app_with_the_same_id_is_a_new_element() {
        let dialog = |w: u32, package: &str, label: &str| {
            RawTree::from_android_json(
                &format!(
                    r#"{{"windows":[{{"id":{w},"type":"application","package":"{package}","bounds":[0,0,400,800]}}],"nodes":[
                    {{"p":-1,"w":{w},"cls":"android.widget.FrameLayout","b":[0,0,400,800],"f":"vVe","n":"r{w}"}},
                    {{"p":0,"w":{w},"cls":"android.widget.Button","text":"{label}","id":"android:id/button1","b":[200,600,300,650],"f":"vVe","a":["tap"],"n":"b{w}"}}]}}"#
                ),
                Scale { density: 1.0 },
            )
            .unwrap()
        };
        let mut t = RefTable::default();
        let delete = refs(&mut t, &dialog(1, "com.example.files", "DELETE"));
        let ok = refs(&mut t, &dialog(2, "com.example.vpn", "OK"));
        assert_ne!(delete.last(), ok.last());
        let mut t = RefTable::default();
        let start = refs(&mut t, &dialog(1, "com.example.timer", "Start"));
        let stop = refs(&mut t, &dialog(2, "com.example.timer", "Stop"));
        assert_eq!(
            start.last(),
            stop.last(),
            "a relabelled button of one app keeps its ref"
        );
    }

    fn ios(nodes: &[(&str, &str, f32)]) -> RawTree {
        let mut json = vec![
            r#"{"p":-1,"cls":"XCUIElementTypeOther","b":[0,0,400,800],"f":"vVe"}"#.to_string(),
        ];
        for (id, label, y) in nodes {
            json.push(format!(
                r#"{{"p":0,"cls":"XCUIElementTypeStaticText","id":"{id}","text":"{label}","b":[0,{y},400,{}],"f":"vVe"}}"#,
                y + 40.0
            ));
        }
        RawTree::from_ios_json(&format!(
            r#"{{"app":{{"bundle_id":"x","pid":1}},"nodes":[{}]}}"#,
            json.join(",")
        ))
        .unwrap()
    }

    fn assign_labels(table: &mut RefTable, tree: &RawTree) -> Vec<(String, Ref)> {
        let nodes = prune(tree);
        let refs = table.assign(tree, &nodes);
        nodes
            .into_iter()
            .zip(refs)
            .map(|(n, r)| (n.label.unwrap_or_default(), r))
            .collect()
    }

    #[test]
    fn a_ref_follows_the_element_through_an_id_gained_or_lost_and_never_a_recycled_slot() {
        let mut t = RefTable::default();
        let before = assign_labels(&mut t, &ios(&[("", "Login", 100.0), ("", "Items", 140.0)]));
        let named = assign_labels(
            &mut t,
            &ios(&[("person", "Login", 100.0), ("list.bullet", "Items", 140.0)]),
        );
        assert_eq!(named, before);
        let login = before[0].1;
        assert_eq!(t.package_of(login), None);
        assert_eq!(t.window_of(login), Some(0));
        assert_eq!(t.package_of(Ref(99)), None);
        assert_eq!(t.window_of(Ref(99)), None);
        assert!(t.issued(login) && !t.issued(Ref(99)));
        let pixels = t.fresh();
        assert!(t.issued(pixels) && t.fresh() != pixels);
        let bare = assign_labels(&mut t, &ios(&[("", "Login", 100.0), ("", "Items", 140.0)]));
        assert_eq!(bare, before);
        let other = assign_labels(
            &mut t,
            &ios(&[("", "Login", 400.0), ("crash", "Items", 140.0)]),
        );
        assert_ne!(
            other[0].1, before[0].1,
            "the same label elsewhere is another element"
        );
        let renamed = assign_labels(&mut t, &ios(&[("bolt", "Items", 140.0)]));
        assert_ne!(renamed[0].1, other[1].1, "another id is another element");

        let mut t = RefTable::default();
        assert_eq!(
            refs(&mut t, &android(&[("7", "Row 3", 300.0)])),
            ["e1", "e2"]
        );
        assert_eq!(
            refs(&mut t, &android(&[("7", "Row 14", 300.0)])),
            ["e1", "e3"],
            "a tap on @e2 must not land on Row 14"
        );
    }

    /// A read that draws the same row in the same place, in the same window, offering the same actions, its identity
    /// aside, names nothing: the name the platform gave the control decides, never how it looks (decision D1328).
    #[test]
    fn a_read_that_names_another_control_for_a_ref_names_nothing() {
        let mut table = RefTable::default();
        let read = hold(Some("-4294967267"), Some("-4294967266"));
        let screen = screen_of(&mut table, &read);
        let row = at(&screen, "Hold row");
        let named = table.raw_node(&screen, &read, row).unwrap();
        assert_eq!(named.source_id.as_deref(), Some("-4294967267"));
        assert_eq!(named.class, "android.widget.Button");

        let mut replaced = read.clone();
        replaced.nodes[1].source_id = Some("-4294967200".into());
        let (was, is) = (&read.nodes[1], &replaced.nodes[1]);
        assert_eq!(
            (was.label.clone(), was.bounds, was.actions, was.window),
            (is.label.clone(), is.bounds, is.actions, is.window),
            "the two reads are one row in every way the screen prints it"
        );
        assert_eq!(
            table.raw_node(&screen, &replaced, row),
            Err(Unmapped::Changed),
            "one identity replaced is another control"
        );

        let mut windowed = read.clone();
        windowed.nodes[1].window = 42;
        assert_eq!(
            table.raw_node(&screen, &windowed, row),
            Err(Unmapped::Changed),
            "the same identity in another window is another control"
        );
    }

    /// A screen this table has read past names nothing, even for a row the newer read still has, and the read it was
    /// drawn from names it.
    #[test]
    fn a_screen_the_table_has_read_past_names_nothing() {
        let mut table = RefTable::default();
        let read = hold(Some("-4294967267"), Some("-4294967266"));
        let old = screen_of(&mut table, &read);
        let row = at(&old, "Hold row");
        let mut scrolled = read.clone();
        scrolled.nodes[1].bounds = Rect {
            x: 48.0,
            y: 60.0,
            w: 984.0,
            h: 132.0,
        };
        let now = screen_of(&mut table, &scrolled);
        assert_eq!(table.raw_node(&old, &scrolled, row), Err(Unmapped::Changed));
        assert_eq!(
            table
                .raw_node(&now, &scrolled, row)
                .unwrap()
                .source_id
                .as_deref(),
            Some("-4294967267")
        );
    }

    /// A screen that cannot point at a node names none: a ref that is gone, one read from the pixels, a row with no
    /// long press, a screen the device could not read whole, and a row the platform gave no identity of its own.
    #[test]
    fn a_screen_that_cannot_point_at_a_node_names_none() {
        let mut table = RefTable::default();
        let read = hold(Some("-4294967267"), Some("-4294967266"));
        let mut screen = screen_of(&mut table, &read);
        let row = at(&screen, "Hold row");
        assert_eq!(table.raw_node(&screen, &read, Ref(90)), Err(Unmapped::Gone));
        assert_eq!(
            table.raw_node(&screen, &read, at(&screen, "Quiet row")),
            Err(Unmapped::Unsupported)
        );

        let mut pixel = screen.elements[0].clone();
        pixel.r#ref = Ref(91);
        pixel.source = Source::Ocr;
        screen.elements.push(pixel);
        assert_eq!(
            table.raw_node(&screen, &read, Ref(91)),
            Err(Unmapped::Pixels)
        );

        let mut cut = screen.clone();
        cut.header.cut = true;
        assert_eq!(table.raw_node(&cut, &read, row), Err(Unmapped::Partial));

        let mut table = RefTable::default();
        let unread = hold(None, Some("-4294967266"));
        let screen = screen_of(&mut table, &unread);
        assert_eq!(
            table.raw_node(&screen, &unread, at(&screen, "Hold row")),
            Err(Unmapped::Identity)
        );
    }

    /// Every row of a recorded screen that advertises a long press names a node of its own read, whose clipped place
    /// and actions are the ones the line printed, and no two rows name one node.
    #[test]
    fn a_recorded_screen_names_the_node_that_drew_each_row() {
        let mut long = 0;
        for json in [
            include_str!("../tests/fixtures/android/chrome_fixed_bar.json"),
            include_str!("../tests/fixtures/android/rn_form.json"),
        ] {
            let (table, screen, tree) = drawn(json);
            let whole = tree
                .windows
                .iter()
                .map(|w| w.bounds)
                .reduce(|a, b| a.union(b))
                .unwrap();
            let mut named: Vec<&RawNode> = Vec::new();
            for e in &screen.elements {
                if !e.actions.contains(Actions::LONG_PRESS) {
                    continue;
                }
                long += 1;
                let node = table
                    .raw_node(&screen, &tree, e.r#ref)
                    .unwrap_or_else(|why| panic!("{}", why.say(e.r#ref)));
                assert_eq!(node.bounds.clip(whole), Some(e.bounds), "{}", e.r#ref);
                assert_eq!(node.actions, e.actions, "{}", e.r#ref);
                assert!(
                    !named.iter().any(|n| std::ptr::eq(*n, node)),
                    "@{} names a node another row named",
                    e.r#ref
                );
                named.push(node);
            }
        }
        assert!(long > 6, "only {long} rows of these screens advertise one");
    }

    /// A row whose name came from a text inside it is named by the row, never by the text.
    #[test]
    fn a_row_whose_name_came_from_a_child_is_named_by_the_row() {
        let (table, screen, tree) = drawn(
            r#"{"density":1,"windows":[{"id":1,"type":"app","package":"dev.phonedriver.testbed","bounds":[0,0,400,800]}],"nodes":[
                {"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,400,100],"f":"vVe","a":["tap","long_tap"],"n":"-7"},
                {"p":0,"w":1,"cls":"android.widget.TextView","text":"Archive","b":[16,16,384,84],"f":"vV"}
            ]}"#,
        );
        let row = &screen.elements[0];
        assert_eq!(row.label.as_deref(), Some("Archive"));
        let node = table.raw_node(&screen, &tree, row.r#ref).unwrap();
        assert_eq!(node.class, "android.widget.FrameLayout");
        assert_eq!(node.source_id.as_deref(), Some("-7"));
        assert!(
            tree.nodes
                .iter()
                .any(|n| n.label.as_deref() == Some("Archive") && n.source_id.is_none())
        );
    }
}
