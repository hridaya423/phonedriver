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
