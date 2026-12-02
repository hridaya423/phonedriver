//! `replay --heal`: finding the control a saved step meant when its label and id are gone (decision D385).

use serde_json::{Value, json};

use super::session::Session;
use crate::wire::Target;
use phonedriver_core::element::Role;
use phonedriver_core::error::Error;
use phonedriver_core::render::{Rendered, quote};
use phonedriver_core::text::fold;

/// Where element `i` sits among the elements that share its parent: its place, the labels either side of it and its
/// role. Saved beside a step that aims at it, so a later replay can tell a control that was renamed from another.
pub fn evidence(now: &Rendered, i: usize) -> Value {
    let siblings: Vec<usize> = (0..now.elements.len())
        .filter(|&j| now.parents[j] == now.parents[i])
        .collect();
    let at = siblings.iter().position(|&j| j == i).unwrap_or(0);
    let label = |j: usize| {
        now.elements[j]
            .label
            .clone()
            .filter(|l| !l.trim().is_empty())
    };
    let mut near = json!({
        "role": now.elements[i].role,
        "i": at,
        "before": at.checked_sub(1).and_then(|k| label(siblings[k])),
        "after": siblings.get(at + 1).and_then(|&j| label(j)),
    });
    if siblings.len() <= MOST_SIBLINGS {
        near["siblings"] = siblings.iter().filter_map(|&j| label(j)).collect();
    }
    near
}

/// A step keeps the labels of the controls beside its own so that heal can tell a control that took the old place
/// from the renamed one. A list longer than this keeps none, and heal then has only the two neighbours to go by.
const MOST_SIBLINGS: usize = 60;

/// The evidence for the control a target names on the screen the session last saw.
pub fn evidence_of(target: &Target, s: &Session) -> Option<Value> {
    let last = s.last.as_ref()?;
    let found = s.resolve(target, last).ok()?;
    let i = last.index_of(found.element?.r#ref)?;
    Some(evidence(last, i))
}

pub enum Verdict {
    Same,
    Healed { index: usize, why: String },
    Refused(String),
}

fn said(label: &Option<String>) -> String {
    label.as_deref().map_or_else(|| "the edge".into(), quote)
}

/// Whether the control a step names is still there as the step saw it, has been renamed in its place, or cannot be
/// told from another.
pub fn judge(s: &Session, now: &Rendered, target: &Target, near: &Value) -> Verdict {
    let Ok(role) = serde_json::from_value::<Role>(near["role"].clone()) else {
        return Verdict::Same;
    };
    let name = match target {
        Target::Text { text, .. } => quote(text),
        Target::Id {
            text: Some(text), ..
        } => quote(text),
        Target::Id { id, .. } => id.clone(),
        _ => return Verdict::Same,
    };
    match s.resolve(target, now) {
        Ok(found) => {
            return match found.element {
                Some(e) if e.role != role => Verdict::Refused(format!(
                    "{name} is on the screen, but as a {} where it was a {}: a control of another kind is not the same control",
                    e.role.name(),
                    role.name()
                )),
                _ => Verdict::Same,
            };
        }
        Err(Error::NotFound { .. }) => {}
        Err(Error::Ambiguous { .. }) => {
            return Verdict::Refused(format!(
                "more than one control answers to {name}, and heal does not choose between them"
            ));
        }
        Err(_) => return Verdict::Same,
    }
    if let Target::Text { text, .. }
    | Target::Id {
        text: Some(text), ..
    } = target
        && crate::daemon::guard::classify(role, text).is_some()
    {
        return Verdict::Refused(format!(
            "{name} spends or deletes, and heal never rebinds a step like that: save the run again"
        ));
    }
    let want = |k: &str| near[k].as_str().map(fold);
    let (before, after) = (want("before"), want("after"));
    let place = near["i"].as_u64();
    let fits: Vec<usize> = (0..now.elements.len())
        .filter(|&i| now.elements[i].role == role)
        .filter(|&i| {
            let here = evidence(now, i);
            let side = |k: &str, wanted: &Option<String>| here[k].as_str().map(fold) == *wanted;
            here["i"].as_u64() == place && side("before", &before) && side("after", &after)
        })
        .collect();
    let between = format!(
        "between {} and {}",
        said(&near["before"].as_str().map(str::to_string)),
        said(&near["after"].as_str().map(str::to_string))
    );
    match fits.as_slice() {
        [] => Verdict::Refused(format!(
            "{name} is gone, and no {} sits {between}",
            role.name()
        )),
        [one] => {
            let e = &now.elements[*one];
            let label = e.label.clone().unwrap_or_default();
            if crate::daemon::guard::classify(e.role, &label).is_some() {
                return Verdict::Refused(format!(
                    "{name} is gone, and the {} in its place is now {}, which spends or deletes: heal does not rebind onto it",
                    e.role.name(),
                    quote(&label)
                ));
            }
            if near["siblings"].as_array().is_some_and(|all| {
                all.iter()
                    .any(|l| l.as_str().map(fold) == Some(fold(&label)))
            }) {
                return Verdict::Refused(format!(
                    "{name} is gone, and the {} in its place, {}, was on the screen the run was saved on, elsewhere: another control, not the one renamed",
                    e.role.name(),
                    quote(&label)
                ));
            }
            let id =
                e.id.as_deref()
                    .map(|id| format!(" (id {})", id.rsplit('/').next().unwrap_or(id)))
                    .unwrap_or_default();
            Verdict::Healed {
                index: *one,
                why: format!(
                    "{name} is gone; the {} now called {}{id} sits {between}, where it was",
                    role.name(),
                    quote(&label)
                ),
            }
        }
        many => Verdict::Refused(format!(
            "{name} is gone, and {} controls of its kind fit {between}: heal does not choose",
            many.len()
        )),
    }
}
