//! Why a tap changed nothing the tree shows, when the device can show it (decisions D222 to D224). Each reason is
//! one test on what the tree and the frames already give; when none holds, the reply is what it was.

use serde::{Deserialize, Serialize};

use crate::element::{Actions, ElementState, Ref, Role};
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
    /// A tappable element drawn in front of the target holds the tap's point, or a panel does that holds the target
    /// whole and something tappable (a navigation drawer declares no tap action itself, decision D1195).
    Covered {
        by: Ref,
        #[serde(skip_serializing_if = "Option::is_none", default)]
        label: Option<String>,
        #[serde(skip_serializing_if = "std::ops::Not::not", default)]
        panel: bool,
    },
    /// The target is text and no element under the tap reports a tap action.
    NoTap {
        #[serde(rename = "ref")]
        r#ref: Ref,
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
            NoChange::Covered { panel: true, .. } => {
                Some("`phonedriver press back` usually closes it, or tap what it holds".into())
            }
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
            NoChange::Covered { by, label, panel } => {
                let label = label
                    .as_deref()
                    .map(|l| format!(" \"{l}\""))
                    .unwrap_or_default();
                let holds = if *panel { "a panel that holds " } else { "" };
                format!("no change: covered by {holds}@{by}{label}, which took the tap")
            }
            NoChange::NoTap { r#ref } => format!("no change: @{ref} is text and takes no tap"),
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
            panel: false,
        });
    }
    if let Some(pane) = panel_over(tree, e.bounds, tap.at) {
        let by = (0..tree.nodes.len())
            .filter(|&i| line(tree, i).any(|j| j == pane))
            .filter_map(|i| {
                let n = &tree.nodes[i];
                rendered
                    .elements
                    .iter()
                    .find(|c| c.r#ref != e.r#ref && same(c.bounds, n.bounds) && c.label == n.label)
            })
            .next()?;
        return Some(NoChange::Covered {
            by: by.r#ref,
            label: by.label.clone(),
            panel: true,
        });
    }
    if e.role == Role::Text
        && !rendered.elements.iter().any(|c| {
            holds(c.bounds, tap.at)
                && c.actions
                    .intersects(Actions::TAP | Actions::LONG_PRESS | Actions::EDIT)
        })
    {
        return Some(NoChange::NoTap { r#ref: e.r#ref });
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
    let on_target = |i: usize| line(tree, i).any(|j| same(tree.nodes[j].bounds, target));
    let holds_target = |i: usize| {
        (0..tree.nodes.len())
            .filter(|&j| same(tree.nodes[j].bounds, target))
            .any(|j| line(tree, j).any(|k| k == i))
    };
    if on_target(hit) || holds_target(hit) {
        return None;
    }
    Some(tree.nodes[hit].bounds)
}

/// Node `i` and the nodes above it.
fn line(tree: &RawTree, i: usize) -> impl Iterator<Item = usize> + '_ {
    std::iter::successors(Some(i), |&j| tree.nodes[j].parent)
}

/// The panel drawn over the target where a touch at `at` lands, though it declares no tap action: the frontmost
/// node with something to show at the point is in the target's own window but not on the target's line, the child of
/// the two lines' common ancestor that holds it is a panel that holds the target whole and has an enabled tappable
/// node inside it, the platform reports that panel drawn after the branch the target is on, and the touch lies
/// within the extent of the panel's own children (a view that only positions a corner button passes a touch in its
/// empty area through, and a panel with the window's own bounds is not named). A navigation
/// drawer is that (Google Photos on a tablet: it holds the app bar's button and the pictures, and takes the
/// touch). A node with no label, no action and nothing inside it, such as the blank frame that lies over the whole
/// window in front of that drawer, is not a thing that takes a touch and is skipped. `None` where the platform
/// reports no drawing order.
fn panel_over(tree: &RawTree, target: Rect, at: Point) -> Option<usize> {
    let shows = |i: usize| {
        let n = &tree.nodes[i];
        n.flags.contains(NodeFlags::VISIBLE_TO_USER)
            && n.bounds.area() > 0.0
            && holds(n.bounds, at)
            && (n.label.is_some() || !n.actions.is_empty() || tree.children(i).next().is_some())
    };
    let hit = (0..tree.nodes.len())
        .filter(|&i| shows(i))
        .map(|i| tree.drawn(i))
        .collect::<Option<Vec<_>>>()?
        .into_iter()
        .max()?
        .last()?
        .1;
    let framed: Vec<usize> = (0..tree.nodes.len())
        .filter(|&j| same(tree.nodes[j].bounds, target))
        .collect();
    let tappable: Vec<usize> = framed
        .iter()
        .copied()
        .filter(|&j| tree.nodes[j].actions.contains(Actions::TAP))
        .collect();
    let marks = if tappable.is_empty() {
        framed
    } else {
        tappable
    };
    let above: std::collections::HashSet<usize> =
        marks.iter().flat_map(|&j| line(tree, j)).collect();
    if line(tree, hit).any(|j| marks.contains(&j)) || above.contains(&hit) {
        return None;
    }
    let pane = line(tree, hit).take_while(|j| !above.contains(j)).last()?;
    let p = &tree.nodes[pane];
    let joint = p.parent?;
    let branches: Vec<usize> = above
        .iter()
        .copied()
        .filter(|&j| tree.nodes[j].parent == Some(joint))
        .collect();
    let after = p.drawing.is_some_and(|d| {
        d > 0
            && !branches.is_empty()
            && branches
                .iter()
                .all(|&b| tree.nodes[b].drawing.is_some_and(|o| d > o))
    });
    let whole = target.x >= p.bounds.x - 1.0
        && target.y >= p.bounds.y - 1.0
        && target.x + target.w <= p.bounds.x + p.bounds.w + 1.0
        && target.y + target.h <= p.bounds.y + p.bounds.h + 1.0;
    let inside = |i: usize| line(tree, i).any(|j| j == pane);
    let takes = (0..tree.nodes.len()).any(|i| {
        let n = &tree.nodes[i];
        n.flags
            .contains(NodeFlags::VISIBLE_TO_USER | NodeFlags::ENABLED)
            && n.actions.contains(Actions::TAP)
            && inside(i)
    });
    let content = (0..tree.nodes.len())
        .filter(|&i| i != pane && inside(i))
        .map(|i| &tree.nodes[i])
        .filter(|n| n.flags.contains(NodeFlags::VISIBLE_TO_USER) && n.bounds.area() > 0.0)
        .map(|n| n.bounds)
        .reduce(|a, b| {
            let (x, y) = (a.x.min(b.x), a.y.min(b.y));
            Rect {
                x,
                y,
                w: (a.x + a.w).max(b.x + b.w) - x,
                h: (a.y + a.h).max(b.y + b.h) - y,
            }
        });
    let whole_window = tree
        .windows
        .iter()
        .any(|w| w.id == p.window && same(w.bounds, p.bounds));
    (after
        && whole
        && takes
        && !whole_window
        && content.is_some_and(|c| holds(c, at))
        && branches.iter().all(|&b| tree.nodes[b].window == p.window))
    .then_some(pane)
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

    const DRAWER: &str = include_str!("../tests/fixtures/android/photos_drawer_tablet.json");

    fn screen(json: &str) -> (RawTree, Rendered) {
        let density = serde_json::from_str::<serde_json::Value>(json).unwrap()["density"]
            .as_f64()
            .unwrap() as f32;
        let tree = RawTree::from_android_json(json, crate::geometry::Scale { density }).unwrap();
        let nodes = crate::prune::prune(&tree);
        let refs = crate::refs::RefTable::default().assign(&tree, &nodes);
        let rendered = Rendered::build(nodes, &refs, crate::render::Header::default());
        (tree, rendered)
    }

    fn element<'a>(r: &'a Rendered, label: &str) -> &'a crate::element::Element {
        r.elements
            .iter()
            .find(|e| e.label.as_deref() == Some(label))
            .unwrap()
    }

    fn dead_tap(tree: &RawTree, rendered: &Rendered, target: Ref) -> Option<NoChange> {
        let at = rendered.elements[rendered.index_of(target).unwrap()]
            .bounds
            .center();
        let tap = Tap {
            at,
            target: Some(target),
            reply: Reply::Unchanged,
        };
        explain(&tap, rendered, tree, |_| None)
    }

    /// Google Photos on the tablet emulator, navigation drawer open: the app bar's button and the picture are listed
    /// and sit under a panel that takes the touch and declares no tap action (`photos_drawer_tablet.json`).
    #[test]
    fn a_drawer_that_takes_the_touch_without_a_tap_action_covers_what_is_under_it() {
        let (tree, rendered) = screen(DRAWER);
        for under in [
            "Hide Navigation Drawer",
            "Photo taken on Dec 6, 2026 12:08 PM",
        ] {
            let reason = dead_tap(&tree, &rendered, element(&rendered, under).r#ref).unwrap();
            assert_eq!(
                reason.words("ok tapped"),
                "no change: covered by a panel that holds @e10 \"Google Photos\", which took the tap",
                "{under}"
            );
        }
    }

    #[test]
    fn a_tap_inside_the_drawer_is_not_covered_by_it() {
        let (tree, rendered) = screen(DRAWER);
        for inside in ["Trash", "PhotoScan"] {
            let at = rendered
                .elements
                .iter()
                .rfind(|e| e.label.as_deref() == Some(inside))
                .unwrap()
                .r#ref;
            assert_eq!(dead_tap(&tree, &rendered, at), None, "{inside}");
        }
        let rail = element(&rendered, "Trash").r#ref;
        assert!(dead_tap(&tree, &rendered, rail).is_some());
    }

    type Spec<'a> = (i64, &'a str, Option<&'a str>, [i32; 4], &'a [&'a str], u32);

    fn made(nodes: &[Spec]) -> (RawTree, Rendered) {
        let nodes: Vec<_> = nodes
            .iter()
            .map(|(p, cls, label, b, a, z)| {
                let mut n = serde_json::json!({
                    "p": p, "w": 1, "cls": format!("android.widget.{cls}"),
                    "b": b, "f": "vVe", "a": a, "z": z
                });
                if let Some(l) = label {
                    n["desc"] = serde_json::json!(l);
                }
                n
            })
            .collect();
        let json = serde_json::json!({
            "bar": 48, "density": 1.0, "now_us": 1,
            "nav": {"h": 2400, "w": 1080, "navigation_mode": "2", "rotation": 0},
            "windows": [{"bounds": [0, 0, 1080, 2400], "id": 1, "layer": 0, "package": "made.up", "type": "application"}],
            "nodes": nodes
        });
        screen(&json.to_string())
    }

    const FULL: [i32; 4] = [0, 0, 1080, 2400];
    const SUBMIT: [i32; 4] = [100, 400, 400, 500];
    const ADD: [i32; 4] = [900, 2100, 1050, 2250];

    fn content<'a>(extra: &[Spec<'a>]) -> Vec<Spec<'a>> {
        let mut v: Vec<Spec> = vec![
            (-1, "FrameLayout", None, FULL, &[], 0),
            (0, "FrameLayout", None, FULL, &[], 1),
            (1, "Button", Some("Submit"), SUBMIT, &["tap"], 1),
        ];
        v.extend_from_slice(extra);
        v
    }

    /// A wrapper that only positions a corner button lets a touch in its empty area through: a dead tap on
    /// the button under it is not the wrapper's doing.
    #[test]
    fn a_wrapper_over_the_whole_window_that_holds_only_a_corner_button_is_not_a_panel() {
        for wrapper in [FULL, [0, 0, 1080, 2300]] {
            let (tree, rendered) = made(&content(&[
                (0, "FrameLayout", None, wrapper, &[], 2),
                (3, "Button", Some("Add"), ADD, &["tap"], 1),
            ]));
            let submit = element(&rendered, "Submit").r#ref;
            assert_eq!(dead_tap(&tree, &rendered, submit), None, "{wrapper:?}");
        }
    }

    #[test]
    fn a_side_panel_with_content_at_the_touch_is_named_wherever_the_tree_puts_it() {
        let (tree, rendered) = made(&content(&[
            (0, "FrameLayout", None, [0, 0, 720, 2400], &[], 2),
            (3, "LinearLayout", None, [0, 0, 720, 2400], &[], 1),
            (4, "Button", Some("Item"), [0, 100, 720, 200], &["tap"], 1),
        ]));
        let submit = element(&rendered, "Submit").r#ref;
        let said = dead_tap(&tree, &rendered, submit).unwrap();
        assert!(said.words("").contains("a panel that holds @e"), "{said:?}");
    }

    #[test]
    fn a_tap_on_text_with_no_tap_action_under_it_is_said_to_take_none() {
        let (tree, rendered) = made(&content(&[(
            1,
            "TextView",
            Some("Total: 3"),
            [100, 600, 400, 700],
            &[],
            1,
        )]));
        let total = element(&rendered, "Total: 3").r#ref;
        let said = dead_tap(&tree, &rendered, total).unwrap();
        assert_eq!(
            said.words("tapped"),
            format!("no change: @{total} is text and takes no tap")
        );
        assert_eq!(
            serde_json::to_value(&said).unwrap(),
            serde_json::json!({"reason": "no_tap", "ref": total})
        );
    }

    #[test]
    fn text_inside_a_row_that_takes_a_tap_is_not_said_to_take_none() {
        let (tree, rendered) = made(&content(&[
            (1, "LinearLayout", None, [100, 800, 900, 900], &["tap"], 1),
            (3, "TextView", Some("Row"), [100, 800, 300, 900], &[], 1),
        ]));
        if let Some(row) = rendered
            .elements
            .iter()
            .find(|e| e.label.as_deref() == Some("Row"))
        {
            assert_eq!(dead_tap(&tree, &rendered, row.r#ref), None);
        }
    }

    /// Another node with the target's frame, in a branch drawn above the panel, is not the target.
    #[test]
    fn a_node_that_only_shares_the_targets_frame_does_not_hide_a_cover() {
        let (tree, rendered) = made(&[
            (-1, "FrameLayout", None, FULL, &[], 0),
            (0, "View", None, SUBMIT, &[], 4),
            (0, "FrameLayout", None, FULL, &[], 1),
            (2, "Button", Some("Submit"), SUBMIT, &["tap"], 1),
            (0, "FrameLayout", None, [0, 0, 720, 2400], &[], 3),
            (4, "LinearLayout", None, [0, 0, 720, 2400], &[], 1),
            (5, "Button", Some("Item"), [0, 100, 720, 200], &["tap"], 1),
        ]);
        let submit = element(&rendered, "Submit").r#ref;
        assert!(dead_tap(&tree, &rendered, submit).is_some());
    }

    /// The control of D222: ordinary screens, every element that takes a tap, no panel named.
    #[test]
    fn no_tap_on_an_ordinary_screen_is_covered_by_a_panel() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/android");
        let mut taps = 0;
        for file in std::fs::read_dir(dir).unwrap() {
            let path = file.unwrap().path();
            let name = path.file_name().unwrap().to_string_lossy().to_string();
            if path.extension().is_none_or(|e| e != "json")
                || name == "photos_drawer_tablet.json"
                || name.contains("dialog")
            {
                continue;
            }
            let json = std::fs::read_to_string(&path).unwrap();
            let Ok(value) = serde_json::from_str::<serde_json::Value>(&json) else {
                continue;
            };
            if value.get("density").is_none() || !json.contains("\"z\":") {
                continue;
            }
            let (tree, rendered) = screen(&json);
            for e in rendered
                .elements
                .iter()
                .filter(|e| e.actions.contains(Actions::TAP))
            {
                taps += 1;
                let named = dead_tap(&tree, &rendered, e.r#ref);
                assert!(
                    !matches!(&named, Some(n) if n.words("").contains("a panel")),
                    "{name} {:?}: {named:?}",
                    e.label
                );
            }
        }
        assert!(taps > 100, "{taps}");
    }
}
