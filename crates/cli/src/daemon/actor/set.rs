//! `set`: put each field of a form in the state its value names, and read each back (decision D147).

use super::pick::{WHEEL_STOP_WAIT, Want, eased, shows as picker_shows, wheels_show};
use super::*;
use crate::daemon::check;
use crate::wire::{FieldResult, SetField, SetStop};
use phonedriver_core::device::{FillField, LONG_ERASE};
use phonedriver_core::personas::{self, Persona};

const DEAD_ZONE: f32 = 12.0;

/// The longest drag a correction of a slider makes: an eased drag of 321 points moved the iOS 26 slider not at all
/// and one of 214 moved it 51% (iPhone 17 Simulator).
const SLIDE_MAX: f32 = 200.0;
// A web page's list of choices closes a moment after one is tapped (WebView 125).
const CLOSING: usize = 4;
const CLOSING_POLL: Duration = Duration::from_millis(200);

const LEFT_SHOWN: usize = 5;
/// The most screens of a list of choices a `set` goes through.
const LONG_LIST: u32 = 40;

pub fn refusal(fields: &[SetField], persona: Option<&str>) -> Option<String> {
    if let Some(name) = persona.filter(|name| personas::get(name).is_none()) {
        return Some(unknown_persona(name));
    }
    if fields.is_empty() && persona.is_none() {
        return Some("a set needs at least one field".into());
    }
    None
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
                    rows: false,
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
    Most,
    Least,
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

/// What the slider at `i` is at. A web page's says nothing itself (WebView 125): the page shows its number in the text
/// before it (`Volume 17 %`), whose own number is kept up to date where the slider's label is not.
fn slider_at(now: &Rendered, i: usize) -> Option<(f32, bool)> {
    const NEAR: usize = 6;
    let slider = &now.elements[i];
    let one_number = |e: &Element| {
        let words = e.label.as_deref()?.split_whitespace();
        let mut numbers = words.filter_map(|w| w.trim_end_matches('%').parse::<f32>().ok());
        numbers.next().filter(|_| numbers.next().is_none())
    };
    reading(slider).or_else(|| {
        (i.saturating_sub(NEAR)..i)
            .rev()
            .map(|j| &now.elements[j])
            .take_while(|e| e.role == Role::Text)
            .find_map(one_number)
            .or_else(|| one_number(slider))
            .map(|v| (v, false))
    })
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
    let i = now.index_of(label.r#ref)?;
    let j = check::beside_of(now, i, control, control).or_else(|| {
        // Material's helper text: `hour` under the field it names.
        let l = label.bounds;
        (0..now.elements.len())
            .filter(|&j| now.parents[j] == now.parents[i])
            .filter(|&j| now.elements[j].role.is_text_entry())
            .find(|&j| {
                let b = now.elements[j].bounds;
                (0.0..=l.h).contains(&(l.y - b.y - b.h)) && b.x < l.x + l.w && l.x < b.x + b.w
            })
    });
    let j = j.or_else(|| {
        // Material's outlined box has its name on its top line, and a picker's row under one is a text to tap.
        let l = label.bounds;
        (0..now.elements.len()).find(|&j| {
            let (e, b) = (&now.elements[j], now.elements[j].bounds);
            j != i
                && (e.role.is_text_entry() || e.actions.contains(Actions::TAP))
                && (l.y..=l.y + l.h * 1.5).contains(&b.y)
                && b.x <= l.x + 1.0
                && l.x + l.w <= b.x + b.w + 1.0
        })
    })?;
    Some(now.elements[j].clone())
}

/// The one switch or box on the row of `row`, which names it.
fn switch_on_row(now: &Rendered, row: &Element) -> Option<Element> {
    let mut on_it = now.elements.iter().filter(|e| {
        matches!(e.role, Role::Switch | Role::Checkbox | Role::Radio)
            && e.r#ref != row.r#ref
            && row.bounds.contains_point(e.bounds.center())
    });
    on_it.next().filter(|_| on_it.next().is_none()).cloned()
}

/// The button with no name laid over a field that shows a time or a date and takes no typing: a tap on the field does
/// nothing, one on the button opens the picker (Compose, MedTimer).
fn opener_of(now: &Rendered, field: &Element, want: Want) -> Option<Element> {
    let shown = field.value.as_deref().or(field.label.as_deref())?;
    if !super::pick::is_such(want, shown) {
        return None;
    }
    let b = field.bounds;
    now.elements
        .iter()
        .find(|e| {
            let o = e.bounds;
            e.role == Role::Button
                && e.label.is_none()
                && e.actions.contains(Actions::TAP)
                && (o.x - b.x).abs() < 2.0
                && (o.w - b.w).abs() < 2.0
                && o.y <= b.y + b.h + 1.0
                && o.y + o.h > b.y
        })
        .cloned()
}

fn is_chosen(now: &Rendered, e: &Element) -> bool {
    let on = |e: &Element| {
        e.state
            .intersects(ElementState::SELECTED | ElementState::CHECKED)
    };
    on(e) || switch_on_row(now, e).is_some_and(|e| on(&e))
}

/// The field a found element stands for: the button inside a row that names it, else the control beside a label.
fn field_of(now: &Rendered, found: Element) -> Element {
    control_within(now, &found)
        .or_else(|| control_beside(now, &found))
        .unwrap_or(found)
}

fn goal(text: &str) -> Option<Goal> {
    const MOST: &[&str] = &["max", "maximum", "largest", "biggest", "highest", "full"];
    const LEAST: &[&str] = &["min", "minimum", "smallest", "lowest"];
    let text = text.trim();
    let said = phonedriver_core::text::fold(text);
    if MOST.contains(&said.as_str()) {
        return Some(Goal::Most);
    }
    if LEAST.contains(&said.as_str()) {
        return Some(Goal::Least);
    }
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

/// The text field a tap brought up: the focused one, or the only one, that was not there before the tap.
fn opened_field(before: &Rendered, now: &Rendered, was: Option<&str>) -> Option<Element> {
    let new: Vec<&Element> = now
        .elements
        .iter()
        .filter(|e| e.role.is_text_entry() && before.index_of(e.r#ref).is_none())
        .collect();
    let focused = new.iter().find(|e| e.state.contains(ElementState::FOCUSED));
    match (focused, new.as_slice()) {
        (Some(e), _) => Some((*e).clone()),
        (None, [one]) => Some((*one).clone()),
        _ => {
            // A form of the whole row: its one field that holds what the row showed.
            let was = was.filter(|was| !was.trim().is_empty())?;
            let mut holds = new
                .iter()
                .filter(|e| e.value_read().is_some_and(|v| v.trim() == was.trim()));
            let one = holds.next().filter(|_| holds.next().is_none());
            one.map(|e| (*e).clone())
        }
    }
}

/// Whether an element holds `name` only among other words of what it shows, as Settings' `Display` does with `Dark
/// theme, font size, brightness`: it leads to such a field at most.
pub(super) fn only_mentions(e: &Element, name: &str) -> bool {
    let name = phonedriver_core::text::fold(name.trim());
    let holds = |t: &Option<String>| {
        t.as_deref()
            .map(|t| phonedriver_core::text::fold(t.trim()))
            .filter(|t| t.contains(&name))
    };
    matches!(e.role, Role::Button | Role::Cell)
        && holds(&e.label).is_none()
        && [&e.value, &e.hint]
            .into_iter()
            .filter_map(holds)
            .any(|shown| shown != name)
}

/// Whether a row puts the chosen option in a sentence of its own: `After 10 minutes of inactivity` for `10 minutes`.
fn says(shown: &str, option: &str) -> bool {
    let words = |t: &str| format!(" {} ", phonedriver_core::text::fold(t.trim()));
    words(shown).contains(&words(option))
}

/// Whether the end of the list `e` stands in cuts it: it is lower than the one of its kind above it. Its name is in
/// sight then and what opens its picker is not (openScale's `Date`, Android 14).
fn cut_short(now: &Rendered, e: &Element) -> bool {
    let end = |b: Rect| b.y + b.h;
    let Some(i) = now.index_of(e.r#ref) else {
        return false;
    };
    let at_the_end = now.ancestors(i).any(|a| {
        let list = &now.elements[a];
        list.actions.contains(Actions::SCROLL_DOWN) && end(e.bounds) >= end(list.bounds) - 1.0
    });
    at_the_end
        && now.elements[..i]
            .iter()
            .rev()
            .find(|o| {
                o.role == e.role
                    && now.parents[now.index_of(o.r#ref).unwrap_or(i)] == now.parents[i]
            })
            .is_some_and(|o| e.bounds.h < 0.8 * o.bounds.h)
}

/// Whether a list to choose from is in front, as a page's `<select>` opens: a small phone has it over the whole screen.
fn chosen_from(now: &Rendered) -> bool {
    now.dialog_in_front() || now.elements.first().is_some_and(|e| e.role == Role::List)
}

fn in_web_page(now: &Rendered, at: Ref) -> bool {
    let up = now.index_of(at);
    std::iter::successors(up, |&i| now.parents[i]).any(|i| now.elements[i].role == Role::WebView)
}

/// The button that takes the choice made in the dialog in front.
pub(super) fn agree(now: &Rendered) -> Option<Ref> {
    now.elements
        .iter()
        .find(|e| affirmative(e) && e.state.contains(ElementState::ENABLED))
        .map(|e| e.r#ref)
}

fn affirmative(e: &Element) -> bool {
    const AGREE: &[&str] = &["ok", "okay", "done", "set", "save", "apply", "select"];
    e.role == Role::Button
        && e.label
            .as_deref()
            .is_some_and(|l| AGREE.contains(&phonedriver_core::text::fold(l.trim()).as_str()))
}

fn saved_row(
    before: &Rendered,
    row: &Element,
    after: &Rendered,
    current: &Element,
    same_node: impl FnOnce() -> bool,
    f: &SetField,
) -> bool {
    if current.role != row.role || current.state.contains(ElementState::CUT) || is_secure(current) {
        return false;
    }
    let exact = match (&current.value, &f.field) {
        (Some(value), _) if !value.is_empty() => value == &f.value,
        (_, Target::Text { text, .. }) if current.label.as_ref() == Some(text) => {
            phonedriver_core::render::shown_hint(current).as_ref() == Some(&f.value)
                && current.hint != row.hint
        }
        (_, Target::Text { text, .. }) => current
            .label
            .as_deref()
            .and_then(|l| l.strip_prefix(text.as_str()))
            .is_some_and(|rest| {
                [" ", ": ", ", "]
                    .iter()
                    .any(|sep| rest.strip_prefix(sep) == Some(f.value.as_str()))
            }),
        _ => false,
    };
    if !exact || current.r#ref == row.r#ref {
        return exact;
    }
    if before.elements.len() == 1 && after.elements.len() == 1 && row.role == Role::Button {
        return row.position == current.position
            && row.id == current.id
            && matches!(&f.field, Target::Text { text, .. } if row.label.as_ref() == Some(text))
            && same_node();
    }
    if row.id.is_none() || row.id != current.id || after.index_of(row.r#ref).is_some() {
        return false;
    }
    let (Some(i), Some(j)) = (before.index_of(row.r#ref), after.index_of(current.r#ref)) else {
        return false;
    };
    let (Some(a), Some(b)) = (before.parents[i], after.parents[j]) else {
        return false;
    };
    let old = &before.elements[a];
    let new = &after.elements[b];
    let Some(prefix) = new
        .label
        .as_deref()
        .and_then(|l| l.strip_suffix(f.value.as_str()))
        .filter(|p| p.ends_with(' ') && !p.trim().is_empty())
    else {
        return false;
    };
    let unique = |page: &Rendered, i| {
        page.elements
            .iter()
            .enumerate()
            .filter(|(j, n)| {
                page.parents[*j] == page.parents[i]
                    && n.role == old.role
                    && n.label.as_deref().is_some_and(|l| l.starts_with(prefix))
            })
            .count()
            == 1
    };
    let slot = |page: &Rendered, i: usize| {
        page.elements[page.parents[i]?]
            .children
            .iter()
            .position(|&j| j == i)
    };
    old.role == new.role
        && old.position == new.position
        && old.label.as_deref().is_some_and(|l| l.starts_with(prefix))
        && unique(before, a)
        && unique(after, b)
        && slot(before, a).is_some()
        && slot(before, a) == slot(after, b)
        && slot(before, i).is_some()
        && slot(before, i) == slot(after, j)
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
        let settled_before = self.unobserved;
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
                Ok(()) => Box::pin(self.set_field(s, &p, f, called[i].clone(), seen.take())).await,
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
        // A field whose reply read was cut short left its input unobserved: the screen is read once more from where
        // that input began, so the reply's diff is the whole set's (D640, D127). An app that stopped answering is not
        // read again (D682).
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
        self.keyboard_hidden = true;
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
        for (i, (w, f)) in run.iter().zip(fields).take(filled.set).enumerate() {
            let verify = Verify {
                field: Some(w.r#ref),
                expect: Expect::Exactly(f.value.clone()),
                secure: false,
                mode: None,
                submitted: false,
                app: Some(app.0.clone()),
            };
            let held = verify.view(shown).value.unwrap_or_default();
            // An app that writes a date its own way does so when the field loses the focus (decision D1542).
            let rewritten = i < filled.read && !held.is_empty();
            if !verify.holds(shown) && !rewritten {
                break;
            }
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

    pub(super) async fn writes_together(
        &mut self,
        s: &mut Session,
        p: &ActParams,
        rest: &[serde_json::Value],
    ) -> usize {
        let Action::Set { fields, .. } = &p.action else {
            return 0;
        };
        let Ok(now) = self.set_read(s).await else {
            return 0;
        };
        let Some(tree) = self.read_tree() else {
            return 0;
        };
        let called: Vec<String> = fields.iter().map(|f| name(&f.field)).collect();
        let Some((_, run)) = self.writable(s, p, &now, &tree, fields, &called) else {
            return 0;
        };
        let on_screen = |t: &Target| {
            matches!(
                s.resolve_read(t, &now),
                Ok(_) | Err(Error::Ambiguous { .. })
            )
        };
        let stands = match rest.get(run.len()).map(crate::wire::Step::parse) {
            None => true,
            Some(Ok(crate::wire::Step::Act(Action::Tap { target, .. }))) => on_screen(&target),
            Some(Ok(crate::wire::Step::Act(Action::Set { fields, .. }))) => {
                fields.iter().all(|f| on_screen(&f.field))
            }
            Some(_) => false,
        };
        run.len() - usize::from(!stands)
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
                Some(w) if run.iter().all(|r: &Writable| r.r#ref != w.r#ref) => run.push(w),
                _ => break,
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
        let now = match seen.filter(|_| self.stuck.is_none()) {
            Some(now) => now,
            None => self.set_read(s).await?,
        };
        if let Target::Point { .. } = f.field
            && !matches!(s.resolve_read(&f.field, &now), Ok(Resolved { element: Some(e), .. })
                if e.role.is_text_entry() || text_entry_within(&now, e.r#ref).is_some())
        {
            return Box::pin(self.set_drawn(s, f, label, sub)).await;
        }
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
        let mut element = found?.element.ok_or_else(unreachable_state)?;
        if let Target::Text { text, .. } = &f.field
            && only_mentions(&element, text)
        {
            return Err(Error::NotFound {
                query: text.as_str().into(),
                similar: Box::default(),
                scrolls: Vec::new(),
                looked: Box::default(),
                stayed: false,
                above: false,
                dialog: now.dialog_over(),
                covered: None,
                held: None,
                screen: None,
            });
        }
        let mut now = now;
        // The keyboard can leave a field's name in sight and not the field.
        let bare = element.role == Role::Text
            && element.actions.is_empty()
            && control_beside(&now, &element).is_none();
        // `Date` names the heading of a calendar that is open already.
        if bare
            && let Ok(want) = Want::parse(&f.value)
            && let Some(ok) = super::pick::open_picker(&now, want)
                .and_then(|at| now.index_of(at))
                .map(|i| now.elements[i].clone())
        {
            return Box::pin(self.set_picker(s, f, &label, ok, want, &now, sub)).await;
        }
        if (bare || cut_short(&now, &element)) && scroll_container(&now, Direction::Down).is_some()
        {
            Box::pin(self.act_now(
                s,
                sub(Action::Scroll {
                    direction: Direction::Down,
                    within: None,
                    until: None,
                    max: None,
                    collect: None,
                }),
            ))
            .await?;
            now = self.set_read(s).await?;
            if let Some(e) = s.resolve_field(&f.field, &now).ok().and_then(|r| r.element) {
                element = e;
            }
        }
        let label = if remembered {
            format!("{label} (hint it showed when empty)")
        } else {
            label
        };
        // `Time = 14:05` where nothing is called Time went to Fossify Calendar's `Use 24-hour time format`, and turned it.
        if let (Ok(want), Target::Text { text: asked, .. }) = (Want::parse(&f.value), &f.field)
            && !element.role.is_text_entry()
        {
            let count = |t: &str| t.split_whitespace().count();
            let said = [&element.label, &element.value];
            let shows = said
                .into_iter()
                .flatten()
                .flat_map(|t| t.split([',', '\n', '·']))
                .any(|t| super::pick::is_such(want, t));
            if !shows && count(element.label.as_deref().unwrap_or_default()) > count(asked) + 2 {
                return Err(Error::NotSet {
                    detail: format!(
                        "no field here is called {}; name it by what it shows, as in `10:05 AM = 14:05`",
                        quote(asked)
                    ),
                });
            }
        }
        let (field, acted, at, ended) = match self.way(s, &now, element, &f.value, &label)? {
            Way::Text(field) => {
                let target = Target::Ref { r#ref: field.r#ref };
                let typed = Box::pin(self.set_text(s, f, &label, Some(field), &target, &sub)).await;
                // A date field that takes no typing opens its picker when it is touched for it.
                match (&typed, Want::parse(&f.value)) {
                    (Err(e), Ok(want)) if !crate::daemon::dropped(e) => {
                        let now = self.set_read(s).await?;
                        match super::pick::open_picker(&now, want)
                            .and_then(|at| now.index_of(at))
                            .map(|i| now.elements[i].clone())
                        {
                            Some(at) => {
                                Box::pin(self.set_picker(s, f, &label, at, want, &now, &sub)).await
                            }
                            None => typed,
                        }
                    }
                    _ => typed,
                }
            }
            Way::Toggle(e) => Box::pin(self.set_toggle(s, f, &label, e, sub)).await,
            Way::Slider(e) => Box::pin(self.set_slider(s, f, &label, e, &now, sub)).await,
            Way::Choose(e) => Box::pin(self.set_choose(s, f, &label, e, &now, sub)).await,
            Way::Dropdown(e) => {
                let ios = !self.device()?.info().id.starts_with("android:");
                let parts = super::pick::Moment::parse(&f.value).and_then(|m| m.parts());
                match parts.filter(|_| ios) {
                    Some([day, time]) => {
                        let part = |want: Want| SetField {
                            value: want.to_string(),
                            ..f.clone()
                        };
                        Box::pin(self.set_field(s, p, &part(day), label.clone(), None)).await?;
                        Box::pin(self.set_field(s, p, &part(time), label.clone(), None))
                            .await
                            .map(|mut done| {
                                done.0.shows = format!("{day} {}", done.0.shows);
                                done
                            })
                    }
                    None => Box::pin(self.set_dropdown(s, f, &label, e, &now, sub)).await,
                }
            }
            Way::Picker(e, want) => {
                let done =
                    Box::pin(self.set_picker(s, f, &label, e.clone(), want, &now, &sub)).await;
                // A web page's `<select>` of times opens a list of them.
                match done {
                    Err(Error::NotPicked { .. }) => {
                        let mut open = self.set_read(s).await?;
                        for _ in 0..CLOSING {
                            if chosen_from(&open) {
                                break;
                            }
                            tokio::time::sleep(CLOSING_POLL).await;
                            open = self.set_read(s).await?;
                        }
                        let list = chosen_from(&open)
                            && open.index_of(e.r#ref).is_none()
                            && super::pick::open_picker(&open, want).is_none();
                        if !list {
                            done
                        } else {
                            Box::pin(self.act_now(s, sub(Action::Press { key: "back".into() })))
                                .await?;
                            let now = self.set_read(s).await?;
                            let e = now.index_of(e.r#ref).map(|i| now.elements[i].clone());
                            match e {
                                Some(e) => {
                                    Box::pin(self.set_dropdown(s, f, &label, e, &now, &sub)).await
                                }
                                None => done,
                            }
                        }
                    }
                    done => done,
                }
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
            if let Ok(want) = Want::parse(value)
                && let Some(opener) = opener_of(now, &e, want)
            {
                return Ok(Way::Picker(opener, want));
            }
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
        if onoff
            && matches!(e.role, Role::Cell | Role::Button)
            && let Some(switch) = switch_on_row(now, &e)
        {
            return Ok(Way::Toggle(switch));
        }
        if matches!(e.role, Role::Tab | Role::MenuItem)
            || (onoff && matches!(e.role, Role::Cell | Role::Button))
        {
            return Ok(Way::Choose(e));
        }
        if e.role == Role::Menu {
            return Ok(Way::Dropdown(e));
        }
        if matches!(e.role, Role::Button | Role::Cell | Role::Link | Role::Other)
            || (matches!(e.role, Role::Image | Role::Text) && e.actions.contains(Actions::TAP))
        {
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
        let mut typed = Box::pin(self.act_now(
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
        // The body of a Notally note kept its hint after the text was put in: what shows its hint holds nothing, so
        // the keys are sent to it.
        if typed.verified == Some(false)
            && !secure
            && let Some(at) = s.last.as_ref().and_then(|now| {
                let shows_hint = |e: &&Element| {
                    e.role.is_text_entry()
                        && e.state.contains(ElementState::FOCUSED)
                        && e.hint.is_some()
                        && e.value.as_deref().unwrap_or_default().is_empty()
                };
                now.elements.iter().find(shows_hint).map(|e| e.r#ref)
            })
        {
            typed = Box::pin(self.act_now(
                s,
                sub(Action::Type {
                    text: f.value.clone(),
                    into: Some(Target::Ref { r#ref: at }),
                    mode: Some(match f.value.is_ascii() {
                        true => TypeMode::Keys,
                        false => TypeMode::Paste,
                    }),
                    secret: false,
                    submit: false,
                    append: false,
                }),
            ))
            .await?;
        }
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

    /// The screen after `control` was used, with the tip Android 14 lays over it closed: `Color inversion added to
    /// Quick Settings`.
    async fn past_tip(
        &mut self,
        s: &mut Session,
        control: Ref,
        sub: impl Fn(Action) -> ActParams,
    ) -> Result<Rendered, Error> {
        let now = self.set_read(s).await?;
        let buttons = now.elements.iter().filter(|e| e.role == Role::Button);
        let tip = now.dialog_over()
            && now.header.alerts.is_empty()
            && now.index_of(control).is_none()
            && buttons.count() <= 1
            && now.elements.len() <= 3;
        if !tip {
            return Ok(now);
        }
        Box::pin(self.act_now(s, sub(Action::Press { key: "back".into() }))).await?;
        self.set_read(s).await
    }

    #[allow(clippy::too_many_arguments)]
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
            return Ok((result, None, Some(e.r#ref), None));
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
        let mut now = self.past_tip(s, e.r#ref, &sub).await?;
        let mut on = now
            .index_of(e.r#ref)
            .map(|i| now.elements[i].state.contains(ElementState::CHECKED));
        if on.is_none() {
            // Bold text and other display settings build their page again, scrolled to its top (Android 14).
            let p = sub(Action::Press { key: "back".into() });
            let consent = Consent {
                approval: p.approval,
                ask: p.ask,
                approved: p.approved,
            };
            if let Ok((found, _)) =
                Box::pin(self.look_for(s, &consent, Config::action(), &f.field)).await
                && let Some(row) = found.element
            {
                now = self.set_read(s).await?;
                on = Some(is_chosen(&now, &row));
            }
        }
        // `Allow from this source` closes its own page once it is on (Android 14).
        if on.is_none() && !now.dialog_in_front() && now.index_of(e.r#ref).is_none() {
            s.closed = true;
            let result = FieldResult {
                field: label.to_string(),
                shows: format!(
                    "{} (tapped; its page closed with that, so it is not read back)",
                    on_off(want)
                ),
                already: false,
                dismissed: Vec::new(),
            };
            return Ok((result, Some(tapped), Some(e.r#ref), Some(now)));
        }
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
        Ok((result, Some(tapped), Some(e.r#ref), Some(now)))
    }

    fn seekbar_range(&self, s: &Session, now: &Rendered, r: Ref) -> Option<(f32, f32)> {
        let e = &now.elements[now.index_of(r)?];
        let tree = self.read_tree()?;
        let node = s.refs.checked_node(now, &tree, r).ok()?;
        let range = node.range?;
        (node.class == "android.widget.SeekBar"
            && node.role == Role::Slider
            // Pruning recomputes width and height from the edges. At 2.625 px/pt even an unclipped 47 px
            // SeekBar changes height by a few ulps. Compare the full frame with the same arithmetic.
            && node.bounds.clip(node.bounds) == Some(e.bounds)
            && node.own_width.is_none()
            && e.bounds.w >= 2.0 * e.bounds.h
            && e.bounds.h > 0.0
            && range.kind == phonedriver_core::raw::RangeKind::Int
            && [range.min, range.cur, range.max]
                .iter()
                .all(|v| v.fract() == 0.0 && v.abs() < 16_777_216.0)
            && range.min < range.max
            && (range.min..=range.max).contains(&range.cur)
            && reading(e) == Some((range.cur, false)))
        .then_some((range.min, range.max))
    }

    async fn set_slider(
        &mut self,
        s: &mut Session,
        f: &SetField,
        label: &str,
        e: Element,
        seen: &Rendered,
        sub: impl Fn(Action) -> ActParams,
    ) -> Result<Done, Error> {
        let Some(goal) = goal(&f.value) else {
            return Err(Error::NotSet {
                detail: format!(
                    "{label} is a slider: its value is a share like `50%`, a number, `max` or `min`, not {}",
                    quote(&f.value)
                ),
            });
        };
        let at = seen.index_of(e.r#ref);
        let Some((shown, percent)) = at.and_then(|i| slider_at(seen, i)) else {
            return Err(Error::NotSet {
                detail: format!(
                    "{label} is a slider that shows no value, so it cannot be read back"
                ),
            });
        };
        let goal = match goal {
            Goal::Share(p) if e.value.is_none() => Goal::Number(p),
            goal => goal,
        };
        let mut native = if percent || matches!(goal, Goal::Share(_)) {
            None
        } else {
            self.seekbar_range(s, seen, e.r#ref)
        };
        let outside = |low, high, n| Error::NotSet {
            detail: format!(
                "{label} runs from {} to {}, and {} is outside it",
                amount(low),
                amount(high),
                amount(n)
            ),
        };
        if let (Some((low, high)), Goal::Number(n)) = (native, &goal)
            && !(low..=high).contains(n)
        {
            return Err(outside(low, high, *n));
        }
        let endpoint = |(low, high)| match goal {
            Goal::Most => Some(high),
            Goal::Least => Some(low),
            _ => None,
        };
        let met = |got: f32, percent: bool| match goal {
            Goal::Most | Goal::Least => false,
            Goal::Share(p) => percent && (got - p).abs() < 0.5,
            Goal::Number(n) => (got - n).abs() < 0.5,
        };
        let say =
            |got: f32, percent: bool| format!("{}{}", amount(got), if percent { "%" } else { "" });
        let more = |e: &Element| match e.state.contains(ElementState::BELOW_MAX) {
            true => " (not its largest: that is `max`)",
            false => "",
        };
        if met(shown, percent) || native.and_then(endpoint) == Some(shown) {
            let more = if shown == 100.0 { more(&e) } else { "" };
            let result = FieldResult {
                field: label.to_string(),
                shows: format!("{}{more}", say(shown, percent)),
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
                Goal::Most => 100.0,
                Goal::Least => 0.0,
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
        let mut at = if let Some((low, high)) = native {
            place(100.0 * (shown - low) / (high - low))
        } else if percent {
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
            let now = this.past_tip(s, e.r#ref, &sub).await?;
            let read = now
                .index_of(e.r#ref)
                .and_then(|i| slider_at(&now, i))
                .or_else(|| {
                    // The text size builds its page again, with a new slider (Android 14).
                    let found = s.resolve_field(&f.field, &now).ok()?.element?;
                    let i = now.index_of(found.r#ref)?;
                    (found.role == Role::Slider).then(|| slider_at(&now, i))?
                });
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
        if matches!(goal, Goal::Most | Goal::Least) {
            let up = matches!(goal, Goal::Most);
            let edge = if up { left + width - 1.0 } else { left + 1.0 };
            let mut got = (shown, percent);
            let mut reached = false;
            for _ in 0..3 {
                let before = got.0;
                let (moved, read) = slide(self, s, edge, &mut at, &mut end).await?;
                last = Some(moved);
                got = read;
                if native.is_some() {
                    reached = end
                        .as_ref()
                        .and_then(|now| self.seekbar_range(s, now, e.r#ref))
                        .and_then(endpoint)
                        == Some(got.0);
                }
                if reached || got.0 == before {
                    break;
                }
            }
            if (native.is_some() && !reached) || up && got.0 < shown || !up && got.0 > shown {
                return Err(Error::NotSet {
                    detail: format!("{label} went to {} instead", say(got.0, got.1)),
                });
            }
            let result = FieldResult {
                field: label.to_string(),
                shows: say(got.0, got.1),
                already: got.0 == shown,
                dismissed: Vec::new(),
            };
            return Ok((result, last, Some(e.r#ref), end));
        }
        let (target, ends) = match goal {
            Goal::Most | Goal::Least => unreachable!("set above"),
            Goal::Share(p) => (place(p), None),
            Goal::Number(n) if percent => (place(n), None),
            Goal::Number(n) => {
                let (low, high) = if let Some(range) = native {
                    range
                } else {
                    let (_, (low, _)) = slide(self, s, left + 1.0, &mut at, &mut end).await?;
                    let (moved, (high, _)) =
                        slide(self, s, left + width - 1.0, &mut at, &mut end).await?;
                    last = Some(moved);
                    (low, high)
                };
                if high <= low || n < low - 0.5 || n > high + 0.5 {
                    return Err(outside(low, high, n));
                }
                let target = match native {
                    Some(_) if n == low => left + 1.0,
                    Some(_) if n == high => left + width - 1.0,
                    _ => left + inset + (n - low) / (high - low) * track,
                };
                (target, Some((low, high)))
            }
        };
        let mut to = target;
        let mut got = (shown, percent);
        let (low, high) = ends.unwrap_or((0.0, 100.0));
        let want = match goal {
            Goal::Share(p) | Goal::Number(p) => p,
            Goal::Most | Goal::Least => high,
        };
        // A UIKit thumb moves further than the finger, by as much as its track is shorter than the element (81% for
        // 70% on the testbed's slider), so each correction uses what the drag before it moved.
        let mut gain = (high - low) / track;
        let (mut zone, mut seen) = (0.0, None::<(f32, f32)>);
        let toward =
            |at: f32, off: f32, gain: f32, zone: f32| at + off.signum() * (zone + off.abs() / gain);
        let exact = native.is_some() && want.fract() == 0.0;
        let close = |got: (f32, bool)| match goal {
            Goal::Number(n) if exact => got == (n, false),
            Goal::Share(p) => got.1 && (got.0 - p).abs() <= 1.0,
            Goal::Number(n) => (got.0 - n).abs() <= 1.0,
            Goal::Most | Goal::Least => false,
        };
        for tries in 0..8 {
            let mut to_now = if native.is_some() && tries == 0 {
                to
            } else {
                (at + (to - at).clamp(-SLIDE_MAX, SLIDE_MAX)).clamp(left + 1.0, left + width - 1.0)
            };
            // The iOS 26 slider ignores a drag shorter than about 12 pt (73% stayed 73% under a 10 pt drag and went
            // to 68% under 20 pt, iPhone 17 Simulator), so a short correction backs the thumb off first.
            let short = to_now - at;
            if native.is_none() && short != 0.0 && short.abs() < DEAD_ZONE {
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
            if native.is_some()
                && end
                    .as_ref()
                    .and_then(|now| self.seekbar_range(s, now, e.r#ref))
                    != native
            {
                native = None;
            }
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
                let again = now.index_of(e.r#ref).and_then(|i| slider_at(&now, i));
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
        if exact
            && (!close(got)
                || end
                    .as_ref()
                    .and_then(|now| self.seekbar_range(s, now, e.r#ref))
                    .is_none())
            || !met(got.0, got.1) && !close(got) && !(matches!(goal, Goal::Share(_)) && !got.1)
        {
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
            shows: format!(
                "{}{}",
                say(got.0, got.1),
                match (got, &end) {
                    ((100.0, true), Some(now)) => now
                        .elements
                        .iter()
                        .find(|x| x.role == Role::Slider && reading(x) == Some(got))
                        .map_or("", more),
                    _ => "",
                }
            ),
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
        seen: &Rendered,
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
        // A row that leads to its setting says how it stands: `Color inversion`, `On`.
        let says = |e: &Element| {
            let value = phonedriver_core::text::fold(e.value.as_deref().unwrap_or_default().trim());
            ["on", "off"]
                .contains(&value.as_str())
                .then(|| value == "on")
        };
        // A row that opens its setting and shows no state, as when the screen's edge cuts it, says nothing of it.
        let silent = !want
            && says(&e).is_none()
            && match e.role {
                Role::Button => true,
                Role::Cell => !seen.elements.iter().any(chosen),
                _ => false,
            };
        if !silent && says(&e).unwrap_or(chosen(&e)) == want {
            let result = FieldResult {
                field: label.to_string(),
                shows: on_off(want).into(),
                already: true,
                dismissed: Vec::new(),
            };
            return Ok((result, None, Some(e.r#ref), None));
        }
        if !want && says(&e).is_none() && !matches!(e.role, Role::Cell | Role::Button) {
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
        let row = now.index_of(e.r#ref).map(|i| &now.elements[i]);
        // The title of the page a row opens can carry the row's own ref.
        let row = row
            .filter(|r| r.role == e.role && r.bounds == e.bounds || chosen(r))
            .filter(|r| !silent || says(r).is_some() || chosen(r));
        match row.map(|r| says(r).unwrap_or(chosen(r)) == want) {
            Some(true) => {}
            Some(false) => {
                return Err(Error::NotSet {
                    detail: format!("{label} is still not chosen after it was tapped"),
                });
            }
            None => {
                if let Some(done) = self.set_on_its_page(s, f, label, &now, &sub).await? {
                    return Ok(done);
                }
                return Err(Error::NotSet {
                    detail: format!("{label} left the screen when it was tapped"),
                });
            }
        }
        let result = FieldResult {
            field: label.to_string(),
            shows: on_off(want).into(),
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

    /// What the browser says the one list of `e`'s name holds, on a web page.
    async fn page_holds(&self, e: &Element) -> Option<String> {
        let name = format!("[{} = ", e.label.as_deref()?.trim());
        let text = self.device().ok()?.page(None).await.ok()?.text;
        let mut holds = text.lines().filter_map(|l| {
            let (_, held) = l.split_once(&name)?;
            Some(held.split_once("; choices: ")?.0.to_string())
        });
        holds.next().filter(|_| holds.next().is_none())
    }

    async fn read_opened_page(&mut self, s: &mut Session) -> Result<Rendered, Error> {
        for poll in 0..=CLOSING {
            if poll > 0 {
                tokio::time::sleep(CLOSING_POLL).await;
            }
            let page = self.set_read(s).await?;
            if !page.front_unclear() {
                return Ok(page);
            }
        }
        Err(Error::NotSet {
            detail: "the page is still moving".into(),
        })
    }

    async fn set_dropdown(
        &mut self,
        s: &mut Session,
        f: &SetField,
        label: &str,
        mut e: Element,
        seen: &Rendered,
        sub: impl Fn(Action) -> ActParams,
    ) -> Result<Done, Error> {
        let spinner = super::press::spinner_row(seen, &e);
        let held = match spinner {
            Some(row) => row.label.clone(),
            None => read_back_on(s, f, &e, seen)?,
        };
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
        let source = s.refs.window_of(e.r#ref);
        let single = seen.elements.len() == 1 && e.role == Role::Button;
        let original = single.then(|| self.read_tree()).flatten().and_then(|tree| {
            s.refs
                .checked_node(seen, &tree, e.r#ref)
                .ok()?
                .source_id
                .clone()
        });
        let was = held;
        Box::pin(self.act_now(s, tap(e.r#ref))).await?;
        let mut now = self.read_opened_page(s).await?;
        let target = Target::Text {
            text: f.value.clone(),
            role: None,
        };
        // Android asks which app has the list, with one put forward: `Complete action using Sounds`, `Just once`.
        if let Some((once, _)) = super::reach::offered(&now) {
            for step in [Some(tap(once.r#ref)), None] {
                self.aimed = None;
                self.aimed_panels = None;
                if let Some(tap) = step {
                    Box::pin(self.act_now(s, tap)).await?;
                }
            }
            now = self.read_opened_page(s).await?;
        }
        let mut option = s.resolve(&target, &now);
        if matches!(option, Err(Error::NotFound { .. }))
            && let Ok(want) = Want::parse(&f.value)
            && let Some(ok) = super::pick::open_picker(&now, want)
                .and_then(|at| now.index_of(at))
                .map(|i| now.elements[i].clone())
        {
            return Box::pin(self.set_picker(s, f, label, ok, want, &now, sub)).await;
        }
        if matches!(option, Err(Error::NotFound { .. }))
            && let Some(want) = super::pick::Moment::parse(&f.value)
            && let Some(picked) = Box::pin(self.pick_moment(s, want, &sub)).await?
        {
            let (held, now) = self.read_back(s, f, &e).await?;
            let result = FieldResult {
                field: label.to_string(),
                shows: held.unwrap_or_else(|| format!("{} (as the picker read)", f.value)),
                already: false,
                dismissed: Vec::new(),
            };
            return Ok((result, Some(picked), Some(e.r#ref), Some(now)));
        }
        let opened = opened_field(seen, &now, was.as_deref());
        let action = now.dialog_over()
            && option
                .as_ref()
                .ok()
                .and_then(|r| r.element.as_ref())
                .is_some_and(|n| {
                    n.role == Role::Button
                        && (affirmative(n)
                            || n.label
                                .as_deref()
                                .is_some_and(|l| l.eq_ignore_ascii_case("cancel")))
                })
            && now
                .elements
                .iter()
                .any(|n| n.role.is_text_entry() && seen.index_of(n.r#ref).is_none());
        if action && opened.is_none() {
            return Err(Error::NotSet {
                detail: format!("could not identify the editor for {label}"),
            });
        }
        if (action || matches!(option, Err(Error::NotFound { .. })))
            && (action || super::reach::sentence(&now, &f.value).is_none())
            && let Some(field) = opened
        {
            let editor = field.r#ref;
            let window = s.refs.window_of(editor);
            let secure = f.secret || is_secure(&field);
            let uncertain = || Error::NotSet {
                detail: format!("could not verify the dialog for {label}"),
            };
            let app = now.header.app.clone();
            if window != source && (app.is_none() || app != seen.header.app) {
                return Err(uncertain());
            }
            let into = Target::Ref { r#ref: editor };
            if !now.dialog_over() {
                let typed = Box::pin(self.set_text(s, f, label, Some(field), &into, &sub)).await?;
                let after = self.read_opened_page(s).await?;
                if after.dialog_over() || after.header.app != app {
                    return Err(uncertain());
                }
                return Ok(typed);
            }
            if window == source {
                return Err(Error::NotSet {
                    detail: format!(
                        "cannot verify {label} in this dialog. Tap the text field, type the value, then tap OK when enabled"
                    ),
                });
            }
            let mut pinned = None;
            let mut inspect = |s: &Session, page: &Rendered, written: bool| {
                let owns = |n: &Element| s.refs.window_of(n.r#ref) == window;
                let mut fields = page
                    .elements
                    .iter()
                    .filter(|n| n.role.is_text_entry() && owns(n));
                let n = fields.next().ok_or_else(uncertain)?;
                if secure
                    || n.role != Role::TextField
                    || page.elements.iter().any(|b| {
                        owns(b)
                            && matches!(
                                b.role,
                                Role::List
                                    | Role::Radio
                                    | Role::Menu
                                    | Role::MenuItem
                                    | Role::Checkbox
                            )
                    })
                    || app.is_none()
                    || page.header.app != app
                    || source.is_none()
                    || window.is_none()
                    || fields.next().is_some()
                    || n.r#ref != editor
                    || is_secure(n)
                    || (written
                        && (n.state.contains(ElementState::CUT)
                            || n.value_read() != Some(f.value.as_str())))
                {
                    return Err(uncertain());
                }
                let mut buttons = page.elements.iter().filter(|b| affirmative(b) && owns(b));
                let Some(ok) = buttons.next() else {
                    return if written { Ok(None) } else { Err(uncertain()) };
                };
                let identity = (ok.r#ref, ok.label.clone());
                if buttons.next().is_some()
                    || seen.index_of(ok.r#ref).is_some()
                    || pinned.as_ref().is_some_and(|r| r != &identity)
                {
                    return Err(uncertain());
                }
                pinned = Some(identity);
                Ok(ok.state.contains(ElementState::ENABLED).then_some(ok.r#ref))
            };
            inspect(s, &now, false)?;
            let mut typed = Box::pin(self.set_text(s, f, label, Some(field), &into, &sub)).await?;
            now = self.read_opened_page(s).await?;
            inspect(s, &now, true)?;
            if !now.dialog_over() || !self.dialog_rests(true).await? {
                return Err(uncertain());
            }
            for attempt in 0..=CLOSING {
                if attempt > 0 {
                    tokio::time::sleep(CLOSING_POLL).await;
                }
                now = self.set_read(s).await?;
                if !now.dialog_over() {
                    return Err(uncertain());
                }
                let Some(ok) = inspect(s, &now, true)? else {
                    continue;
                };
                typed.1 = Some(Box::pin(self.act_now(s, tap(ok))).await?);
                typed.3 = None;
                for poll in 0..=CLOSING {
                    if poll > 0 {
                        tokio::time::sleep(CLOSING_POLL).await;
                    }
                    now = self.set_read(s).await?;
                    if now.header.app != app
                        || now.dialog_over() != seen.dialog_over()
                        || now.front_unclear()
                        || now.index_of(editor).is_some()
                        || now
                            .elements
                            .iter()
                            .any(|n| s.refs.window_of(n.r#ref) == window)
                    {
                        continue;
                    }
                    let same_node = |r| {
                        let id = original.as_ref()?;
                        let tree = self.read_tree()?;
                        let node = s.refs.checked_node(&now, &tree, r).ok()?;
                        Some(node.source_id.as_ref() == Some(id))
                    };
                    if now.elements.iter().any(|n| {
                        s.refs.window_of(n.r#ref) == source
                            && saved_row(seen, &e, &now, n, || same_node(n.r#ref) == Some(true), f)
                    }) {
                        return Ok(typed);
                    }
                }
                return Err(uncertain());
            }
            return Err(uncertain());
        }
        if matches!(option, Err(Error::NotFound { .. }))
            && let Some(said) = super::reach::sentence(&now, &f.value)
        {
            for (blank, number) in said.blanks {
                let into = Target::Ref { r#ref: blank };
                let one = SetField {
                    value: number,
                    ..f.clone()
                };
                let field = now.index_of(blank).map(|i| now.elements[i].clone());
                Box::pin(self.set_text(s, &one, label, field, &into, &sub)).await?;
            }
            now = self.set_read(s).await?;
            let mut chosen = None;
            if let Some(i) = said.choice.and_then(|r| now.index_of(r))
                && !is_chosen(&now, &now.elements[i])
            {
                let r#ref = now.elements[i].r#ref;
                chosen = Some(Box::pin(self.act_now(s, tap(r#ref))).await?);
                now = self.set_read(s).await?;
            }
            if let Some(ok) = agree(&now).filter(|_| now.index_of(e.r#ref).is_none()) {
                chosen = Some(Box::pin(self.act_now(s, tap(ok))).await?);
            }
            let (held, now) = self.read_back(s, f, &e).await?;
            let result = FieldResult {
                field: label.to_string(),
                shows: match held.as_deref() {
                    Some(held) => shows(held),
                    None => format!("{} (chosen, not shown after)", f.value),
                },
                already: false,
                dismissed: Vec::new(),
            };
            return Ok((result, chosen, Some(e.r#ref), Some(now)));
        }
        if let Err(Error::NotFound { scrolls, above, .. }) = &option
            && (*above || !scrolls.is_empty())
        {
            let p = tap(e.r#ref);
            let consent = Consent {
                approval: p.approval,
                ask: p.ask,
                approved: p.approved,
            };
            option = Box::pin(self.look_for(s, &consent, Config::action(), &target))
                .await
                .map(|(found, _)| found);
            // The look goes six screens; a phone's ringtones are 59 rows (Android 14).
            for direction in [Direction::Down, Direction::Up] {
                let listed = self.set_read(s).await?.index_of(e.r#ref).is_none();
                if !matches!(option, Err(Error::NotFound { .. })) || !listed {
                    break;
                }
                let on = sub(Action::Scroll {
                    direction,
                    within: None,
                    until: Some(target.clone()),
                    max: Some(LONG_LIST),
                    collect: None,
                });
                match Box::pin(self.act_now(s, on)).await {
                    Err(e) if crate::daemon::dropped(&e) => return Err(e),
                    _ => {}
                }
                let there = self.set_read(s).await?;
                option = s.resolve(&target, &there);
            }
        }
        let option = option?.element.ok_or_else(unreachable_state)?;
        let mut chosen = Box::pin(self.act_now(s, tap(option.r#ref))).await?;
        let (mut held, mut now) = self.read_back(s, f, &e).await?;
        for _ in 0..CLOSING {
            if held.is_some() || !now.dialog_in_front() || agree(&now).is_some() {
                break;
            }
            tokio::time::sleep(CLOSING_POLL).await;
            (held, now) = self.read_back(s, f, &e).await?;
        }
        // A web page that moved back when the keyboard went has the control as a new one.
        if now.index_of(e.r#ref).is_none() && !now.dialog_in_front() {
            let mut twins = now
                .elements
                .iter()
                .filter(|t| t.role == e.role && t.label == e.label && t.label.is_some());
            if let (Some(twin), None) = (twins.next(), twins.next()) {
                e = twin.clone();
                held = read_back_on(s, f, &e, &now)?;
            }
        }
        if spinner.is_some() {
            held = super::press::spinner_row(&now, &e).and_then(|row| row.label.clone());
            if seen.header.app != now.header.app || !held.as_deref().is_some_and(same) {
                return Err(Error::NotSet {
                    detail: format!("could not confirm {} on {label}", quote(&f.value)),
                });
            }
        }
        let left_open = now.index_of(e.r#ref).is_none() && now.index_of(option.r#ref).is_some();
        if left_open {
            held = None;
        }
        if held.is_none() {
            let app = |r: &Rendered| r.header.app.as_ref().map(|a| a.id.clone());
            let asks = now.dialog_in_front() || left_open && app(&now) != app(seen);
            let done = match agree(&now).filter(|_| asks) {
                Some(ok) => Some(tap(ok)),
                None => now
                    .index_of(option.r#ref)
                    .filter(|&i| is_chosen(&now, &now.elements[i]))
                    .map(|_| sub(Action::Press { key: "back".into() })),
            };
            if let Some(done) = done {
                chosen = Box::pin(self.act_now(s, done)).await?;
                (held, now) = self.read_back(s, f, &e).await?;
                // Back from the list of another app, the steps after this one are meant for the app it was opened from.
                self.aimed = None;
                self.aimed_panels = None;
            }
            // Android's Settings comes back from a list at another place of the page (Sound & vibration, Android 14).
            if !now.dialog_in_front() && now.index_of(e.r#ref).is_none() && app(&now) == app(seen) {
                let p = tap(e.r#ref);
                let consent = Consent {
                    approval: p.approval,
                    ask: p.ask,
                    approved: p.approved,
                };
                match Box::pin(self.look_for(s, &consent, Config::action(), &f.field)).await {
                    Ok(_) => {
                        now = self.set_read(s).await?;
                        if let Ok(Some(found)) = s.resolve(&f.field, &now).map(|r| r.element) {
                            held = read_back_on(s, f, &found, &now)?;
                            e = found;
                        }
                    }
                    Err(e) if crate::daemon::dropped(&e) => return Err(e),
                    Err(_) => {}
                }
            }
        }
        match held {
            Some(shown)
                if same(&shown) || says(&shown, &f.value) || was.as_ref() != Some(&shown) =>
            {
                let result = FieldResult {
                    field: label.to_string(),
                    shows: shows(&shown),
                    already: false,
                    dismissed: Vec::new(),
                };
                Ok((result, Some(chosen), Some(e.r#ref), Some(now)))
            }
            // What was read is a text beside it: a web page's `<select>` with a name of its own does not say what is
            // chosen (WebView 125).
            Some(_)
                if e.value.is_none()
                    && e.state.contains(ElementState::COLLAPSED)
                    && in_web_page(&now, e.r#ref) =>
            {
                let result = FieldResult {
                    field: label.to_string(),
                    shows: match self.page_holds(&e).await {
                        Some(held) if f.value.split(", ").all(|v| says(&held, v)) => shows(&held),
                        Some(held) => {
                            return Err(Error::NotSet {
                                detail: format!(
                                    "{label} holds {} after {} was chosen",
                                    quote(&held),
                                    quote(&f.value)
                                ),
                            });
                        }
                        None => {
                            format!("{} (chosen; the app does not list what it shows)", f.value)
                        }
                    },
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
            // A web page's `<select>` with a name of its own lists that name and not what is chosen (WebView 125).
            None if was.is_none()
                && !left_open
                && now.index_of(e.r#ref).is_some()
                && !now.dialog_in_front() =>
            {
                let result = FieldResult {
                    field: label.to_string(),
                    shows: match self.page_holds(&e).await {
                        Some(held) if f.value.split(", ").all(|v| says(&held, v)) => shows(&held),
                        Some(held) => {
                            return Err(Error::NotSet {
                                detail: format!(
                                    "{label} holds {} after {} was chosen",
                                    quote(&held),
                                    quote(&f.value)
                                ),
                            });
                        }
                        None => {
                            format!("{} (chosen; the app does not list what it shows)", f.value)
                        }
                    },
                    already: false,
                    dismissed: Vec::new(),
                };
                Ok((result, Some(chosen), Some(e.r#ref), Some(now)))
            }
            None => Err(Error::NotSet {
                detail: format!(
                    "{label} left the screen or shows no value after {} was chosen",
                    quote(&f.value),
                ),
            }),
        }
    }

    /// A row that opened a page of its own, whose one switch is the row's, or the one named for it (`Use color
    /// inversion`, beside `Color inversion shortcut`): the switch is set and the page left.
    async fn set_on_its_page(
        &mut self,
        s: &mut Session,
        f: &SetField,
        label: &str,
        now: &Rendered,
        sub: impl Fn(Action) -> ActParams,
    ) -> Result<Option<Done>, Error> {
        let switches: Vec<&Element> = now
            .elements
            .iter()
            .filter(|e| matches!(e.role, Role::Switch | Role::Checkbox))
            .collect();
        let name = match &f.field {
            Target::Text { text, .. } => phonedriver_core::text::fold(text.trim()),
            _ => String::new(),
        };
        let named: Vec<&&Element> = switches
            .iter()
            .filter(|e| {
                let row = now.index_of(e.r#ref).and_then(|i| now.parents[i]);
                let label = e
                    .label
                    .as_deref()
                    .or_else(|| now.elements[row?].label.as_deref());
                let own = phonedriver_core::text::fold(label.unwrap_or_default());
                !name.is_empty() && own.ends_with(&name)
            })
            .collect();
        let switch = match (switches.as_slice(), named.as_slice()) {
            ([one], _) => *one,
            (_, [one]) => **one,
            _ => return Ok(None),
        };
        let mut done = Box::pin(self.set_toggle(s, f, label, switch.clone(), &sub)).await?;
        let back = sub(Action::Press { key: "back".into() });
        done.1 = Some(Box::pin(self.act_now(s, back)).await?);
        done.3 = None;
        Ok(Some(done))
    }

    /// Writes a field the app draws and does not list, at a point: a touch puts the caret in it, and everything it
    /// holds is selected and typed over.
    async fn set_drawn(
        &mut self,
        s: &mut Session,
        f: &SetField,
        label: String,
        sub: impl Fn(Action) -> ActParams,
    ) -> Result<Done, Error> {
        let tap = Action::Tap {
            target: f.field.clone(),
            count: None,
            long: None,
            select: None,
        };
        Box::pin(self.act_now(s, sub(tap))).await?;
        let now = self.set_read(s).await?;
        if now.header.keyboard.is_none() {
            return Err(Error::NotSet {
                detail: format!("a tap on {label} brought no keyboard, so nothing was typed"),
            });
        }
        let device = self.device()?;
        let whole = device.info().capabilities.contains(Capabilities::TEXT_SET);
        if !whole {
            if !device.long_erase_empties() {
                return Err(Error::NotSet {
                    detail: format!(
                        "what {label} holds cannot be erased on this device: `type` adds to it"
                    ),
                });
            }
            device.keys_for(now.header.app.as_ref().map(|a| a.id.clone()), None);
            device
                .text(TextInput::Keystrokes("\u{8}".repeat(LONG_ERASE + 1)))
                .await?;
        }
        let typed = Action::Type {
            text: f.value.clone(),
            into: None,
            mode: whole.then_some(TypeMode::Set),
            secret: f.secret,
            submit: false,
            append: false,
        };
        let done = match f.value.is_empty() && !whole {
            true => None,
            false => Some(Box::pin(self.act_now(s, sub(typed))).await?),
        };
        let now = self.set_read(s).await?;
        let result = FieldResult {
            field: label,
            shows: "typed over what was there; the app does not list this field, so look at it"
                .into(),
            already: false,
            dismissed: Vec::new(),
        };
        Ok((result, done, None, Some(now)))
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
        let at = value_inside(self.shown().as_ref(), e.bounds, want);
        let pick = |at: Target| {
            sub(Action::Tap {
                target: at,
                count: None,
                long: None,
                select: Some(f.value.clone()),
            })
        };
        let mut picked =
            Box::pin(self.act_now(s, pick(at.unwrap_or(Target::Ref { r#ref: e.r#ref })))).await;
        // A web page's date dialog was not read once in ten runs (WebView 125) and was a moment later.
        if picked.as_ref().is_err_and(super::pick::unread) {
            tokio::time::sleep(CLOSING_POLL).await;
            let now = self.set_read(s).await?;
            if let Some(open) = super::pick::open_picker(&now, want) {
                picked = Box::pin(self.act_now(s, pick(Target::Ref { r#ref: open }))).await;
            }
        }
        let picked = picked?;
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
            shows: match after {
                Some(after) if picker_shows(want, &after, names.as_ref()).is_some() => after,
                _ => format!("{want} (as the picker read before it closed)"),
            },
            already: false,
            dismissed: Vec::new(),
        };
        Ok((result, Some(picked), Some(e.r#ref), Some(now)))
    }
}

/// The date or time that a row shows as a part of it: an alarm's row opens the alarm, and only the time in it opens the
/// clock.
fn value_inside(tree: Option<&RawTree>, row: Rect, want: Want) -> Option<Target> {
    let mut values = tree?.nodes.iter().filter(|n| {
        let mid = n.bounds.center();
        let text = n.label.as_deref().or(n.value.as_deref());
        row.contains_point(mid)
            && n.bounds.w * n.bounds.h < row.w * row.h / 2.0
            && text.is_some_and(|t| super::pick::is_such(want, t))
    });
    let mid = values.next().filter(|_| values.next().is_none())?;
    let mid = mid.bounds.center();
    Some(Target::Point {
        point: crate::wire::PointJson { x: mid.x, y: mid.y },
    })
}
