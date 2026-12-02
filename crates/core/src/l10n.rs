//! What a screen shows in another language that is wrong (decision D470): text cut short on screen, and text that
//! did not change with the language.

use crate::geometry::Rect;
use crate::ocr::TextBox;

/// A label the tree holds whole and the pixels show cut.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Clipped {
    pub label: String,
    pub shows: String,
}

pub(crate) fn plain(s: &str) -> String {
    s.replace('…', "...")
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .to_lowercase()
}

fn centre_in(b: Rect, r: Rect) -> bool {
    let (x, y) = (b.x + b.w / 2.0, b.y + b.h / 2.0);
    x >= r.x && x <= r.x + r.w && y >= r.y && y <= r.y + r.h
}

/// The labels of `leaves` (elements with no children, each with its text and bounds) that the text read from the
/// screen's pixels shows cut: it ends in an ellipsis the label does not have, or it is the start of the label and
/// a quarter shorter. A label of under 8 characters, and one the pixels show nothing of, are left alone.
pub fn clipped(leaves: &[(String, Rect)], boxes: &[TextBox]) -> Vec<Clipped> {
    let mut out: Vec<Clipped> = Vec::new();
    for (label, bounds) in leaves {
        let whole = plain(label);
        if whole.chars().count() < 8 {
            continue;
        }
        let mut inside: Vec<&TextBox> = boxes
            .iter()
            .filter(|b| centre_in(b.bounds, *bounds))
            .collect();
        inside.sort_by(|a, b| {
            a.bounds
                .y
                .total_cmp(&b.bounds.y)
                .then(a.bounds.x.total_cmp(&b.bounds.x))
        });
        let shows: String = inside
            .iter()
            .map(|b| b.text.trim())
            .collect::<Vec<_>>()
            .join(" ");
        let seen = plain(&shows);
        if seen.is_empty() {
            continue;
        }
        let ellipsis = seen.ends_with("...") && !whole.ends_with("...");
        let start = seen.trim_end_matches('.');
        let cut = whole.starts_with(start) && start.chars().count() * 4 < whole.chars().count() * 3;
        if (ellipsis || cut) && !out.iter().any(|c| c.label == *label) {
            out.push(Clipped {
                label: label.clone(),
                shows,
            });
        }
    }
    out
}

/// Whether two locales are one language: `en-US` and `en-GB` are, `en-US` and `de-DE` are not.
pub fn same_language(a: &str, b: &str) -> bool {
    a.split(['-', '_']).next() == b.split(['-', '_']).next()
}

/// A string that is a name, not a sentence: every word starts with a capital letter or a digit (`Acme Pay`, `Wi-Fi`).
/// Names stay as they are in every language, so they are never reported.
fn is_name(s: &str) -> bool {
    s.split_whitespace().all(|w| {
        w.chars()
            .next()
            .is_some_and(|c| c.is_uppercase() || c.is_ascii_digit())
    })
}

/// The strings `other` shows exactly as `base` does, in another language, that should have changed. Left out: a
/// name (see `is_name`), a string with fewer than 4 letters, a link or an address, and what the person listed in
/// `keep`. A one-word string that starts with a capital is read as a name and so is not reported.
pub fn untranslated(base: &[String], other: &[String], keep: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for s in other {
        let letters = s.chars().filter(|c| c.is_alphabetic()).count();
        if letters < 4
            || s.contains('@')
            || s.contains("://")
            || is_name(s)
            || keep.iter().any(|k| k.eq_ignore_ascii_case(s))
            || !base.contains(s)
            || out.contains(s)
        {
            continue;
        }
        out.push(s.clone());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect { x, y, w, h }
    }

    fn boxed(text: &str, r: Rect) -> TextBox {
        TextBox {
            text: text.into(),
            bounds: r,
            confidence: 1.0,
        }
    }

    #[test]
    fn a_label_the_pixels_show_with_an_ellipsis_is_clipped_and_one_shown_whole_is_not() {
        let r = rect(0.0, 100.0, 150.0, 20.0);
        let leaves = vec![
            ("Zahlungsinformationen speichern".to_string(), r),
            ("Jetzt bezahlen".to_string(), rect(0.0, 200.0, 200.0, 40.0)),
        ];
        let boxes = vec![
            boxed("Zahlungsinfo...", rect(2.0, 102.0, 140.0, 16.0)),
            boxed("Jetzt bezahlen", rect(40.0, 210.0, 120.0, 16.0)),
        ];
        let found = clipped(&leaves, &boxes);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].label, "Zahlungsinformationen speichern");
        assert_eq!(found[0].shows, "Zahlungsinfo...");
    }

    #[test]
    fn a_label_cut_without_an_ellipsis_is_clipped_when_a_quarter_is_missing() {
        let leaves = vec![(
            "Zahlungsinformationen".to_string(),
            rect(0.0, 0.0, 100.0, 20.0),
        )];
        let cut = vec![boxed("Zahlungsinfo", rect(1.0, 1.0, 90.0, 16.0))];
        assert_eq!(clipped(&leaves, &cut).len(), 1);
        let near = vec![boxed("Zahlungsinformatione", rect(1.0, 1.0, 90.0, 16.0))];
        assert!(clipped(&leaves, &near).is_empty());
    }

    #[test]
    fn a_label_with_its_own_ellipsis_a_short_label_and_an_unread_one_are_left_alone() {
        let leaves = vec![
            (
                "Loading more items...".to_string(),
                rect(0.0, 0.0, 200.0, 20.0),
            ),
            ("Save".to_string(), rect(0.0, 30.0, 50.0, 20.0)),
            (
                "Sign out of everywhere".to_string(),
                rect(0.0, 60.0, 200.0, 20.0),
            ),
        ];
        let boxes = vec![
            boxed("Loading more items...", rect(1.0, 1.0, 190.0, 16.0)),
            boxed("Sa...", rect(1.0, 31.0, 20.0, 16.0)),
        ];
        assert!(clipped(&leaves, &boxes).is_empty());
    }

    #[test]
    fn a_sentence_that_did_not_change_is_untranslated_and_a_name_is_not() {
        let base: Vec<String> = [
            "Checkout",
            "Acme Pay",
            "Sign out",
            "Pay now",
            "OK",
            "Wi-Fi",
            "help@acme.dev",
        ]
        .map(String::from)
        .to_vec();
        let german: Vec<String> = [
            "Kasse",
            "Acme Pay",
            "Sign out",
            "Jetzt bezahlen",
            "OK",
            "Wi-Fi",
            "help@acme.dev",
        ]
        .map(String::from)
        .to_vec();
        assert_eq!(untranslated(&base, &german, &[]), ["Sign out"]);
        assert!(untranslated(&base, &german, &["sign out".to_string()]).is_empty());
    }

    #[test]
    fn two_locales_of_one_language_are_not_compared() {
        assert!(same_language("en-US", "en-GB"));
        assert!(same_language("zh_Hans_CN", "zh-TW"));
        assert!(!same_language("en-US", "de-DE"));
    }
}
