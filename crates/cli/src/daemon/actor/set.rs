//! `set`: put each field of a form in the state its value names, and read each back (decision D147).

use super::pick::{WHEEL_STOP_WAIT, Want, eased, shows as picker_shows, wheels_show};
use super::*;
use crate::daemon::check;
use crate::wire::{FieldResult, SetField, SetStop};
use phonedriver_core::personas::{self, Persona};

const DEAD_ZONE: f32 = 12.0;

/// The longest drag a correction of a slider makes: an eased drag of 321 points moved the iOS 26 slider not at all
/// and one of 214 moved it 51% (iPhone 17 Simulator).
const SLIDE_MAX: f32 = 200.0;

const LEFT_SHOWN: usize = 5;

pub fn refusal(fields: &[SetField], persona: Option<&str>) -> Option<String> {
    if let Some(name) = persona.filter(|name| personas::get(name).is_none()) {
        return Some(unknown_persona(name));
    }
    if fields.is_empty() && persona.is_none() {
        return Some("a set needs at least one field".into());
    }
    fields
        .iter()
        .position(|f| matches!(f.field, Target::Point { .. }))
        .map(|i| {
            format!(
                "field {} is a point, and a field is an element named by its text or its ref; nothing was touched",
                i + 1
            )
        })
}

pub fn unknown_persona(name: &str) -> String {
    format!(
        "`{name}` is not a persona; the personas are {}",
        personas::names()
    )
}

/// The fields a `set --persona` fills on this screen, each with the name a reply calls it by, and the text fields it
/// has nothing for. A field the caller also named takes the caller's value in the persona's place; the caller's other
/// fields come after, in the order given.
type Plan = (Vec<(SetField, String)>, Vec<String>);

fn persona_plan(
    s: &mut Session,
    now: &Rendered,
    persona: &Persona,
    given: Vec<SetField>,
) -> Result<Plan, Error> {
    let mut filled: Vec<(Ref, SetField, String)> = Vec::new();
    let mut left: Vec<(Ref, String)> = Vec::new();
    for e in now
        .elements
        .iter()
        .filter(|e| e.role.is_text_entry() && e.state.contains(ElementState::ENABLED))
    {
        let label = e.label.as_deref().or(e.hint.as_deref());
        let called = label
            .or(e.id.as_deref())
            .map_or_else(|| format!("@{}", e.r#ref), quote);
        match personas::blank_for(label, e.id.as_deref(), is_secure(e))
            .and_then(|blank| Some((blank, persona.value(blank)?)))
        {
            Some((blank, value)) => filled.push((
                e.r#ref,
                SetField {
                    field: Target::Ref { r#ref: e.r#ref },
                    value: value.to_string(),
                    secret: blank == "password",
                },
                called,
            )),
            None => left.push((e.r#ref, called)),
        }
    }
    let mut overridden = HashSet::new();
    let mut extra = Vec::new();
    for f in given {
        let found = match s.resolve_read(&f.field, now) {
            Err(Error::Ambiguous { .. }) => s.resolve_field(&f.field, now),
            other => other,
        };
        let at = found
            .ok()
            .and_then(|r| r.element)
            .map(|e| field_of(now, e))
            .and_then(|e| match e.role.is_text_entry() {
                true => Some(e.r#ref),
                false => text_entry_within(now, e.r#ref).map(|inner| inner.r#ref),
            });
        left.retain(|(r, _)| Some(*r) != at);
        let called = name(&f.field);
        match filled
            .iter_mut()
            .find(|(r, ..)| Some(*r) == at && !overridden.contains(r))
        {
            Some(own) => {
                overridden.insert(own.0);
                (own.1, own.2) = (f, called);
            }
            None => extra.push((f, called)),
        }
    }
    let left: Vec<String> = left.into_iter().map(|(_, called)| called).collect();
    let plan: Vec<(SetField, String)> = filled
        .into_iter()
        .map(|(_, f, called)| (f, called))
        .chain(extra)
        .collect();
    if plan.is_empty() {
        let shown = match left.is_empty() {
            true => "it shows no text field".to_string(),
            false => format!("its text fields are {}", some_of(&left)),
        };
        return Err(Error::NotSet {
            detail: format!(
                "no field on this screen takes a value of the persona {}: {shown}; nothing was touched",
                persona.name
            ),
        });
    }
    Ok((plan, left))
}

fn some_of(names: &[String]) -> String {
    let rest = names.len().saturating_sub(LEFT_SHOWN);
    let mut listed = names[..names.len() - rest].join(", ");
    if rest > 0 {
        listed.push_str(&format!(" and {rest} more"));
    }
    listed
}

fn name(target: &Target) -> String {
    match target {
        Target::Ref { r#ref } => format!("@{ref}"),
        Target::Text { text, .. }
        | Target::Id {
            text: Some(text), ..
        } => quote(text),
        Target::Id { id, .. } => quote(id),
        Target::Point { .. } => "a point".into(),
    }
}

fn shows(text: &str) -> String {
    if text.is_empty() {
        "(empty)".into()
    } else {
        text.to_string()
    }
}

fn on_off(on: bool) -> &'static str {
    if on { "on" } else { "off" }
}

type Done = (FieldResult, Option<ActionResult>, Option<Ref>);

enum Way {
    Text(Element),
    Toggle(Element),
    Slider(Element),
    Choose(Element),
    Dropdown(Element),
    Picker(Element, Want),
}

enum Goal {
    Share(f32),
    Number(f32),
}

fn amount(v: f32) -> String {
    if (v - v.round()).abs() < 0.05 {
        format!("{}", v.round() as i64)
    } else {
        format!("{v:.1}")
    }
}

fn reading(e: &Element) -> Option<(f32, bool)> {
    let text = e.value.as_deref()?.trim();
    let (number, percent) = match text.strip_suffix('%') {
        Some(n) => (n.trim(), true),
        None => (text, false),
    };
    number.parse().ok().map(|v| (v, percent))
}

/// The one button inside a row that only names it: an iOS form's `cell "Date"` around `button "Date Picker"`.
fn control_within(now: &Rendered, row: &Element) -> Option<Element> {
    if !matches!(row.role, Role::Cell | Role::Other | Role::Button) || row.value.is_some() {
        return None;
    }
    let [c] = now.elements[now.index_of(row.r#ref)?].children[..] else {
        return None;
    };
    let inner = &now.elements[c];
    (inner.role == Role::Button && inner.children.is_empty()).then(|| inner.clone())
}

/// The label of a button that says `value` and sits edge to edge with another button of its height: a segment.
fn segment_named(now: &Rendered, value: &str) -> Option<String> {
    let value = value.trim().to_lowercase();
    let buttons: Vec<&Element> = now
        .elements
        .iter()
        .filter(|e| e.role == Role::Button && e.children.is_empty())
        .collect();
    let touching = |a: &Element, b: &Element| {
        (a.bounds.y - b.bounds.y).abs() < 2.0
            && (a.bounds.h - b.bounds.h).abs() < 2.0
            && ((a.bounds.x + a.bounds.w - b.bounds.x).abs() < 2.0
                || (b.bounds.x + b.bounds.w - a.bounds.x).abs() < 2.0)
    };
    buttons
        .iter()
        .find(|c| {
            c.label
                .as_deref()
                .is_some_and(|l| l.trim().to_lowercase() == value)
                && buttons.iter().any(|b| b.r#ref != c.r#ref && touching(c, b))
        })
        .and_then(|c| c.label.clone())
}

/// The control a label that takes no touch stands for: a switch on its row, a slider or a dropdown right under it,
/// as React Native and Flutter forms put a `Text` beside a control with no name of its own. It is where `check` reads a
/// label's value (D113, D279).
fn control_beside(now: &Rendered, label: &Element) -> Option<Element> {
    if !label.actions.is_empty() {
        return None;
    }
    let control = |n: &Element| {
        n.role.is_text_entry()
            || matches!(
                n.role,
                Role::Slider | Role::Switch | Role::Checkbox | Role::Radio | Role::Menu
            )
            || n.state.contains(ElementState::CHECKABLE)
    };
    let j = check::beside_of(now, now.index_of(label.r#ref)?, control, control)?;
    Some(now.elements[j].clone())
}

/// The field a found element stands for: the button inside a row that names it, else the control beside a label.
fn field_of(now: &Rendered, found: Element) -> Element {
    control_within(now, &found)
        .or_else(|| control_beside(now, &found))
        .unwrap_or(found)
}

fn goal(text: &str) -> Option<Goal> {
    let text = text.trim();
    match text.strip_suffix('%') {
        Some(n) => n.trim().parse().ok().map(Goal::Share),
        None => text.parse().ok().map(Goal::Number),
    }
}

impl Actor {
    pub(super) async fn set(
        &mut self,
        s: &mut Session,
        p: ActParams,
        fields: Vec<SetField>,
        persona: Option<String>,
    ) -> Result<ActionResult, Error> {
        let baseline = s.last.clone();
        let (fields, called, left) = match persona.as_deref() {
            Some(wanted) => {
                let persona = personas::get(wanted).ok_or_else(|| Error::Refused {
                    detail: unknown_persona(wanted),
                })?;
                let now = self.set_read(s).await?;
                let (plan, left) = persona_plan(s, &now, persona, fields)?;
                let (fields, called): (Vec<SetField>, Vec<String>) = plan.into_iter().unzip();
                (fields, called, left)
            }
            None => {
                let called = fields.iter().map(|f| name(&f.field)).collect();
                (fields, called, Vec::new())
            }
        };
        let mut done: Vec<FieldResult> = Vec::new();
        let mut last: Option<ActionResult> = None;
        let mut set_refs = Vec::new();
        let mut stopped = None;
        let mut orders = Standing::of(&p, false, None)?;
        for (i, f) in fields.iter().enumerate() {
            let attempt = match self.stops.check(&self.id) {
                Ok(()) => Box::pin(self.set_field(s, &p, f, called[i].clone())).await,
                Err(e) => Err(e),
            };
            match attempt {
                Ok((mut field, acted, at)) => {
                    set_refs.extend(at);
                    let toggled = acted.is_some() && matches!(f.value.as_str(), "on" | "off");
                    if let Some(acted) = acted {
                        last = Some(acted);
                    }
                    if let (Some(c), Some(next)) = (self.stuck.clone(), called.get(i + 1)) {
                        done.push(field);
                        stopped = Some(StepFailure {
                            step: i + 2,
                            error: faults::left_unread(&c).to_rpc(),
                            set: Some(SetStop {
                                done: done.clone(),
                                field: next.clone(),
                                not_tried: called[i + 2..].to_vec(),
                            }),
                        });
                        break;
                    }
                    if !orders.orders.is_empty() && self.stuck.is_none() {
                        orders.next = fields.get(i + 1).map(|f| f.field.clone());
                        match self.between_fields(s, &orders, toggled).await {
                            Ok((dismissed, acted)) => {
                                field.dismissed = dismissed;
                                if let Some(acted) = acted {
                                    last = Some(acted);
                                }
                            }
                            Err(e @ Error::DeviceGone { .. }) => return Err(e),
                            Err(e) => {
                                done.push(field);
                                let next = called.get(i + 1).unwrap_or(&called[i]);
                                stopped = Some(StepFailure {
                                    step: done.len() + 1,
                                    error: e.to_rpc(),
                                    set: Some(SetStop {
                                        done: done.clone(),
                                        field: next.clone(),
                                        not_tried: called.get(i + 2..).unwrap_or_default().to_vec(),
                                    }),
                                });
                                break;
                            }
                        }
                    }
                    done.push(field);
                }
                Err(e @ Error::DeviceGone { .. }) => return Err(e),
                Err(e) => {
                    let mut error = e.to_rpc();
                    if matches!(e, Error::NotFound { .. })
                        && let Ok(now) = self.set_read(s).await
                        && let Some(segment) = segment_named(&now, &f.value)
                    {
                        error["data"]["hint"] = json!(format!(
                            "A segmented control has no name of its own, so set its segment: \"{segment}=on\"."
                        ));
                    }
                    stopped = Some(StepFailure {
                        step: i + 1,
                        error,
                        set: Some(SetStop {
                            done: done.clone(),
                            field: called[i].clone(),
                            not_tried: called[i + 1..].to_vec(),
                        }),
                    });
                    break;
                }
            }
        }
        let touched = last.is_some();
        let mut result = self
            .closing(s, baseline, last, Vec::new(), &set_refs, false)
            .await?;
        result.typed_into = None;
        result.verified = None;
        result.unverified = None;
        result.via = None;
        result.set_refs = set_refs;
        if !touched && stopped.is_none() {
            result.changed = false;
            result.settled = true;
            result.observation.changed = !result.observation.text.is_empty();
        }
        result.ok = stopped.is_none();
        let already = done.iter().filter(|f| f.already).count();
        let all = plural(fields.len() as u64, "field");
        let by = persona.map(|p| format!(" as {p}")).unwrap_or_default();
        result.summary = match &stopped {
            Some(_) => format!("set {} of {all}{by}", done.len()),
            None if already > 0 => format!("set {all}{by} · {already} already"),
            None => format!("set {all}{by}"),
        };
        if !left.is_empty() {
            result
                .summary
                .push_str(&format!(" · no persona value for {}", some_of(&left)));
        }
        result.fields = if stopped.is_none() { done } else { Vec::new() };
        result.stopped = stopped;
        Ok(result)
    }

    async fn set_read(&mut self, s: &mut Session) -> Result<Rendered, Error> {
        if let Some(c) = &self.stuck {
            return Err(faults::left_unread(c));
        }
        let t = Instant::now();
        let now = self.fresh(s).await;
        self.lap("set_read", t);
        now
    }

    async fn set_field(
        &mut self,
        s: &mut Session,
        p: &ActParams,
        f: &SetField,
        label: String,
    ) -> Result<Done, Error> {
        let mut cfg = Config::action();
        if let Some(t) = p.timeout_ms {
            cfg.timeout = Duration::from_millis(t);
        }
        let sub = |action: Action| ActParams {
            drawn: false,
            action,
            approval: p.approval,
            approved: p.approved.clone(),
            ask: p.ask.clone(),
            settle: true,
            timeout_ms: p.timeout_ms,
            expect_change_ms: p.expect_change_ms,
            secret_field_only: p.secret_field_only && f.secret,
            on: None,
            next: None,
            expect: Vec::new(),
        };
        let now = self.set_read(s).await?;
        let found = match s.resolve_read(&f.field, &now) {
            Err(Error::Ambiguous { .. }) => s.resolve_field(&f.field, &now),
            other => other,
        };
        let gone = match (&found, &f.field) {
            (Err(Error::StaleRef { r#ref, .. }), _) => s.gone_field(*r#ref).is_some(),
            (Err(Error::NotFound { .. }), Target::Text { text, .. }) => {
                s.gone_field_named(text).is_some()
            }
            _ => false,
        };
        let (found, now) = match found {
            Err(Error::NotFound {
                similar, scrolls, ..
            }) if !gone && similar.is_empty() && !scrolls.is_empty() => {
                let consent = Consent {
                    approval: p.approval,
                    ask: p.ask.clone(),
                    approved: p.approved.clone(),
                };
                let (r, _) = self.look_for(s, &consent, cfg, &f.field).await?;
                (Ok(r), self.set_read(s).await?)
            }
            other => (other, now),
        };
        if gone {
            return Box::pin(self.set_text(s, f, &label, None, &f.field, sub)).await;
        }
        let remembered = found.is_ok() && s.named_by_memory(&f.field, &now);
        let element = found?.element.ok_or_else(unreachable_state)?;
        let label = if remembered {
            format!("{label} (hint it showed when empty)")
        } else {
            label
        };
        match self.way(s, &now, element, &f.value, &label)? {
            Way::Text(field) => {
                let target = Target::Ref { r#ref: field.r#ref };
                Box::pin(self.set_text(s, f, &label, Some(field), &target, sub)).await
            }
            Way::Toggle(e) => Box::pin(self.set_toggle(s, f, &label, e, sub)).await,
            Way::Slider(e) => Box::pin(self.set_slider(s, f, &label, e, sub)).await,
            Way::Choose(e) => Box::pin(self.set_choose(s, f, &label, e, sub)).await,
            Way::Dropdown(e) => Box::pin(self.set_dropdown(s, f, &label, e, sub)).await,
            Way::Picker(e, want) => Box::pin(self.set_picker(s, f, &label, e, want, sub)).await,
        }
    }

    fn way(
        &self,
        _s: &Session,
        now: &Rendered,
        e: Element,
        value: &str,
        label: &str,
    ) -> Result<Way, Error> {
        if e.role.is_text_entry() {
            return Ok(Way::Text(e));
        }
        if let Some(inner) = text_entry_within(now, e.r#ref) {
            return Ok(Way::Text(inner));
        }
        if let Some(inner) = control_within(now, &e) {
            return self.way(_s, now, inner, value, label);
        }
        if e.role == Role::Slider {
            return Ok(Way::Slider(e));
        }
        if e.state.contains(ElementState::CHECKABLE)
            || matches!(e.role, Role::Switch | Role::Checkbox | Role::Radio)
        {
            return Ok(Way::Toggle(e));
        }
        if let Some(control) = control_beside(now, &e) {
            return self.way(_s, now, control, value, label);
        }
        let onoff = matches!(value, "on" | "off");
        if matches!(e.role, Role::Tab | Role::MenuItem)
            || (onoff && matches!(e.role, Role::Cell | Role::Button))
        {
            return Ok(Way::Choose(e));
        }
        if e.role == Role::Menu {
            return Ok(Way::Dropdown(e));
        }
        if matches!(e.role, Role::Button | Role::Cell | Role::Link | Role::Other) {
            return Ok(match Want::parse(value) {
                Ok(want) => Way::Picker(e, want),
                Err(_) => Way::Dropdown(e),
            });
        }
        Err(Error::NotSet {
            detail: format!(
                "{label} is a {}, which `set` cannot put in a state",
                e.role.name()
            ),
        })
    }

    async fn set_text(
        &mut self,
        s: &mut Session,
        f: &SetField,
        label: &str,
        field: Option<Element>,
        into: &Target,
        sub: impl Fn(Action) -> ActParams,
    ) -> Result<Done, Error> {
        let secure = f.secret || field.as_ref().is_some_and(is_secure);
        if let Some(held) = field
            .as_ref()
            .filter(|e| !secure && !is_secure(e))
            .filter(|e| e.value_read().unwrap_or_default() == f.value)
            .map(|e| e.value.clone().unwrap_or_default())
        {
            let result = FieldResult {
                field: label.to_string(),
                shows: shows(&held),
                already: true,
                dismissed: Vec::new(),
            };
            return Ok((result, None, field.map(|e| e.r#ref)));
        }
        let typed = Box::pin(self.act_now(
            s,
            sub(Action::Type {
                text: f.value.clone(),
                into: Some(into.clone()),
                mode: None,
                secret: f.secret,
                submit: false,
                append: false,
            }),
        ))
        .await?;
        if typed.verified == Some(false) {
            let (seen, hint) = typed
                .unverified
                .as_ref()
                .map(|u| (u.shows.clone(), u.hint.clone()))
                .unwrap_or_default();
            return Err(Error::NotSet {
                detail: format!("{label}: {seen} after the text was typed into it; {hint}"),
            });
        }
        let shown = if secure {
            "•••".to_string()
        } else {
            typed
                .typed_into
                .and_then(|(r, _)| {
                    s.last
                        .as_ref()
                        .and_then(|l| l.index_of(r).map(|i| l.elements[i].value.clone()))
                        .flatten()
                })
                .unwrap_or_else(|| f.value.clone())
        };
        let result = FieldResult {
            field: label.to_string(),
            shows: shows(&shown),
            already: false,
            dismissed: Vec::new(),
        };
        let at = field.map(|e| e.r#ref).or(typed.typed_into.map(|(r, _)| r));
        Ok((result, Some(typed), at))
    }

    async fn set_toggle(
        &mut self,
        s: &mut Session,
        f: &SetField,
        label: &str,
        e: Element,
        sub: impl Fn(Action) -> ActParams,
    ) -> Result<Done, Error> {
        let want = match f.value.as_str() {
            "on" => true,
            "off" => false,
            other => {
                return Err(Error::NotSet {
                    detail: format!(
                        "{label} is a {}: its value is `on` or `off`, not {}",
                        e.role.name(),
                        quote(other)
                    ),
                });
            }
        };
        if e.state.contains(ElementState::CHECKED) == want {
            let result = FieldResult {
                field: label.to_string(),
                shows: on_off(want).into(),
                already: true,
                dismissed: Vec::new(),
            };
            return Ok((result, None, Some(e.r#ref)));
        }
        if e.role == Role::Radio && !want {
            return Err(Error::NotSet {
                detail: format!(
                    "{label} is a radio button, and a radio button is not turned off: set another one in its group to `on`"
                ),
            });
        }
        let tapped = Box::pin(self.act_now(
            s,
            sub(Action::Tap {
                target: Target::Ref { r#ref: e.r#ref },
                count: None,
                long: None,
                select: None,
            }),
        ))
        .await?;
        let now = self.set_read(s).await?;
        let on = now
            .index_of(e.r#ref)
            .map(|i| now.elements[i].state.contains(ElementState::CHECKED));
        if on != Some(want) {
            let detail = match on {
                Some(on) => format!("{label} still shows {} after it was tapped", on_off(on)),
                None => format!("{label} left the screen when it was tapped"),
            };
            return Err(Error::NotSet { detail });
        }
        let result = FieldResult {
            field: label.to_string(),
            shows: on_off(want).into(),
            already: false,
            dismissed: Vec::new(),
        };
        Ok((result, Some(tapped), Some(e.r#ref)))
    }

    async fn set_slider(
        &mut self,
        s: &mut Session,
        f: &SetField,
        label: &str,
        e: Element,
        sub: impl Fn(Action) -> ActParams,
    ) -> Result<Done, Error> {
        let Some(goal) = goal(&f.value) else {
            return Err(Error::NotSet {
                detail: format!(
                    "{label} is a slider: its value is a share like `50%` or a number, not {}",
                    quote(&f.value)
                ),
            });
        };
        let Some((shown, percent)) = reading(&e) else {
            return Err(Error::NotSet {
                detail: format!(
                    "{label} is a slider that shows no value, so it cannot be read back"
                ),
            });
        };
        let met = |got: f32, percent: bool| match goal {
            Goal::Share(p) => percent && (got - p).abs() < 0.5,
            Goal::Number(n) => (got - n).abs() < 0.5,
        };
        let say =
            |got: f32, percent: bool| format!("{}{}", amount(got), if percent { "%" } else { "" });
        if met(shown, percent) {
            let result = FieldResult {
                field: label.to_string(),
                shows: say(shown, percent),
                already: true,
                dismissed: Vec::new(),
            };
            return Ok((result, None, Some(e.r#ref)));
        }
        let mut probed = None;
        let mut shown = shown;
        // Flutter's slider is a node the size of its thumb, at the thumb (Flutter 3.50 on API 37), so its track is
        // measured by one drag of the thumb: how far the thumb went for how much its share changed.
        let track = if percent && e.bounds.w < 2.0 * e.bounds.h {
            let aim = match goal {
                Goal::Share(p) | Goal::Number(p) => p,
            };
            let from = e.bounds.center();
            let to = Point {
                x: from.x + (aim - shown).signum() * 2.0 * e.bounds.w,
                y: from.y,
            };
            let moved = Box::pin(self.act_now(
                s,
                sub(Action::Gesture {
                    fingers: vec![eased(from, to)],
                }),
            ))
            .await?;
            let now = self.fresh(s).await?;
            let Some((after, thumb)) = now.index_of(e.r#ref).and_then(|i| {
                let t = &now.elements[i];
                reading(t).filter(|r| r.1).map(|r| (r.0, t.bounds))
            }) else {
                return Err(Error::NotSet {
                    detail: format!("{label} left the screen when it was moved"),
                });
            };
            let per = (thumb.center().x - from.x) / (after - shown);
            if !per.is_finite() || per <= 0.0 {
                return Err(Error::NotSet {
                    detail: format!(
                        "{label} shows {} after its thumb was dragged",
                        say(after, percent)
                    ),
                });
            }
            if met(after, percent) {
                let result = FieldResult {
                    field: label.to_string(),
                    shows: say(after, percent),
                    already: false,
                    dismissed: Vec::new(),
                };
                return Ok((result, Some(moved), Some(e.r#ref)));
            }
            shown = after;
            probed = Some(moved);
            Rect {
                x: thumb.center().x - after * per - e.bounds.w / 2.0,
                y: e.bounds.y,
                w: 100.0 * per + e.bounds.w,
                h: e.bounds.h,
            }
        } else {
            e.bounds
        };
        let (left, width) = (track.x, track.w);
        let y = track.y + track.h / 2.0;
        // The thumb's middle runs on a track inset by half the thumb from each end: at 100% on the testbed's slider
        // the thumb was 13 points left of where a share of the whole element puts it, and drags begun there missed
        // it, 8 in a row (iPhone 17 Simulator).
        let inset = (track.h / 2.0).min(width / 4.0);
        let track = width - 2.0 * inset;
        let place = |share: f32| left + inset + share.clamp(0.0, 100.0) / 100.0 * track;
        let mut at = if percent {
            place(shown)
        } else {
            left + width / 2.0
        };
        let mut last: Option<ActionResult> = probed;
        let slide = async |this: &mut Actor, s: &mut Session, to: f32, at: &mut f32| {
            let path = eased(Point { x: *at, y }, Point { x: to, y });
            let moved = Box::pin(this.act_now(
                s,
                sub(Action::Gesture {
                    fingers: vec![path],
                }),
            ))
            .await?;
            *at = to;
            let now = this.set_read(s).await?;
            let read = now
                .index_of(e.r#ref)
                .and_then(|i| reading(&now.elements[i]));
            match read {
                Some(read) => {
                    if read.1 {
                        *at = place(read.0);
                    }
                    Ok((moved, read))
                }
                None => Err(Error::NotSet {
                    detail: format!("{label} left the screen when it was moved"),
                }),
            }
        };
        let (target, ends) = match goal {
            Goal::Share(p) => (place(p), None),
            Goal::Number(n) if percent => (place(n), None),
            Goal::Number(n) => {
                let (_, (low, _)) = slide(self, s, left + 1.0, &mut at).await?;
                let (moved, (high, _)) = slide(self, s, left + width - 1.0, &mut at).await?;
                last = Some(moved);
                if high <= low || n < low - 0.5 || n > high + 0.5 {
                    return Err(Error::NotSet {
                        detail: format!(
                            "{label} runs from {} to {}, and {} is outside it",
                            amount(low),
                            amount(high),
                            amount(n)
                        ),
                    });
                }
                (
                    left + inset + (n - low) / (high - low) * track,
                    Some((low, high)),
                )
            }
        };
        let mut to = target;
        let mut got = (shown, percent);
        let (low, high) = ends.unwrap_or((0.0, 100.0));
        let want = match goal {
            Goal::Share(p) | Goal::Number(p) => p,
        };
        // A UIKit thumb moves further than the finger, by as much as its track is shorter than the element (81% for
        // 70% on the testbed's slider), so each correction uses what the drag before it moved.
        let mut gain = (high - low) / track;
        let (mut zone, mut seen) = (0.0, None::<(f32, f32)>);
        let toward =
            |at: f32, off: f32, gain: f32, zone: f32| at + off.signum() * (zone + off.abs() / gain);
        let close = |got: (f32, bool)| match goal {
            Goal::Share(p) => got.1 && (got.0 - p).abs() <= 1.0,
            Goal::Number(n) => (got.0 - n).abs() <= 1.0,
        };
        for tries in 0..8 {
            let mut to_now =
                (at + (to - at).clamp(-SLIDE_MAX, SLIDE_MAX)).clamp(left + 1.0, left + width - 1.0);
            // The iOS 26 slider ignores a drag shorter than about 12 pt (73% stayed 73% under a 10 pt drag and went
            // to 68% under 20 pt, iPhone 17 Simulator), so a short correction backs the thumb off first.
            let short = to_now - at;
            if short != 0.0 && short.abs() < DEAD_ZONE {
                let back =
                    (at - 2.0 * DEAD_ZONE * short.signum()).clamp(left + 1.0, left + width - 1.0);
                let (_, read) = slide(self, s, back, &mut at).await?;
                got = read;
                to_now = toward(at, want - got.0, gain, zone).clamp(left + 1.0, left + width - 1.0);
            }
            let (from, before) = (at, got.0);
            let (moved, read) = slide(self, s, to_now, &mut at).await?;
            last = Some(moved);
            got = read;
            if matches!(goal, Goal::Share(_)) && !got.1 {
                break;
            }
            // `set "Volume=70%"` once answered `set` for a slider that stopped at 66 (iPhone 17 Simulator): the read
            // came while the thumb still ran on, so a match is read once more before it is taken. Corrections of a
            // step or two land a step either side of it (52, 49, 45, 49 for 50%), so after four drags a value within
            // one step is taken.
            if close(got) && (met(got.0, got.1) || tries >= 3) {
                tokio::time::sleep(WHEEL_STOP_WAIT).await;
                let now = self.set_read(s).await?;
                match now
                    .index_of(e.r#ref)
                    .and_then(|i| reading(&now.elements[i]))
                {
                    Some(again) if !close(again) => {
                        got = again;
                        if again.1 {
                            at = place(again.0);
                        }
                        to = toward(at, want - got.0, gain, zone);
                        continue;
                    }
                    Some(again) => {
                        got = again;
                        break;
                    }
                    None => break,
                }
            }
            // The iOS 26 slider moves nothing for the first 13 points of a drag and then a percent for every 3.3
            // (iPhone 17 Simulator, drags that slow to a stop), so the rate and that dead zone are read off the last
            // two drags that moved it by different lengths.
            let (finger, slid) = (
                (to_now - from).abs(),
                (got.0 - before) * (to_now - from).signum(),
            );
            if finger > 1.0 && slid > 0.0 {
                match seen.filter(|(f, _)| (finger - f).abs() > 8.0) {
                    Some((f, v)) if (slid - v) / (finger - f) > 0.0 => {
                        let rate = (slid - v) / (finger - f);
                        let dead = finger - slid / rate;
                        if (0.0..=2.0 * DEAD_ZONE).contains(&dead) {
                            (gain, zone) = (rate, dead);
                        }
                    }
                    _ => gain = slid / (finger - zone).max(1.0),
                }
                seen = Some((finger, slid));
            }
            to = toward(at, want - got.0, gain, zone);
        }
        if !met(got.0, got.1) && !close(got) && !(matches!(goal, Goal::Share(_)) && !got.1) {
            return Err(Error::NotSet {
                detail: format!(
                    "{label} shows {} after it was moved to {}",
                    say(got.0, got.1),
                    quote(&f.value)
                ),
            });
        }
        let result = FieldResult {
            field: label.to_string(),
            shows: say(got.0, got.1),
            already: false,
            dismissed: Vec::new(),
        };
        Ok((result, last, Some(e.r#ref)))
    }

    async fn set_choose(
        &mut self,
        s: &mut Session,
        f: &SetField,
        label: &str,
        e: Element,
        sub: impl Fn(Action) -> ActParams,
    ) -> Result<Done, Error> {
        let want = match f.value.as_str() {
            "on" => true,
            "off" => false,
            other => {
                return Err(Error::NotSet {
                    detail: format!(
                        "{label} is a {}: its value is `on` to choose it, not {}",
                        e.role.name(),
                        quote(other)
                    ),
                });
            }
        };
        let chosen = |e: &Element| {
            e.state
                .intersects(ElementState::SELECTED | ElementState::CHECKED)
        };
        if chosen(&e) == want {
            let result = FieldResult {
                field: label.to_string(),
                shows: on_off(want).into(),
                already: true,
                dismissed: Vec::new(),
            };
            return Ok((result, None, Some(e.r#ref)));
        }
        if !want {
            return Err(Error::NotSet {
                detail: format!(
                    "{label} is a {} and is not turned off: choose another one beside it with `on`",
                    e.role.name()
                ),
            });
        }
        let tapped = Box::pin(self.act_now(
            s,
            sub(Action::Tap {
                target: Target::Ref { r#ref: e.r#ref },
                count: None,
                long: None,
                select: None,
            }),
        ))
        .await?;
        let now = self.set_read(s).await?;
        match now.index_of(e.r#ref).map(|i| chosen(&now.elements[i])) {
            Some(true) => {}
            Some(false) => {
                return Err(Error::NotSet {
                    detail: format!("{label} is still not chosen after it was tapped"),
                });
            }
            None => {
                return Err(Error::NotSet {
                    detail: format!("{label} left the screen when it was tapped"),
                });
            }
        }
        let result = FieldResult {
            field: label.to_string(),
            shows: "on".into(),
            already: false,
            dismissed: Vec::new(),
        };
        Ok((result, Some(tapped), Some(e.r#ref)))
    }

    async fn read_back(
        &mut self,
        s: &mut Session,
        f: &SetField,
        e: &Element,
    ) -> Result<Option<String>, Error> {
        let now = self.set_read(s).await?;
        // React Native's Picker is a new element with a new ref after an option is chosen, the same Spinner at the same
        // place (0.88 on API 37).
        let same = |n: &Element| n.role == e.role && n.bounds == e.bounds;
        let i = match now.index_of(e.r#ref).or_else(|| {
            let mut alike = (0..now.elements.len()).filter(|&j| same(&now.elements[j]));
            alike.next().filter(|_| alike.next().is_none())
        }) {
            Some(i) => i,
            None => match s.resolve_read(&f.field, &now).ok().and_then(|r| r.element) {
                Some(found) => {
                    let found = field_of(&now, found);
                    now.index_of(found.r#ref).ok_or_else(unreachable_state)?
                }
                None => return Ok(None),
            },
        };
        let asked = match &f.field {
            Target::Text { text, .. } => Some(text.as_str()),
            _ => None,
        };
        Ok(check::read(&now, i, asked).ok().and_then(|r| r.value))
    }

    async fn set_dropdown(
        &mut self,
        s: &mut Session,
        f: &SetField,
        label: &str,
        e: Element,
        sub: impl Fn(Action) -> ActParams,
    ) -> Result<Done, Error> {
        let held = self.read_back(s, f, &e).await?;
        let same = |shown: &str| {
            check::Reading {
                name: String::new(),
                value: Some(shown.to_string()),
                cut: false,
                whole: None,
            }
            .equals(&f.value)
        };
        if let Some(shown) = held.as_deref().filter(|shown| same(shown)) {
            let result = FieldResult {
                field: label.to_string(),
                shows: shows(shown),
                already: true,
                dismissed: Vec::new(),
            };
            return Ok((result, None, Some(e.r#ref)));
        }
        let tap = |r: Ref| {
            sub(Action::Tap {
                target: Target::Ref { r#ref: r },
                count: None,
                long: None,
                select: None,
            })
        };
        Box::pin(self.act_now(s, tap(e.r#ref))).await?;
        let now = self.set_read(s).await?;
        let option = s
            .resolve(
                &Target::Text {
                    text: f.value.clone(),
                    role: None,
                },
                &now,
            )?
            .element
            .ok_or_else(unreachable_state)?;
        let chosen = Box::pin(self.act_now(s, tap(option.r#ref))).await?;
        match self.read_back(s, f, &e).await? {
            Some(shown) if same(&shown) => {
                let result = FieldResult {
                    field: label.to_string(),
                    shows: shows(&shown),
                    already: false,
                    dismissed: Vec::new(),
                };
                Ok((result, Some(chosen), Some(e.r#ref)))
            }
            Some(shown) => Err(Error::NotSet {
                detail: format!(
                    "{label} shows {} after {} was chosen",
                    quote(&shown),
                    quote(&f.value)
                ),
            }),
            None => Err(Error::NotSet {
                detail: format!(
                    "{label} left the screen or shows no value after {} was chosen",
                    quote(&f.value)
                ),
            }),
        }
    }

    async fn set_picker(
        &mut self,
        s: &mut Session,
        f: &SetField,
        label: &str,
        e: Element,
        want: Want,
        sub: impl Fn(Action) -> ActParams,
    ) -> Result<Done, Error> {
        let names = self.device()?.calendar_names(None).await.ok().flatten();
        let mut held = self.read_back(s, f, &e).await?;
        if held.is_none()
            && let Some(names) = names.as_ref()
        {
            let now = self.set_read(s).await?;
            held = wheels_show(&now, e.bounds, names);
        }
        if let Some(shown) = held
            .as_deref()
            .filter(|shown| picker_shows(want, shown, names.as_ref()) == Some(true))
        {
            let result = FieldResult {
                field: label.to_string(),
                shows: shows(shown),
                already: true,
                dismissed: Vec::new(),
            };
            return Ok((result, None, Some(e.r#ref)));
        }
        let picked = Box::pin(self.act_now(
            s,
            sub(Action::Tap {
                target: Target::Ref { r#ref: e.r#ref },
                count: None,
                long: None,
                select: Some(f.value.clone()),
            }),
        ))
        .await?;
        let after = self.read_back(s, f, &e).await?;
        if let Some(shown) = after
            .as_deref()
            .filter(|shown| picker_shows(want, shown, names.as_ref()) == Some(false))
        {
            return Err(Error::NotSet {
                detail: format!(
                    "{label} shows {} after the picker was set to {want}",
                    quote(shown)
                ),
            });
        }
        let result = FieldResult {
            field: label.to_string(),
            shows: shows(&after.unwrap_or_else(|| want.to_string())),
            already: false,
            dismissed: Vec::new(),
        };
        Ok((result, Some(picked), Some(e.r#ref)))
    }
}

#[cfg(test)]
mod tests {
    use phonedriver_core::geometry::Scale;
    use phonedriver_core::prune::prune;
    use phonedriver_core::raw::RawTree;
    use phonedriver_core::refs::RefTable;
    use phonedriver_core::render::Header;

    use super::*;

    fn form(json: &str) -> Rendered {
        let tree = RawTree::from_android_json(json, Scale { density: 2.625 }).unwrap();
        let nodes = prune(&tree);
        let refs = RefTable::default().assign(&tree, &nodes);
        Rendered::build(nodes, &refs, Header::default())
    }

    fn named<'a>(now: &'a Rendered, label: &str) -> &'a Element {
        now.elements
            .iter()
            .find(|e| e.label.as_deref() == Some(label))
            .unwrap()
    }

    /// D279, from the testbeds' Form screens on the API 37 emulator.
    #[test]
    fn a_label_that_takes_no_touch_stands_for_the_control_beside_it() {
        let rn = form(include_str!(
            "../../../../core/tests/fixtures/android/rn_form.json"
        ));
        let beside = |now: &Rendered, label: &str| {
            control_beside(now, named(now, label)).map(|c| (c.role, c.id))
        };
        assert_eq!(
            beside(&rn, "Notifications"),
            Some((Role::Switch, Some("notify".into())))
        );
        assert_eq!(
            beside(&rn, "Volume 3"),
            Some((Role::Slider, Some("volume".into())))
        );
        assert_eq!(
            beside(&rn, "Fruit"),
            Some((Role::Menu, Some("fruit".into())))
        );
        assert_eq!(beside(&rn, "Form"), None);
        assert_eq!(beside(&rn, "Accept terms"), None);

        let flutter = form(include_str!(
            "../../../../core/tests/fixtures/android/flutter_form.json"
        ));
        let slider = control_beside(&flutter, named(&flutter, "Volume 3")).unwrap();
        assert_eq!(slider.role, Role::Slider);
        assert_eq!(reading(&slider), Some((30.0, true)));
        assert!(slider.bounds.w < 2.0 * slider.bounds.h);
        assert_eq!(beside(&flutter, "Form"), None);
    }
}
