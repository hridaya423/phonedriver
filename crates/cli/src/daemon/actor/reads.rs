use super::*;

/// The calls that do something to the device, which after a hand-back must not run against a screen that is gone.
pub(super) fn acts(call: &Call) -> bool {
    matches!(
        call,
        Call::Act(_)
            | Call::Batch(_)
            | Call::App(_)
            | Call::Profile(_)
            | Call::Clipboard(_)
            | Call::Shell(_)
            | Call::Setting(_)
            | Call::Page(_)
            | Call::Files(_)
            | Call::Checkpoint(_)
            | Call::Camera(_)
            | Call::Location(_)
    )
}

/// A reply that only takes lines away is a window caught while it opens: the old screen is gone and the new one is
/// not in the tree yet. Unless what is left moved: a list drawn whole loses rows at one edge when it scrolls and gains
/// none at the other (Settings, iOS 26.5, decision D1369).
pub(super) fn only_lost_lines(s: &Session, now: &Rendered) -> bool {
    s.last.as_ref().is_some_and(|prev| {
        let lost = matches!(diff(prev, now), DiffOrFull::Diff(changes)
            if !changes.is_empty() && changes.iter().all(|c| matches!(c, Change::Removed(_))));
        lost && !prev.elements.iter().any(|was| {
            now.index_of(was.r#ref).is_some_and(|i| {
                let is = now.elements[i].bounds;
                is.h == was.bounds.h && (is.y - was.bounds.y).abs() >= 2.0
            })
        })
    })
}

/// What a reply says about `now`: the changes since the screen the session last saw, or the whole screen when it saw
/// none or this one is another screen.
pub(super) fn answer(s: &mut Session, now: &Rendered) -> (Kind, String) {
    match s.diff_for_reply(now) {
        Some(DiffOrFull::Diff(changes)) => (Kind::Diff, DiffOrFull::Diff(changes).text(now)),
        _ => (
            Kind::Full,
            now.text(&Filters::default()).unwrap_or_default(),
        ),
    }
}

/// A screen with at most two elements besides the keyboard: it is rarely the whole of a screen an app opens. A web
/// page can be that short (one line of text), so a screen with a web view is never called bare.
pub(super) fn bare(now: &Rendered) -> bool {
    let web = now.elements.iter().any(|e| e.role == Role::WebView);
    let shown = now
        .elements
        .iter()
        .filter(|e| e.role != Role::Keyboard)
        .count();
    !web && shown <= 2
}

/// `field` is a search field and fewer other elements have changed since `prev` than its results bring: they are not
/// in yet. A field that held no text gains its clear button with the text, so one change is not the answer there; one
/// that held a search had the button already (decision D946).
pub(super) fn search_unanswered(prev: Option<&Rendered>, now: &Rendered, field: Ref) -> bool {
    let Some(e) = now.index_of(field).map(|i| &now.elements[i]) else {
        return false;
    };
    let named = |s: &Option<String>| {
        s.as_deref()
            .is_some_and(|s| s.to_ascii_lowercase().contains("search"))
    };
    if e.role != Role::SearchField && !named(&e.hint) && !named(&e.id) && !named(&e.label) {
        return false;
    }
    let Some(DiffOrFull::Diff(changes)) = prev.map(|p| diff(p, now)) else {
        return false;
    };
    let answers = changes
        .iter()
        .filter(|c| {
            let r = match c {
                Change::Added(r) => *r,
                Change::Changed { r#ref, .. } => *r#ref,
                _ => return false,
            };
            r != field
                && now
                    .index_of(r)
                    .is_some_and(|i| now.elements[i].role != Role::Keyboard)
        })
        .count();
    let held = prev.is_some_and(|p| {
        p.index_of(field)
            .is_some_and(|i| p.elements[i].value_read().is_some_and(|v| !v.is_empty()))
    });
    answers < if held { 1 } else { 2 }
}

/// The screen changed somewhere other than `field` and the keyboard.
pub(super) fn moved_beyond(s: &Session, now: &Rendered, field: Option<Ref>) -> bool {
    let Some(prev) = s.last.as_ref() else {
        return false;
    };
    let DiffOrFull::Diff(changes) = diff(prev, now) else {
        return true;
    };
    changes.iter().any(|c| {
        let r = match c {
            Change::Uncovered | Change::Back { .. } => return true,
            Change::Keyboard(_) => return false,
            Change::Added(r) | Change::Removed(r) => *r,
            Change::Changed {
                field: Field::Covered,
                ..
            } => return false,
            Change::Changed { r#ref, .. } => *r#ref,
        };
        let element = now
            .index_of(r)
            .map(|i| &now.elements[i])
            .or_else(|| prev.index_of(r).map(|i| &prev.elements[i]));
        Some(r) != field && element.is_none_or(|e| e.role != Role::Keyboard)
    })
}

fn numbered_label(label: &str) -> Option<(&str, i64)> {
    let prefix = label.trim_end_matches(|c: char| c.is_ascii_digit());
    Some((prefix, label[prefix.len()..].parse().ok()?))
}

pub(super) fn numbered_row<'a>(
    until: &'a Target,
    now: &Rendered,
    holder: Ref,
) -> Option<(&'a str, u32)> {
    let Target::Text { text, role: None } = until else {
        return None;
    };
    let (prefix, number) = numbered_label(text)?;
    let row = u32::try_from(number).ok()?;
    let list = &now.elements[now.index_of(holder)?];
    let collection = list.collection?;
    if prefix.trim().is_empty()
        || text[prefix.len()..] != row.to_string()
        || collection.cols != 1
        || row >= collection.rows
        || list.children.len() < 3
    {
        return None;
    }
    for &i in &list.children {
        let child = &now.elements[i];
        let item = child.position?;
        if item.col != 0
            || numbered_label(child.label.as_deref()?)? != (prefix, i64::from(item.row))
        {
            return None;
        }
    }
    Some((prefix, row))
}

/// For a target like "Row 500" among rows labelled "Row 12", "Row 13": whether the target lies against `direction`,
/// how many rows away it is, and how many rows are visible. Lets the search fling across a long list and come back
/// instead of dragging a screen at a time.
pub(super) fn numbered_distance(
    until: &Target,
    now: &Rendered,
    direction: Direction,
) -> Option<(bool, i64, i64)> {
    let Target::Text { text, .. } = until else {
        return None;
    };
    let (prefix, want) = numbered_label(text)?;
    let seen: Vec<i64> = now
        .elements
        .iter()
        .filter_map(|e| numbered_label(e.label.as_deref()?))
        .filter(|(p, _)| *p == prefix)
        .map(|(_, n)| n)
        .collect();
    let (min, max) = (*seen.iter().min()?, *seen.iter().max()?);
    let forward = matches!(direction, Direction::Down | Direction::Right);
    let (behind, rows) = if want > max {
        (!forward, want - max)
    } else if want < min {
        (forward, min - want)
    } else {
        return None;
    };
    Some((behind, rows, max - min + 1))
}

/// The part of a scroll area above the keyboard: a drag that starts on the keys moves nothing (iOS Contacts' new
/// contact form, "no element changed"). The whole area when too little of it is left.
pub(super) fn above_keyboard(area: Rect, keyboard: Option<Rect>) -> Rect {
    match keyboard {
        Some(k) if k.y > area.y && k.y < area.y + area.h && k.y - area.y >= MIN_SCROLL_SPAN => {
            Rect {
                h: k.y - area.y,
                ..area
            }
        }
        _ => area,
    }
}

/// What of a list is above the bar of buttons laid over its foot, where a drag would begin on the bar and move nothing
/// (OpenTracks).
pub(super) fn above_foot(now: &Rendered, holder: usize, area: Rect) -> Rect {
    let end = area.y + area.h;
    let over: Vec<Rect> = (holder + 1..now.elements.len())
        .filter(|&j| {
            let (e, b) = (&now.elements[j], now.elements[j].bounds);
            e.actions.contains(Actions::TAP)
                && b.y > area.y + area.h / 2.0
                && b.y < end
                && area.contains_point(b.center())
                && !now.ancestors(j).any(|a| a == holder)
        })
        .map(|j| now.elements[j].bounds)
        .collect();
    let middle = area.center().x;
    let foot = over
        .iter()
        .filter(|b| {
            (b.x..=b.x + b.w).contains(&middle)
                || over
                    .iter()
                    .any(|o| o != *b && (o.center().y - b.center().y).abs() < 2.0)
        })
        .map(|b| b.y)
        .fold(end, f32::min);
    match foot - area.y >= MIN_SCROLL_SPAN {
        true => Rect {
            h: foot - area.y,
            ..area
        },
        false => area,
    }
}

pub(super) const MIN_SCROLL_SPAN: f32 = 120.0;

/// Where a name is against a list whose rows are in alphabetical order (Settings' list of apps): `(behind, far)`,
/// far when its first letter is at least `FAR_LETTERS` past the nearest row's. `None` when the rows are not sorted
/// or the name falls between them.
pub(super) fn sorted_distance(
    until: &Target,
    now: &Rendered,
    direction: Direction,
    holder: Option<Ref>,
) -> Option<(bool, bool)> {
    const FAR_LETTERS: u32 = 3;
    let Target::Text { text, .. } = until else {
        return None;
    };
    if text.contains('|') {
        return None;
    }
    let list = now.index_of(holder?)?;
    let rows: Vec<String> = now
        .elements
        .iter()
        .enumerate()
        .filter(|(i, _)| now.parents[*i] == Some(list))
        .filter_map(|(_, e)| e.label.as_deref().map(str::to_lowercase))
        .collect();
    if rows.len() < 4 || rows.windows(2).any(|w| w[0] > w[1]) {
        return None;
    }
    let want = text.to_lowercase();
    let (first, last) = (rows.first()?, rows.last()?);
    let letter = |s: &str| {
        s.chars()
            .next()
            .filter(char::is_ascii_lowercase)
            .map(u32::from)
    };
    let forward = matches!(direction, Direction::Down | Direction::Right);
    let (behind, gap) = if want > *last {
        (!forward, letter(&want)?.checked_sub(letter(last)?)?)
    } else if want < *first {
        (forward, letter(first)?.checked_sub(letter(&want)?)?)
    } else {
        return None;
    };
    Some((behind, gap >= FAR_LETTERS))
}

/// Without `max`, 30 scrolls, or enough one-screen drags to cross the rows a numbered target is away.
pub(super) const DEFAULT_SCROLLS: u32 = 30;

pub(super) fn default_scroll_limit(until: &Target, now: &Rendered, direction: Direction) -> u32 {
    let drags = numbered_distance(until, now, direction)
        .map_or(0, |(_, rows, span)| (rows / span.max(1) * 2 + 10).min(300));
    30.max(u32::try_from(drags).unwrap_or(30))
}

/// The label of the last element in `direction` inside `area`.
pub(super) fn last_label(now: &Rendered, area: Rect, direction: Direction) -> Option<String> {
    let along = |e: &&Element| match direction {
        Direction::Down => e.bounds.center().y,
        Direction::Up => -e.bounds.center().y,
        Direction::Right => e.bounds.center().x,
        Direction::Left => -e.bounds.center().x,
    };
    let in_toolbar = |i: usize| {
        std::iter::successors(now.parents[i], |&p| now.parents[p])
            .any(|p| now.elements[p].label.as_deref() == Some("Toolbar"))
    };
    now.elements
        .iter()
        .enumerate()
        .filter(|(i, e)| {
            !matches!(e.role, Role::List | Role::Other)
                && area.contains(e.bounds)
                && e.label.is_some()
                && !in_toolbar(*i)
        })
        .map(|(_, e)| e)
        .max_by(|a, b| along(a).total_cmp(&along(b)))
        .and_then(|e| e.label.clone())
}

/// The largest element that scrolls along the axis of `direction`.
pub(super) fn scroll_container(now: &Rendered, direction: Direction) -> Option<&Element> {
    let axis = match direction {
        Direction::Up | Direction::Down => Actions::SCROLL_UP | Actions::SCROLL_DOWN,
        Direction::Left | Direction::Right => Actions::SCROLL_LEFT | Actions::SCROLL_RIGHT,
    };
    now.elements
        .iter()
        .filter(|e| e.actions.intersects(axis))
        .max_by(|a, b| a.bounds.area().total_cmp(&b.bounds.area()))
}

/// The largest element with one of `actions` that has no element with one inside it: a group around a list scrolls
/// as well and is the larger, but the rows are the list's.
pub(super) fn innermost_scroller(now: &Rendered, actions: Actions) -> Option<&Element> {
    let mut around = vec![false; now.elements.len()];
    for i in (0..now.elements.len()).filter(|&i| now.elements[i].actions.intersects(actions)) {
        let mut up = now.parents[i];
        while let Some(p) = up {
            around[p] = true;
            up = now.parents[p];
        }
    }
    now.elements
        .iter()
        .enumerate()
        .filter(|(i, e)| e.actions.intersects(actions) && !around[*i])
        .map(|(_, e)| e)
        .max_by(|a, b| a.bounds.area().total_cmp(&b.bounds.area()))
}

/// The reply to an input sent with `settle: false`: delivered, nothing observed.
pub(super) fn delivered(s: &Session, summary: String, via: Option<&'static str>) -> ActionResult {
    ActionResult {
        rows: Vec::new(),
        fields: Vec::new(),
        stopped: None,
        at: None,
        path: Vec::new(),
        typed_into: None,
        set_refs: Vec::new(),
        nochange: None,
        unchanged_repeats: None,
        untouched: None,
        moving: false,
        crashed: None,
        animating: Vec::new(),
        ok: true,
        summary,
        via: via.map(str::to_string),
        verified: None,
        unverified: None,
        settled: false,
        settle_ms: 0,
        changed: false,
        woke: false,
        unlocked: false,
        dismissed: Vec::new(),
        observation: Observation {
            header: s
                .last
                .as_ref()
                .map(|l| l.header.clone())
                .unwrap_or_default(),
            text: String::new(),
            kind: Kind::Diff,
            changed: false,
            settled: false,
            settle_ms: 0,
            still_changing: None,
            loading: false,
            elements: None,
            capture: None,
            empty: false,
            layout: None,
        },
    }
}

/// The first text field inside a group, when the agent named the group (a search bar's container).
pub(super) fn text_entry_within(now: &Rendered, group: Ref) -> Option<Element> {
    let mut stack = vec![now.index_of(group)?];
    while let Some(i) = stack.pop() {
        for &c in now.elements[i].children.iter().rev() {
            if now.elements[c].role.is_text_entry() {
                return Some(now.elements[c].clone());
            }
            stack.push(c);
        }
    }
    None
}

pub(super) fn is_secure(e: &Element) -> bool {
    e.role == Role::SecureField || e.state.contains(ElementState::PASSWORD)
}

/// The device handed over only the start of its value.
/// Through XCTest an empty field reads its placeholder as its value.
pub(super) fn shows_its_hint(e: &Element) -> bool {
    e.hint.is_some() && e.value == e.hint
}

/// The text a field holds, as far as its value says.
pub(super) fn held_by(e: &Element) -> Option<String> {
    e.value_read()
        .filter(|v| !v.is_empty() && !shows_its_hint(e))
        .map(str::to_string)
}

pub(super) fn is_cut(e: &Element) -> bool {
    e.state.contains(ElementState::CUT)
}

pub(super) fn withhold(e: Error, secure: bool) -> Error {
    match e {
        // adb's own refusal of a dropped transport holds no text, and the type is answered by what it says.
        Error::Transport { .. } if secure && !crate::daemon::dropped(&e) => Error::Transport {
            detail: "typing failed; the device's message is withheld because the text is secret"
                .into(),
        },
        e => e,
    }
}

pub(super) fn mode_name(m: TypeMode) -> &'static str {
    match m {
        TypeMode::Paste => "paste",
        TypeMode::Set => "set",
        TypeMode::Keys => "keys",
    }
}

/// `snapshot --audit`'s lines: how many problems the screen has and the first `AUDIT_LINES` of them (decision D90).
pub(super) fn audited(
    r: &Rendered,
    sight: Option<&phonedriver_core::sight::Sight>,
    folder: Option<&std::path::Path>,
) -> String {
    use phonedriver_core::audit::Finding;
    let found = phonedriver_core::audit::audit(r);
    if found.is_empty() {
        return "\naudit: no unnamed controls or small tap targets".into();
    }
    let mut out = format!("\naudit: {}", plural(found.len() as u64, "finding"));
    for f in found.iter().take(AUDIT_LINES) {
        out.push('\n');
        out.push_str(f.line());
        if let Some(fix) = sight
            .and_then(|s| phonedriver_core::fix::fix(s, f, r.elements.get(f.element())?, folder))
        {
            out.push_str("\n  ");
            out.push_str(&fix);
        }
    }
    if found.len() > AUDIT_LINES {
        out.push_str(&format!("\nand {} more", found.len() - AUDIT_LINES));
    }
    if found.iter().any(|f| matches!(f, Finding::SmallTarget(..))) {
        out.push('\n');
        out.push_str(phonedriver_core::audit::MEASURED_FROM);
    }
    out
}

pub(super) fn settle_line(st: State) -> SettleLine {
    match st {
        State::Done {
            settled, elapsed, ..
        } => SettleLine {
            settled,
            ms: elapsed.as_millis() as u32,
        },
        State::Waiting => SettleLine {
            settled: false,
            ms: 0,
        },
    }
}
