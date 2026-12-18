//! What differs between two builds of one app, read from runs of one saved flow on each (decisions D607 to D614):
//! the elements of each screen, the time each step took to settle, the memory at the end, the audit's findings and
//! the regions of pixels.

use crate::contrast::{self, Pixels};
use crate::element::{Element, ElementState, Role};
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
/// The two medians, when the step is slower on the new build: by `SLOWER_MS`, by more than either build's own runs
/// scatter, and with every new run behind every old one. Fewer than two runs of either say nothing.
pub fn slower(old: &[u32], new: &[u32]) -> Option<(u32, u32)> {
    if old.len() < 2 || new.len() < 2 || new.iter().min() <= old.iter().max() {
        return None;
    }
    let ms = |runs: &[u32]| {
        median(&runs.iter().map(|r| u64::from(*r)).collect::<Vec<_>>())
            .and_then(|m| u32::try_from(m).ok())
    };
    let scatter = |runs: &[u32]| runs.iter().max().zip(runs.iter().min()).map(|(a, b)| a - b);
    let noise = scatter(old)?.max(scatter(new)?);
    let (old, new) = (ms(old)?, ms(new)?);
    (new >= old + SLOWER_MS.max(noise)).then_some((old, new))
}

/// [`slower`] for how long the app's UI thread was held up. A hold-up is seen only when a frame comes due during it,
/// so a run can read none of one that happened: where the old build held the thread under `SLOWER_MS` in every run,
/// one such run of the new build, of three or more, is set aside. The medians answered are of every run.
pub fn held_longer(old: &[u32], new: &[u32]) -> Option<(u32, u32)> {
    slower(old, new).or_else(|| {
        if new.len() < 3 || old.iter().max().is_none_or(|worst| *worst >= SLOWER_MS) {
            return None;
        }
        let mut rest = new.to_vec();
        rest.sort_unstable();
        slower(old, &rest[1..])?;
        let ms = |runs: &[u32]| {
            median(&runs.iter().map(|r| u64::from(*r)).collect::<Vec<_>>())
                .and_then(|m| u32::try_from(m).ok())
        };
        Some((ms(old)?, ms(new)?))
    })
}

/// The two medians in kilobytes, when memory grew.
pub fn grew(old: &[u64], new: &[u64]) -> Option<(u64, u64)> {
    let (old, new) = (median(old)?, median(new)?);
    let more = new.checked_sub(old)?;
    (more >= GREW.0 && more * 100 >= old * GREW.1).then_some((old, new))
}

/// The texts on a screen, below `top` points, whose contrast in `pixels` fails WCAG AA at every size (under 3:1,
/// decision D587), as finding lines. Disabled elements and password fields are not read.
pub fn faint(elements: &[Element], pixels: &Pixels, top: f32) -> Vec<String> {
    elements
        .iter()
        .filter(|e| {
            matches!(
                e.role,
                Role::Text | Role::Heading | Role::Button | Role::Link | Role::Tab | Role::MenuItem
            )
        })
        .filter(|e| e.state.contains(ElementState::ENABLED))
        .filter(|e| !e.state.contains(ElementState::PASSWORD))
        .filter(|e| e.bounds.y + e.bounds.h > top)
        .filter_map(|e| {
            let said = e
                .label
                .as_deref()
                .or(e.value.as_deref())
                .filter(|t| !t.is_empty())?;
            let found = contrast::measure(pixels, e.bounds)?;
            (!contrast::passes_aa(found.ratio, true))
                .then(|| format!("{} \"{said}\": contrast under 3:1", e.role.name()))
        })
        .collect()
}

/// Takes out the findings that only follow an element's new wording: the same problem of a control that now reads
/// `to` where it read `from`, whatever its size now is.
pub fn without_renamed(
    mut gained: Vec<String>,
    mut lost: Vec<String>,
    changes: &[Wording],
) -> (Vec<String>, Vec<String>) {
    let unsized_line = |line: &str| match line.rsplit_once("\": ") {
        Some((name, problem)) => format!(
            "{name}\": {}",
            problem
                .chars()
                .filter(|c| !c.is_ascii_digit())
                .collect::<String>()
        ),
        None => line.to_string(),
    };
    for change in changes {
        let Wording::Changed { from, to, .. } = change else {
            continue;
        };
        let (was, is) = (format!("\"{from}\""), format!("\"{to}\""));
        lost.retain(|line| {
            if !line.contains(&was) {
                return true;
            }
            let renamed = unsized_line(&line.replacen(&was, &is, 1));
            match gained.iter().position(|g| unsized_line(g) == renamed) {
                Some(at) => {
                    gained.remove(at);
                    false
                }
                None => true,
            }
        });
    }
    (gained, lost)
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
