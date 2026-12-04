//! What a session has done, kept as steps that can be run again with no model (decision D60).

use serde_json::{Value, json};

use super::session::Session;
use crate::wire::{
    Action, ActionResult, AssertParams, Assertion, CheckParams, HumanCondition, Kind, OnScreen,
    PointJson, Target, Until, WaitCondition,
};
use phonedriver_core::render::Rendered;

/// Whether the reply told the agent of a change it could name: a new screen, an element added, removed or changed,
/// a screen with no elements that changed, or typed text it checked (D299). A screen that drew while its elements
/// stayed as they were (`no element changed`, such as a press) is not one, so a replay does not demand it.
fn named_change(result: &ActionResult) -> bool {
    let o = &result.observation;
    result.changed
        && result.nochange.is_none()
        && (o.kind == Kind::Full || !o.text.is_empty() || o.empty || result.verified.is_some())
}

impl OnScreen {
    /// The screen the agent last saw, for an action aimed at it. A launch, a link, back and home leave whatever is
    /// in front, so they keep none, and nor does a screen read while its page may still have been sliding in.
    fn of(action: &Action, s: &Session) -> Option<OnScreen> {
        let leaves = match action {
            Action::Launch { .. } | Action::Open { .. } => true,
            Action::Press { key } => matches!(key.as_str(), "back" | "home"),
            _ => false,
        };
        let last = s
            .last
            .as_ref()
            .filter(|l| !leaves && !s.unsure && !l.front_unclear())?;
        Some(OnScreen {
            app: last.header.app.as_ref().map(|a| a.id.clone()),
            over: last.dialog_in_front(),
        })
    }

    /// How `now` is another kind of screen than this one, in the words a refusal uses.
    pub fn differs(&self, now: &Rendered) -> Option<String> {
        let app = now.header.app.as_ref().map(|a| a.id.as_str());
        let over = now.dialog_in_front();
        match (self.app.as_deref(), app) {
            (Some(was), Some(is)) if was != is => Some(format!("{is} is in front")),
            _ if self.over && !over => Some("the dialog it was saved on is not in front".into()),
            _ if !self.over && over => {
                Some("a dialog is in front, which was not there when it was saved".into())
            }
            _ => None,
        }
    }
}

/// A session keeps this many steps and says so when more were done: a run that long is not one to replay blind.
pub const MAX: usize = 500;

static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[derive(Default)]
pub struct Journal {
    steps: Vec<Value>,
    /// Where each kept step falls among the steps every journal of this daemon kept, so `save --as` writes the steps
    /// of two devices in the order they were done (decision D341). An order, not a time, and never written to a file.
    order: Vec<u64>,
    over: bool,
    /// The elements of the screen the last action was aimed at, which the landmark of a saved path must not be
    /// found on (decision D263).
    before: Option<Value>,
    /// Every step pushed since the actor last asked, kept or not, for the device's `why` (decision D275).
    fresh: Vec<Value>,
}

impl Journal {
    pub fn push(&mut self, step: Value) {
        self.fresh.push(step.clone());
        if self.steps.len() < MAX {
            self.steps.push(step);
            self.order
                .push(NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
        } else {
            self.over = true;
        }
    }

    /// An action's step, with the elements of the screen it was aimed at.
    pub fn push_act(&mut self, step: Value, before: Option<Value>) {
        self.push(step);
        if before.is_some() {
            self.before = before;
        }
    }

    /// The steps so far, whether more were done than are kept, and `before`. The journal starts again empty.
    pub fn take(&mut self) -> Value {
        let mut taken = json!({"steps": std::mem::take(&mut self.steps), "order": std::mem::take(&mut self.order), "over": std::mem::take(&mut self.over)});
        if let Some(before) = self.before.take() {
            taken["before"] = before;
        }
        taken
    }

    /// The same as `take`, leaving the steps in the journal.
    pub fn peek(&self) -> Value {
        let mut peeked = json!({"steps": self.steps, "order": self.order, "over": self.over});
        if let Some(before) = &self.before {
            peeked["before"] = before.clone();
        }
        peeked
    }

    /// The steps pushed since the last time this was asked, whatever `take` and `drop_first` did meanwhile.
    pub fn fresh(&mut self) -> Vec<Value> {
        std::mem::take(&mut self.fresh)
    }

    /// Removes the first `n` steps, the ones a client has stored after a `peek`.
    pub fn drop_first(&mut self, n: usize) {
        self.steps.drain(..n.min(self.steps.len()));
        self.order.drain(..n.min(self.order.len()));
        self.over = false;
    }
}

pub fn call(method: &str, params: Value) -> Value {
    json!({"method": method, "params": params})
}

/// A step only a person can do again, with what it was.
pub fn manual(what: &str) -> Value {
    json!({"manual": what})
}

/// An action about to run, in the form it is kept in: every `@ref` replaced by what finds the same element in a
/// later run (`lasting`): its id, its text and role, or its centre (`by_position`). A typed secret is kept without
/// its text: `save` names the environment variable a replay reads it from.
pub struct Kept {
    action: Action,
    by_position: bool,
    secret: bool,
    /// The action before this one failed, so the screen it is measured against may not be the device's, and
    /// whether it changed the screen says nothing a replay can hold it to.
    unsure: bool,
    /// The screen the action was saved on (`OnScreen`), for an action aimed at that screen.
    on: Option<OnScreen>,
    /// Where the control it aims at sat among its neighbours, for `replay --heal` (decision D385).
    near: Option<Value>,
}

impl Kept {
    pub fn of(action: &Action, s: &Session) -> Kept {
        let secret = matches!(action, Action::Type { secret: true, .. })
            || matches!(action, Action::Set { fields, .. } if fields.iter().any(|f| f.secret));
        let on = OnScreen::of(action, s);
        let near = match action {
            Action::Tap { target, .. } | Action::Clear { target } => {
                super::heal::evidence_of(target, s)
            }
            Action::Type {
                into: Some(target), ..
            } => super::heal::evidence_of(target, s),
            _ => None,
        };
        let mut action = action.clone();
        if let Action::Type { text, .. } = &mut action
            && secret
        {
            text.clear();
        }
        if let Action::Set { fields, .. } = &mut action {
            fields
                .iter_mut()
                .filter(|f| f.secret)
                .for_each(|f| f.value.clear());
        }
        let mut by_position = false;
        let mut keep = |t: &mut Target| *t = aimed(t, s, &mut by_position);
        match &mut action {
            Action::Tap { target, .. } | Action::Clear { target } => keep(target),
            Action::Type { into, .. } => into.iter_mut().for_each(keep),
            Action::Swipe { from, .. } => from.iter_mut().for_each(keep),
            Action::Pinch { at, .. } => at.iter_mut().for_each(keep),
            Action::Drag { from, to } => {
                keep(from);
                keep(to);
            }
            Action::Scroll { within, until, .. } => {
                within.iter_mut().for_each(&mut keep);
                until.iter_mut().for_each(keep);
            }
            Action::Set { fields, .. } => fields.iter_mut().map(|f| &mut f.field).for_each(keep),
            Action::Gesture { .. } => by_position = true,
            Action::Launch { .. } | Action::Open { .. } | Action::Press { .. } => {}
        }
        Kept {
            action,
            by_position,
            secret,
            unsure: s.unsure,
            on,
            near,
        }
    }

    /// The steps for a `scroll --until` that failed after moving the list `times` times: a step after it may need
    /// the list where the scrolls left it, so they are kept as plain scrolls (issue #41). Each may move nothing in a
    /// replay that starts nearer the list's end, so none says it changed the screen.
    pub fn scrolled(&self, times: u32) -> Vec<Value> {
        let Action::Scroll {
            direction, within, ..
        } = &self.action
        else {
            return Vec::new();
        };
        let plain = Action::Scroll {
            direction: *direction,
            within: within.clone(),
            until: None,
            max: None,
            collect: None,
        };
        (0..times)
            .map(|_| {
                let mut step = call("act", json!({"action": plain}));
                step["summary"] = json!(format!("scrolled {}", direction.name()));
                if let Some(on) = &self.on {
                    step["on"] = json!(on);
                }
                if self.by_position {
                    step["by_position"] = json!(true);
                }
                step
            })
            .collect()
    }

    /// The step for this action once it has worked. `changed` lets a replay tell a step that did nothing this time:
    /// it is true only when the reply listed a change, a new screen or an element that changed. A step that only drew
    /// (a scroll bar fading, a canvas redrawn) is not held to it (decision D325). A `set` that stopped is kept as the
    /// fields it set, and none when it set none; a stopped `set --persona` is not kept, since the fields it chose are
    /// not in its action.
    pub fn step(mut self, result: &ActionResult) -> Option<Value> {
        if matches!(
            &self.action,
            Action::Set {
                persona: Some(_),
                ..
            }
        ) && result.stopped.is_some()
        {
            return None;
        }
        if let (Action::Set { fields, .. }, Some(stop)) = (&mut self.action, &result.stopped) {
            let done = stop.set.as_ref().map_or(0, |set| set.done.len());
            fields.truncate(done);
            if fields.is_empty() {
                return None;
            }
        }
        let changed = (!self.unsure).then_some(named_change(result));
        Some(self.done(&result.summary, changed))
    }

    /// The step in the form `save` writes, with `changed` when it is known.
    pub fn done(self, summary: &str, changed: Option<bool>) -> Value {
        let mut step = call("act", json!({"action": self.action}));
        if self.secret
            && let Some(action) = step["params"]["action"].as_object_mut()
        {
            action.remove("text");
        }
        step["summary"] = json!(summary);
        if let Some(changed) = changed {
            step["changed"] = json!(changed);
        }
        if self.by_position {
            step["by_position"] = json!(true);
        }
        if let Some(on) = &self.on {
            step["on"] = json!(on);
        }
        if let Some(near) = &self.near {
            step["near"] = near.clone();
        }
        step
    }
}

/// The step for a wait about to run; its `@ref` is replaced as an action's is.
/// A `check` in the form it is kept in: its target as a later run finds it, and what it must equal.
pub fn check(p: &CheckParams, s: &Session) -> Value {
    let mut by_position = false;
    let kept = CheckParams {
        target: lasting(&p.target, s, &mut by_position),
        ..p.clone()
    };
    call("check", json!(kept))
}

/// The target that finds element `r` of the screen the session last saw, in the form a step keeps it.
pub fn kept_ref(r: phonedriver_core::element::Ref, s: &Session) -> Target {
    lasting(&Target::Ref { r#ref: r }, s, &mut false)
}

/// An `assert` in the form it is kept in: a value's target as a later run finds it, and none of what a client sent
/// with the call (a baseline's picture, what it was taken on) or an `update`.
pub fn assertion(p: &AssertParams, s: &Session) -> Value {
    let mut kept = AssertParams {
        baseline_png: None,
        baseline_meta: None,
        ..p.clone()
    };
    match &mut kept.that {
        Assertion::Value { target, .. } => *target = lasting(target, s, &mut false),
        Assertion::Pixels { update, .. } => *update = false,
        _ => {}
    }
    call("assert", json!(kept))
}

pub fn wait(condition: &WaitCondition, s: &Session) -> Value {
    let mut by_position = false;
    let condition = match condition {
        WaitCondition::Settled(v) => WaitCondition::Settled(*v),
        WaitCondition::Appears(t) => WaitCondition::Appears(lasting(t, s, &mut by_position)),
        WaitCondition::Gone(t) => WaitCondition::Gone(lasting(t, s, &mut by_position)),
        WaitCondition::Vpn(v) => WaitCondition::Vpn(*v),
        WaitCondition::Log(l) => WaitCondition::Log(l.clone()),
        WaitCondition::Notification(n) => WaitCondition::Notification(n.clone()),
        WaitCondition::Request(r) => WaitCondition::Request(r.clone()),
        WaitCondition::Human(h) => WaitCondition::Human(HumanCondition {
            what: h.what.clone(),
            until: h.until.as_ref().map(|u| match u {
                Until::Appears(t) => Until::Appears(lasting(t, s, &mut by_position)),
                Until::Gone(t) => Until::Gone(lasting(t, s, &mut by_position)),
            }),
        }),
    };
    call("wait", json!({"condition": condition}))
}

/// An action's target as `lasting` keeps it, except that a text or an id the agent aimed by is kept by the element's
/// whole id when it has one, with that text beside it, as a ref is (decision D244); `#share` as typed is no text. A wait's or a check's text stays
/// text: `gone:"Loading"` on a status line with an id would wait for the line, not the word, to leave.
fn aimed(target: &Target, s: &Session, by_position: &mut bool) -> Target {
    let found = match target {
        Target::Text { .. } | Target::Id { .. } => s.last.as_ref().and_then(|last| {
            s.resolve(target, last)
                .ok()?
                .element
                .map(|e| Target::Ref { r#ref: e.r#ref })
        }),
        Target::Ref { .. } | Target::Point { .. } => None,
    };
    let Some(found) = found else {
        return lasting(target, s, by_position);
    };
    let typed = |given: &str, text: &Option<String>| text.as_deref() == Some(&format!("#{given}"));
    match (lasting(&found, s, &mut false), target) {
        (Target::Id { id, .. }, Target::Text { text, role }) => Target::Id {
            id,
            text: Some(text.clone()),
            role: *role,
        },
        (
            Target::Id { id, .. },
            Target::Id {
                id: given,
                text,
                role,
            },
        ) if !typed(given, text) => Target::Id {
            id,
            text: text.clone(),
            role: *role,
        },
        (kept @ Target::Id { .. }, _) => kept,
        _ => target.clone(),
    }
}

/// What finds the element of `target` in a later run, best first: an id the app gave it (with its text beside it,
/// for a run where the id is gone), its label or a hint with its role, and last its centre. Each is used only when
/// it singles the element out on the screen the agent saw. `android:id/…` names a slot every app has (`button1`
/// is the confirming button of any dialog), not a thing, so it is never used. A text field the last screen dropped
/// (a keyboard that opened shrank its list) is named by its label, which a replay brings back as `type` does live.
fn lasting(target: &Target, s: &Session, by_position: &mut bool) -> Target {
    let r = match target {
        Target::Text { .. } | Target::Id { .. } => return target.clone(),
        Target::Point { .. } => {
            *by_position = true;
            return target.clone();
        }
        Target::Ref { r#ref } => *r#ref,
    };
    let Some((last, element)) = s
        .last
        .as_ref()
        .and_then(|last| Some((last, &last.elements[last.index_of(r)?])))
    else {
        return match s.gone_field(r) {
            Some(gone) => Target::Text {
                text: gone.label.clone().unwrap_or_default(),
                role: Some(gone.role),
            },
            None => target.clone(),
        };
    };
    let finds_it = |named: &Target| {
        s.resolve(named, last)
            .is_ok_and(|found| found.element.is_some_and(|e| e.r#ref == r))
    };
    let named = element
        .label
        .as_deref()
        .into_iter()
        .chain(
            element
                .hint
                .as_deref()
                .into_iter()
                .flat_map(|h| h.split(" · ")),
        )
        .filter(|text| !text.trim().is_empty())
        .map(|text| (text.to_string(), Some(element.role)))
        .find(|(text, role)| {
            finds_it(&Target::Text {
                text: text.clone(),
                role: *role,
            })
        });
    let id = element
        .id
        .clone()
        .filter(|id| !id.starts_with("android:id/"))
        .filter(|id| {
            finds_it(&Target::Id {
                id: id.clone(),
                text: None,
                role: None,
            })
        });
    match (id, named) {
        (Some(id), named) => {
            let (text, role) = named.unzip();
            Target::Id {
                id,
                text,
                role: role.flatten(),
            }
        }
        (None, Some((text, role))) => Target::Text { text, role },
        (None, None) => {
            *by_position = true;
            Target::Point {
                point: PointJson {
                    x: element.bounds.x + element.bounds.w / 2.0,
                    y: element.bounds.y + element.bounds.h / 2.0,
                },
            }
        }
    }
}
