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
            && !self.in_keyboard(e.r#ref)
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

    fn refs(r: &Rendered, within: Option<Ref>) -> Vec<String> {
        r.unlabeled(within)
            .unwrap()
            .iter()
            .map(|e| e.r#ref.to_string())
            .collect()
    }

    const BAR: &str = r#"
        {"p":-1,"w":1,"cls":"android.widget.ImageButton","b":[0,0,48,48],"f":"vVe","a":["tap"]},
        {"p":-1,"w":1,"cls":"android.widget.ImageButton","desc":"Share","b":[60,0,108,48],"f":"vVe","a":["tap"]},
        {"p":-1,"w":1,"cls":"android.widget.ImageButton","b":[120,0,168,48],"f":"vVe","a":["long_tap"]},
        {"p":-1,"w":1,"cls":"android.widget.ImageView","b":[180,0,228,48],"f":"vVe"}"#;

    #[test]
    fn a_paragraph_of_text_taller_than_a_line_is_explained_by_its_words() {
        let r = screen(
            r#"{"p":-1,"w":1,"cls":"android.widget.TextView","text":"A paragraph of several lines that a web page gives as one text element, in full.","b":[40,300,372,396],"f":"vVe"},
            {"p":-1,"w":1,"cls":"android.widget.Button","desc":"Photo card","b":[40,420,372,516],"f":"vVe","a":["tap"]}"#,
        );
        let inside = |y: f32| {
            r.explained().iter().any(|e| {
                e.contains(crate::geometry::Rect {
                    x: 100.0,
                    y,
                    w: 10.0,
                    h: 10.0,
                })
            })
        };
        assert!(inside(340.0), "{:?}", r.explained());
        assert!(!inside(460.0), "{:?}", r.explained());
    }

    #[test]
    fn a_control_that_takes_a_tap_or_a_long_press_and_has_no_text_is_unlabeled() {
        let r = screen(BAR);
        let text = r.text(&Filters::default()).unwrap();
        assert!(text.contains("@e1 button\n"), "{text}");
        assert_eq!(refs(&r, None), ["e1", "e3"], "{text}");
    }

    #[test]
    fn a_row_that_takes_its_words_from_its_children_is_not_unlabeled() {
        let r = screen(
            r#"{"p":-1,"w":1,"cls":"android.view.ViewGroup","b":[0,0,400,100],"f":"vVe","a":["tap"]},
            {"p":0,"w":1,"cls":"android.widget.TextView","text":"Wi-Fi","b":[10,10,200,50],"f":"vV"},
            {"p":-1,"w":1,"cls":"android.widget.ImageButton","b":[0,200,48,248],"f":"vVe","a":["tap"]}"#,
        );
        let text = r.text(&Filters::default()).unwrap();
        assert!(text.contains(r#"button "Wi-Fi""#), "{text}");
        assert_eq!(refs(&r, None), ["e2"], "{text}");
    }

    #[test]
    fn a_value_or_a_hint_is_text_of_its_own() {
        let r = screen(
            r#"{"p":-1,"w":1,"cls":"android.widget.Button","text":"","hint":"Pick a day","b":[0,0,100,48],"f":"vVe","a":["tap"]},
            {"p":-1,"w":1,"cls":"android.widget.Button","b":[0,60,100,108],"f":"vVe","a":["tap"]}"#,
        );
        assert_eq!(
            refs(&r, None),
            ["e2"],
            "{}",
            r.text(&Filters::default()).unwrap()
        );
    }

    #[test]
    fn a_control_whose_role_says_what_it_is_for_is_left_out() {
        let r = screen(
            r#"{"p":-1,"w":1,"cls":"android.widget.Switch","b":[0,0,60,40],"f":"vVecC","a":["tap"]},
            {"p":-1,"w":1,"cls":"android.widget.CheckBox","b":[0,50,60,90],"f":"vVec","a":["tap"]},
            {"p":-1,"w":1,"cls":"android.widget.EditText","b":[0,100,300,150],"f":"vVeE","a":["tap","set_text"]},
            {"p":-1,"w":1,"cls":"android.widget.ImageButton","b":[0,200,48,248],"f":"vVe","a":["tap"]}"#,
        );
        let text = r.text(&Filters::default()).unwrap();
        assert_eq!(refs(&r, None), ["e4"], "{text}");
    }

    #[test]
    fn a_wrapper_with_a_line_under_it_is_a_container_and_its_child_is_the_control() {
        let r = screen(
            r#"{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,400,100],"f":"vVe","a":["tap"]},
            {"p":0,"w":1,"cls":"android.widget.ImageButton","b":[10,10,58,58],"f":"vVe","a":["tap"]},
            {"p":0,"w":1,"cls":"android.widget.ImageButton","b":[70,10,118,58],"f":"vVe","a":["tap"]}"#,
        );
        let text = r.text(&Filters::default()).unwrap();
        assert_eq!(refs(&r, None), ["e2", "e3"], "{text}");
    }

    #[test]
    fn within_keeps_the_controls_inside_that_element() {
        let r = screen(
            r#"{"p":-1,"w":1,"cls":"android.widget.LinearLayout","desc":"Toolbar","b":[0,0,400,60],"f":"vV"},
            {"p":0,"w":1,"cls":"android.widget.ImageButton","b":[0,0,48,48],"f":"vVe","a":["tap"]},
            {"p":0,"w":1,"cls":"android.widget.ImageButton","b":[60,0,108,48],"f":"vVe","a":["tap"]},
            {"p":-1,"w":1,"cls":"android.widget.ImageButton","b":[0,300,48,348],"f":"vVe","a":["tap"]}"#,
        );
        let text = r.text(&Filters::default()).unwrap();
        let toolbar = r.elements[0].r#ref;
        assert_eq!(refs(&r, None), ["e2", "e3", "e4"], "{text}");
        assert_eq!(refs(&r, Some(toolbar)), ["e2", "e3"], "{text}");
        assert!(r.unlabeled(Some(Ref(99))).is_err());
    }

    #[test]
    fn a_screen_with_none_has_none() {
        let r = screen(
            r#"{"p":-1,"w":1,"cls":"android.widget.Button","text":"Save","b":[0,0,100,48],"f":"vVe","a":["tap"]}"#,
        );
        assert!(refs(&r, None).is_empty());
    }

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

    #[test]
    fn a_snapshot_with_none_has_no_hint_and_a_filtered_one_counts_what_it_shows() {
        let text = screen(
            r#"{"p":-1,"w":1,"cls":"android.widget.Button","text":"Save","b":[0,0,100,48],"f":"vVe","a":["tap"]}"#,
        )
        .text(&Filters::default())
        .unwrap();
        assert!(!text.contains("hint"), "{text}");
        let r = screen(
            r#"{"p":-1,"w":1,"cls":"android.widget.LinearLayout","desc":"Toolbar","b":[0,0,400,60],"f":"vV"},
            {"p":0,"w":1,"cls":"android.widget.ImageButton","b":[0,0,48,48],"f":"vVe","a":["tap"]},
            {"p":0,"w":1,"cls":"android.widget.ImageButton","b":[60,0,108,48],"f":"vVe","a":["tap"]},
            {"p":-1,"w":1,"cls":"android.widget.ImageButton","b":[0,300,48,348],"f":"vVe","a":["tap"]}"#,
        );
        let toolbar = r.elements[0].r#ref;
        let within = Filters {
            within: Some(toolbar),
            ..Filters::default()
        };
        let text = r.text(&within).unwrap();
        assert!(text.contains("hint: 2 controls with no label:"), "{text}");
        let capped = Filters {
            max_lines: Some(2),
            ..Filters::default()
        };
        let text = r.text(&capped).unwrap();
        assert!(text.contains("hint: 1 control with no label:"), "{text}");
    }
}
