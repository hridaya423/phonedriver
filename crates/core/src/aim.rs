//! Where a tap named for an element goes when another element that takes a touch lies over it (decision D951).

use crate::element::{Actions, Element, Role};
use crate::geometry::{Point, Rect};
use crate::render::Rendered;

/// A node's place in the platform's drawing order: from its window down, each step's order among its siblings.
pub type Drawn = Vec<(i64, usize)>;

/// An element that takes a touch somewhere over another.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rival {
    pub at: usize,
    /// The platform's drawing order puts it in front.
    pub front: bool,
    bounds: Rect,
    holds_all: bool,
}

/// What becomes of a tap aimed at a point of an element.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Aim {
    Here,
    /// A point of the element that is clear of what lies over it.
    There(Point),
    /// This element lies over every part of it.
    Covered(usize),
}

impl Element {
    pub fn takes_touch(&self) -> bool {
        self.actions.intersects(Actions::TAP | Actions::EDIT)
            || matches!(self.role, Role::Button | Role::Link)
            || self.role.is_text_entry()
    }
}

impl Rendered {
    /// Whether element `j` is drawn in front of element `i`; `None` where the platform does not say: iOS, a web page,
    /// and siblings it gives the same drawing order.
    pub fn above(&self, j: usize, i: usize) -> Option<bool> {
        let (a, b) = (self.drawn.get(i)?.as_ref()?, self.drawn.get(j)?.as_ref()?);
        let (x, y) = a.iter().zip(b).find(|(x, y)| x.1 != y.1)?;
        (x.0 != y.0).then_some(y.0 > x.0)
    }

    /// The elements that could take a tap meant for element `i`: they take a touch, overlap it, are neither inside it
    /// nor around it, and are not known to be behind it.
    pub fn rivals(&self, i: usize) -> Vec<Rival> {
        let e = &self.elements[i];
        if self.in_keyboard(e.r#ref) {
            return Vec::new();
        }
        let dialog = std::iter::once(i)
            .chain(self.ancestors(i))
            .find(|&a| matches!(self.elements[a].role, Role::Dialog | Role::Alert));
        let page_link = e.role == Role::Link && self.in_web_view(e.r#ref);
        (0..self.elements.len())
            .filter(|&j| j != i)
            .filter_map(|j| {
                let o = &self.elements[j];
                let (b, own) = (o.bounds, e.bounds);
                let above = self.above(j, i);
                let nested = b.contains(own) || own.contains(b);
                // The same control listed twice, and an unnamed view over a text, which is what handles its taps.
                let twin = (same(b, own) && (o.label.is_none() || o.label == e.label))
                    || (e.label.is_some() && o.label == e.label && nested)
                    || (!e.takes_touch() && o.label.is_none() && b.contains(own));
                let apart = !o.takes_touch()
                    || own.clip(b).is_none()
                    || above == Some(false)
                    || twin
                    || self.ancestors(i).any(|a| a == j)
                    || self.ancestors(j).any(|a| a == i)
                    || self.in_keyboard(o.r#ref)
                    || (above.is_none()
                        && dialog.is_some_and(|d| !self.ancestors(j).any(|a| a == d)))
                    // The box around a link that wraps takes in its neighbors and text that is not the link.
                    || (above.is_none() && page_link && o.role == Role::Link);
                (!apart).then_some(Rival {
                    at: j,
                    front: above == Some(true),
                    bounds: b,
                    holds_all: b.contains(own),
                })
            })
            .collect()
    }

    /// A point of element `i`, the view that closes a popup, that is away from the popup. It covers the screen, popup
    /// included, so its middle is on the sheet or popover, which takes the touch and stays open; and neither the tree
    /// nor a hit test says where the popup ends. The point is at the far left edge, above or below everything else
    /// listed, on the side with more room (decision D953). `None` when there is room on neither.
    pub fn beside_popup(&self, i: usize) -> Option<Point> {
        let own = self.on_screen(self.elements[i].bounds)?;
        let (top, bottom) = self
            .elements
            .iter()
            .enumerate()
            .filter(|&(j, e)| j != i && !e.bounds.contains(own))
            .map(|(_, e)| e.bounds)
            .chain(self.header.keyboard)
            .filter_map(|b| b.clip(own))
            .fold(None, |held: Option<(f32, f32)>, b| {
                let (top, bottom) = held.unwrap_or((b.y, b.y + b.h));
                Some((top.min(b.y), bottom.max(b.y + b.h)))
            })?;
        // On an iOS 27 Simulator a tap outside a date popover reached the page under it too: at 93% of the height it
        // pressed a tab bar, and the status bar closed nothing.
        let (high, low) = (own.y + own.h * 0.2, own.y + own.h * 0.8);
        let (above, below) = (top - high, low - bottom);
        (above.max(below) > CLEAR_OF).then_some(Point {
            x: own.x + 4.0,
            y: if above >= below { high } else { low },
        })
    }

    /// `area` as far as it is on the screen.
    fn on_screen(&self, area: Rect) -> Option<Rect> {
        match &self.header.device {
            Some(d) => area.clip(Rect {
                x: 0.0,
                y: 0.0,
                w: d.screen.w,
                h: d.screen.h,
            }),
            None => Some(area),
        }
    }

    /// The rival that a hit test's answer, the frame of what a touch reaches, says is on top of element `i`.
    fn reached(&self, i: usize, frame: Rect, rivals: &[Rival]) -> Option<usize> {
        let own = self.elements[i].bounds;
        let lineage =
            |j: usize| self.ancestors(i).any(|a| a == j) || self.ancestors(j).any(|a| a == i);
        if same(frame, own)
            || (0..self.elements.len()).any(|j| lineage(j) && same(frame, self.elements[j].bounds))
        {
            return None;
        }
        if let Some(r) = rivals.iter().find(|r| same(r.bounds, frame)) {
            return Some(r.at);
        }
        if own.contains(frame) {
            return None;
        }
        rivals
            .iter()
            .find(|r| r.bounds.contains(frame))
            .map(|r| r.at)
    }

    /// Whether a hit test's answer, the frame of what a touch reaches, is element `i` or a part of it.
    pub fn hit_is(&self, i: usize, frame: Rect) -> bool {
        self.elements[i].bounds.contains(frame) && self.reached(i, frame, &self.rivals(i)).is_none()
    }

    /// Where a tap aimed at `at` on element `i` should go. `hit` is the frame of what a hit test says a touch at `at`
    /// reaches, and `kept_out` the parts of the screen the tap may not move to.
    pub fn aim(
        &self,
        i: usize,
        at: Point,
        rivals: &[Rival],
        hit: Option<Rect>,
        kept_out: &[Rect],
    ) -> Aim {
        let here = |r: &&Rival| r.bounds.contains_point(at);
        if !rivals.iter().any(|r| here(&r)) {
            return Aim::Here;
        }
        let sure = match rivals.iter().filter(here).find(|r| r.front) {
            Some(r) => Some(r.at),
            None => match hit.map(|f| self.reached(i, f, rivals)) {
                Some(None) => return Aim::Here,
                Some(over) => over,
                None => None,
            },
        };
        // One that only the order cannot place, and that holds the whole element, may as well be behind it.
        let avoid = |r: &&Rival| r.front || !r.holds_all || Some(r.at) == sure;
        if sure.is_none() && !rivals.iter().filter(avoid).any(|r| here(&r)) {
            return Aim::Here;
        }
        let own = self.elements[i].bounds;
        let within = self.on_screen(own);
        let open = |keep: &dyn Fn(&&Rival) -> bool| {
            let blocked: Vec<Rect> = rivals
                .iter()
                .filter(keep)
                .map(|r| r.bounds)
                .chain(kept_out.iter().copied())
                .collect();
            open_point(within?, at, &blocked)
        };
        if let Some(p) = open(&|r| avoid(r)) {
            return Aim::There(p);
        }
        let Some(sure) = sure else {
            return Aim::Here;
        };
        match open(&|r| r.front || r.at == sure) {
            Some(p) => Aim::There(p),
            None => Aim::Covered(sure),
        }
    }
}

fn same(a: Rect, b: Rect) -> bool {
    (a.x - b.x).abs() < 1.0
        && (a.y - b.y).abs() < 1.0
        && (a.w - b.w).abs() < 1.0
        && (a.h - b.h).abs() < 1.0
}

/// How far from what lies over an element a tap on the rest of it stays: a button may take a touch just outside its
/// frame.
const CLEAR_OF: f32 = 4.0;

/// The point of `within` nearest to `from` that is clear of every one of `blocked`.
fn open_point(within: Rect, from: Point, blocked: &[Rect]) -> Option<Point> {
    const STEP: f32 = 4.0;
    let free = |p: Point| {
        !blocked.iter().any(|r| {
            Rect {
                x: r.x - CLEAR_OF,
                y: r.y - CLEAR_OF,
                w: r.w + 2.0 * CLEAR_OF,
                h: r.h + 2.0 * CLEAR_OF,
            }
            .contains_point(p)
        })
    };
    let mut best: Option<(f32, Point)> = None;
    let mut y = within.y + STEP / 2.0;
    while y < within.y + within.h {
        let mut x = within.x + STEP / 2.0;
        while x < within.x + within.w {
            let p = Point { x, y };
            let d = p.distance(from);
            if free(p) && best.is_none_or(|(near, _)| d < near) {
                best = Some((d, p));
            }
            x += STEP;
        }
        y += STEP;
    }
    best.map(|(_, p)| p)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::Scale;
    use crate::prune::prune;
    use crate::raw::RawTree;
    use crate::refs::RefTable;
    use crate::render::Header;

    fn screen(nodes: &[String]) -> Rendered {
        let json = format!(
            r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}}],"nodes":[
            {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},{}]}}"#,
            nodes.join(",")
        );
        let tree = RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap();
        let nodes = prune(&tree);
        let drawn = nodes.iter().map(|n| tree.drawn(n.raw)).collect();
        let refs = RefTable::default().assign(&tree, &nodes);
        let mut r = Rendered::build(nodes, &refs, Header::default());
        r.drawn = drawn;
        r
    }

    fn button(name: &str, z: u32, b: [f32; 4]) -> String {
        format!(
            r#"{{"p":0,"w":1,"z":{z},"cls":"android.widget.Button","text":"{name}","b":[{},{},{},{}],"f":"vVe","a":["tap"]}}"#,
            b[0], b[1], b[2], b[3]
        )
    }

    fn named(r: &Rendered, name: &str) -> usize {
        r.elements
            .iter()
            .position(|e| e.label.as_deref() == Some(name))
            .unwrap()
    }

    fn aimed(r: &Rendered, name: &str, hit: Option<Rect>) -> Aim {
        let i = named(r, name);
        let at = r.elements[i].bounds.center();
        r.aim(i, at, &r.rivals(i), hit, &[])
    }

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect { x, y, w, h }
    }

    #[test]
    fn a_button_drawn_in_front_of_the_middle_of_a_row_moves_the_tap_to_the_rest_of_the_row() {
        let r = screen(&[
            button("Row", 1, [0.0, 500.0, 360.0, 600.0]),
            button("Chat", 2, [100.0, 520.0, 260.0, 580.0]),
        ]);
        let Aim::There(p) = aimed(&r, "Row", None) else {
            panic!("{:?}", aimed(&r, "Row", None));
        };
        assert!(rect(0.0, 500.0, 360.0, 100.0).contains_point(p), "{p:?}");
        assert!(!rect(96.0, 516.0, 168.0, 68.0).contains_point(p), "{p:?}");
        assert_eq!(aimed(&r, "Chat", None), Aim::Here, "the front one");
    }

    #[test]
    fn a_button_drawn_over_the_whole_of_another_covers_it_and_one_drawn_behind_does_not() {
        let covered = screen(&[
            button("Save", 1, [100.0, 500.0, 260.0, 560.0]),
            button("Toast", 2, [0.0, 480.0, 360.0, 600.0]),
        ]);
        assert_eq!(
            aimed(&covered, "Save", None),
            Aim::Covered(named(&covered, "Toast"))
        );
        let behind = screen(&[
            button("Card", 1, [0.0, 480.0, 360.0, 600.0]),
            button("Save", 2, [100.0, 500.0, 260.0, 560.0]),
        ]);
        assert_eq!(aimed(&behind, "Save", None), Aim::Here);
    }

    #[test]
    fn with_no_drawing_order_a_part_overlap_moves_the_tap_and_a_whole_one_does_not() {
        let part = screen(&[
            button("Row", 0, [0.0, 500.0, 360.0, 600.0]),
            button("Chat", 0, [100.0, 520.0, 260.0, 580.0]),
        ]);
        assert!(matches!(aimed(&part, "Row", None), Aim::There(_)));
        assert_eq!(aimed(&part, "Chat", None), Aim::Here);
    }

    #[test]
    fn a_hit_test_says_which_of_two_with_no_drawing_order_is_on_top() {
        let r = screen(&[
            button("Save", 0, [100.0, 500.0, 260.0, 560.0]),
            button("Sheet", 0, [0.0, 480.0, 360.0, 600.0]),
        ]);
        let sheet = rect(0.0, 480.0, 360.0, 120.0);
        let save = rect(100.0, 500.0, 160.0, 60.0);
        assert_eq!(
            aimed(&r, "Save", Some(sheet)),
            Aim::Covered(named(&r, "Sheet"))
        );
        assert_eq!(aimed(&r, "Save", Some(save)), Aim::Here);
        let label_in_it = rect(150.0, 520.0, 60.0, 20.0);
        assert_eq!(aimed(&r, "Save", Some(label_in_it)), Aim::Here);
    }

    #[test]
    fn a_tappable_row_around_a_text_and_an_unnamed_view_over_it_are_not_rivals() {
        let r = screen(&[
            r#"{"p":0,"w":1,"z":1,"cls":"android.widget.TextView","text":"Wi-Fi","b":[20,520,120,560],"f":"vVe"}"#.into(),
            r#"{"p":0,"w":1,"z":2,"cls":"android.widget.Button","b":[0,500,360,600],"f":"vVe","a":["tap"]}"#.into(),
        ]);
        assert_eq!(aimed(&r, "Wi-Fi", None), Aim::Here);
    }
}
