//! Why a tap changed nothing the tree shows, when the device can show it (decisions D222 to D224). Each reason is
//! one test on what the tree and the frames already give; when none holds, the reply is what it was.

use serde::{Deserialize, Serialize};

use crate::element::{Actions, ElementState, Ref};
use crate::geometry::{Point, Rect};
use crate::motion::Drawn;
use crate::raw::{NodeFlags, RawTree};
use crate::render::Rendered;
use crate::settle::Config;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "reason", rename_all = "snake_case")]
pub enum NoChange {
    /// The element under the tap says it is disabled.
    Disabled {
        #[serde(rename = "ref")]
        r#ref: Ref,
    },
    /// A tappable element drawn in front of the target holds the tap's point.
    Covered {
        by: Ref,
        #[serde(skip_serializing_if = "Option::is_none", default)]
        label: Option<String>,
    },
    /// The frames differ inside the target and nowhere else, and the tree's text did not change.
    Drew {
        #[serde(rename = "ref")]
        r#ref: Ref,
        area_pt2: f32,
    },
    /// The target drew the press and went back to how it was, and nothing else on the screen moved.
    Pressed,
    /// The system shows a dialog that says the app is not responding.
    NotResponding { said: String },
    /// Nothing was drawn after the tap; the screen had changed before it (decision D246).
    Before,
    /// Nothing was drawn after the tap or before it, yet the element list changed (decision D260).
    Undrawn,
    /// `back` sent an edge swipe over a web view and the page did not go back (decisions D260, D270).
    WebBack,
    /// The video had not caught up with the device when the settle answered: by `ms` at least, by the device's clock
    /// when it said what it had presented, else by how long it did not answer the request to catch up (decision D284).
    Behind { ms: u64 },
}

impl NoChange {
    /// The next step worth taking after this reason, in the command line's words.
    pub fn hint(&self) -> Option<String> {
        match self {
            NoChange::Drew { r#ref, .. } => Some(format!(
                "`phonedriver screenshot --unexplained` crops what the snapshot has no text for, `phonedriver screenshot --within @{ref}` that element"
            )),
            _ => None,
        }
    }

    /// The words after ` · ` on the reply's summary line, which is `summary` before them.
    pub fn words(&self, summary: &str) -> String {
        match self {
            NoChange::Disabled { r#ref }
                if summary.contains(&format!("@{ref} "))
                    || summary.ends_with(&format!("@{ref}")) =>
            {
                "no change: it is disabled".into()
            }
            NoChange::Disabled { r#ref } => format!("no change: @{ref} there is disabled"),
            NoChange::Covered { by, label } => {
                let label = label
                    .as_deref()
                    .map(|l| format!(" \"{l}\""))
                    .unwrap_or_default();
                format!("no change: covered by @{by}{label}, which took the tap")
            }
            NoChange::Drew { r#ref, area_pt2 } => format!(
                "no text change, pixels changed in @{ref} ({} pt²)",
                grouped(area_pt2.round() as u64)
            ),
            NoChange::Pressed => "no change: the app drew the press and nothing after it".into(),
            NoChange::NotResponding { said } => format!("no change: the system says \"{said}\""),
            NoChange::Before => {
                "nothing changed after the tap; the screen had changed before it".into()
            }
            NoChange::Undrawn => {
                "nothing was drawn after the tap; the changes below drew nothing".into()
            }
            NoChange::WebBack => "no change: the page did not go back from the edge swipe; tap a link on the page that leads back, or open the previous page's address".into(),
            NoChange::Behind { ms } => format!("no change seen, but {}", behind(*ms)),
        }
    }
}

/// How far the video was behind the phone, as a reply says it (decisions D284, D321).
pub fn behind(ms: u64) -> String {
    format!("the video was at least {} ms behind the phone", grouped(ms))
}

fn grouped(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// What the reply would say without a reason.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reply {
    /// `no change after N ms`: no frame changed more than the settle's first-change area.
    Unchanged,
    /// `no element changed`: the frames changed, the element lines did not.
    Undescribed,
}

pub struct Tap {
    pub at: Point,
    /// The element the agent named; `None` for a tap at a point.
    pub target: Option<Ref>,
    pub reply: Reply,
}

/// Change smaller than the settle's first change is noise: a caret is 96 pt².
fn noise() -> f32 {
    Config::action().first_change_area
}

/// The reason a tap that changed nothing the tree shows had no effect, from the tree after the tap and what the
/// frames drew in an element's frame since the tap.
pub fn explain(
    tap: &Tap,
    rendered: &Rendered,
    tree: &RawTree,
    drawn: impl Fn(Rect) -> Option<Drawn>,
) -> Option<NoChange> {
    if let Some(said) = not_responding(tree) {
        return Some(NoChange::NotResponding { said });
    }
    let target = match tap.target {
        Some(r) => rendered.index_of(r)?,
        None => under(rendered, tap.at)?,
    };
    let e = &rendered.elements[target];
    if !e.state.contains(ElementState::ENABLED) {
        return Some(NoChange::Disabled { r#ref: e.r#ref });
    }
    if let Some(cover) = covered(tree, e.bounds, tap.at) {
        let by = rendered
            .elements
            .iter()
            .filter(|c| same(c.bounds, cover) && c.r#ref != e.r#ref)
            .min_by(|a, b| a.bounds.area().total_cmp(&b.bounds.area()))?;
        return Some(NoChange::Covered {
            by: by.r#ref,
            label: by.label.clone(),
        });
    }
    let d = drawn(e.bounds)?;
    if d.outside_ever > noise() || d.inside_quiet < Config::action().quiet {
        return None;
    }
    if d.inside_now > noise() {
        return (tap.reply == Reply::Undescribed).then_some(NoChange::Drew {
            r#ref: e.r#ref,
            area_pt2: d.inside_now,
        });
    }
    (d.inside_ever > noise()).then_some(NoChange::Pressed)
}

/// Whether a tap went to an element the app made tappable and enabled: its target, or else the smallest element
/// under its point. Blank space and a point with nothing under it are not one.
pub fn on_a_control(rendered: &Rendered, target: Option<Ref>, at: Point) -> bool {
    let found = match target {
        Some(r) => rendered.index_of(r),
        None => under(rendered, at),
    };
    found.is_some_and(|i| {
        let e = &rendered.elements[i];
        e.actions.contains(Actions::TAP) && e.state.contains(ElementState::ENABLED)
    })
}

/// Whether everything drawn since the tap drew inside the element it went to, enough to be its press, and nothing
/// outside it: the press or ripple, however late its frames came (decision D296).
pub fn only_the_press(
    rendered: &Rendered,
    target: Option<Ref>,
    at: Point,
    drawn: impl Fn(Rect) -> Option<Drawn>,
) -> bool {
    let found = match target {
        Some(r) => rendered.index_of(r),
        None => under(rendered, at),
    };
    found
        .and_then(|i| drawn(rendered.elements[i].bounds))
        .is_some_and(|d| d.outside_ever <= noise() && d.inside_ever > noise())
}

/// The smallest element on the screen whose frame holds `at`.
fn under(rendered: &Rendered, at: Point) -> Option<usize> {
    (0..rendered.elements.len())
        .filter(|&i| holds(rendered.elements[i].bounds, at))
        .min_by(|&a, &b| {
            rendered.elements[a]
                .bounds
                .area()
                .total_cmp(&rendered.elements[b].bounds.area())
        })
}

fn holds(r: Rect, at: Point) -> bool {
    at.x >= r.x && at.x < r.x + r.w && at.y >= r.y && at.y < r.y + r.h
}

fn same(a: Rect, b: Rect) -> bool {
    (a.x - b.x).abs() < 1.0
        && (a.y - b.y).abs() < 1.0
        && (a.w - b.w).abs() < 1.0
        && (a.h - b.h).abs() < 1.0
}

/// Android's dialog for an app that does not answer input: "Testbed isn't responding".
pub fn not_responding(tree: &RawTree) -> Option<String> {
    tree.nodes
        .iter()
        .filter_map(|n| n.label.as_deref())
        .find(|l| l.ends_with("isn't responding") || l.ends_with("is not responding"))
        .map(str::to_string)
}

/// The frame of the element that takes a touch at `at`, when it is not the one at `target`: the tappable node drawn
/// frontmost there, by window layer and then by the drawing order the platform reports. `None` where the platform
/// reports no drawing order.
fn covered(tree: &RawTree, target: Rect, at: Point) -> Option<Rect> {
    let takes = |i: usize| {
        let n = &tree.nodes[i];
        n.flags
            .contains(NodeFlags::VISIBLE_TO_USER | NodeFlags::ENABLED)
            && n.actions.contains(Actions::TAP)
            && holds(n.bounds, at)
    };
    let hit = (0..tree.nodes.len())
        .filter(|&i| takes(i))
        .map(|i| tree.drawn(i))
        .collect::<Option<Vec<_>>>()?
        .into_iter()
        .max()?
        .last()?
        .1;
    let line = |i: usize| std::iter::successors(Some(i), |&j| tree.nodes[j].parent);
    let on_target = |i: usize| line(i).any(|j| same(tree.nodes[j].bounds, target));
    let holds_target = |i: usize| {
        (0..tree.nodes.len())
            .filter(|&j| same(tree.nodes[j].bounds, target))
            .any(|j| line(j).any(|k| k == i))
    };
    if on_target(hit) || holds_target(hit) {
        return None;
    }
    Some(tree.nodes[hit].bounds)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Pixels that changed with no change in the tree's text are what a crop of the parts with no text shows.
    #[test]
    fn only_a_change_the_tree_has_no_text_for_points_at_a_crop_of_it() {
        let drew = NoChange::Drew {
            r#ref: Ref(5),
            area_pt2: 4096.0,
        };
        assert_eq!(
            drew.hint().as_deref(),
            Some(
                "`phonedriver screenshot --unexplained` crops what the snapshot has no text for, `phonedriver screenshot --within @e5` that element"
            )
        );
        assert_eq!(NoChange::Pressed.hint(), None);
        assert_eq!(NoChange::Disabled { r#ref: Ref(5) }.hint(), None);
    }
}
