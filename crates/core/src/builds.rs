//! What differs between two builds of one app, read from runs of one saved flow on each (decisions D607 to D614):
//! the elements of each screen, the time each step took to settle, the memory at the end, the audit's findings and
//! the regions of pixels.

use crate::element::Element;
use crate::geometry::Rect;

/// A step is slower when the new build's median settle is this much longer than the old one's, and every new run
/// took longer than every old run. Medians of one tap moved by tens of milliseconds between runs.
pub const SLOWER_MS: u32 = 100;

/// Memory grew when the new build's median is this many kilobytes and this share above the old one's.
pub const GREW: (u64, u64) = (20 * 1024, 10);

/// How far apart, in points, the centres of one element may be in two builds for its text to count as changed
/// rather than as one element gone and another new.
const SAME_PLACE: f32 = 60.0;

/// One element as two builds are compared by it: what it says, and where.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub role: &'static str,
    pub text: String,
    pub id: Option<String>,
    pub at: Rect,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Wording {
    Changed {
        role: &'static str,
        from: String,
        to: String,
    },
    Added {
        role: &'static str,
        text: String,
    },
    Gone {
        role: &'static str,
        text: String,
    },
}

/// The elements of a screen that say something, below `top` points (the status bar's, whose clock moves by itself).
pub fn items(elements: &[Element], top: f32) -> Vec<Item> {
    elements
        .iter()
        .filter(|e| e.bounds.y + e.bounds.h > top)
        .filter_map(|e| {
            let mut said: Vec<&str> = [e.label.as_deref(), e.value.as_deref()]
                .into_iter()
                .flatten()
                .filter(|t| !t.is_empty())
                .collect();
            said.dedup();
            (!said.is_empty()).then(|| Item {
                role: e.role.name(),
                text: said.join(" · "),
                id: e.id.clone(),
                at: e.bounds,
            })
        })
        .collect()
}

fn apart(a: &Item, b: &Item) -> f32 {
    let (a, b) = (a.at.center(), b.at.center());
    (a.x - b.x).hypot(a.y - b.y)
}

/// Which element of the other build an element is taken to be, from the surest sign to the weakest.
const PAIRS: [fn(&Item, &Item) -> bool; 4] = [
    |a, b| a.role == b.role && a.text == b.text && a.id == b.id,
    |a, b| a.role == b.role && a.text == b.text,
    |a, b| a.id.is_some() && a.id == b.id,
    |a, b| a.role == b.role && apart(a, b) <= SAME_PLACE,
];

/// What the new screen says differently from the old one.
pub fn wording(old: &[Item], new: &[Item]) -> Vec<Wording> {
    let mut alone = (vec![true; old.len()], vec![true; new.len()]);
    let mut changed = Vec::new();
    for fits in PAIRS {
        for (i, a) in old.iter().enumerate() {
            if !alone.0[i] {
                continue;
            }
            let Some((j, b)) = new
                .iter()
                .enumerate()
                .filter(|(j, b)| alone.1[*j] && fits(a, b))
                .min_by(|x, y| apart(a, x.1).total_cmp(&apart(a, y.1)))
            else {
                continue;
            };
            (alone.0[i], alone.1[j]) = (false, false);
            if a.text != b.text {
                changed.push((
                    i,
                    Wording::Changed {
                        role: b.role,
                        from: a.text.clone(),
                        to: b.text.clone(),
                    },
                ));
            }
        }
    }
    changed.sort_by_key(|(i, _)| *i);
    let gone = old.iter().zip(&alone.0).filter(|(_, alone)| **alone);
    let added = new.iter().zip(&alone.1).filter(|(_, alone)| **alone);
    changed
        .into_iter()
        .map(|(_, c)| c)
        .chain(gone.map(|(a, _)| Wording::Gone {
            role: a.role,
            text: a.text.clone(),
        }))
        .chain(added.map(|(b, _)| Wording::Added {
            role: b.role,
            text: b.text.clone(),
        }))
        .collect()
}

fn median(runs: &[u64]) -> Option<u64> {
    let mut runs = runs.to_vec();
    runs.sort_unstable();
    let mid = runs.len() / 2;
    match runs.len() {
        0 => None,
        n if n % 2 == 1 => Some(runs[mid]),
        _ => Some((runs[mid - 1] + runs[mid]) / 2),
    }
}
/// The two medians, when the step is slower on the new build. Fewer than two runs of either say nothing.
pub fn slower(old: &[u32], new: &[u32]) -> Option<(u32, u32)> {
    if old.len() < 2 || new.len() < 2 || new.iter().min() <= old.iter().max() {
        return None;
    }
    let ms = |runs: &[u32]| {
        median(&runs.iter().map(|r| u64::from(*r)).collect::<Vec<_>>())
            .and_then(|m| u32::try_from(m).ok())
    };
    let (old, new) = (ms(old)?, ms(new)?);
    (new >= old + SLOWER_MS).then_some((old, new))
}

/// The two medians in kilobytes, when memory grew.
pub fn grew(old: &[u64], new: &[u64]) -> Option<(u64, u64)> {
    let (old, new) = (median(old)?, median(new)?);
    let more = new.checked_sub(old)?;
    (more >= GREW.0 && more * 100 >= old * GREW.1).then_some((old, new))
}

/// The findings of an audit as `snapshot` prints them, without the refs, which differ between runs.
pub fn findings(snapshot: &str) -> Vec<String> {
    snapshot
        .lines()
        .skip_while(|l| !l.starts_with("audit: "))
        .skip(1)
        .take_while(|l| l.starts_with('@') || l.starts_with("  "))
        .filter(|l| l.starts_with('@'))
        .filter_map(|l| l.split_once(' ').map(|(_, rest)| rest.to_string()))
        .collect()
}

/// What `new` has more of than `old`, and what it has less of, counting each line as often as it occurs.
pub fn more_and_less(old: &[String], new: &[String]) -> (Vec<String>, Vec<String>) {
    let without = |from: &[String], take: &[String]| {
        let mut left = take.to_vec();
        from.iter()
            .filter(|line| match left.iter().position(|t| t == *line) {
                Some(at) => {
                    left.swap_remove(at);
                    false
                }
                None => true,
            })
            .cloned()
            .collect::<Vec<_>>()
    };
    (without(new, old), without(old, new))
}

/// The regions that differ between the builds and are not ones that differ between two runs of the same build.
pub fn lasting(across: &[Rect], within: &[Rect]) -> Vec<Rect> {
    let touch = |a: &Rect, b: &Rect| {
        a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h
    };
    across
        .iter()
        .filter(|a| !within.iter().any(|b| touch(a, b)))
        .copied()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(role: &'static str, text: &str, y: f32) -> Item {
        Item {
            role,
            text: text.into(),
            id: None,
            at: Rect {
                x: 20.0,
                y,
                w: 200.0,
                h: 40.0,
            },
        }
    }

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect { x, y, w, h }
    }

    #[test]
    fn a_label_that_reads_otherwise_in_the_same_place_is_changed_and_the_rest_is_added_or_gone() {
        let old = [
            item("text", "Cart", 80.0),
            item("button", "Pay", 200.0),
            item("text", "Old banner", 600.0),
        ];
        let new = [
            item("text", "Cart", 80.0),
            item("button", "Pay now", 204.0),
            item("text", "Gift wrap", 380.0),
        ];
        assert_eq!(
            wording(&old, &new),
            vec![
                Wording::Changed {
                    role: "button",
                    from: "Pay".into(),
                    to: "Pay now".into()
                },
                Wording::Gone {
                    role: "text",
                    text: "Old banner".into()
                },
                Wording::Added {
                    role: "text",
                    text: "Gift wrap".into()
                },
            ]
        );
        assert_eq!(wording(&old, &old), vec![]);
    }

    #[test]
    fn an_element_with_the_same_id_is_compared_wherever_it_moved() {
        let mut old = item("button", "Pay", 200.0);
        old.id = Some("release.pay".into());
        let mut new = item("button", "Pay now", 600.0);
        new.id = Some("release.pay".into());
        assert_eq!(
            wording(&[old], &[new]),
            vec![Wording::Changed {
                role: "button",
                from: "Pay".into(),
                to: "Pay now".into()
            }]
        );
    }

    #[test]
    fn a_step_is_slower_only_when_the_median_moved_far_and_the_runs_do_not_overlap() {
        assert_eq!(slower(&[300, 320, 310], &[460, 470, 455]), Some((310, 460)));
        assert_eq!(slower(&[300, 320, 310], &[340, 350, 360]), None);
        assert_eq!(slower(&[300, 600, 310], &[460, 470, 455]), None);
        assert_eq!(slower(&[310], &[460]), None);
        assert_eq!(slower(&[460, 470, 455], &[300, 320, 310]), None);
    }

    #[test]
    fn memory_grew_only_by_both_the_size_and_the_share() {
        assert_eq!(
            grew(&[100_000, 101_000], &[140_000, 141_000]),
            Some((100_500, 140_500))
        );
        assert_eq!(grew(&[100_000], &[115_000]), None);
        assert_eq!(grew(&[1_000_000], &[1_030_000]), None);
        assert_eq!(grew(&[], &[1_030_000]), None);
    }

    #[test]
    fn findings_lose_their_refs_and_are_counted() {
        let snapshot = "app dev.x\n@e1 button \"Pay\"\naudit: 2 findings\n@e4 button: no name a screen reader can say\n  fix: add android:contentDescription\n@e9 button \"x\": 20x20pt, under 48x48pt\nsizes are the bounds accessibility reports; a touch area the app enlarges (React Native `hitSlop`) is not seen";
        assert_eq!(
            findings(snapshot),
            vec![
                "button: no name a screen reader can say".to_string(),
                "button \"x\": 20x20pt, under 48x48pt".to_string()
            ]
        );
        assert_eq!(
            findings("audit: no unnamed controls or small tap targets"),
            Vec::<String>::new()
        );
        let old = vec!["a".to_string(), "b".to_string()];
        let new = vec!["b".to_string(), "b".to_string()];
        assert_eq!(
            more_and_less(&old, &new),
            (vec!["b".to_string()], vec!["a".to_string()])
        );
    }

    #[test]
    fn a_region_that_also_moves_between_two_runs_of_one_build_is_not_a_difference() {
        let across = [rect(0.0, 100.0, 80.0, 20.0), rect(0.0, 400.0, 80.0, 20.0)];
        let within = [rect(40.0, 110.0, 8.0, 8.0)];
        assert_eq!(lasting(&across, &within), vec![across[1]]);
        assert_eq!(lasting(&across, &[]), across.to_vec());
    }
}
