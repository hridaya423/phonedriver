//! `set`: put each field of a form in the state its value names, and read each back (decision D147).

use super::pick::{WHEEL_STOP_WAIT, Want, eased, shows as picker_shows, wheels_show};
use super::*;
use crate::daemon::check;
use crate::wire::{FieldResult, SetField, SetStop};
use phonedriver_core::device::FillField;
use phonedriver_core::personas::{self, Persona};

const DEAD_ZONE: f32 = 12.0;

/// The longest drag a correction of a slider makes: an eased drag of 321 points moved the iOS 26 slider not at all
/// and one of 214 moved it 51% (iPhone 17 Simulator).
const SLIDE_MAX: f32 = 200.0;

const LEFT_SHOWN: usize = 5;

/// Whether a `set` of more than one field may prove each native control's new state from its own fresh reads, instead
/// of settling after every tap and then reading the state back: an experiment, off unless the environment asks for it
/// with `PHONEDRIVER_SET_EARLY_TOGGLES=1`. Off, every reply is the one `set` gave before it existed.
fn proving_toggles() -> bool {
    std::env::var("PHONEDRIVER_SET_EARLY_TOGGLES").is_ok_and(|asked| asked != "0")
}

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

type Done = (
    FieldResult,
    Option<ActionResult>,
    Option<Ref>,
    Option<Rendered>,
);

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

/// What a dropdown or picker shows on an observation already in hand. React Native's Picker is a new element with a
/// new ref after an option is chosen, the same Spinner at the same place (0.88 on API 37), so an element that left the
/// screen is looked for by that place, then by the field's own name.
fn read_back_on(
    s: &Session,
    f: &SetField,
    e: &Element,
    now: &Rendered,
) -> Result<Option<String>, Error> {
    let same = |n: &Element| n.role == e.role && n.bounds == e.bounds;
    let i = match now.index_of(e.r#ref).or_else(|| {
        let mut alike = (0..now.elements.len()).filter(|&j| same(&now.elements[j]));
        alike.next().filter(|_| alike.next().is_none())
    }) {
        Some(i) => i,
        None => match s.resolve_read(&f.field, now).ok().and_then(|r| r.element) {
            Some(found) => {
                let found = field_of(now, found);
                now.index_of(found.r#ref).ok_or_else(unreachable_state)?
            }
            None => return Ok(None),
        },
    };
    let asked = match &f.field {
        Target::Text { text, .. } => Some(text.as_str()),
        _ => None,
    };
    Ok(check::read(now, i, asked).ok().and_then(|r| r.value))
}

/// One field of a `set` that one agent request can write: the node it was read as, the text for it, and the name a
/// reply calls it by.
struct Writable {
    field: FillField,
    label: String,
    r#ref: Ref,
}

/// What the one request and its read wrote of a `set`'s leading fields: their results, the refs they were written at,
/// and the action the reply is made from.
struct Written {
    done: Vec<FieldResult>,
    refs: Vec<Ref>,
    last: ActionResult,
}

/// Whether a window of `tree` is drawn over `e`, as the device refuses a field the keyboard, a dialog or the shade is
/// over: one with a higher layer that meets it, in a tree read as the screen `e` was read on (decision D1357).
fn covered_field(s: &Session, tree: &RawTree, e: &Element) -> bool {
    let own = s.refs.window_of(e.r#ref);
    let layer = own.and_then(|id| tree.windows.iter().find(|w| w.id == id).map(|w| w.layer));
    let Some((own, layer)) = own.zip(layer) else {
        return true;
    };
    tree.windows
        .iter()
        .any(|w| w.id != own && w.layer > layer && w.bounds.clip(e.bounds).is_some())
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
        let mut seen: Option<Rendered> = None;
        let (fields, called, left) = match persona.as_deref() {
            Some(wanted) => {
                let persona = personas::get(wanted).ok_or_else(|| Error::Refused {
                    detail: unknown_persona(wanted),
                })?;
                let now = self.set_read(s).await?;
                let (plan, left) = persona_plan(s, &now, persona, fields)?;
                let (fields, called): (Vec<SetField>, Vec<String>) = plan.into_iter().unzip();
                seen = Some(now);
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
        // A tap whose effect a field reads for itself is sent without a settle, and the screen and settle the reply
        // is made from are read once at the end, where that tap began: a `set` of several fields pays for one settle
        // and not one each.
        let settled_before = self.unobserved;
        let prove = fields.len() > 1 && proving_toggles();
        let mut first = 0;
        if let Some(written) =
            Box::pin(self.fill_run(s, &p, &fields, &called, &orders, &mut seen)).await?
        {
            first = written.done.len();
            done.extend(written.done);
            set_refs.extend(written.refs);
            last = Some(written.last);
        }
        for (i, f) in fields.iter().enumerate().skip(first) {
            let attempt = match self.may_go_on() {
                Ok(()) => {
                    Box::pin(self.set_field(s, &p, f, called[i].clone(), seen.take(), prove)).await
                }
                Err(e) => Err(e),
            };
            match attempt {
                Ok((mut field, acted, at, ended)) => {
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
                        seen = None;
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
                    } else {
                        seen = ended;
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
        // The one settle of a `set` that proved its fields: it starts where the last tap sent without one did, so the
        // reply's screen is read after that input as any tap's is, and the diff is the whole set's (D640, D127). An app
        // that stopped answering is not read again (D682).
        if self.stuck.is_none()
            && let Some(started) = self
                .unobserved
                .filter(|started| Some(*started) != settled_before)
        {
            let mut cfg = Config::action();
            if let Some(t) = p.timeout_ms {
                cfg.timeout = Duration::from_millis(t);
            }
            if let Some(t) = p.expect_change_ms {
                cfg.expect_change = Some(Duration::from_millis(t));
            } else if self.cold_until.is_some_and(|t| self.now() < t) {
                cfg.expect_change = Some(COLD_CHANGE_WAIT);
            }
            let t = Instant::now();
            last = Some(
                Box::pin(self.finish(s, true, cfg, started, String::new(), None, None)).await?,
            );
            self.lap("settle_once", t);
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

    /// Writes the leading run of native text fields of a `set` in one agent request, and checks every one of them on
    /// the screen that request is settled with: a field set one by one costs a read, a tap, a wait for focus, a write
    /// and a settle of its own. `None` says nothing was written and nothing was sent, and `seen` is left holding the
    /// read this call made — a field the agent refuses, or whose text does not read back, is set the way it always has,
    /// as is every field after it (decision D1357).
    async fn fill_run(
        &mut self,
        s: &mut Session,
        p: &ActParams,
        fields: &[SetField],
        called: &[String],
        orders: &Standing,
        seen: &mut Option<Rendered>,
    ) -> Result<Option<Written>, Error> {
        if fields.len() < 2 || !orders.orders.is_empty() || p.secret_field_only {
            return Ok(None);
        }
        let plan = match seen.take() {
            Some(now) => now,
            None => self.set_read(s).await?,
        };
        let Some(tree) = self.read_tree() else {
            *seen = Some(plan);
            return Ok(None);
        };
        let Some((app, run)) = self.writable(s, p, &plan, &tree, fields, called) else {
            *seen = Some(plan);
            return Ok(None);
        };
        // The guards a `type` keeps for one field, kept for the run: the screen is awake and unlocked, nothing outside
        // the aim took it since the read, and the aim is the one the device's own request is checked against. A guard
        // that refuses here wrote nothing, so the fields go the way they always have, which is where that refusal is
        // worded. The approval guard was asked before the run was taken (`writable`), and the app scope is the
        // device's own (`fill`).
        if self.may_go_on().is_err()
            || self.prepare(&p.action).await.is_err()
            || self.still_aimed(s, &[], None, false).await.is_err()
        {
            *seen = Some(plan);
            return Ok(None);
        }
        let writing: Vec<FillField> = run.iter().map(|w| w.field.clone()).collect();
        let started = self.begin_action();
        let device = self.device()?;
        // A device that cannot write a node where it is, or whose request failed, has written nothing this call can
        // rely on: every field is set the way it always has, which is also where that reason is worded.
        let Ok(filled) = self.watching(device.fill(&app, &writing)).await else {
            *seen = Some(plan);
            return Ok(None);
        };
        if filled.set == 0 {
            *seen = Some(plan);
            return Ok(None);
        }
        let mut cfg = Config::action();
        if let Some(t) = p.timeout_ms {
            cfg.timeout = Duration::from_millis(t);
        }
        if let Some(t) = p.expect_change_ms {
            cfg.expect_change = Some(Duration::from_millis(t));
        } else if self.cold_until.is_some_and(|t| self.now() < t) {
            cfg.expect_change = Some(COLD_CHANGE_WAIT);
        }
        self.before = Some(tree);
        let last = Box::pin(self.finish(s, true, cfg, started, String::new(), None, None)).await?;
        let shown = s.last.as_ref().ok_or_else(unreachable_state)?;
        let mut done = Vec::new();
        let mut refs = Vec::new();
        for (w, f) in run.iter().zip(fields).take(filled.set) {
            let verify = Verify {
                field: Some(w.r#ref),
                expect: Expect::Exactly(f.value.clone()),
                secure: false,
                mode: None,
                submitted: false,
                app: Some(app.0.clone()),
            };
            if verify.check(shown, false) != Verdict::Landed {
                break;
            }
            let held = verify.view(shown).value.unwrap_or_default();
            done.push(FieldResult {
                field: w.label.clone(),
                shows: shows(&held),
                already: false,
                dismissed: Vec::new(),
            });
            refs.push(w.r#ref);
        }
        Ok(Some(Written { done, refs, last }))
    }

    /// The longest leading run of `fields` that one request can write on the screen `now`, read as `tree` in `app`:
    /// each is a native text field of the app in front, enabled, not a password, not a search field, not in a web page,
    /// clear of any window drawn over it, with its own identity in the read, holding something other than its value
    /// already, and none of them would make the approval guard ask (decisions D27, D1328, D1357). Fewer than two is no
    /// run.
    fn writable(
        &self,
        s: &Session,
        p: &ActParams,
        now: &Rendered,
        tree: &RawTree,
        fields: &[SetField],
        called: &[String],
    ) -> Option<(AppId, Vec<Writable>)> {
        let app = AppId(now.header.app.as_ref()?.id.clone());
        let mut run = Vec::new();
        for (f, label) in fields.iter().zip(called) {
            match self.writable_field(s, p, now, tree, f, label) {
                Some(w) => run.push(w),
                None => break,
            }
        }
        (run.len() > 1).then_some((app, run))
    }

    fn writable_field(
        &self,
        s: &Session,
        p: &ActParams,
        now: &Rendered,
        tree: &RawTree,
        f: &SetField,
        label: &str,
    ) -> Option<Writable> {
        if f.secret {
            return None;
        }
        let found = match s.resolve_read(&f.field, now) {
            Err(Error::Ambiguous { .. }) => s.resolve_field(&f.field, now),
            other => other,
        };
        let element = found.ok()?.element?;
        let Way::Text(e) = self.way(s, now, element, &f.value, label).ok()? else {
            return None;
        };
        if !e.state.contains(ElementState::ENABLED)
            || is_secure(&e)
            || e.role == Role::SearchField
            || e.value_read().unwrap_or_default() == f.value
            || !takes_text(Some(now), Some(e.r#ref))
            || covered_field(s, tree, &e)
        {
            return None;
        }
        if p.approval != Some(Approval::Autonomous) {
            let i = now.index_of(e.r#ref)?;
            if guard::receiver(now, &e, &p.ask).is_some()
                || guard::lying_over(now, i, e.bounds.center(), &p.ask).is_some()
            {
                return None;
            }
        }
        let node = s.refs.checked_node(now, tree, e.r#ref).ok()?.clone();
        Some(Writable {
            field: FillField {
                node,
                text: f.value.clone(),
                sensitive: false,
            },
            label: label.to_string(),
            r#ref: e.r#ref,
        })
    }

    /// The tree this call's last read drew, when no window event has been heard since it began: a tree read before a
    /// window changed is no tree to name a node in (decisions D635, D640).
    fn read_tree(&self) -> Option<RawTree> {
        let seen = self.front_seen.lock().unwrap_or_else(|e| e.into_inner());
        seen.as_ref()
            .and_then(|seen| seen.held(self.windows_heard))
            .cloned()
    }

    async fn set_field(
        &mut self,
        s: &mut Session,
        p: &ActParams,
        f: &SetField,
        label: String,
        seen: Option<Rendered>,
        prove: bool,
    ) -> Result<Done, Error> {
        let mut cfg = Config::action();
        if let Some(t) = p.timeout_ms {
            cfg.timeout = Duration::from_millis(t);
        }
        // How long a first change is waited for, as `act_once` sets it for this action: the caller's own window, a
        // wider one right after an app started, or the settle's (D258, D319).
        let first_change = p
            .expect_change_ms
            .map(Duration::from_millis)
            .or_else(|| {
                self.cold_until
                    .filter(|t| self.now() < *t)
                    .map(|_| COLD_CHANGE_WAIT)
            })
            .unwrap_or_else(|| Config::action().expect_change.unwrap_or_default());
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
            until_checked: None,
        };
        let now = match seen.filter(|_| self.stuck.is_none()) {
            Some(now) => now,
            None => self.set_read(s).await?,
        };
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
        let (field, acted, at, ended) = match self.way(s, &now, element, &f.value, &label)? {
            Way::Text(field) => {
                let target = Target::Ref { r#ref: field.r#ref };
                Box::pin(self.set_text(s, f, &label, Some(field), &target, sub)).await
            }
            Way::Toggle(e) => {
                Box::pin(self.set_toggle(s, &now, f, &label, e, sub, prove, first_change)).await
            }
            Way::Slider(e) => Box::pin(self.set_slider(s, f, &label, e, sub)).await,
            Way::Choose(e) => Box::pin(self.set_choose(s, f, &label, e, sub)).await,
            Way::Dropdown(e) => Box::pin(self.set_dropdown(s, f, &label, e, &now, sub)).await,
            Way::Picker(e, want) => {
                Box::pin(self.set_picker(s, f, &label, e, want, &now, sub)).await
            }
        }?;
        let ended = match acted.is_none() {
            true => Some(now),
            false => ended,
        };
        Ok((field, acted, at, ended))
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
            return Ok((result, None, field.map(|e| e.r#ref), None));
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
        Ok((result, Some(typed), at, None))
    }

    #[allow(clippy::too_many_arguments)]
    async fn set_toggle(
        &mut self,
        s: &mut Session,
        seen: &Rendered,
        f: &SetField,
        label: &str,
        e: Element,
        sub: impl Fn(Action) -> ActParams,
        prove: bool,
        first_change: Duration,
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
            return Ok((result, None, Some(e.r#ref), None));
        }
        if e.role == Role::Radio && !want {
            return Err(Error::NotSet {
                detail: format!(
                    "{label} is a radio button, and a radio button is not turned off: set another one in its group to `on`"
                ),
            });
        }
        // The state this one tap should give the control, taken from the screen it is aimed on: a named switch, check
        // box or unchecked radio in the app's own tree, which keeps its place (D379).
        let press = Press::of(Some(seen), Some(&e), 1, false, true);
        let proving = prove && press.is_some();
        let tap = |settle: bool| {
            let mut tapped = sub(Action::Tap {
                target: Target::Ref { r#ref: e.r#ref },
                count: None,
                long: None,
                select: None,
            });
            tapped.settle = settle;
            tapped
        };
        let tapped = Box::pin(self.act_now(s, tap(!proving))).await?;
        // What the tap gave the control, read from the screen the tap left: two fresh reads that still hold the
        // control in that state where `set` proves each field for itself. The read-back below says what the screen
        // holds when those reads cannot, and is the read-back every `set` made before this path existed: a state that
        // went back after it showed is still caught by it.
        let proved = match &press {
            Some(press) if proving => Box::pin(self.proven_toggle(s, press, first_change)).await?,
            _ => None,
        };
        let (on, now) = match proved {
            Some(now) => (Some(want), Some(now)),
            None => {
                let now = self.set_read(s).await?;
                let on = now
                    .index_of(e.r#ref)
                    .map(|i| now.elements[i].state.contains(ElementState::CHECKED));
                (on, Some(now))
            }
        };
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
        // A screen read to prove a state is the screen the tap left, and may still be mid-change: the field after this
        // one takes its own read, as it does when it cannot resolve the next target on the screen a write left.
        let ended = match proving {
            true => None,
            false => now,
        };
        Ok((result, Some(tapped), Some(e.r#ref), ended))
    }

    /// The screen that proves a tap on a native control gave it the state it was for: two reads in a row, `TREE_STEP`
    /// apart, that still hold the same control, in the same place, in that state.
    ///
    /// `None` when the screen cannot say — the control left the screen or moved, an element the app recycled took its
    /// ref, a dialog that was not there before came up, the state went back, or it had not shown by `CONFIRM_WAIT` —
    /// and the ordinary read-back then says what the screen holds. Nothing is read from here that is taken for a
    /// confirmation, nothing is sent from here, and no input is ever sent twice: a tap that shows nothing is a tap
    /// that changed nothing as far as this reply goes.
    async fn proven_toggle(
        &mut self,
        s: &mut Session,
        press: &Press,
        first_change: Duration,
    ) -> Result<Option<Rendered>, Error> {
        let started = Instant::now();
        let mut agreed = false;
        let mut stopped_answering = None;
        // An app that stops answering while its screen is read is not read: a read of it does not return (D682).
        let mut hung = Box::pin(self.until_unanswering(self.working_on.as_deref()));
        let proved = loop {
            self.may_go_on()?;
            let now = tokio::select! {
                biased;
                heard = &mut hung => {
                    stopped_answering = Some(heard);
                    break None;
                }
                read = self.set_read(s) => read?,
            };
            match press.witnessed(&now) {
                Some(true) if agreed => break Some(now),
                Some(true) => agreed = true,
                // The state the tap was for has not shown yet: the tap is given the window a settle gives a first
                // change, and the read after this one may hold it.
                Some(false) if started.elapsed() < first_change => agreed = false,
                _ => break None,
            }
            // The cap is the caller's own first-change window when it is wider than a tap's, so a `set` given more
            // time for a slow screen is not refused where a settle would have waited (D319).
            if started.elapsed() >= CONFIRM_WAIT.max(first_change) {
                break None;
            }
            tokio::time::sleep(TREE_STEP).await;
        };
        let Some((app, what)) = stopped_answering else {
            return Ok(proved);
        };
        s.unsure = true;
        let heard = Crashed {
            app,
            what,
            not_responding: true,
            earlier: false,
        };
        self.stuck = Some(heard.clone());
        Err(faults::left_unread(&heard))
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
            return Ok((result, None, Some(e.r#ref), None));
        }
        let mut probed = None;
        let mut shown = shown;
        let mut end: Option<Rendered> = None;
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
                return Ok((result, Some(moved), Some(e.r#ref), Some(now)));
            }
            shown = after;
            probed = Some(moved);
            end = Some(now);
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
        let slide = async |this: &mut Actor,
                           s: &mut Session,
                           to: f32,
                           at: &mut f32,
                           end: &mut Option<Rendered>| {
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
                    *end = Some(now);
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
                let (_, (low, _)) = slide(self, s, left + 1.0, &mut at, &mut end).await?;
                let (moved, (high, _)) =
                    slide(self, s, left + width - 1.0, &mut at, &mut end).await?;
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
                let (_, read) = slide(self, s, back, &mut at, &mut end).await?;
                got = read;
                to_now = toward(at, want - got.0, gain, zone).clamp(left + 1.0, left + width - 1.0);
            }
            let (from, before) = (at, got.0);
            let (moved, read) = slide(self, s, to_now, &mut at, &mut end).await?;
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
                let again = now
                    .index_of(e.r#ref)
                    .and_then(|i| reading(&now.elements[i]));
                end = Some(now);
                match again {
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
        Ok((result, last, Some(e.r#ref), end))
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
            return Ok((result, None, Some(e.r#ref), None));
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
        Ok((result, Some(tapped), Some(e.r#ref), Some(now)))
    }

    async fn read_back(
        &mut self,
        s: &mut Session,
        f: &SetField,
        e: &Element,
    ) -> Result<(Option<String>, Rendered), Error> {
        let now = self.set_read(s).await?;
        let held = read_back_on(s, f, e, &now)?;
        Ok((held, now))
    }

    async fn set_dropdown(
        &mut self,
        s: &mut Session,
        f: &SetField,
        label: &str,
        e: Element,
        seen: &Rendered,
        sub: impl Fn(Action) -> ActParams,
    ) -> Result<Done, Error> {
        let held = read_back_on(s, f, &e, seen)?;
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
            return Ok((result, None, Some(e.r#ref), None));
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
        let (held, now) = self.read_back(s, f, &e).await?;
        match held {
            Some(shown) if same(&shown) => {
                let result = FieldResult {
                    field: label.to_string(),
                    shows: shows(&shown),
                    already: false,
                    dismissed: Vec::new(),
                };
                Ok((result, Some(chosen), Some(e.r#ref), Some(now)))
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

    #[allow(clippy::too_many_arguments)]
    async fn set_picker(
        &mut self,
        s: &mut Session,
        f: &SetField,
        label: &str,
        e: Element,
        want: Want,
        seen: &Rendered,
        sub: impl Fn(Action) -> ActParams,
    ) -> Result<Done, Error> {
        let names = self.device()?.calendar_names(None).await.ok().flatten();
        let mut held = read_back_on(s, f, &e, seen)?;
        if held.is_none()
            && let Some(names) = names.as_ref()
        {
            held = wheels_show(seen, e.bounds, names);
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
            return Ok((result, None, Some(e.r#ref), None));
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
        let (after, now) = self.read_back(s, f, &e).await?;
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
        Ok((result, Some(picked), Some(e.r#ref), Some(now)))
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
