//! `replay --heal`: finding the control a saved step meant when its label and id are gone (decision D385).

use std::collections::HashMap;

use serde_json::{Value, json};

use super::session::Session;
use crate::wire::Target;
use phonedriver_core::element::Role;
use phonedriver_core::error::Error;
use phonedriver_core::render::{Rendered, quote};
use phonedriver_core::text::fold;

/// Where element `i` sits among the elements that share its parent: its place, the labels either side of it and its
/// role. Saved beside a step that aims at it, so a later replay can tell a control that was renamed from another.
///
/// A control the app gave a name of its own (`com.example:id/b7`) is saved with that name, the app it was on and its
/// label too, so that a later replay can tell it from another control when it has moved as well as been renamed
/// (decision D1330).
pub fn evidence(now: &Rendered, i: usize) -> Value {
    evidence_in(&Rows::new(now), now, i)
}

fn evidence_in(rows: &Rows, now: &Rendered, i: usize) -> Value {
    let members = &rows.members[rows.row[i]];
    let at = members.iter().position(|&j| j == i).unwrap_or(0);
    let label = |j: usize| {
        now.elements[j]
            .label
            .clone()
            .filter(|l| !l.trim().is_empty())
    };
    let mut near = json!({
        "role": now.elements[i].role,
        "i": at,
        "before": at.checked_sub(1).and_then(|k| label(members[k])),
        "after": members.get(at + 1).and_then(|&j| label(j)),
    });
    if members.len() <= MOST_SIBLINGS {
        near["siblings"] = members.iter().filter_map(|&j| label(j)).collect();
    }
    if let Some(id) = kept(now, i) {
        near["id"] = json!(id);
        if let Some(app) = &now.header.app {
            near["app"] = json!(app.id);
        }
        if let Some(own) = label(i) {
            near["own"] = json!(own);
        }
    }
    near
}

/// The elements that share each parent, in drawing order, and which of them each element is in: a control's place and
/// its neighbours are read from its row, and a screen has one row per parent however many controls heal looks at.
struct Rows {
    row: Vec<usize>,
    members: Vec<Vec<usize>>,
}

impl Rows {
    fn new(now: &Rendered) -> Rows {
        let mut at: HashMap<Option<usize>, usize> = HashMap::new();
        let mut rows = Rows {
            row: vec![0; now.elements.len()],
            members: Vec::new(),
        };
        for i in 0..now.elements.len() {
            let fresh = rows.members.len();
            let row = *at.entry(now.parents[i]).or_insert(fresh);
            if row == fresh {
                rows.members.push(Vec::new());
            }
            rows.members[row].push(i);
            rows.row[i] = row;
        }
        rows
    }
}

/// The name an app itself gave the view (`com.example:id/b7`), which survives a release that renames the label where
/// a generated or positional id does not. A name the app did not write is not asked about.
fn kept(now: &Rendered, i: usize) -> Option<&str> {
    let id = now.elements[i].id.as_deref()?;
    let (app, name) = id.split_once(":id/")?;
    (!app.is_empty() && !name.is_empty()).then_some(id)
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

fn short(id: &str) -> String {
    format!(" (id {})", id.rsplit('/').next().unwrap_or(id))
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
    let rows = Rows::new(now);
    match placed(now, &rows, near, role, &name) {
        Verdict::Refused(by_place) => {
            kept_by_id(now, &rows, near, role, &name).unwrap_or(Verdict::Refused(by_place))
        }
        one => one,
    }
}

/// The one control of the saved kind that sits where the step saved it, between the same neighbours.
fn placed(now: &Rendered, rows: &Rows, near: &Value, role: Role, name: &str) -> Verdict {
    let want = |k: &str| near[k].as_str().map(fold);
    let (before, after) = (want("before"), want("after"));
    let place = near["i"].as_u64();
    let fits: Vec<usize> = (0..now.elements.len())
        .filter(|&i| now.elements[i].role == role)
        .filter(|&i| {
            let here = evidence_in(rows, now, i);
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
            let id = e.id.as_deref().map(short).unwrap_or_default();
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

/// The control told by the name the app gave it: one that was renamed and moved within its row, where the place
/// D385 goes by no longer fits (D1330). Heal asks for the same app and the same kind, for a name only one control on
/// the screen carries, and for a row around it that reads as it read when the run was saved; a control it cannot tell
/// this way is left to the place rule's own refusal.
fn kept_by_id(
    now: &Rendered,
    rows: &Rows,
    near: &Value,
    role: Role,
    name: &str,
) -> Option<Verdict> {
    let (id, app) = (near["id"].as_str()?, near["app"].as_str()?);
    let own = near["own"].as_str()?;
    let saved: Vec<String> = near["siblings"]
        .as_array()?
        .iter()
        .filter_map(|l| l.as_str().map(fold))
        .collect();
    if now.header.cut || now.header.too_large || now.header.unread.is_some() {
        return None;
    }
    let screen = now.header.app.as_ref()?;
    if screen.id != app {
        return Some(Verdict::Refused(format!(
            "{name} is gone, and the screen is {}, not the {app} the run was saved on: heal does not look for a control in another app",
            screen.id
        )));
    }
    let carrying: Vec<usize> = (0..now.elements.len())
        .filter(|&i| now.elements[i].id.as_deref() == Some(id))
        .collect();
    let shown = short(id);
    let [one] = carrying.as_slice() else {
        return match carrying.len() {
            0 => None,
            many => Some(Verdict::Refused(format!(
                "{name} is gone, and {many} controls carry the id the step saved{shown}: heal does not choose"
            ))),
        };
    };
    let e = &now.elements[*one];
    let label = e.label.clone().filter(|l| !l.trim().is_empty())?;
    if e.role != role {
        return Some(Verdict::Refused(format!(
            "{name} is gone, and the control carrying the id the step saved{shown}, {}, is a {} where it was a {}: a control of another kind is not the same control",
            quote(&label),
            e.role.name(),
            role.name()
        )));
    }
    if fold(&label) != fold(own) && saved.contains(&fold(&label)) {
        return Some(Verdict::Refused(format!(
            "{name} is gone, and the control carrying the id the step saved{shown} is now {}, which was on the screen the run was saved on, elsewhere: another control, not the one renamed",
            quote(&label)
        )));
    }
    if crate::daemon::guard::classify(role, &label).is_some() {
        return Some(Verdict::Refused(format!(
            "{name} is gone, and the control carrying the id the step saved{shown} is now {}, which spends or deletes: heal does not rebind onto it",
            quote(&label)
        )));
    }
    let mut around: Vec<String> = rows.members[rows.row[*one]]
        .iter()
        .filter(|&&j| j != *one)
        .filter_map(|&j| {
            now.elements[j]
                .label
                .clone()
                .filter(|l| !l.trim().is_empty())
        })
        .map(|l| fold(&l))
        .collect();
    let mut was = saved.clone();
    if let Some(at) = was.iter().position(|l| *l == fold(own)) {
        was.remove(at);
    }
    around.sort();
    was.sort();
    if around.is_empty() || around != was {
        return Some(Verdict::Refused(format!(
            "{name} is gone, and the control carrying the id the step saved{shown}, {}, has moved into a row that no longer reads as it read: heal does not take it",
            quote(&label)
        )));
    }
    Some(Verdict::Healed {
        index: *one,
        why: format!(
            "{name} is gone; the {} now called {}{shown} carries the id the step saved, and the rest of its row reads as it read",
            role.name(),
            quote(&label)
        ),
    })
}
