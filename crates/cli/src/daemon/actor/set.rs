//! `set`: put each field of a form in the state its value names, and read each back (decision D147).

use super::*;
use crate::wire::{FieldResult, SetField, SetStop};

pub fn refusal(fields: &[SetField]) -> Option<String> {
    if fields.is_empty() {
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
}

impl Actor {
    pub(super) async fn set(
        &mut self,
        s: &mut Session,
        p: ActParams,
        fields: Vec<SetField>,
    ) -> Result<ActionResult, Error> {
        let baseline = s.last.clone();
        let mut done: Vec<FieldResult> = Vec::new();
        let mut last: Option<ActionResult> = None;
        let mut set_refs = Vec::new();
        let mut stopped = None;
        for (i, f) in fields.iter().enumerate() {
            match self.set_field(s, &p, f).await {
                Ok((field, acted, at)) => {
                    done.push(field);
                    set_refs.extend(at);
                    if let Some(acted) = acted {
                        last = Some(acted);
                    }
                }
                Err(e @ Error::DeviceGone { .. }) => return Err(e),
                Err(e) => {
                    stopped = Some(StepFailure {
                        step: i + 1,
                        error: e.to_rpc(),
                        set: Some(SetStop {
                            done: done.clone(),
                            field: name(&f.field),
                            not_tried: fields[i + 1..].iter().map(|f| name(&f.field)).collect(),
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
        result.summary = match &stopped {
            Some(_) => format!(
                "set {} of {}",
                done.len(),
                plural(fields.len() as u64, "field")
            ),
            None if already > 0 => format!(
                "set {} · {already} already",
                plural(fields.len() as u64, "field")
            ),
            None => format!("set {}", plural(fields.len() as u64, "field")),
        };
        result.fields = if stopped.is_none() { done } else { Vec::new() };
        result.stopped = stopped;
        Ok(result)
    }

    async fn set_field(
        &mut self,
        s: &mut Session,
        p: &ActParams,
        f: &SetField,
    ) -> Result<Done, Error> {
        let label = name(&f.field);
        let mut cfg = Config::action();
        if let Some(t) = p.timeout_ms {
            cfg.timeout = Duration::from_millis(t);
        }
        let sub = |action: Action| ActParams {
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
        };
        let now = self.fresh(s).await?;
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
                (Ok(r), self.fresh(s).await?)
            }
            other => (other, now),
        };
        if gone {
            return self.set_text(s, f, &label, None, &f.field, sub).await;
        }
        let element = found?.element.ok_or_else(unreachable_state)?;
        match self.way(s, &now, element, &f.value, &label)? {
            Way::Text(field) => {
                let target = Target::Ref { r#ref: field.r#ref };
                self.set_text(s, f, &label, Some(field), &target, sub).await
            }
            Way::Toggle(e) => self.set_toggle(s, f, &label, e, sub).await,
        }
    }

    fn way(
        &self,
        _s: &Session,
        now: &Rendered,
        e: Element,
        _value: &str,
        label: &str,
    ) -> Result<Way, Error> {
        if e.role.is_text_entry() {
            return Ok(Way::Text(e));
        }
        if let Some(inner) = text_entry_within(now, e.r#ref) {
            return Ok(Way::Text(inner));
        }
        if e.state.contains(ElementState::CHECKABLE)
            || matches!(e.role, Role::Switch | Role::Checkbox | Role::Radio)
        {
            return Ok(Way::Toggle(e));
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
            .and_then(|e| e.value.clone().or(Some(String::new())))
            .filter(|held| *held == f.value)
        {
            let result = FieldResult {
                field: label.to_string(),
                shows: shows(&held),
                already: true,
            };
            return Ok((result, None, field.map(|e| e.r#ref)));
        }
        let typed = self
            .act_now(
                s,
                sub(Action::Type {
                    text: f.value.clone(),
                    into: Some(into.clone()),
                    mode: None,
                    secret: f.secret,
                    submit: false,
                    append: false,
                }),
            )
            .await?;
        if typed.verified == Some(false) {
            let (seen, hint) = typed
                .unverified
                .as_ref()
                .map(|u| (u.shows.clone(), u.hint.clone()))
                .unwrap_or_default();
            return Err(Error::NotSet {
                detail: format!("{label} shows {seen} after the text was typed into it; {hint}"),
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
        if e.role == Role::Radio && !want {
            return Err(Error::NotSet {
                detail: format!(
                    "{label} is a radio button, and a radio button is not turned off: set another one in its group to `on`"
                ),
            });
        }
        if e.state.contains(ElementState::CHECKED) == want {
            let result = FieldResult {
                field: label.to_string(),
                shows: on_off(want).into(),
                already: true,
            };
            return Ok((result, None, Some(e.r#ref)));
        }
        let tapped = self
            .act_now(
                s,
                sub(Action::Tap {
                    target: Target::Ref { r#ref: e.r#ref },
                    count: None,
                    long: None,
                    select: None,
                }),
            )
            .await?;
        let now = self.fresh(s).await?;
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
        };
        Ok((result, Some(tapped), Some(e.r#ref)))
    }
}
