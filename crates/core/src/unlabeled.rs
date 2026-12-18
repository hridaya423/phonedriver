//! Controls whose snapshot line does not say what they are (decision D162).

use crate::element::{Actions, Element, Ref, Role};
use crate::geometry::Rect;
use crate::render::{Rendered, shown_hint, shown_value};

fn blank(text: Option<&str>) -> bool {
    text.is_none_or(|t| t.trim().is_empty())
}

/// A labeled control no taller than this says what its frame looks like; a taller one is a canvas, a map or a card
/// whose label names it without describing it. A text element of any height is its words, so a paragraph is explained.
pub const EXPLAINS_HEIGHT: f32 = 80.0;
/// Points on each side of an element's edge that its frame explains: its border, its shadow, a separator. A Material
/// button draws its background 6 points inside its bounds, and a detail sample is 4 points.
pub const EDGE_BAND: f32 = 12.0;

impl Rendered {
    /// The frames whose look the snapshot's lines describe (decision D224): each listed element no taller than
    /// `EXPLAINS_HEIGHT` that shows words, or whose role says what it looks like, and is not a picture, a web view, a
    /// list or a container; the band of `EDGE_BAND` around every listed element's edges; and the keyboard.
    pub fn explained(&self) -> Vec<Rect> {
        let mut out: Vec<Rect> = self
            .elements
            .iter()
            .filter(|e| {
                self.listed(e)
                    && (e.bounds.h <= EXPLAINS_HEIGHT || e.role == Role::Text)
                    && !matches!(
                        e.role,
                        Role::Image | Role::WebView | Role::List | Role::Other
                    )
                    && (!blank(e.label.as_deref())
                        || !blank(shown_value(e).as_deref())
                        || !blank(shown_hint(e).as_deref())
                        || matches!(
                            e.role,
                            Role::Switch
                                | Role::Checkbox
                                | Role::Radio
                                | Role::Slider
                                | Role::TextField
                                | Role::SearchField
                                | Role::SecureField
                                | Role::ProgressIndicator
                        ))
            })
            .map(|e| e.bounds)
            .collect();
        for e in self.elements.iter().filter(|e| self.listed(e)) {
            let b = e.bounds;
            let band = 2.0 * EDGE_BAND;
            let (left, top) = (b.x - EDGE_BAND, b.y - EDGE_BAND);
            out.extend([
                Rect {
                    x: left,
                    y: top,
                    w: b.w + band,
                    h: band,
                },
                Rect {
                    x: left,
                    y: b.y + b.h - EDGE_BAND,
                    w: b.w + band,
                    h: band,
                },
                Rect {
                    x: left,
                    y: top,
                    w: band,
                    h: b.h + band,
                },
                Rect {
                    x: b.x + b.w - EDGE_BAND,
                    y: top,
                    w: band,
                    h: b.h + band,
                },
            ]);
        }
        out.extend(self.header.keyboard);
        out
    }

    /// A control is unlabeled when all of these hold:
    /// - it has a line of its own, and nothing under it has one (a container's children say what it is);
    /// - it takes a tap or a long press, which is what `screenshot --marks` boxes, and has an area;
    /// - its line carries no text: no label, no shown value, no shown hint, after the folds of `prune` that give a
    ///   row the words of its children;
    /// - its role does not already say what it is for: a switch, a checkbox, a radio button, a slider or a text
    ///   field shows nothing in a picture that its role word does not;
    /// - it is not part of the keyboard.
    pub fn is_unlabeled(&self, i: usize) -> bool {
        let e = &self.elements[i];
        self.listed(e)
            && e.children.is_empty()
            && e.actions.intersects(Actions::TAP | Actions::LONG_PRESS)
            && e.bounds.w > 0.0
            && e.bounds.h > 0.0
            && !matches!(
                e.role,
                Role::Switch
                    | Role::Checkbox
                    | Role::Radio
                    | Role::Slider
                    | Role::TextField
                    | Role::SearchField
                    | Role::SecureField
            )
            && blank(e.label.as_deref())
            && blank(shown_value(e).as_deref())
            && blank(shown_hint(e).as_deref())
            && !self.in_keyboard(e)
    }

    /// The unlabeled controls in snapshot order. With `within`, only those inside that element, which can be the
    /// element itself. Fails with the ref when `within` names no element.
    pub fn unlabeled(&self, within: Option<Ref>) -> Result<Vec<&Element>, Ref> {
        let root = match within {
            Some(r) => Some(self.index_of(r).ok_or(r)?),
            None => None,
        };
        Ok((0..self.elements.len())
            .filter(|&i| {
                root.is_none_or(|r| i == r || self.ancestors(i).any(|a| a == r))
                    && self.is_unlabeled(i)
            })
            .map(|i| &self.elements[i])
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::Scale;
    use crate::raw::RawTree;
    use crate::refs::RefTable;
    use crate::render::{Filters, Header};

    fn screen(nodes: &str) -> Rendered {
        let json = format!(
            r#"{{"windows":[{{"id":1,"type":"application","bounds":[0,0,400,800]}}],"nodes":[{nodes}]}}"#
        );
        let tree = RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap();
        let nodes = crate::prune::prune(&tree);
        let refs = RefTable::default().assign(&tree, &nodes);
        Rendered::build(nodes, &refs, Header::default())
    }

    const BAR: &str = r#"
        {"p":-1,"w":1,"cls":"android.widget.ImageButton","b":[0,0,48,48],"f":"vVe","a":["tap"]},
        {"p":-1,"w":1,"cls":"android.widget.ImageButton","desc":"Share","b":[60,0,108,48],"f":"vVe","a":["tap"]},
        {"p":-1,"w":1,"cls":"android.widget.ImageButton","b":[120,0,168,48],"f":"vVe","a":["long_tap"]},
        {"p":-1,"w":1,"cls":"android.widget.ImageView","b":[180,0,228,48],"f":"vVe"}"#;

    #[test]
    fn a_snapshot_says_once_how_many_controls_have_no_label_and_names_the_flag() {
        let r = screen(BAR);
        let text = r.text(&Filters::default()).unwrap();
        assert!(
            text.ends_with(
                "\nhint: 2 controls with no label: `phonedriver screenshot --unlabeled` shows them"
            ),
            "{text}"
        );
        assert_eq!(text.matches("hint:").count(), 1, "{text}");
        let one = screen(
            r#"{"p":-1,"w":1,"cls":"android.widget.ImageButton","b":[0,0,48,48],"f":"vVe","a":["tap"]}"#,
        );
        let text = one.text(&Filters::default()).unwrap();
        assert!(text.contains("hint: 1 control with no label:"), "{text}");
    }
}
