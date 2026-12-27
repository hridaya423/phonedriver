//! A step of a `do` whose control is not on screen: what is in the way is declined, a control of nearly the same name
//! is taken, a page the job was on is gone back to, and menus, tabs and settings pages are looked through. Nothing
//! here opens what the guard asks about, and a form that holds typed text is never left.

use phonedriver_core::nochange::NoChange;
use phonedriver_core::orders::Order;

use phonedriver_core::raw::RawNode;

use super::pick::Want;
use super::*;
use crate::daemon::session::{Behind, looks, undoes};

const DECLINES: &[&str] = &[
    "Not now",
    "No thanks",
    "No, thanks",
    "Skip",
    "Maybe later",
    "Remind me later",
    "Later",
    "Dismiss",
    "Got it",
    "Close",
    "Don't allow",
    "Stay signed out",
    "Use without an account",
];

/// How many of `DECLINES` a page that an app opens on is answered with; the rest close what may be the app's own.
const FIRST: usize = 6;

/// The answers that turn an offer down and are no control of an app's own. On a page with no dialog in front only
/// these are pressed: the row of an alarm due soon in Clock has a `Dismiss` that turns the alarm off (Android 14).
const OFFERS: &[&str] = &[
    "Not now",
    "No thanks",
    "No, thanks",
    "Maybe later",
    "Remind me later",
    "Stay signed out",
    "Use without an account",
];

/// How many screens back a form that was typed in may be.
const FORM_PAGES: usize = 4;

const MENUS: &[&str] = &[
    "more options",
    "more",
    "more actions",
    "overflow menu",
    "menu",
    "open menu",
    "main menu",
    "navigation menu",
    "open navigation drawer",
    "open navigation menu",
    "show navigation drawer",
    "show roots",
    "options",
];

const SETTINGS: &[&str] = &["settings", "preferences", "options", "settings and more"];

const EXPANDERS: &[&str] = &[
    "more fields",
    "show more",
    "see more",
    "view more",
    "more settings",
    "advanced",
    "advanced settings",
    "advanced options",
    "additional settings",
    "all settings",
    "more details",
];

/// Words that name one act in different apps. A tap on one of them is meant as a tap on another only when nothing on
/// screen has the word itself.
const SAME: &[&[&str]] = &[
    &["add", "create", "new", "compose", "insert"],
    &["save", "done", "apply"],
    &["search", "find"],
    &["settings", "preferences"],
    &["edit", "modify", "change"],
    &["close", "dismiss"],
    &["folder", "directory"],
    &["photo", "picture", "image"],
    &["phone", "telephone"],
    &["email", "mail"],
    &["favorite", "favourite", "star", "starred"],
];

/// Answers to a dialog that may not come: a job that has one written with no dialog there goes on.
/// Names of a button and never of a page of Settings, whose search has `Add a language` for `Add`.
const ACTS: &[&str] = &[
    "add", "new", "create", "edit", "save", "done", "delete", "remove", "ok", "cancel", "next",
];
const ASSENT: &[&str] = &["ok", "okay", "yes", "confirm", "got it", "allow"];
const DISSENT: &[&str] = &[
    "cancel",
    "no",
    "skip",
    "not now",
    "no thanks",
    "dismiss",
    "don't allow",
    "deny",
];

/// The buttons of a welcome that only turn its pages.
const ONWARD: &[&str] = &[
    "skip",
    "next",
    "continue",
    "get started",
    "start",
    "let's go",
    "done",
    "finish",
    "got it",
    "ok",
];
const WELCOME_PAGES: usize = 10;
/// What a first page that asks for a choice says, so its button takes the choice it came with.
const FIRST_CHOICES: &[&str] = &[
    "welcome", "language", "currency", "country", "region", "theme",
];
/// Steps that keep what was entered, on a page that may have no button for it.
const KEEPS: &[&str] = &["save", "done", "apply", "save changes"];

/// Values that tick a row off.
const DONE: &[&str] = &[
    "done",
    "completed",
    "complete",
    "checked",
    "undone",
    "unchecked",
];

const WEEK: [&str; 7] = [
    "monday",
    "tuesday",
    "wednesday",
    "thursday",
    "friday",
    "saturday",
    "sunday",
];

const FILLER: &[&str] = &[
    "a", "an", "the", "to", "of", "in", "for", "my", "button", "icon", "tab", "field", "menu",
    "use",
];

const PROBES: usize = 12;
const DEPTH: usize = 3;
const TIME: Duration = Duration::from_secs(25);
/// The most rows `read each` opens, how long it goes on, and how much it prints of one.
const EACH: usize = 60;
const EACH_TIME: Duration = Duration::from_secs(240);
const EACH_TEXT: usize = 700;
/// A page that says no more than this may be a drawing.
const FEW: usize = 12;
/// How many screens of a list `select` goes down.
const PAGES: usize = 12;
/// How many lines from further down a page a `read` adds.
const ROWS: usize = 80;
/// How many screens of a page a `read` goes through, and for how long.
const SCREENS: usize = 120;
const READ_TIME: Duration = Duration::from_secs(90);
/// The most points a side of a row's small picture measures, and a row's height.
const ICON: f32 = 36.0;
const ROW_HIGH: f32 = 160.0;
const LEFT: &str = "NOT all of it: the page goes on below this";
/// The most rows a `read X` of a whole page prints.
const MATCHES: usize = 200;
/// How far from the left edge a menu button with no name sits.
const CORNER: f32 = 48.0;
/// Where a page's title ends, in points from the top.
const TITLES: f32 = 110.0;
/// Doors up to this rank are looked for, and looked behind, further than one screen.
const FAR: u32 = 3;

/// How often, and how long apart, the results of a search are looked at.
const SEARCHES: usize = 5;
const SEARCHING: Duration = Duration::from_millis(300);
/// How far a field moves when its text is drawn anew.
const NUDGE: f32 = 6.0;
/// Pages of a list looked over without the row, from which its search is quicker than its menus.
const LONG: usize = 3;

const UNDERSTOOD: &[&str] = &["ok", "okay", "got it", "i understand", "understood"];

fn only_informs(now: &Rendered, ask: &[Category]) -> Option<(Element, String)> {
    if !now.header.popup || !now.header.alerts.is_empty() {
        return None;
    }
    let chooses = now.elements.iter().any(|e| {
        e.role.is_text_entry()
            || e.role == Role::Slider
            || e.state.contains(ElementState::CHECKABLE)
            || matches!(
                folded(e).as_str(),
                "cancel" | "no" | "back" | "not now" | "later" | "skip" | "deny" | "decline"
            )
    });
    let said: Vec<&str> = now
        .elements
        .iter()
        .filter(|e| !answers(e))
        .filter_map(|e| e.label.as_deref())
        .collect();
    let mut oks = now
        .elements
        .iter()
        .filter(|e| answers(e) && UNDERSTOOD.contains(&folded(e).as_str()));
    let ok = oks.next().filter(|_| oks.next().is_none())?;
    let asks = said.is_empty() || said.iter().any(|t| t.trim_end().ends_with('?'));
    (!chooses && !asks && guard::category(ok, ask).is_none()).then(|| (ok.clone(), said.join(" ")))
}

/// A tip laid over the page (a tour, a coach mark): words, and the one button that says they were read.
fn tip(now: &Rendered, ask: &[Category]) -> Option<(Element, String)> {
    if !now.header.alerts.is_empty() {
        return None;
    }
    let mut read = (0..now.elements.len()).filter(|&i| {
        let e = &now.elements[i];
        answers(e) && UNDERSTOOD[2..].contains(&folded(e).as_str())
    });
    let at = read.next().filter(|_| read.next().is_none())?;
    let holds: Vec<usize> = std::iter::successors(now.parents[at], |&p| now.parents[p]).collect();
    let others = (0..now.elements.len()).filter(|&i| i != at);
    let mut said = Vec::new();
    for i in others {
        let e = &now.elements[i];
        if e.role.is_text_entry()
            || e.state.contains(ElementState::CHECKABLE)
            || answers(e) && !holds.contains(&i)
        {
            return None;
        }
        said.extend([e.label.clone(), e.value.clone()].into_iter().flatten());
    }
    let ok = &now.elements[at];
    let asks = said.is_empty() || said.iter().any(|t| t.trim_end().ends_with('?'));
    (!asks && guard::category(ok, ask).is_none()).then(|| (ok.clone(), said.join(" ")))
}

/// Android's question which app opens a file, with one app put forward: `Open with Gallery`, `Just once`.
pub(super) fn offered(now: &Rendered) -> Option<(Element, String)> {
    let once = now.elements.iter().find(|e| {
        e.id.as_deref()
            .is_some_and(|id| id.ends_with("button_once"))
            && e.state.contains(ElementState::ENABLED)
    })?;
    let mut said = now.elements.iter().filter(|e| !answers(e));
    Some((once.clone(), said.find_map(|e| e.label.clone())?))
}

struct Hunt {
    ask: Vec<Category>,
    began: Instant,
    probes: usize,
    trail: Vec<String>,
    seen: Vec<String>,
    lost: bool,
}

/// How many of the controls found behind another the reply names.
const TOLD: usize = 8;

impl Hunt {
    fn see(&mut self, from: &Rendered, page: &Rendered) {
        for e in &page.elements {
            if let Some(label) = e.label.as_deref().or(e.hint.as_deref())
                && (answers(e) || e.role.is_text_entry())
                && from.index_of(e.r#ref).is_none()
                && !self.seen.iter().any(|l| l == label)
            {
                self.seen.push(label.to_string());
            }
        }
    }

    fn spent(&self) -> bool {
        self.lost || self.probes >= PROBES || self.began.elapsed() > TIME
    }
}

/// British and American spellings as one, so a job in either finds the control: `Colour` is `Color`.
fn spelled(w: &str) -> String {
    let w = w.replace("colour", "color").replace("favourit", "favorit");
    match w.as_str() {
        "grey" => "gray".into(),
        "centre" => "center".into(),
        "dialogue" => "dialog".into(),
        _ => match w.strip_suffix("ise") {
            Some(stem) if stem.len() > 4 => format!("{stem}ize"),
            _ => w,
        },
    }
}

fn word(w: &str) -> String {
    let w = &spelled(w);
    let stem = match w.strip_suffix("ies") {
        Some(stem) if stem.len() > 1 => format!("{stem}y"),
        _ => match w.strip_suffix('s') {
            Some(stem) if stem.len() > 2 && !stem.ends_with('s') && w != "news" => stem.to_string(),
            _ => w.to_string(),
        },
    };
    SAME.iter()
        .find(|same| same.contains(&w.as_str()) || same.contains(&stem.as_str()))
        .map_or(stem, |same| same[0].to_string())
}

/// What a control drawn as one sign is called.
const SIGNS: &[(&[&str], &str)] = &[
    (&["+", "＋", "➕"], "add"),
    (&["×", "✕", "✖"], "close"),
    (&["✓", "✔"], "save"),
    (&["⋮", "⋯", "…", "..."], "more options"),
    (&["🔍", "🔎"], "search"),
    (&["⚙", "⚙️"], "settings"),
];

fn words(text: &str) -> Vec<String> {
    let text = SIGNS
        .iter()
        .find(|(signs, _)| signs.contains(&text.trim()))
        .map_or(text, |(_, name)| name);
    phonedriver_core::text::fold(text)
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty() && !FILLER.contains(w))
        .map(word)
        .collect()
}

fn folded(e: &Element) -> String {
    let label = e.label.as_deref().or(e.hint.as_deref()).unwrap_or_default();
    phonedriver_core::text::fold(label.trim())
}

/// Everything an element says, as one line.
pub(super) fn told(e: &Element) -> String {
    let mut said: Vec<&str> = Vec::new();
    for t in [&e.label, &e.value, &e.hint].into_iter().flatten() {
        let t = t.trim();
        if !t.is_empty() && !said.contains(&t) {
            said.push(t);
        }
    }
    said.join(" · ")
}

/// How far the rows of a list went between two reads of it: the way that brings most of them onto a row of the same
/// words and, where rows alike leave a choice, the one nearest to how far they were meant to go.
fn moved(before: &[(Ref, String, Rect)], after: &[(Ref, String, Rect)], meant: f32) -> Option<f32> {
    use std::cmp::Reverse;
    use std::collections::{BinaryHeap, HashMap};

    let by = after.last()?.2.y - before.last()?.2.y;
    if by.is_finite()
        && before.len() == after.len()
        && before
            .iter()
            .zip(after)
            .all(|((_, name, at), (_, n, to))| name == n && to.y - at.y == by)
        && before
            .windows(2)
            .zip(after.windows(2))
            .all(|(a, b)| (b[1].2.y - a[0].2.y) - by >= 2.0 && by - (b[0].2.y - a[1].2.y) >= 2.0)
    {
        return Some(by);
    }

    let mut targets = HashMap::new();
    for (index, (_, name, to)) in after.iter().enumerate() {
        targets
            .entry(name)
            .or_insert_with(Vec::new)
            .push((to.y, index));
    }
    for rows in targets.values_mut() {
        rows.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
    }
    let runs: Vec<_> = before
        .iter()
        .filter_map(|(_, name, at)| Some((at.y, targets.get(name)?)))
        .collect();

    let runs = runs.as_slice();
    let next = |row: usize, start: usize| {
        let (y, targets) = runs[row];
        targets
            .iter()
            .enumerate()
            .skip(start)
            .find_map(|(i, &(to, _))| {
                let by = to - y;
                let bits = by.to_bits();
                let key = if by.is_sign_negative() {
                    !bits
                } else {
                    bits ^ (1 << 31)
                };
                by.is_finite().then_some(Reverse((key, row, i)))
            })
    };
    let mut heap: BinaryHeap<_> = (0..runs.len()).filter_map(|row| next(row, 0)).collect();
    let nearest = |a: f32, b: f32| (b - meant).abs().total_cmp(&(a - meant).abs());
    if heap.is_empty() {
        return runs
            .iter()
            .enumerate()
            .flat_map(|(row, (y, targets))| {
                targets.iter().map(move |&(to, index)| (to - y, row, index))
            })
            .max_by(|a, b| nearest(a.0, b.0).then((a.1, a.2).cmp(&(b.1, b.2))))
            .map(|(by, _, _)| by);
    }
    let offsets = std::iter::from_fn(move || {
        let Reverse((_, row, i)) = heap.pop()?;
        heap.extend(next(row, i + 1));
        let (y, targets) = runs[row];
        Some((targets[i].0 - y, row, targets[i].1))
    });

    let mut left = offsets.clone().peekable();
    let mut right = offsets.clone().peekable();
    let mut hits = vec![0usize; runs.len()];
    let mut agree = 0usize;
    offsets
        .map(|(by, row, index)| {
            while let Some((_, r, _)) = right.next_if(|w| w.0 - by < 2.0) {
                agree += usize::from(hits[r] == 0);
                hits[r] += 1;
            }
            while let Some((_, r, _)) = left.next_if(|w| by - w.0 >= 2.0) {
                hits[r] -= 1;
                agree -= usize::from(hits[r] == 0);
            }
            (agree, by, (row, index))
        })
        .max_by(|a, b| {
            a.0.cmp(&b.0)
                .then_with(|| nearest(a.1, b.1))
                .then(a.2.cmp(&b.2))
        })
        .map(|(_, by, _)| by)
}

/// How far a page went between two reads of it, told by the edges of the rows that each read has once: a row whole in
/// both has two that agree. What did not move at all is a bar over the page and tells nothing.
fn shifted(before: &[(Ref, String, Rect)], after: &[(Ref, String, Rect)]) -> Option<f32> {
    let near = |a: f32, b: f32| (a - b).abs() < NUDGE;
    let once = |all: &[(Ref, String, Rect)], row: &str| -> Option<Rect> {
        let mut same = all.iter().filter(|(_, r, _)| r == row);
        same.next().filter(|_| same.next().is_none()).map(|r| r.2)
    };
    let ways: Vec<f32> = before
        .iter()
        .filter_map(|(_, row, _)| Some((once(before, row)?, once(after, row)?)))
        .flat_map(|(was, is)| [is.y - was.y, is.y + is.h - was.y - was.h])
        .filter(|by| !near(*by, 0.0))
        .collect();
    let agree = |by: f32| ways.iter().filter(|w| near(**w, by)).count();
    let most = ways.iter().copied().max_by_key(|by| agree(*by));
    let other = |most: f32| {
        let others = ways.iter().filter(move |w| !near(**w, most));
        others.map(|w| agree(*w)).max().unwrap_or(1)
    };
    if let Some(most) = most.filter(|by| agree(*by) > other(*by)) {
        return Some(most);
    }
    // Where the two share no more than a row that an edge of the list cuts: what is cut goes less far than the row.
    let says = |a: &str, b: &str| {
        let (a, b) = (words(a), words(b));
        a.iter().all(|w| b.contains(w)) || b.iter().all(|w| a.contains(w))
    };
    before
        .iter()
        .filter_map(|(at, row, was)| {
            let (_, now, is) = after.iter().find(|(r, ..)| r == at)?;
            says(row, now).then_some([is.y - was.y, is.y + is.h - was.y - was.h])
        })
        .flatten()
        .filter(|by| !near(*by, 0.0))
        .max_by(|a, b| a.abs().total_cmp(&b.abs()))
}

fn said_by_all(read: &[(String, Vec<String>)], common: &HashSet<String>) -> Vec<String> {
    read.first()
        .map(|(_, said)| {
            said.iter()
                .filter(|t| common.contains(*t))
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

/// A plain tap, which opens what it lands on.
fn opens(action: &Action) -> bool {
    matches!(
        action,
        Action::Tap {
            long: None,
            count: None,
            ..
        }
    )
}

pub(super) fn answers(e: &Element) -> bool {
    e.state.contains(ElementState::ENABLED)
        && (e.actions.intersects(Actions::TAP | Actions::EDIT) || e.role.is_text_entry())
}

/// Words that only say to go to what follows them.
const GO: &[&str] = &[
    "add", "open", "view", "go", "select", "choose", "show", "tap", "see",
];

/// An act that hands what is selected on: `Add to playlist` is no way to `Playlists`, which would drop the selection.
fn hands_on(want: &str) -> bool {
    let want = phonedriver_core::text::fold(want);
    let mut said = want.split_whitespace();
    said.next()
        .is_some_and(|w| ["add", "move", "copy", "save", "send", "remove"].contains(&w))
        && said.any(|w| ["to", "from", "into"].contains(&w))
}

/// The one control whose words are those asked for in another app's wording: all of them, with few others beside, or
/// all but the word that says to go there (`Cities` for `Add city`).
fn alike(now: &Rendered, want: &str, field: bool) -> Option<Element> {
    let hands = hands_on(want);
    let asked = want;
    let want = words(want);
    let bare = want
        .split_first()
        .filter(|(first, rest)| {
            !(field || hands || rest.is_empty()) && GO.contains(&first.as_str())
        })
        .map(|(_, rest)| rest);
    only(now, field, &|has| {
        !has.is_empty() && has.len() <= want.len() + 2 && want.iter().all(|w| has.contains(w))
    })
    .or_else(|| only(now, field, &|has| Some(has) == bare))
    .filter(|e| field || words(&folded(e)) == want || !switches(now, e))
    .filter(|e| field || !undoes(&folded(e), asked))
}

/// The one control that says less than was asked: the act alone (`Save` for `Save contact`), or some of a field's
/// words (`Phone` for `Phone number`).
fn less(now: &Rendered, want: &str, field: bool) -> Option<Element> {
    let hands = hands_on(want);
    let want = words(want);
    let act = want
        .first()
        .filter(|act| SAME[..2].iter().any(|same| same[0] == act.as_str()));
    let tab = || {
        let mut tabs = now.elements.iter().filter(|e| {
            let has = words(&folded(e));
            e.role == Role::Tab && !has.is_empty() && has.iter().all(|w| want.contains(w))
        });
        tabs.next().filter(|_| tabs.next().is_none()).cloned()
    };
    only(now, field, &|has| match field {
        true => !has.is_empty() && has.iter().all(|w| want.contains(w)),
        false => act.is_some_and(|act| has == std::slice::from_ref(act)),
    })
    // `add field` of a contact opens a list of other fields; it is not the `Add` of `add email`.
    .filter(|e| field || !folded(e).ends_with(" field"))
    .or_else(|| (!field && !hands).then(tab).flatten())
}

fn only(now: &Rendered, field: bool, fits: &dyn Fn(&[String]) -> bool) -> Option<Element> {
    let mut found: Vec<&Element> = now
        .elements
        .iter()
        .filter(|e| answers(e) && fits(&words(&folded(e))))
        .collect();
    if found.len() > 1 && field {
        found.retain(|e| e.role.is_text_entry());
    }
    match found.as_slice() {
        [one] => Some((*one).clone()),
        _ => None,
    }
}

/// The one control with no name whose id says what was asked: `#fb_main_add` for `Add expense`.
fn by_id(now: &Rendered, want: &str) -> Option<Ref> {
    let want = words(want);
    let act = want.first()?;
    let mut found = now.elements.iter().filter(|e| {
        let id = e.id.as_deref().unwrap_or_default();
        let id = id.rsplit('/').next().unwrap_or(id);
        answers(e)
            && folded(e).is_empty()
            && !switches(now, e)
            && words(&id.replace('_', " ")).contains(act)
    });
    let known = SAME.iter().any(|same| same[0] == act.as_str());
    found
        .next()
        .filter(|_| known && found.next().is_none())
        .map(|e| e.r#ref)
}

/// The one field that holds this text now: `555 0111 = 555 0187` says which field by what it shows. The only field of
/// a page or a dialog, when the app gave it no name, is the one meant by `textbox` or by a name (`New name = a.png`).
fn by_shown(now: &Rendered, want: &str) -> Option<Ref> {
    let want = phonedriver_core::text::fold(want.trim());
    let mut entries = now.elements.iter().filter(|e| e.role.is_text_entry());
    if let (Some(only), None) = (entries.next(), entries.next()) {
        let any = matches!(
            want.as_str(),
            "textbox" | "text box" | "text field" | "field" | "text"
        );
        let named = want
            .split_whitespace()
            .any(|w| matches!(w, "name" | "filename" | "title" | "label"));
        let own = [&only.label, &only.hint].into_iter().flatten();
        let names = |t: &String| {
            let t = phonedriver_core::text::fold(t);
            ["name", "title", "label"].iter().any(|n| t.contains(n))
        };
        if any || named && own.clone().all(names) {
            return Some(only.r#ref);
        }
    }
    under_words(now, &want).or_else(|| holder(now, &want))
}

/// The one field with no name of its own that comes right after a sentence with these words: `code` for the box under
/// `Enter the 6-digit code`.
fn under_words(now: &Rendered, want: &str) -> Option<Ref> {
    let want = words(want);
    let mut said: Option<&Element> = None;
    let mut found = None;
    for e in &now.elements {
        if e.role.is_text_entry() && folded(e).is_empty() {
            let has = said.map(|t| words(&told(t))).unwrap_or_default();
            if !want.is_empty() && want.iter().all(|w| has.contains(w)) {
                if found.is_some() {
                    return None;
                }
                found = Some(e.r#ref);
            }
            said = None;
        } else if e.role == Role::Text {
            said = Some(e);
        } else if answers(e) {
            said = None;
        }
    }
    found
}

/// The one field or menu that shows this text now.
fn holder(now: &Rendered, want: &str) -> Option<Ref> {
    let want = phonedriver_core::text::fold(want.trim());
    let mut holds = now.elements.iter().filter(|e| {
        (e.role.is_text_entry() || e.role == Role::Menu)
            && e.value
                .as_deref()
                .is_some_and(|v| phonedriver_core::text::fold(v.trim()) == want)
    });
    holds
        .next()
        .filter(|_| holds.next().is_none())
        .map(|e| e.r#ref)
}

/// The one field with something of this name beside it: a filled `555 0111` between an icon `Phone` and a button
/// `Delete Mobile Phone`.
fn in_the_row(now: &Rendered, want: &str) -> Option<Ref> {
    let want = words(want);
    let named: Vec<f32> = now
        .elements
        .iter()
        .filter(|e| {
            let has = words(&folded(e));
            want.iter().all(|w| has.contains(w))
        })
        .map(|e| e.bounds.center().y)
        .collect();
    let mut fields: Vec<&Element> = now
        .elements
        .iter()
        .filter(|e| {
            let (top, bottom) = (e.bounds.y, e.bounds.y + e.bounds.h);
            e.role.is_text_entry() && named.iter().any(|y| (top..=bottom).contains(y))
        })
        .collect();
    // A form keeps an empty row for one more under the ones that are filled.
    if fields.len() > 1 {
        fields.retain(|e| e.value.as_deref().is_some_and(|v| !v.is_empty()));
    }
    match fields.as_slice() {
        [one] => Some(one.r#ref),
        _ => None,
    }
}

/// The one choice of a form that is named as the value is, where the form prints no name over its choices.
fn choice(page: &Rendered, value: &str) -> Option<String> {
    let choosable = |e: &Element| {
        e.state.contains(ElementState::CHECKABLE)
            || matches!(e.role, Role::Radio | Role::Tab | Role::Checkbox)
    };
    let want = words(value);
    let pick = |fits: &dyn Fn(&[String]) -> bool| {
        let mut same = page
            .elements
            .iter()
            .filter(|e| choosable(e) && fits(&words(&folded(e))));
        same.next().filter(|_| same.next().is_none())?.label.clone()
    };
    pick(&|has| has == want).or_else(|| {
        pick(&|has| {
            !want.is_empty() && has.len() <= want.len() + 2 && want.iter().all(|w| has.contains(w))
        })
    })
}

/// A choice that reads as a sentence with numbers to fill in: `( ) [3] times per week`.
pub(super) struct Sentence {
    pub choice: Option<Ref>,
    pub blanks: Vec<(Ref, String)>,
}

/// The one such choice that says `value`, as `3 times a week` or `every 10 days` does.
pub(super) fn sentence(now: &Rendered, value: &str) -> Option<Sentence> {
    let number = |w: &str| w.chars().all(|c| c.is_ascii_digit());
    let little =
        |w: &String| ["a", "an", "per", "each", "every", "in", "the"].contains(&w.as_str());
    let said: Vec<String> = words(value);
    let numbers: Vec<&String> = said.iter().filter(|w| number(w)).collect();
    let mut want: Vec<&String> = said.iter().filter(|w| !number(w) && !little(w)).collect();
    want.sort();
    if numbers.is_empty() || want.is_empty() {
        return None;
    }
    let choosable = |e: &Element| {
        e.state.contains(ElementState::CHECKABLE) || matches!(e.role, Role::Radio | Role::Checkbox)
    };
    let fits = |first: &Element| {
        let y = first.bounds.center().y;
        let mut row: Vec<&Element> = now
            .elements
            .iter()
            .filter(|e| (e.bounds.y..=e.bounds.y + e.bounds.h).contains(&y) && e.bounds.h < TITLES)
            .collect();
        row.sort_by(|a, b| a.bounds.x.total_cmp(&b.bounds.x));
        let blanks: Vec<&&Element> = row.iter().filter(|e| e.role.is_text_entry()).collect();
        let drawn: Vec<String> = row
            .iter()
            .filter(|e| !e.role.is_text_entry())
            .flat_map(|e| words(e.label.as_deref().unwrap_or_default()))
            .collect();
        let mut has: Vec<&String> = drawn.iter().filter(|w| !little(w)).collect();
        has.sort();
        (blanks.len() == numbers.len() && has == want).then(|| Sentence {
            choice: row.iter().find(|e| choosable(e)).map(|e| e.r#ref),
            blanks: blanks
                .iter()
                .map(|e| e.r#ref)
                .zip(numbers.iter().map(|n| n.to_string()))
                .collect(),
        })
    };
    let mut entries: Vec<&Element> = now
        .elements
        .iter()
        .filter(|e| e.role.is_text_entry())
        .collect();
    entries.dedup_by(|a, b| (a.bounds.center().y - b.bounds.center().y).abs() < NUDGE);
    let mut all = entries.into_iter().filter_map(fits);
    all.next().filter(|_| all.next().is_none())
}

/// The one control whose longer label has every word asked for: `File loyalty-cards.md, 6:06 PM` for `loyalty cards`.
fn holding(now: &Rendered, want: &str) -> Option<Element> {
    let want = words(want);
    let long = want.iter().map(String::len).sum::<usize>() >= 5;
    if want.is_empty() || !long || of_settings(now) || now.elements.iter().any(is_settings_title) {
        return None;
    }
    only(now, false, &|has| want.iter().all(|w| has.contains(w))).filter(|e| !switches(now, e))
}

/// Every element of this text is a title or a line of text, so the job is where the step would take it.
fn only_names_the_page(s: &Session, target: &Target, now: &Rendered) -> bool {
    let Target::Text { text, .. } = target else {
        return false;
    };
    let want = phonedriver_core::text::fold(text.trim());
    let mut named = (0..now.elements.len())
        .filter(|&i| folded(&now.elements[i]) == want)
        .peekable();
    let list_row = |e: &Element| {
        e.state
            .contains(ElementState::LEAF_CELL | ElementState::ENABLED)
            && !now.in_web_view(e.r#ref)
            && !editing(now)
            && now
                .index_of(e.r#ref)
                .and_then(|i| now.parents[i])
                .is_some_and(|p| {
                    let list = &now.elements[p];
                    list.role == Role::List && list.collection.is_some_and(|c| c.cols == 1)
                })
    };
    named.peek().is_some()
        && match s.resolve(target, now) {
            Ok(one) => one.at.y < TITLES && !one.element.as_ref().is_some_and(list_row),
            Err(e) => matches!(e, Error::Ambiguous { .. }),
        }
        && named.all(|i| {
            let e = &now.elements[i];
            // Reminders' `Add List`, greyed out while its lists load, is no page of that name.
            let greyed = e.role == Role::Button && !e.state.contains(ElementState::ENABLED);
            !greyed && !answers(e) && !now.ancestors(i).any(|a| answers(&now.elements[a]))
        })
}

/// Whether a row's label is one `matching` asks for: `*invoice*` as a pattern, `invoices` as words, several by commas.
fn fits(matching: &str, label: &str) -> bool {
    let label = phonedriver_core::text::fold(label.trim());
    matching.split(',').map(str::trim).any(|one| {
        let one = phonedriver_core::text::fold(one);
        if one.is_empty() || label.is_empty() {
            return false;
        }
        if !one.contains('*') {
            let (want, has) = (words(&one), words(&label));
            return !want.is_empty() && want.iter().all(|w| has.contains(w));
        }
        let parts: Vec<&str> = one.split('*').collect();
        let (first, last) = (parts[0], parts[parts.len() - 1]);
        let Some(mut rest) = label.strip_prefix(first) else {
            return false;
        };
        for part in &parts[1..parts.len() - 1] {
            let Some(at) = rest.find(part) else {
                return false;
            };
            rest = &rest[at + part.len()..];
        }
        rest.ends_with(last)
    })
}

/// Whether a row's line has this text as it is written, `*` aside.
fn told_in(row: &str, text: &str) -> bool {
    let text = phonedriver_core::text::fold(text.trim().trim_matches('*'));
    !text.is_empty() && phonedriver_core::text::fold(row).contains(&text)
}

/// The page's one floating button with no label, for words that a button beside it had on an earlier page: an empty
/// page says "Add reminder", and once it lists one only the bare button is left. A row of a list is no such button,
/// unless it says to make something: a file scrolled out of sight had the file manager's bare "new" button tapped for it.
fn unnamed(s: &Session, now: &Rendered, want: &str) -> Option<Ref> {
    let want = phonedriver_core::text::fold(want.trim());
    let floating = |page: &Rendered| {
        let mut bare = (0..page.elements.len()).filter(|&i| {
            let e = &page.elements[i];
            e.role == Role::Button
                && answers(e)
                && told(e).is_empty()
                && page.parents[i].is_none_or(|p| page.elements[p].collection.is_none())
        });
        bare.next().filter(|_| bare.next().is_none())
    };
    let at = floating(now)?;
    let makes = want
        .split_whitespace()
        .next()
        .is_some_and(|w| ["add", "new", "create"].contains(&w));
    let b = &now.elements[at].bounds;
    s.pages
        .iter()
        .any(|page| {
            (0..page.elements.len()).any(|i| {
                let e = &page.elements[i];
                let listed = std::iter::successors(page.parents[i], |&p| page.parents[p])
                    .any(|p| page.elements[p].collection.is_some());
                e.role == Role::Button && answers(e) && folded(e) == want && (makes || !listed)
            }) && floating(page).is_some_and(|i| page.elements[i].bounds == *b)
        })
        .then(|| now.elements[at].r#ref)
}

/// The first of the rows of one list that hold these words and say all the same (an entry kept twice).
fn first_alike(now: &Rendered, want: &str) -> Option<Ref> {
    let rows: Vec<usize> = (0..now.elements.len())
        .filter(|&i| {
            let e = &now.elements[i];
            answers(e) && phonedriver_core::text::fold(&told(e)).contains(want)
        })
        .collect();
    let first = *rows.first()?;
    let listed = now.parents[first].is_some_and(|p| now.elements[p].collection.is_some());
    let whole = rows.iter().copied().max_by(|&a, &b| {
        let tall = |i: usize| now.elements[i].bounds.h;
        tall(a).total_cmp(&tall(b))
    })?;
    // The edge of the list cuts a row and takes some of its words with it.
    let cut = |e: &Element| {
        let all = &now.elements[whole];
        e.bounds.h < all.bounds.h - NUDGE && told(all).contains(&told(e))
    };
    let same = rows.iter().all(|&i| {
        let e = &now.elements[i];
        (told(e) == told(&now.elements[whole]) || cut(e))
            && now.parents[i] == now.parents[first]
            && !switches(now, &now.elements[i])
    });
    (listed && same).then(|| now.elements[first].r#ref)
}

/// Of several controls with the asked name, the one the job means: the one that came up last, else the one in front.
fn foremost(s: &Session, now: &Rendered, want: &str, action: &Action) -> Option<Ref> {
    let opens = opens(action);
    let want = phonedriver_core::text::fold(want.trim());
    let named: Vec<usize> = (0..now.elements.len())
        .filter(|&i| answers(&now.elements[i]) && folded(&now.elements[i]) == want)
        .collect();
    if named.len() < 2 {
        return first_alike(now, &want).filter(|_| opens && named.is_empty());
    }
    // A song in the list and again in the bar of what plays: it is the row that a hold selects.
    if matches!(action, Action::Tap { long: Some(_), .. }) {
        let mut rows = named
            .iter()
            .filter(|&&i| now.parents[i].is_some_and(|p| now.elements[p].collection.is_some()));
        if let (Some(&row), None) = (rows.next(), rows.next()) {
            return Some(now.elements[row].r#ref);
        }
    }
    // The magnifier and the box beside it, both `Search`.
    let mut boxes = named
        .iter()
        .map(|&i| &now.elements[i])
        .filter(|e| e.role.is_text_entry());
    if let (Some(one), None) = (boxes.next(), boxes.next()) {
        return Some(one.r#ref);
    }
    // A person among the favorites and again in the list under them: opening either is the same.
    let rows: Vec<&Element> = named.iter().map(|&i| &now.elements[i]).collect();
    let one_thing = rows.iter().all(|e| {
        e.role == rows[0].role
            && e.hint == rows[0].hint
            && e.value == rows[0].value
            && (e.bounds.h - rows[0].bounds.h).abs() < NUDGE
            && !switches(now, e)
            && now.parents[now.index_of(e.r#ref).unwrap_or(0)] == now.parents[named[0]]
    });
    let listed = now.parents[named[0]].is_some_and(|p| now.elements[p].collection.is_some());
    if opens && one_thing && listed {
        return Some(rows[0].r#ref);
    }
    // Free places of one shift, each its own button with the whole name on it and nothing between them.
    let words = words(&want);
    let side_by_side = named.windows(2).all(|w| w[1] == w[0] + 1);
    if one_thing && side_by_side && words.len() > 2 && !crate::daemon::session::undoes(&want, "") {
        return Some(rows[0].r#ref);
    }
    let before = s.pages.iter().rev().find(|p| p.elements != now.elements);
    let new: Vec<usize> = named
        .iter()
        .copied()
        .filter(|&i| before.is_some_and(|p| p.index_of(now.elements[i].r#ref).is_none()))
        .collect();
    if let [one] = new.as_slice() {
        return Some(now.elements[*one].r#ref);
    }
    let front: Vec<usize> = named
        .iter()
        .copied()
        .filter(|&i| {
            named
                .iter()
                .all(|&j| j == i || now.above(i, j) == Some(true))
        })
        .collect();
    let near = |i: usize, j: usize| {
        let (a, b) = (
            now.elements[i].bounds.center(),
            now.elements[j].bounds.center(),
        );
        (a.x - b.x).abs() < 24.0 && (a.y - b.y).abs() < 24.0
    };
    match front.as_slice() {
        [one] if named.iter().all(|&j| near(*one, j)) => Some(now.elements[*one].r#ref),
        _ => None,
    }
}

/// A date or time the job sets by a name the form does not print, as calendars show only the values: the one control
/// that shows such a value, or with several the first for a start and the last for an end.
fn by_value(now: &Rendered, want: &str, value: &str, tapped: &str) -> Option<Ref> {
    let value = Want::parse(value).ok()?;
    let said = phonedriver_core::text::fold(want);
    let says = |any: &[&str]| {
        said.split(|c: char| !c.is_alphanumeric())
            .any(|w| any.contains(&w))
    };
    let mut shown: Vec<&Element> = now
        .elements
        .iter()
        .filter(|e| {
            answers(e)
                && !e.role.is_text_entry()
                && e.label
                    .as_deref()
                    .or(e.value.as_deref())
                    .is_some_and(|l| super::pick::is_such(value, l))
        })
        .collect();
    shown.sort_by(|a, b| {
        let (a, b) = (a.bounds.center(), b.bounds.center());
        a.y.total_cmp(&b.y).then(a.x.total_cmp(&b.x))
    });
    if let [one] = shown.as_slice() {
        return Some(one.r#ref);
    }
    // The row the job went to by its time: `8:30 AM`, then `Time = 07:05`.
    let near = phonedriver_core::text::fold(tapped);
    let mut went = now.elements.iter().filter(|e| {
        super::pick::is_such(value, tapped) && answers(e) && folded(e).starts_with(&near)
    });
    if let (Some(one), None) = (went.next(), went.next()) {
        return Some(one.r#ref);
    }
    let first = says(&["start", "starts", "from", "begin", "begins", "departure"]);
    let last = says(&["end", "ends", "until", "finish", "finishes", "return"]);
    match (first, last, shown.len()) {
        (true, false, 2) => Some(shown[0].r#ref),
        (false, true, 2) => Some(shown[1].r#ref),
        _ => None,
    }
}

/// The control now where a field was whose text was drawn anew, as a form does with an end date when its start moves.
fn in_its_place(s: &Session, now: &Rendered, field: Ref) -> Option<Ref> {
    let was = s.pages.iter().rev().find_map(|p| {
        let i = p.index_of(field)?;
        same_page(p, now).then(|| &p.elements[i])
    })?;
    let mut there = now.elements.iter().filter(|e| {
        let (a, b) = (e.bounds.center(), was.bounds.center());
        e.role == was.role
            && (a.y - b.y).abs() < NUDGE
            && ((e.bounds.x - was.bounds.x).abs() < NUDGE
                || (e.bounds.x + e.bounds.w - was.bounds.x - was.bounds.w).abs() < NUDGE)
    });
    there
        .next()
        .filter(|_| there.next().is_none())
        .map(|e| e.r#ref)
}

/// The part of a person's name a form asks for apart: `Surname` is its `Last name`, and a `Name` of one word its
/// `First name`.
fn name_part(now: &Rendered, want: &str, value: &str) -> Option<Ref> {
    const FIRST: &[&str] = &["first", "given", "forename"];
    const LAST: &[&str] = &["last", "surname", "family"];
    let asked = words(want);
    let has = |of: &[String], any: &[&str]| of.iter().any(|w| any.contains(&w.as_str()));
    let part = |any: &[&str]| {
        let mut fields = now.elements.iter().filter(|e| {
            let of = words(&folded(e));
            answers(e)
                && e.role.is_text_entry()
                && has(&of, any)
                && (has(&of, &["name"]) || has(&of, &["surname", "forename"]))
        });
        fields.next().filter(|_| fields.next().is_none())
    };
    let (first, last) = (part(FIRST)?, part(LAST)?);
    if has(&asked, FIRST) {
        return Some(first.r#ref);
    }
    if has(&asked, LAST) {
        return Some(last.r#ref);
    }
    (asked == ["name"] && value.split_whitespace().count() == 1).then_some(first.r#ref)
}

/// Something typed would be lost by leaving this screen. What is typed in a search is not.
fn editing(now: &Rendered) -> bool {
    let says = |e: &Element, words: &[&str]| {
        let id = e.id.as_deref().unwrap_or_default().to_lowercase();
        let label = folded(e);
        words.iter().any(|w| label.contains(w) || id.contains(w))
    };
    let searching = now.elements.iter().any(|e| {
        says(
            e,
            &["clear query", "clear search", "search_src", "search_close"],
        )
    });
    !searching
        && now.elements.iter().any(|e| {
            e.role.is_text_entry()
                && e.role != Role::SearchField
                && !says(e, &["search"])
                && e.value.as_deref().is_some_and(|v| !v.is_empty())
        })
}

/// Whether a tap on a door brought something up: another page, or two or more controls that were not there.
fn opened(before: &Rendered, now: &Rendered) -> bool {
    let had: HashSet<String> = before.elements.iter().map(folded).collect();
    let new = now.elements.iter().map(folded).filter(|l| !had.contains(l));
    before.header.popup != now.header.popup || !same_page(before, now) || new.take(2).count() == 2
}

/// A menu came up over the page: all that was there still is, and controls are new. A scroll would close it.
fn grew(before: &Rendered, now: &Rendered) -> bool {
    before
        .elements
        .iter()
        .all(|e| now.index_of(e.r#ref).is_some())
        && now
            .elements
            .iter()
            .any(|e| answers(e) && before.index_of(e.r#ref).is_none())
}

/// The button of a page that says something and asks nothing: no field, no choice, no terms to agree to.
fn onward(now: &Rendered, ask: &[Category]) -> Option<Element> {
    if now.header.popup || !now.header.alerts.is_empty() {
        return None;
    }
    let says = |any: &[&str]| {
        now.elements
            .iter()
            .any(|e| words(&folded(e)).iter().any(|w| any.contains(&w.as_str())))
    };
    let choices = says(FIRST_CHOICES);
    let asks = now.elements.iter().any(|e| {
        (e.role.is_text_entry() && !(choices && folded(e).contains("search")))
            || (e.state.contains(ElementState::CHECKABLE) && !choices)
            || matches!(e.role, Role::Slider | Role::Tab | Role::WebView)
            || ["terms", "agree", "accept"]
                .iter()
                .any(|w| words(&folded(e)).iter().any(|has| has == w))
    });
    let taps: Vec<&Element> = now
        .elements
        .iter()
        .filter(|e| answers(e) && e.role != Role::Text)
        .collect();
    let turns = |e: &&Element| {
        let label = folded(e);
        ONWARD.contains(&label.as_str()) || matches!(label.as_str(), "back" | "previous")
    };
    if asks || (!choices && (taps.len() > 3 || !taps.iter().all(turns))) {
        return None;
    }
    let by = match choices && !taps.iter().all(turns) {
        true => &ONWARD[1..4],
        false => ONWARD,
    };
    by.iter()
        .find_map(|one| taps.iter().find(|e| folded(e) == *one))
        .filter(|e| guard::category(e, ask).is_none())
        .map(|e| (*e).clone())
}

/// What a value of several names stands for: `Monday to Friday`, `weekdays`, `Mon, Wed`, `Milk and Eggs`.
fn names_in(value: &str) -> Option<Vec<String>> {
    let value = phonedriver_core::text::fold(value.trim());
    let day = |w: &str| {
        let w = w.trim();
        (w.len() >= 3).then(|| {
            WEEK.iter()
                .position(|d| d.starts_with(w.trim_end_matches('s')))
        })?
    };
    let days = |from: usize, to: usize| {
        let span = (to + 7 - from) % 7;
        Some(
            (0..=span)
                .map(|i| WEEK[(from + i) % 7].to_string())
                .collect(),
        )
    };
    match value.as_str() {
        "weekdays" | "every weekday" => return days(0, 4),
        "weekends" | "every weekend" => return days(5, 6),
        "every day" | "daily" | "all days" => return days(0, 6),
        _ => {}
    }
    for mark in [" to ", " through ", "-", "\u{2013}"] {
        if let Some((a, b)) = value.split_once(mark)
            && let (Some(a), Some(b)) = (day(a), day(b))
        {
            return days(a, b);
        }
    }
    let parts: Vec<String> = value
        .replace(" and ", ",")
        .split(',')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(|p| day(p).map_or_else(|| p.to_string(), |d| WEEK[d].to_string()))
        .collect();
    (parts.len() > 1 || parts.first().is_some_and(|p| WEEK.contains(&p.as_str()))).then_some(parts)
}

fn named(e: &Element, name: &str) -> bool {
    let label = folded(e);
    label == name
        || WEEK.contains(&name) && label.len() >= 2 && name.starts_with(label.trim_end_matches('.'))
}

fn checkbox_row(now: &Rendered, made: &[String], field: Ref) -> Option<usize> {
    let i = now.index_of(field)?;
    let row = row_made(now, made)?;
    let mut repeat = now.elements.iter().enumerate().filter(|(j, e)| {
        e.role == Role::Checkbox && folded(e) == "repeat" && row_of(now, *j) == Some(row)
    });
    if now.dialog_in_front() || repeat.next()?.0 != i || repeat.next().is_some() {
        return None;
    }
    let days_visible = now
        .elements
        .iter()
        .enumerate()
        .any(|(j, e)| row_of(now, j) == Some(row) && WEEK.iter().any(|day| named(e, day)));
    (!days_visible || now.elements[i].state.contains(ElementState::CHECKED)).then_some(row)
}

/// The boxes a value's names are of, and the boxes beside them, each with whether the value names it.
fn boxes(now: &Rendered, names: &[String], row: Option<usize>) -> Option<Vec<(Ref, String, bool)>> {
    let box_of = |e: &Element| {
        answers(e)
            && (e.state.contains(ElementState::CHECKABLE)
                || matches!(e.role, Role::Checkbox | Role::Switch))
            && e.role != Role::Radio
    };
    let all: Vec<usize> = (0..now.elements.len())
        .filter(|&i| box_of(&now.elements[i]) && row.is_none_or(|r| row_of(now, i) == Some(r)))
        .collect();
    let at: Vec<usize> = names
        .iter()
        .map(|name| {
            let mut of = all.iter().filter(|&&i| named(&now.elements[i], name));
            of.next().copied().filter(|_| of.next().is_none())
        })
        .collect::<Option<_>>()?;
    let of_days = names.iter().all(|n| WEEK.contains(&n.as_str()));
    if row.is_some() && of_days {
        let mut days = std::collections::HashSet::new();
        for d in WEEK {
            let mut matches = all.iter().filter(|&&i| named(&now.elements[i], d));
            if !days.insert(now.elements[*matches.next()?].r#ref) || matches.next().is_some() {
                return None;
            }
        }
    }
    let beside = |i: usize| match of_days {
        true => WEEK.iter().any(|d| named(&now.elements[i], d)),
        false => at.iter().any(|&a| now.parents[a] == now.parents[i]),
    };
    let group = all.iter().copied().filter(|&i| beside(i));
    Some(
        group
            .map(|i| {
                let e = &now.elements[i];
                (
                    e.r#ref,
                    e.label.clone().unwrap_or_default(),
                    at.contains(&i),
                )
            })
            .collect(),
    )
}

/// The control that ticks a row: its switch or box, or the one tappable thing in it that has no name.
fn row_control(now: &Rendered, row: usize) -> Option<Element> {
    let e = &now.elements[row];
    if switches(now, e) {
        let inner = now.elements.iter().find(|c| {
            c.r#ref != e.r#ref
                && e.bounds.contains(c.bounds)
                && (c.state.contains(ElementState::CHECKABLE)
                    || matches!(c.role, Role::Switch | Role::Checkbox))
        });
        return Some(inner.unwrap_or(e).clone());
    }
    let on_it = |c: &Element| {
        let mid = c.bounds.center().y;
        c.r#ref != e.r#ref
            && answers(c)
            && folded(c).is_empty()
            && (e.bounds.y..e.bounds.y + e.bounds.h).contains(&mid)
            && c.bounds.h <= e.bounds.h.max(CORNER) + 1.0
    };
    let mut found = now.elements.iter().filter(|c| on_it(c));
    found.next().filter(|_| found.next().is_none()).cloned()
}

/// What a step did, for the reply: the page or the dialog it opened, or what came, went and changed on the page.
pub(super) fn effect(before: &Rendered, now: &Rendered) -> Option<String> {
    const SAID: usize = 3;
    let label = |e: &Element| {
        let l = e.label.as_deref().or(e.value.as_deref())?.trim();
        (!l.is_empty()).then(|| quote(&l.chars().take(40).collect::<String>()))
    };
    let list = |mut all: Vec<String>| {
        all.dedup();
        let more = all.len().saturating_sub(SAID);
        all.truncate(SAID);
        let more = match more {
            0 => String::new(),
            n => format!(" and {n} more"),
        };
        format!("{}{more}", all.join(", "))
    };
    if now.header.popup && !before.header.popup {
        let title = now.elements.iter().find_map(label)?;
        return Some(format!("opened the dialog {title}"));
    }
    if !same_page(before, now) {
        let title = now
            .elements
            .iter()
            .filter(|e| !e.actions.contains(Actions::TAP))
            .find_map(label)?;
        return Some(format!("opened {title}"));
    }
    let all = |r: &Rendered| -> Vec<String> { r.elements.iter().filter_map(label).collect() };
    let (was, is) = (all(before), all(now));
    let gone: Vec<String> = was.iter().filter(|l| !is.contains(l)).cloned().collect();
    let new: Vec<String> = is.iter().filter(|l| !was.contains(l)).cloned().collect();
    let on = ElementState::SELECTED | ElementState::CHECKED;
    let turned: Vec<String> = now
        .elements
        .iter()
        .filter_map(|e| {
            let was = &before.elements[before.index_of(e.r#ref)?];
            let (was, is) = (was.state.intersects(on), e.state.intersects(on));
            (was != is).then_some(())?;
            Some(format!("{} {}", label(e)?, if is { "on" } else { "off" }))
        })
        .collect();
    let mut said = Vec::new();
    if !turned.is_empty() {
        said.push(list(turned));
    }
    if !gone.is_empty() {
        said.push(format!("{} left", list(gone)));
    }
    if !new.is_empty() {
        said.push(format!("{} came", list(new)));
    }
    (!said.is_empty()).then(|| said.join("; "))
}

/// How the job's next step sets what this one opened, said where a job stopped short of it: agents turned the dial and
/// ticked the days one call at a time.
pub(super) fn shortcut(before: &Rendered, now: &Rendered, tapped: &str) -> Option<String> {
    let days = |r: &Rendered| {
        let day = |e: &&Element| {
            e.state.contains(ElementState::CHECKABLE)
                && DAYS.contains(&folded(e).trim_end_matches('.'))
        };
        r.elements.iter().filter(day).count() >= DAYS.len()
    };
    if days(now) && !days(before) {
        return Some("`Repeat = Tuesday, Friday` sets the days in one step".into());
    }
    let (what, value) = super::pick::open_kind(now)?;
    let named = match tapped.is_empty() {
        true => String::new(),
        false => format!(", as `{tapped} = {value}` does from the page before"),
    };
    Some(format!("`{what} = {value}` sets it in one step{named}"))
}

const DAYS: [&str; 7] = [
    "monday",
    "tuesday",
    "wednesday",
    "thursday",
    "friday",
    "saturday",
    "sunday",
];
/// Reads of the screen a terminal's keyboard gets to come up, 200 ms apart.
const KEYBOARD_READS: u32 = 10;

/// What the taps of this job that add something said: a form that `New event` opened is kept by its `Insert event`.
fn opened_by(s: &Session) -> Vec<Vec<String>> {
    s.taps
        .iter()
        .map(|label| words(label))
        .filter(|w| w.first().is_some_and(|w| w == "add"))
        .collect()
}

/// The button that keeps a form as its own title or the tap that opened it says (`Insert event`).
fn keeper(page: &Rendered, opened: &[Vec<String>]) -> Option<String> {
    page.elements
        .iter()
        .find(|e| {
            let of = words(&folded(e));
            let titled = || {
                page.elements
                    .iter()
                    .any(|t| t.r#ref != e.r#ref && words(&folded(t)) == of)
            };
            e.role == Role::Button
                && of.first().is_some_and(|w| w == "add")
                && (opened.contains(&of) || of.len() > 1 && titled())
        })
        .and_then(|e| e.label.clone())
}

/// A page that ends a job with typed text on it and no button that saves it.
pub(super) fn unsaved(now: &Rendered) -> bool {
    editing(now)
        && now.header.keyboard.is_none()
        && keeper(now, &[]).is_none()
        && !now.elements.iter().any(|e| {
            let has = words(&folded(e));
            answers(e)
                && has
                    .first()
                    .is_some_and(|w| matches!(w.as_str(), "save" | "send"))
        })
}

/// Rows are being picked: the page's bar counts them, and leaving it lets go of them.
fn counted(now: &Rendered) -> bool {
    let marked = now.elements.iter().any(|e| {
        e.role != Role::Tab
            && e.state
                .intersects(ElementState::SELECTED | ElementState::CHECKED)
    });
    marked
        && now.elements.iter().any(|e| {
            let label = folded(e);
            let mut said = label.split(' ');
            e.bounds.y < TITLES
                && said.next().is_some_and(|n| n.parse::<u32>().is_ok())
                && said
                    .next()
                    .is_none_or(|w| matches!(w, "selected" | "/" | "of"))
        })
}

fn choosing(now: &Rendered) -> bool {
    counted(now)
        || now
            .elements
            .iter()
            .any(|e| e.role != Role::Tab && e.state.contains(ElementState::SELECTED))
}

struct Door {
    rank: u32,
    tab: bool,
    at: Target,
    label: String,
}

/// Whether a row's own control (`Expand alarm`) is of the row the job added: the only such control, or the one in a
/// row that the job's first look at this page did not have.
fn newest(now: &Rendered, pages: &[Rendered], e: &Element) -> Option<bool> {
    let label = folded(e);
    let same: Vec<usize> = (0..now.elements.len())
        .filter(|&i| folded(&now.elements[i]) == label)
        .collect();
    if same.len() == 1 {
        return Some(true);
    }
    let first = pages.iter().find(|p| same_page(p, now))?;
    let had: HashSet<String> = first.elements.iter().map(folded).collect();
    let new: Vec<usize> = same
        .into_iter()
        .filter(|&i| {
            now.parents[i].is_some_and(|p| {
                let row = folded(&now.elements[p]);
                !row.is_empty() && !had.contains(&row)
            })
        })
        .collect();
    Some(matches!(new.as_slice(), [one] if now.elements[*one].r#ref == e.r#ref))
}

/// Whether a tap by this name starts something new.
pub(super) fn adds(name: &str) -> bool {
    words(name).first().is_some_and(|w| w == "add")
}

/// Whether a row's name says what was set: `7:05 AM Alarm` says `07:05`.
fn says_so(name: &str, value: &str) -> bool {
    let name = phonedriver_core::text::fold(name);
    let Ok(Want::Time { hour, minute }) = Want::parse(value) else {
        let value = words(value);
        let has = words(&name);
        return !value.is_empty() && has.windows(value.len()).any(|w| w == value);
    };
    let parts: Vec<&str> = name.split(|c: char| !c.is_alphanumeric()).collect();
    parts.windows(2).enumerate().any(|(i, two)| {
        let digits: String = two[1].chars().take_while(char::is_ascii_digit).collect();
        let half = match &two[1][digits.len()..] {
            "" => parts.get(i + 2).copied().unwrap_or_default(),
            half => half,
        };
        let shown = match (two[0].parse::<u32>(), half) {
            (Ok(h), "am") => h % 12,
            (Ok(h), "pm") => h % 12 + 12,
            (Ok(h), _) => h,
            _ => return false,
        };
        shown == hour && digits.len() == 2 && digits.parse() == Ok(minute)
    })
}

/// Whether an element is one of several beside each other that have a name.
fn is_row(now: &Rendered, i: usize) -> bool {
    let e = &now.elements[i];
    let beside = |j: usize| {
        j != i
            && now.parents[j] == now.parents[i]
            && now.elements[j].role == e.role
            && !folded(&now.elements[j]).is_empty()
    };
    now.parents[i].is_some() && !folded(e).is_empty() && (0..now.elements.len()).any(beside)
}

/// The row of a list an element stands in: the nearest thing above it that has a name and others like it beside it.
fn row_of(now: &Rendered, i: usize) -> Option<usize> {
    std::iter::successors(now.parents[i], |&i| now.parents[i]).find(|&row| is_row(now, row))
}

/// How often the row the job added is looked at, unfolded once and scrolled past its cut in between.
const ROW_LOOKS: usize = 4;

/// What a tap by name is refused with, before it is sent, when it would touch another row than the one the job added.
pub(super) const ANOTHER_ROW: &str = "that is in another row than the one this job added";

/// The row an element is in when that is another than the one the job added, and the name it was asked by does not
/// say that row.
pub(super) fn another_row(
    now: &Rendered,
    i: usize,
    want: &str,
    made: &[String],
    added_on: Option<&Rendered>,
) -> Option<usize> {
    if made.is_empty() || in_what(want).is_some() || now.dialog_in_front() || editing(now) {
        return None;
    }
    let row = row_of(now, i).or_else(|| is_row(now, i).then_some(i))?;
    let name = folded(&now.elements[row]);
    let named = words(want);
    let asked = words(&name).iter().any(|w| named.contains(w));
    // The form of a new thing can be rows too (`Date`, `Time` in openScale): only the list it is added to has others.
    // A page is that form when it has a title of its own and not the button that adds.
    let has = |r: &Rendered, label: &str| {
        let mut all = r.elements.iter().filter_map(|e| e.label.as_deref());
        all.any(|l| l == label)
    };
    let in_the_list = added_on.is_none_or(|list| {
        let title = now.elements.iter().find(|e| {
            e.bounds.center().y < TITLES
                && !e.actions.contains(Actions::TAP)
                && matches!(e.role, Role::Text | Role::Heading)
        });
        let own_title = title
            .and_then(|e| e.label.as_deref())
            .is_some_and(|title| !has(list, title));
        let mut buttons = list.elements.iter().filter_map(|e| e.label.as_deref());
        !own_title || buttons.any(|l| adds(l) && has(now, l))
    });
    (in_the_list && !asked && !made.iter().any(|value| says_so(&name, value))).then_some(row)
}

/// The row that says the most of what the job set in the thing it added, when one alone does.
fn row_made(now: &Rendered, made: &[String]) -> Option<usize> {
    let rows = (0..now.elements.len()).filter(|&i| is_row(now, i));
    let rows: Vec<usize> = rows.collect();
    let says = |row: &usize| {
        let name = folded(&now.elements[*row]);
        made.iter().filter(|value| says_so(&name, value)).count()
    };
    let most = rows.iter().map(says).max().filter(|n| *n > 0)?;
    let mut best = rows.into_iter().filter(|row| says(row) == most);
    let one = best.next()?;
    best.all(|other| other == one).then_some(one)
}

/// The controls that lead to other controls and change nothing, the likeliest first.
fn doors(
    now: &Rendered,
    pages: &[Rendered],
    want: &str,
    ask: &[Category],
    within: bool,
    tapped: &str,
) -> Vec<Door> {
    let want = words(want);
    let tapped = words(tapped);
    let making = tapped.first().is_some_and(|act| act == "add");
    let form = editing(now);
    let choosing = choosing(now);
    let settings = of_settings(now);
    // A page of Settings that holds one row and no word more leads on: the languages of the personal dictionary.
    let mut said = now.elements.iter().filter(|e| {
        e.role != Role::Other && e.bounds.center().y >= TITLES && !told(e).trim().is_empty()
    });
    let only = match (said.next(), said.next()) {
        (Some(one), None) if of_settings(now) => Some(one.r#ref),
        _ => None,
    };
    let mut doors: Vec<Door> = now
        .elements
        .iter()
        .filter(|e| {
            answers(e)
                && !e.role.is_text_entry()
                && !flips(now, e)
                && e.role != Role::Slider
                && guard::category(e, ask).is_none()
        })
        .filter_map(|e| {
            let label = match folded(e) {
                label if !label.is_empty() => label,
                _ if !counted(now)
                    && e.role == Role::Button
                    && e.bounds.center().x < CORNER
                    && e.bounds.center().y < TITLES =>
                {
                    MENUS[0].to_string()
                }
                _ => return None,
            };
            let has = words(&label);
            let is = |list: &[&str]| list.contains(&label.as_str());
            let rank = if label.split(' ').next() == Some("expand") {
                if form || newest(now, pages, e) != Some(true) {
                    return None;
                }
                0
            } else if is(EXPANDERS) {
                if form { 0 } else { 2 }
            } else if form {
                return None;
            } else if making && tapped.len() > 1 && !has.is_empty() && tapped[1..] == has[..] {
                0
            } else if only == Some(e.r#ref)
                || !choosing
                    && !has.is_empty()
                    && has.iter().all(|w| w.len() > 2 && want.contains(w))
            {
                1
            } else if is(SETTINGS) {
                if making {
                    return None;
                }
                if within { 0 } else { 3 }
            } else if settings && !choosing && has.iter().any(|w| w.len() > 2 && want.contains(w)) {
                2
            } else if is(MENUS) {
                4
            } else if e.role == Role::Tab
                && !counted(now)
                && !e.state.contains(ElementState::SELECTED)
            {
                5
            } else {
                return None;
            };
            Some(Door {
                rank,
                tab: e.role == Role::Tab,
                at: Target::Ref { r#ref: e.r#ref },
                label: e.label.clone().unwrap_or(label),
            })
        })
        .collect();
    doors.sort_by_key(|door| door.rank);
    doors
}

fn is_settings_title(e: &Element) -> bool {
    !answers(e) && e.bounds.center().y < TITLES && SETTINGS.contains(&folded(e).as_str())
}

/// A touch on this row turns something on or off.
fn switches(now: &Rendered, e: &Element) -> bool {
    let turns = |e: &Element| {
        e.state.contains(ElementState::CHECKABLE)
            || matches!(e.role, Role::Switch | Role::Checkbox | Role::Radio)
    };
    turns(e)
        || now
            .elements
            .iter()
            .any(|c| turns(c) && e.bounds.contains(c.bounds))
}

/// `switches`, or a row whose switch the screen does not list.
fn flips(now: &Rendered, e: &Element) -> bool {
    e.state.contains(ElementState::HOLDS_SWITCH) || switches(now, e)
}

/// A tap a search chose by itself turns this on or off, and `want` is not its name.
fn flips_unasked(now: &Rendered, e: &Element, want: &str) -> bool {
    words(&folded(e)) != words(want) && flips(now, e)
}

/// A search is for a page: what it finds there under another name is not turned on or off.
fn lands_on_a_flip(s: &Session, action: &Action, now: &Rendered, want: &str) -> bool {
    wanted(action).is_some_and(|(at, _)| {
        matches!(s.resolve(&at, now), Ok(r) if r.element.as_ref().is_some_and(|e| flips_unasked(now, e, want)))
    })
}

/// Whether the screen is one of the system's Settings.
fn of_settings(now: &Rendered) -> bool {
    now.header.app.as_ref().is_some_and(|a| {
        let id = a.id.to_lowercase();
        let name = a.name.as_deref().map(phonedriver_core::text::fold);
        id == "com.apple.preferences"
            || id.starts_with("com.android.settings")
            || name.is_some_and(|n| SETTINGS.contains(&n.as_str()))
    })
}

/// Whether two reads are of one page: the same app, and most of the labels of the one on the other.
fn same_page(a: &Rendered, b: &Rendered) -> bool {
    let app = |r: &Rendered| r.header.app.as_ref().map(|a| a.id.clone());
    let labels = |r: &Rendered| -> HashSet<String> {
        r.elements.iter().filter_map(|e| e.label.clone()).collect()
    };
    let (la, lb) = (labels(a), labels(b));
    let both = la.intersection(&lb).count();
    app(a) == app(b) && a.header.popup == b.header.popup && both * 10 >= la.len().max(lb.len()) * 7
}

/// How far past its neighbour's middle a dragged row goes, in rows: Android's lists swap two rows only once the one
/// held is past the other (seen in the tiles of quick settings, where a drop on the middle moved nothing).
const PAST: f32 = 0.2;
/// The middle of a drag handle is this far from the end of its row, in points.
const HANDLE: f32 = 24.0;
/// The part of the screen at its top where a page's title or search bar stays as the page scrolls.
const TITLE_PART: f32 = 0.25;
/// How long a page just opened may take to replace the one before it.
const PAGE_WAIT: Duration = Duration::from_secs(2);
// WebView 125 can list a part of a page, or nothing, for as long as the page is open.
pub(super) const PAGE_LISTS: Duration = Duration::from_secs(3);
/// A box refused because of a notification was not touched, and each change to an alarm due soon brings another one.
const BANNERS_PER_BOX: usize = 3;
/// The most drags one `move` takes.
const HOPS: usize = 12;

/// The row or tile of a list that `want` names: by its whole label, else the only one with all its words.
fn cell(now: &Rendered, want: &str) -> Option<usize> {
    let asked = phonedriver_core::text::fold(want.trim());
    let all = words(want);
    let whole = |e: &Element| {
        e.label
            .as_deref()
            .is_some_and(|l| phonedriver_core::text::fold(l.trim()) == asked)
    };
    let rows = |fits: &dyn Fn(&Element) -> bool| -> Vec<usize> {
        let mut rows: Vec<usize> = (0..now.elements.len())
            .filter(|&i| fits(&now.elements[i]))
            .filter_map(|i| listed(now, i))
            .collect();
        rows.dedup();
        rows
    };
    let named = rows(&whole);
    if let Some(&first) = named.first() {
        return Some(first);
    }
    let near = rows(&|e| {
        let has = words(&folded(e));
        !all.is_empty() && all.iter().all(|w| has.contains(w))
    });
    match near.as_slice() {
        [one] => Some(*one),
        _ => None,
    }
}

/// The child of a list that element `i` is or is in.
fn listed(now: &Rendered, i: usize) -> Option<usize> {
    let mut at = i;
    while let Some(up) = now.parents[at] {
        if now.elements[up].collection.is_some()
            || now.elements[up].actions.intersects(Actions::SCROLL)
        {
            return Some(at);
        }
        at = up;
    }
    None
}

/// The rows and tiles of the list `i` is in, as they are read.
fn beside(now: &Rendered, i: usize) -> Vec<usize> {
    let mut all: Vec<usize> = (0..now.elements.len())
        .filter(|&j| now.parents[j] == now.parents[i] && !told(&now.elements[j]).is_empty())
        .collect();
    let row = now.elements[i].bounds.h.max(1.0) / 2.0;
    all.sort_by(|&a, &b| {
        let (a, b) = (
            now.elements[a].bounds.center(),
            now.elements[b].bounds.center(),
        );
        match (a.y - b.y).abs() < row {
            true => a.x.total_cmp(&b.x),
            false => a.y.total_cmp(&b.y),
        }
    });
    all
}

/// The names before and after a row: what a drag changes, and a scroll does not.
fn place(now: &Rendered, what: &str) -> Option<(Option<String>, Option<String>)> {
    let i = cell(now, what)?;
    let list = beside(now, i);
    let at = list.iter().position(|&j| j == i)?;
    let name = |j: Option<&usize>| j.map(|&j| told(&now.elements[j]));
    Some((
        name(at.checked_sub(1).and_then(|p| list.get(p))),
        name(list.get(at + 1)),
    ))
}

/// Where a row can be taken: its handle where the app names one, else its middle, and then the ends of the row, where
/// a handle is drawn that the app does not list.
fn holds(now: &Rendered, i: usize) -> Vec<Point> {
    let row = now.elements[i].bounds;
    let mid = row.center();
    let handle = now.elements.iter().find(|e| {
        let says = folded(e);
        let c = e.bounds.center();
        ["reorder", "drag", "handle"]
            .iter()
            .any(|w| says.contains(w))
            && (row.y..row.y + row.h).contains(&c.y)
            && e.bounds.h <= row.h + 1.0
            && e.r#ref != now.elements[i].r#ref
    });
    if let Some(e) = handle {
        return vec![e.bounds.center()];
    }
    let end = |x: f32| Point { x, y: mid.y };
    vec![mid, end(row.x + row.w - HANDLE), end(row.x + HANDLE)]
}

fn missing(what: &str, now: &Rendered) -> Error {
    Error::NotFound {
        query: what.into(),
        similar: Box::default(),
        scrolls: Vec::new(),
        looked: Box::default(),
        stayed: false,
        above: false,
        dialog: now.dialog_over(),
        covered: None,
        held: None,
        screen: None,
    }
}

/// The same call for a touch the job did not ask for: a human's word for the step itself does not cover it.
/// The control and the row's text of `Select in LK512`.
fn in_what(want: &str) -> Option<(&str, &str)> {
    let (what, row) = [" in ", " for ", " of ", " next to ", " beside "]
        .iter()
        .find_map(|word| want.split_once(word))?;
    let row = row.trim().trim_start_matches("the ").trim_matches('"');
    (!words(what).is_empty() && !words(row).is_empty()).then_some((what.trim(), row))
}

/// The controls of this name, or with none those whose name has all of its words.
fn named_so(now: &Rendered, what: &str) -> Vec<Ref> {
    let want = words(what);
    let of = |fits: &dyn Fn(&[String]) -> bool| -> Vec<Ref> {
        let all = now.elements.iter().filter(|e| answers(e));
        all.filter(|e| fits(&words(&folded(e))))
            .map(|e| e.r#ref)
            .collect()
    };
    let exact = of(&|has| has == want);
    match exact.is_empty() {
        true => of(&|has| want.iter().all(|w| has.contains(w))),
        false => exact,
    }
}

fn says(now: &Rendered, row: &str) -> bool {
    let row = phonedriver_core::text::fold(row);
    let has = |e: &Element| !whole_words(&phonedriver_core::text::fold(&told(e)), &row).is_empty();
    now.elements.iter().any(has)
}

/// Where `part` stands in `text` as words of their own.
pub(super) fn whole_words(text: &str, part: &str) -> Vec<usize> {
    let edge = |c: Option<char>| c.is_none_or(|c| !c.is_alphanumeric());
    text.match_indices(part)
        .map(|(i, _)| i)
        .filter(|&i| {
            edge(text[..i].chars().next_back()) && edge(text[i + part.len()..].chars().next())
        })
        .collect()
}

/// Whether a control stands in a row of its own that is another than the one with the text `row`.
fn of_another(now: &Rendered, control: Ref, row: &str) -> bool {
    let Some(own) = now.index_of(control).and_then(|i| row_of(now, i)) else {
        return false;
    };
    let row = phonedriver_core::text::fold(row);
    let way = |i: usize| std::iter::successors(Some(i), |&i| now.parents[i]);
    let beside = |i: usize| {
        i != own
            && now.parents[i] == now.parents[own]
            && now.elements[i].role == now.elements[own].role
    };
    !(0..now.elements.len())
        .filter(|&i| {
            let said = phonedriver_core::text::fold(&told(&now.elements[i]));
            !whole_words(&said, &row).is_empty()
        })
        .any(|i| way(i).any(|j| j == own) || !way(i).any(beside))
}

/// `Collapse alarm` for `Expand alarm`, and the other way round.
fn undone_by(what: &str) -> Option<String> {
    let what = phonedriver_core::text::fold(what);
    let (act, rest) = what.split_once(' ').unwrap_or((&what, ""));
    let other = match act {
        "expand" => "collapse",
        "collapse" => "expand",
        _ => return None,
    };
    Some(format!("{other} {rest}").trim().to_string())
}

/// The control `what` of the row or card that has the text `row`: the one that shares the smallest part of the screen
/// with it, and on a web page, which is read as running text, the one its own order and gaps tell.
fn of_row(s: &Session, now: &Rendered, raw: &RawTree, what: &str, row: &str) -> Option<Ref> {
    let mut found = named_so(now, what);
    let web = now.elements.iter().any(|e| e.role == Role::WebView);
    found.retain(|r| web || !of_another(now, *r, row));
    if !web {
        let above = |mut i: usize| {
            let mut way = vec![i];
            while let Some(p) = now.parents[i] {
                way.push(p);
                i = p;
            }
            way.reverse();
            way
        };
        let row = phonedriver_core::text::fold(row);
        let rows: Vec<Vec<usize>> = (0..now.elements.len())
            .filter(|&i| {
                let said = phonedriver_core::text::fold(&told(&now.elements[i]));
                !whole_words(&said, &row).is_empty()
            })
            .map(above)
            .collect();
        let shares = |r: &Ref| {
            let way = now.index_of(*r).map(above).unwrap_or_default();
            let with = |row: &Vec<usize>| row.iter().zip(&way).take_while(|(a, b)| a == b).count();
            rows.iter().map(with).max().unwrap_or(0)
        };
        let most = found.iter().map(shares).max()?;
        let mut best = found.iter().filter(|r| shares(r) == most);
        if let (Some(one), None) = (best.next(), best.next()) {
            return (most > 0).then_some(*one);
        }
    }
    let named: Vec<usize> = {
        let want = words(what);
        let of = |fits: &dyn Fn(&[String]) -> bool| -> Vec<usize> {
            let says = |n: &RawNode| fits(&words(n.label.as_deref().unwrap_or_default()));
            let all = raw.nodes.iter().enumerate();
            all.filter(|(_, n)| n.actions.contains(Actions::TAP) && says(n))
                .map(|(i, _)| i)
                .collect()
        };
        let exact = of(&|has| has == want);
        match exact.is_empty() {
            true => of(&|has| want.iter().all(|w| has.contains(w))),
            false => exact,
        }
    };
    let own = &raw.nodes[super::rows::control_in_row(&raw.nodes, &named, row)?];
    found.into_iter().find(|r| {
        let node = s.refs.checked_node(now, raw, *r);
        node.is_ok_and(|n| std::ptr::eq(n, own))
    })
}

/// The lines of another page of a list without what every page of it begins and ends with.
fn rest_of<'a>(lines: impl Iterator<Item = &'a str>, had: &HashSet<String>) -> Vec<String> {
    let lines: Vec<&str> = lines.collect();
    let new = |l: &&str| !had.contains(*l);
    let (Some(first), Some(last)) = (lines.iter().position(new), lines.iter().rposition(new))
    else {
        return Vec::new();
    };
    lines[first..=last].iter().map(|l| l.to_string()).collect()
}

/// Each small picture without a name that stands in a row with words, and that row.
fn row_icons(page: &Rendered, raw: &[phonedriver_core::raw::RawNode]) -> Vec<(Ref, Rect)> {
    let says = |e: &&Element| e.label.is_some() && e.bounds.h <= ROW_HIGH;
    let small = |n: &&phonedriver_core::raw::RawNode| {
        n.role == Role::Image
            && n.label.is_none()
            && n.value.is_none()
            && n.bounds.w <= ICON
            && n.bounds.h <= ICON
    };
    let area = |e: &Element| e.bounds.w * e.bounds.h;
    let row = |at: Rect| {
        let mid = at.center();
        let within = page.elements.iter().filter(says);
        within
            .filter(|e| e.bounds.y <= mid.y && mid.y <= e.bounds.y + e.bounds.h)
            .max_by(|a, b| area(a).total_cmp(&area(b)))
            .map(|e| e.r#ref)
    };
    raw.iter()
        .filter(small)
        .filter_map(|n| Some((row(n.bounds)?, n.bounds)))
        .collect()
}

pub(super) fn unasked(params: &ActParams, action: Action) -> ActParams {
    ActParams {
        action,
        approval: params.approval.filter(|a| *a == Approval::Autonomous),
        approved: None,
        settle: true,
        next: None,
        on: None,
        expect: Vec::new(),
        ..params.clone()
    }
}

/// The control a step names, and whether it names it to set it.
fn aimed_by(action: &Action) -> Option<(&Target, bool)> {
    Some(match action {
        Action::Tap { target, .. } => (target, false),
        Action::Type {
            into: Some(into), ..
        } => (into, true),
        Action::Set { fields, .. } => (&fields.first()?.field, true),
        _ => return None,
    })
}

pub(super) fn wanted(action: &Action) -> Option<(Target, bool)> {
    let (target, field) = aimed_by(action)?;
    matches!(target, Target::Text { .. }).then(|| (target.clone(), field))
}

pub(super) fn relaunch(app: &str, restart: bool) -> Action {
    Action::Launch {
        app: app.to_string(),
        grant: Vec::new(),
        restart,
        jump: None,
        source: false,
    }
}

/// A tap that keeps what was entered, so a dialog after it that only informs is the end of it.
pub(super) fn keeps(action: &Action) -> bool {
    matches!(action, Action::Tap { target: Target::Text { text, .. }, .. }
        if matches!(words(text).first().map(String::as_str), Some("save" | "add" | "ok")))
}

fn saves(action: &Action) -> bool {
    matches!(action, Action::Tap { target: Target::Text { text, .. }, .. }
        if words(text).first().is_some_and(|w| w == "save"))
}

fn aimed_at(action: &Action, now: Target) -> Action {
    let mut action = action.clone();
    match &mut action {
        Action::Tap { target, .. } => *target = now,
        Action::Type { into, .. } => *into = Some(now),
        Action::Set { fields, .. } => {
            if let Some(f) = fields.first_mut() {
                f.field = now;
            }
        }
        _ => {}
    }
    action
}

/// The step stopped because nothing on screen is what it names, and it did nothing yet.
pub(super) fn lost(done: &Result<ActionResult, Error>, target: &Target) -> bool {
    let Target::Text { text, .. } = target else {
        return false;
    };
    match done {
        Err(Error::NotFound { query, .. }) => **query == **text,
        Err(Error::NotReached { .. }) => true,
        Ok(r) => r.stopped.as_ref().is_some_and(|f| {
            f.error["data"]["query"].as_str() == Some(text)
                && f.error["data"]["kind"] != json!("ambiguous")
        }),
        _ => false,
    }
}

impl Actor {
    /// Text for a page that takes keys and lists no field (a terminal): its one big view is tapped for the keyboard,
    /// and the text, of which nothing was sent yet, is typed then.
    pub(super) async fn type_on_the_page(
        &mut self,
        s: &mut Session,
        params: &ActParams,
    ) -> Result<Option<ActionResult>, Error> {
        let now = self.fresh(s).await?;
        let screen = self.screen_size();
        let Some(page) = now
            .elements
            .iter()
            .filter(|e| {
                (answers(e) || e.role == Role::Button)
                    && e.bounds.area() > screen.w * screen.h / 3.0
            })
            .max_by(|a, b| a.bounds.area().total_cmp(&b.bounds.area()))
        else {
            return Ok(None);
        };
        let tap = Action::Tap {
            target: Target::Ref { r#ref: page.r#ref },
            count: None,
            long: None,
            select: None,
        };
        self.press_for(s, params, tap).await?;
        for _ in 0..KEYBOARD_READS {
            if self.fresh(s).await?.header.keyboard.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        self.act_on(s, params.clone()).await.map(Some)
    }

    /// Does a step on a control named by its id that was not on screen: under the keyboard, or further along the page.
    pub(super) async fn reach_id(
        &mut self,
        s: &mut Session,
        params: &ActParams,
    ) -> Result<Option<ActionResult>, Error> {
        let Some((target @ Target::Id { .. }, _)) = aimed_by(&params.action) else {
            return Ok(None);
        };
        let now = self.without_keyboard(s).await?;
        if s.resolve(target, &now).is_err() {
            let consent = Consent {
                approval: params.approval,
                ask: params.ask.clone(),
                approved: params.approved.clone(),
            };
            match self.look_for(s, &consent, Config::action(), target).await {
                Ok(_) => {}
                Err(Error::NotFound { .. }) => return Ok(None),
                Err(e) => return Err(e),
            }
        }
        self.act_on(s, params.clone()).await.map(Some)
    }

    /// `open X`: what the screen names so, else the app of that name. An app's own settings are what `open Settings`
    /// says inside it.
    pub(super) async fn control_or_app(
        &mut self,
        s: &mut Session,
        what: &str,
    ) -> Result<Action, Error> {
        let target = Target::Text {
            text: what.into(),
            role: None,
        };
        let now = self.fresh(s).await?;
        let shown = matches!(
            s.resolve(&target, &now),
            Ok(_) | Err(Error::Ambiguous { .. })
        );
        if !shown && !what.eq_ignore_ascii_case("settings") {
            let device = self.device()?;
            match self.app_named(&*device, what).await {
                Ok(app) if app.name.eq_ignore_ascii_case(what) || app.id.0 == what => {
                    return Ok(relaunch(&app.id.0, false));
                }
                Err(e) if crate::daemon::dropped(&e) => return Err(e),
                _ => {}
            }
        }
        Ok(Action::Tap {
            target,
            count: None,
            long: None,
            select: None,
        })
    }

    /// `Select in LK512`: the control of a name that many rows or cards have, in the one with the text. A list shown a
    /// page at a time is turned to the page with that row first.
    async fn beside_text(
        &mut self,
        s: &mut Session,
        params: &ActParams,
        want: &str,
    ) -> Result<Option<ActionResult>, Error> {
        let Some((what, row)) = in_what(want) else {
            return Ok(None);
        };
        let mut now = self.fresh(s).await?;
        let page = self.paged(&now).await;
        let web = page.is_some();
        if let Some((text, at)) = page
            && whole_words(
                &phonedriver_core::text::fold(&text),
                &phonedriver_core::text::fold(row),
            )
            .is_empty()
        {
            match at {
                Some(at) if self.page_with(s, params, at, row).await? => {
                    now = self.fresh(s).await?
                }
                _ => return Ok(None),
            }
        } else if named_so(&now, what).is_empty() && !web {
            return Ok(None);
        }
        let mut there = false;
        for way in [None, Some(Direction::Down), Some(Direction::Up)] {
            if let Some(direction) = way {
                let to = Action::Scroll {
                    direction,
                    within: None,
                    until: Some(Target::Text {
                        text: row.into(),
                        role: None,
                    }),
                    max: None,
                    collect: None,
                };
                match Box::pin(self.act_now(s, unasked(params, to))).await {
                    Err(e) if crate::daemon::dropped(&e) => return Err(e),
                    Err(Error::Ambiguous { .. }) | Ok(_) => now = self.fresh(s).await?,
                    Err(_) => continue,
                }
            }
            let raw = self.shown().unwrap_or_default();
            let mut at = of_row(s, &now, &raw, what, row);
            if at.is_none()
                && let Some(done) = undone_by(what)
                && of_row(s, &now, &raw, &done, row).is_some()
            {
                let mut here = self.look(s, None).await?;
                here.summary = format!("{} needs no {}: it was done", quote(row), quote(what));
                here.rows = Vec::new();
                return Ok(Some(here));
            }
            if at.is_none() && says(&now, row) {
                there = true;
                let down = Action::Scroll {
                    direction: Direction::Down,
                    within: None,
                    until: None,
                    max: None,
                    collect: None,
                };
                let next = self.press_for(s, params, down).await?;
                let raw = self.shown().unwrap_or_default();
                at = of_row(s, &next, &raw, what, row).or_else(|| {
                    let mut new = named_so(&next, what).into_iter().filter(|_| !web);
                    new.find(|r| now.index_of(*r).is_none() && !of_another(&next, *r, row))
                });
                now = next;
            }
            if let Some(at) = at {
                let mut aimed = params.clone();
                aimed.action = aimed_at(&params.action, Target::Ref { r#ref: at });
                let done = self.act_on(s, aimed).await?;
                return Ok(Some(ActionResult {
                    summary: format!("{} in {}", done.summary, quote(row)),
                    ..done
                }));
            }
        }
        if web && there {
            return Err(Error::Refused {
                detail: format!(
                    "{} is on this page, and it does not show a {} of its own for it",
                    quote(row),
                    quote(what)
                ),
            });
        }
        Ok(None)
    }

    pub(super) async fn reach(
        &mut self,
        s: &mut Session,
        params: &ActParams,
    ) -> Result<Option<ActionResult>, Error> {
        let Some((target, field)) = wanted(&params.action) else {
            return Ok(None);
        };
        let Target::Text { text: want, .. } = &target else {
            return Ok(None);
        };
        if words(want).is_empty() && !want.contains(char::is_alphanumeric) {
            return Ok(None);
        }
        if let Some(done) = Box::pin(self.beside_text(s, params, want)).await? {
            return Ok(Some(done));
        }
        let mut passed = std::mem::take(&mut self.passed);
        // `close` of the new contact in Contacts on iOS throws away what was typed into it.
        let here = self.fresh(s).await?;
        let typed = [&here]
            .into_iter()
            .chain(&passed)
            .chain(s.pages.iter().rev().take(FORM_PAGES))
            .any(|page| page.header.app == here.header.app && editing(page));
        self.cleared = None;
        for (answers, page) in [(DECLINES, false), (OFFERS, true)] {
            let mut declined = unasked(params, params.action.clone());
            declined.expect.clone_from(&params.expect);
            declined.expect.extend(
                answers
                    .iter()
                    .filter(|d| !typed || !matches!(**d, "Close" | "Dismiss"))
                    .map(|d| Order::Dismiss((*d).into()).to_string()),
            );
            if !params.expect.iter().any(|o| o.starts_with("alerts:")) {
                declined.expect.push("alerts:deny".into());
            }
            let note = self.clear_way(s, &declined, target.clone(), page).await?;
            self.cleared = match (self.cleared.take(), note) {
                (Some(had), Some(note)) => Some(format!("{had} · {note}")),
                (had, note) => had.or(note),
            };
        }
        let said = |r: ActionResult, how: &str| ActionResult {
            summary: format!("{}{how}", r.summary),
            ..r
        };
        if self.cleared.is_some() {
            let done = self.act_on(s, params.clone()).await;
            if !lost(&done, &target) {
                return done.map(Some);
            }
        }
        let now = self.fresh(s).await?;
        let ordered = super::reads::scroll_container(&now, Direction::Down).is_some_and(|list| {
            super::reads::numbered_distance(&target, &now, Direction::Down).is_some()
                || super::reads::sorted_distance(&target, &now, Direction::Down, Some(list.r#ref))
                    .is_some()
        });
        if !field && ordered && self.scroll_to(s, params, want, Direction::Down).await? {
            return self.act_on(s, params.clone()).await.map(Some);
        }
        if passed.is_empty() && !looks(&now).is_empty() {
            let consent = Consent {
                approval: params.approval,
                ask: params.ask.clone(),
                approved: params.approved.clone(),
            };
            match self.look_for(s, &consent, Config::action(), &target).await {
                Ok(_) => {
                    let done = self.act_on(s, params.clone()).await;
                    if !field || !lost(&done, &target) {
                        return done.map(Some);
                    }
                }
                Err(e) if crate::daemon::dropped(&e) => return Err(e),
                // Rows alike, come into view together: told apart as they are on a screen at rest.
                Err(Error::Ambiguous { .. }) => {
                    let seen = self.fresh(s).await?;
                    if let Some(at) = foremost(s, &seen, want, &params.action) {
                        let mut aimed = params.clone();
                        aimed.action = aimed_at(&params.action, Target::Ref { r#ref: at });
                        return self.act_on(s, aimed).await.map(Some);
                    }
                }
                Err(_) => {}
            }
            passed = std::mem::take(&mut self.passed);
        }
        if now
            .elements
            .iter()
            .any(|e| e.actions.contains(Actions::SCROLL_UP))
        {
            let up = unasked(
                params,
                Action::Scroll {
                    direction: Direction::Up,
                    within: None,
                    until: Some(target.clone()),
                    max: None,
                    collect: None,
                },
            );
            match Box::pin(self.act_now(s, up)).await {
                Ok(_) => {
                    let done = self.act_on(s, params.clone()).await;
                    if !field || !lost(&done, &target) {
                        return done.map(Some);
                    }
                }
                Err(e) if crate::daemon::dropped(&e) => return Err(e),
                // Rows alike, come into view together: told apart as they are on a screen at rest.
                Err(Error::Ambiguous { .. }) => {
                    let seen = self.fresh(s).await?;
                    if let Some(at) = foremost(s, &seen, want, &params.action) {
                        let mut aimed = params.clone();
                        aimed.action = aimed_at(&params.action, Target::Ref { r#ref: at });
                        return self.act_on(s, aimed).await.map(Some);
                    }
                }
                Err(_) => {}
            }
        }
        let now = self.fresh(s).await?;
        // A field further down the form, named by the text it holds.
        if passed.iter().any(|page| holder(page, want).is_some()) {
            let mut page = now.clone();
            for _ in 0..passed.len() {
                if holder(&page, want).is_some() {
                    break;
                }
                let down = Action::Scroll {
                    direction: Direction::Down,
                    within: None,
                    until: None,
                    max: None,
                    collect: None,
                };
                page = self.press_for(s, params, down).await?;
            }
            if let Some(at) = holder(&page, want) {
                let mut found = params.clone();
                found.action = aimed_at(&params.action, Target::Ref { r#ref: at });
                return self.act_on(s, found).await.map(Some);
            }
        }
        let near = [&now].into_iter().chain(&passed).find_map(|page| {
            let e = alike(page, want, field)
                .or_else(|| less(page, want, field).filter(|_| !field || !of_settings(page)))
                .or_else(|| holding(page, want).filter(|_| !field))
                .filter(|e| field || !undoes(&folded(e), want))
                .filter(|e| field || !flips_unasked(page, e, want))
                .filter(|e| !s.titles(e))?;
            now.index_of(e.r#ref)
                .map(|_| Target::Ref { r#ref: e.r#ref })
                .or_else(|| {
                    e.label
                        .or(e.hint)
                        .map(|text| Target::Text { text, role: None })
                })
        });
        let near = near.or_else(|| match &params.action {
            Action::Set { .. } if by_shown(&now, want).is_some() => {
                by_shown(&now, want).map(|at| Target::Ref { r#ref: at })
            }
            Action::Set { fields, .. } => by_value(&now, want, &fields[0].value, &s.tapped)
                .map(|at| Target::Ref { r#ref: at }),
            _ => None,
        });
        if let Some(at) = near {
            let mut near = params.clone();
            near.action = aimed_at(&params.action, at);
            return self
                .act(s, near)
                .await
                .map(|r| Some(said(r, &format!(" for {}", quote(want)))));
        }
        if let Action::Set { fields, .. } = &params.action
            && Want::parse(&fields[0].value).is_err()
            && !fields[0].secret
            && let Some(label) = [&now]
                .into_iter()
                .chain(&passed)
                .find_map(|page| choice(page, &fields[0].value))
        {
            let mut pick = params.clone();
            pick.action = Action::Tap {
                target: Target::Text {
                    text: label.clone(),
                    role: None,
                },
                count: None,
                long: None,
                select: None,
            };
            let done = self.act_on(s, pick).await?;
            return Ok(Some(said(
                done,
                &format!(
                    ", the choice of that name: no {} is written here",
                    quote(want)
                ),
            )));
        }
        if !field && KEEPS.contains(&phonedriver_core::text::fold(want.trim()).as_str()) {
            return self.keep(s, params, want, &passed).await;
        }
        let mut hunt = Hunt {
            ask: params.ask.clone(),
            began: Instant::now(),
            probes: 0,
            trail: Vec::new(),
            seen: Vec::new(),
            lost: false,
        };
        let mut searched = false;
        // A long list with a search of its own, as a clock's cities: it is asked before any menu is opened.
        let own = now.elements.iter().any(|e| {
            e.role.is_text_entry()
                && e.state.contains(ElementState::FOCUSED)
                && words(&folded(e)).first().is_some_and(|w| w == "search")
        });
        let long = own || passed.len() >= LONG && !of_settings(&now);
        if !field && long && !editing(&now) && !counted(&now) {
            if let Some(row) = Box::pin(self.search(s, params, now.clone(), want)).await? {
                self.passed.clear();
                let mut found = params.clone();
                found.action = aimed_at(&params.action, Target::Ref { r#ref: row });
                let done = self.act_on(s, found).await?;
                return Ok(Some(said(done, " · by the search of this page")));
            }
            for _ in 0..2 {
                if s.last.as_ref().is_some_and(|here| same_page(here, &now)) {
                    break;
                }
                self.press_for(s, params, Action::Press { key: "back".into() })
                    .await?;
            }
        }
        if !field && let Some(done) = self.settings_page(s, &now, want).await? {
            self.passed.clear();
            return Ok(Some(done));
        }
        if of_settings(&now) && !editing(&now) && !ACTS.contains(&want.to_lowercase().as_str()) {
            let found = Box::pin(self.search_settings(s, params, want)).await?;
            if found {
                self.passed.clear();
                let page = self.fresh(s).await?;
                if !field && lands_on_a_flip(s, &params.action, &page, want) {
                    return Ok(None);
                }
                let done = self.act_on(s, params.clone()).await;
                if !lost(&done, &target) {
                    let on = s.last.as_ref().and_then(|now| {
                        let title = now.elements.iter().find(|e| {
                            matches!(e.role, Role::Other | Role::Text)
                                && e.label.is_some()
                                && e.bounds.y < TITLES
                        })?;
                        title.label.clone()
                    });
                    let how = match on {
                        Some(page) => {
                            format!(" · by the search of Settings, on {}", quote(&page))
                        }
                        None => " · by the search of Settings".into(),
                    };
                    return done.map(|r| Some(said(r, &how)));
                }
            }
            // A result can open the page above the setting's own, so that page is looked through.
            searched = !found;
            hunt.began = Instant::now();
        }
        let mut there = match searched {
            true => false,
            false => Box::pin(self.hunt(s, params, &target, &mut hunt, DEPTH, &passed)).await?,
        };
        let mut backs = 0;
        let picking = counted(&now);
        while !there && !picking && !hunt.spent() && (!field || of_settings(&now)) {
            let Some(page) = self.back_a_page(s, params, &target).await? else {
                break;
            };
            backs += 1;
            there = self.is_there(s, &target, &page)
                || !field && Box::pin(self.held_row(s, params, &target, &page, &mut hunt)).await?
                || Box::pin(self.hunt(s, params, &target, &mut hunt, DEPTH, &[])).await?;
        }
        let mut how = String::new();
        if backs > 0 {
            how.push_str(" · from an earlier page");
        }
        if !hunt.trail.is_empty() {
            how.push_str(&format!(" · through {}", hunt.trail.join(" > ")));
        }
        if !there {
            if field {
                s.form = passed;
                s.form.push(now);
            }
            return Ok(None);
        }
        let now = self.fresh(s).await?;
        let mut aimed = params.clone();
        if matches!(s.resolve(&target, &now), Err(Error::NotFound { .. }))
            && let Some(e) = alike(&now, want, field)
        {
            aimed.action = aimed_at(&params.action, Target::Ref { r#ref: e.r#ref });
        }
        if !field && lands_on_a_flip(s, &aimed.action, &now, want) {
            return Ok(None);
        }
        self.act_on(s, aimed).await.map(|r| Some(said(r, &how)))
    }

    /// The first page of an app just opened: a welcome or an offer that can be declined is, unless the job's next step
    /// is on it.
    pub(super) async fn decline_first_page(
        &mut self,
        s: &mut Session,
        params: &ActParams,
        next: Option<Target>,
    ) -> Result<Option<String>, Error> {
        let nothing = Target::Text {
            text: "\u{1}".into(),
            role: None,
        };
        let mut declined = unasked(params, params.action.clone());
        declined.expect.clone_from(&params.expect);
        declined.expect.extend(
            DECLINES[..FIRST]
                .iter()
                .map(|d| Order::Dismiss((*d).into()).to_string()),
        );
        let next = next.unwrap_or(nothing);
        let mut notes: Vec<String> = Vec::new();
        notes.extend(self.clear_way(s, &declined, next.clone(), true).await?);
        let mut turned = Vec::new();
        for _ in 0..WELCOME_PAGES {
            let now = self.fresh(s).await?;
            if !matches!(s.resolve(&next, &now), Err(Error::NotFound { .. })) {
                break;
            }
            let Some(on) = onward(&now, &params.ask) else {
                break;
            };
            let tap = Action::Tap {
                target: Target::Ref { r#ref: on.r#ref },
                count: None,
                long: None,
                select: None,
            };
            let there = self.press_for(s, params, tap).await?;
            turned.push(quote(on.label.as_deref().unwrap_or_default()));
            if there.elements == now.elements {
                break;
            }
        }
        if !turned.is_empty() {
            notes.push(format!(
                "went through its welcome with {}",
                turned.join(", ")
            ));
            notes.extend(self.clear_way(s, &declined, next, true).await?);
        }
        Ok((!notes.is_empty()).then(|| notes.join(" · ")))
    }

    /// A permission the app asks for on the way is declined, unless the job's next step answers it, and the reply
    /// says so: a job that needs it names the answer.
    pub(super) async fn decline_permission(
        &mut self,
        s: &mut Session,
        params: &ActParams,
        next: Option<&Target>,
    ) -> Result<Option<String>, Error> {
        let Some(now) = s.last.clone().filter(|now| !now.header.alerts.is_empty()) else {
            return Ok(None);
        };
        if params.expect.iter().any(|o| o.starts_with("alerts:"))
            || next.is_some_and(|t| !matches!(s.resolve(t, &now), Err(Error::NotFound { .. })))
            || next.is_some_and(|t| {
                matches!(t, Target::Text { text, .. }
                    if phonedriver_core::text::fold(text).contains("allow"))
            })
        {
            return Ok(None);
        }
        let asked = quote(
            now.header.alerts[0]
                .title
                .as_deref()
                .unwrap_or("a permission"),
        );
        // What the job itself brought up (an alarm, a reminder) tells the user by a notification.
        let tells = phonedriver_core::text::fold(&asked).contains("notifications");
        if tells && !matches!(params.action, Action::Launch { .. }) {
            let mut allows = unasked(params, params.action.clone());
            allows.expect = vec!["alerts:allow".into()];
            let nothing = Target::Text {
                text: "\u{1}".into(),
                role: None,
            };
            let note = self.clear_way(s, &allows, nothing, true).await?;
            return Ok(note.map(|_| format!("allowed {asked}, which this needs to tell the user")));
        }
        // Told no, an app may keep nothing, and a second no is for good: it opens the system's settings from then on.
        if saves(&params.action) {
            return Err(Error::Refused {
                detail: format!(
                    "the app asks {asked} before it saves: send the step \"Allow\", which saves it; told no, many an app saves nothing"
                ),
            });
        }
        let own = matches!(params.action, Action::Launch { .. }).then(|| self.asked.clone());
        let mut denies = unasked(params, params.action.clone());
        denies.expect = vec!["alerts:deny".into()];
        let nothing = Target::Text {
            text: "\u{1}".into(),
            role: None,
        };
        let note = self.clear_way(s, &denies, nothing, true).await?;
        // An app told no says why it asked, and offers the system's page or a way past.
        let now = self.fresh(s).await?;
        // Observed with Fossify Music Player: told no it closes, and the steps after it went on in the app behind.
        if note.is_some()
            && let (Some(own), Some(front)) = (&own, &now.header.app)
            && !own.contains(&front.id)
        {
            return Err(Error::Refused {
                detail: format!(
                    "the app closed itself when told no to {asked}: if the job needs this app, open it again with the step \"Allow\" right after it"
                ),
            });
        }
        let mut past = now.elements.iter().filter(|e| {
            now.dialog_over()
                && now.header.alerts.is_empty()
                && e.role == Role::Button
                && DISSENT.contains(&folded(e).as_str())
        });
        let explains = now
            .elements
            .iter()
            .any(|e| words(&folded(e)).iter().any(|w| w == "permission"));
        if note.is_some()
            && explains
            && let (Some(no), None) = (past.next(), past.next())
        {
            let tap = Action::Tap {
                target: Target::Ref { r#ref: no.r#ref },
                count: None,
                long: None,
                select: None,
            };
            self.press_for(s, params, tap).await?;
        }
        Ok(note.map(|_| {
            format!("declined {asked}; if the job needs it, do this again with the step \"Allow\" after it")
        }))
    }

    /// A dialog that only informs, with an `OK` and nothing to choose, is read into the reply and closed, so the steps
    /// after it go on; so are the tips of a tour, also after the last step. One that asks, or whose text the next step
    /// names, is left.
    pub(super) async fn acknowledge(
        &mut self,
        s: &mut Session,
        params: &ActParams,
        next: Option<&Target>,
        dialogs: bool,
    ) -> Result<Option<String>, Error> {
        let mut told = Vec::new();
        while told.len() < WELCOME_PAGES
            && let Some(now) = s.last.clone()
            && next.is_none_or(|t| matches!(s.resolve(t, &now), Err(Error::NotFound { .. })))
            && let Some((ok, said)) = only_informs(&now, &params.ask)
                .filter(|_| dialogs)
                .or_else(|| tip(&now, &params.ask))
                .or_else(|| offered(&now))
        {
            if offered(&now).is_some() {
                self.aimed = None;
                self.aimed_panels = None;
            }
            let label = ok.label.clone().unwrap_or_default();
            let tap = Action::Tap {
                target: Target::Ref { r#ref: ok.r#ref },
                count: None,
                long: None,
                select: None,
            };
            let there = self.press_for(s, params, tap).await?;
            told.push(format!(
                "it said {}, closed with {}",
                quote(&said),
                quote(&label)
            ));
            if there.elements == now.elements {
                break;
            }
        }
        Ok((!told.is_empty()).then(|| told.join(" · ")))
    }

    /// A step's tap that a bar or a panel over its control took: the list is moved a little and the control tapped
    /// again, once; what is still covered stops the job.
    pub(super) async fn uncover(
        &mut self,
        s: &mut Session,
        params: &ActParams,
        done: ActionResult,
    ) -> Result<ActionResult, Error> {
        let covered = |r: &ActionResult| matches!(r.nochange, Some(NoChange::Covered { .. }));
        let named = matches!(&params.action, Action::Tap { target, .. } if !matches!(target, Target::Point { .. }));
        if !covered(&done) || !named {
            return Ok(done);
        }
        let nudge = Action::Swipe {
            direction: Direction::Up,
            from: None,
            distance: Some(0.3),
            fast: false,
        };
        self.press_for(s, params, nudge).await?;
        let again = self.act(s, params.clone()).await?;
        if covered(&again) {
            return Err(Error::Refused {
                detail: format!("{}: something over it took the tap", again.summary),
            });
        }
        Ok(again)
    }

    /// Whether a text had no field to go to: the tap for it fell on the edge that cuts the last field of a form.
    pub(super) fn unfocused(done: &Result<ActionResult, Error>) -> bool {
        const SAYS: &str = "no field has input focus";
        match done {
            Err(Error::Refused { detail }) => detail.starts_with(SAYS),
            Ok(r) => r.stopped.as_ref().is_some_and(|f| {
                f.error["message"]
                    .as_str()
                    .is_some_and(|m| m.contains(SAYS))
            }),
            _ => false,
        }
    }

    /// The step again for a control that a bar over the page's end keeps from a touch, once the page has moved.
    pub(super) async fn out_from_under(
        &mut self,
        s: &mut Session,
        params: &ActParams,
        direction: Direction,
        named_repeat: bool,
    ) -> Result<ActionResult, Error> {
        let Some(target) = aimed_by(&params.action).map(|(t, _)| t.clone()) else {
            return self.act(s, params.clone()).await;
        };
        let scroll = Action::Scroll {
            direction,
            within: None,
            until: None,
            max: None,
            collect: None,
        };
        let now = self.fresh(s).await?;
        let found = match &params.action {
            Action::Set { .. } => s.resolve_field(&target, &now),
            _ => s.resolve(&target, &now),
        };
        let target = match found.ok().and_then(|r| r.element) {
            Some(e) => Target::Ref { r#ref: e.r#ref },
            None => target,
        };
        self.press_for(s, params, scroll).await?;
        let mut again = params.clone();
        again.action = aimed_at(&params.action, target);
        self.act_in_row(s, &again, named_repeat).await
    }

    /// A tap by a name that is further up a page read to its end before. `None` where it is not there either: the
    /// screen is then the one it began on, or the top of the page.
    pub(super) async fn back_up_the_page(
        &mut self,
        s: &mut Session,
        params: &ActParams,
    ) -> Result<Option<ActionResult>, Error> {
        let (Action::Tap { .. }, Some((Target::Text { text, .. }, _))) =
            (&params.action, aimed_by(&params.action))
        else {
            return Ok(None);
        };
        let now = self.fresh(s).await?;
        let up = |e: &Element| e.actions.contains(Actions::SCROLL_UP);
        if now.header.popup || !now.elements.iter().any(up) {
            return Ok(None);
        }
        if !self.scroll_to(s, params, text, Direction::Up).await? {
            return Ok(None);
        }
        self.act(s, params.clone()).await.map(Some)
    }

    /// Drags `what` until it stands right before or after `other`, and reads the order back after every drop: how far
    /// past its neighbour a row has to go, and where it takes hold, differs from list to list.
    pub(super) async fn arrange(
        &mut self,
        s: &mut Session,
        params: &ActParams,
        what: &str,
        other: &str,
        after: bool,
    ) -> Result<ActionResult, Error> {
        let what = &self.label_of(s, params, what).await?;
        let other = &self.label_of(s, params, other).await?;
        let mut now = self.bring(s, params, what).await?;
        let mut way = None;
        if cell(&now, other).is_none() {
            let below = self.scroll_to(s, params, other, Direction::Down).await?;
            if !below && !self.scroll_to(s, params, other, Direction::Up).await? {
                return Err(missing(other, &now));
            }
            way = Some(below);
            now = self.bring(s, params, what).await?;
        }
        let mut grab = 0;
        let mut hops = 0;
        loop {
            let from = cell(&now, what).ok_or_else(|| missing(what, &now))?;
            let list = beside(&now, from);
            let at = list.iter().position(|&i| i == from).unwrap_or_default();
            let goal = match cell(&now, other) {
                Some(by) => {
                    let Some(by) = list.iter().position(|&i| i == by) else {
                        return Err(Error::Refused {
                            detail: format!(
                                "{} and {} are not in one list",
                                quote(what),
                                quote(other)
                            ),
                        });
                    };
                    match (at < by, after) {
                        (true, true) => by,
                        (true, false) => by - 1,
                        (false, true) => by + 1,
                        (false, false) => by,
                    }
                }
                None => {
                    let tall = now.elements[from].bounds.h - NUDGE;
                    let mut whole = (0..list.len())
                        .filter(|&i| i == at || now.elements[list[i]].bounds.h >= tall);
                    match way {
                        Some(true) => whole.next_back(),
                        _ => whole.next(),
                    }
                    .unwrap_or(at)
                }
            };
            let there = cell(&now, other).is_some() && goal == at;
            if there {
                let order: Vec<String> = list
                    .iter()
                    .filter_map(|&i| now.elements[i].label.clone())
                    .collect();
                let mut done = self.look(s, None).await?;
                done.rows = Vec::new();
                done.nochange = None;
                done.summary = format!(
                    "{} {} {} {}: the order in sight is {}",
                    quote(what),
                    if hops > 0 {
                        "now stands"
                    } else {
                        "stood already"
                    },
                    if after { "after" } else { "before" },
                    quote(other),
                    order.join(", ")
                );
                return Ok(done);
            }
            hops += 1;
            if goal == at && hops <= HOPS {
                let scroll = Action::Scroll {
                    direction: match way {
                        Some(true) => Direction::Down,
                        _ => Direction::Up,
                    },
                    within: None,
                    until: None,
                    max: None,
                    collect: None,
                };
                self.press_for(s, params, scroll).await?;
                now = self.bring(s, params, what).await?;
                continue;
            }
            let holds = holds(&now, from);
            if hops > HOPS || grab >= holds.len() {
                return Err(Error::NotSet {
                    detail: format!(
                        "{} did not come to stand {} {}: a drag by its middle and by its edges did not get it there. The list may need its own edit mode first",
                        quote(what),
                        if after { "after" } else { "before" },
                        quote(other)
                    ),
                });
            }
            let own = now.elements[from].bounds;
            let mut to = now.elements[list[goal]].bounds;
            if goal < at && to.h < own.h - NUDGE {
                to.y -= own.h - to.h;
                to.h = own.h;
            }
            let past = |a: f32, b: f32, size: f32| match (b - a).abs() < NUDGE {
                true => 0.0,
                false => b - a + (b - a).signum() * size * PAST,
            };
            let (a, b) = (own.center(), to.center());
            let by = (past(a.x, b.x, to.w), past(a.y, b.y, to.h));
            let start = holds[grab];
            let screen = self.screen_rect();
            let drop = Point {
                x: (start.x + by.0).clamp(1.0, screen.w - 1.0),
                y: (start.y + by.1).clamp(1.0, screen.h - 1.0),
            };
            let point = |p: Point| Target::Point {
                point: crate::wire::PointJson { x: p.x, y: p.y },
            };
            let drag = Action::Drag {
                from: point(start),
                to: point(drop),
            };
            let before = place(&now, what);
            let then = self.press_for(s, params, drag).await?;
            now = match cell(&then, what) {
                Some(_) => then,
                None if !same_page(&now, &then) => {
                    self.press_for(s, params, Action::Press { key: "back".into() })
                        .await?;
                    self.bring(s, params, what).await?
                }
                None => self.bring(s, params, what).await?,
            };
            if place(&now, what) == before {
                grab += 1;
            }
        }
    }

    /// The whole label of the row `what` names, looked for over the pages of the list where it is not in sight.
    async fn label_of(
        &mut self,
        s: &mut Session,
        params: &ActParams,
        what: &str,
    ) -> Result<String, Error> {
        let name = |page: &Rendered| {
            let row = &page.elements[cell(page, what)?];
            Some(row.label.clone().unwrap_or_else(|| what.to_string()))
        };
        let now = self.fresh(s).await?;
        if let Some(label) = name(&now) {
            return Ok(label);
        }
        let consent = Consent {
            approval: params.approval,
            ask: params.ask.clone(),
            approved: params.approved.clone(),
        };
        let target = Target::Text {
            text: what.into(),
            role: None,
        };
        self.passed.clear();
        let found = self.look_for(s, &consent, Config::action(), &target).await;
        let passed = std::mem::take(&mut self.passed);
        match found {
            Err(e) if crate::daemon::dropped(&e) => Err(e),
            Err(e) => match passed.iter().find_map(name) {
                Some(label) => Ok(label),
                None if self.scroll_to(s, params, what, Direction::Up).await? => {
                    let now = self.fresh(s).await?;
                    name(&now).ok_or(e)
                }
                None => Err(e),
            },
            Ok(_) => {
                let now = self.fresh(s).await?;
                name(&now).ok_or_else(|| missing(what, &now))
            }
        }
    }

    /// The screen with `what` on it, scrolled to either way.
    async fn bring(
        &mut self,
        s: &mut Session,
        params: &ActParams,
        what: &str,
    ) -> Result<Rendered, Error> {
        let now = self.fresh(s).await?;
        if cell(&now, what).is_some() {
            return Ok(now);
        }
        for way in [Direction::Down, Direction::Up] {
            if self.scroll_to(s, params, what, way).await? {
                return self.fresh(s).await;
            }
        }
        Err(missing(what, &now))
    }

    async fn scroll_to(
        &mut self,
        s: &mut Session,
        params: &ActParams,
        what: &str,
        direction: Direction,
    ) -> Result<bool, Error> {
        let scroll = Action::Scroll {
            direction,
            within: None,
            until: Some(Target::Text {
                text: what.into(),
                role: None,
            }),
            max: None,
            collect: None,
        };
        match self.press_for(s, params, scroll).await {
            Ok(now) => Ok(cell(&now, what).is_some()),
            Err(e) if crate::daemon::dropped(&e) => Err(e),
            Err(_) => Ok(cell(&self.fresh(s).await?, what).is_some()),
        }
    }

    fn is_there(&self, s: &Session, target: &Target, now: &Rendered) -> bool {
        matches!(s.resolve(target, now), Ok(_) | Err(Error::Ambiguous { .. }))
            || matches!(target, Target::Text { text, .. } if alike(now, text, false).is_some())
    }

    /// What can be told about a step from the screen as it is, before anything is scrolled: it names the page the job
    /// is on, or a control of nearly its name is in sight.
    pub(super) async fn reach_at_once(
        &mut self,
        s: &mut Session,
        params: &ActParams,
    ) -> Result<Option<Result<ActionResult, Error>>, Error> {
        self.passed.clear();
        self.hunted.clear();
        if let Action::Set { fields, .. } = &params.action
            && let [
                crate::wire::SetField {
                    field: Target::Ref { r#ref },
                    ..
                },
            ] = fields.as_slice()
            && let Some(now) = s.last.clone()
            && now.index_of(*r#ref).is_none()
            && let Some(at) = in_its_place(s, &now, *r#ref)
        {
            let mut aimed = params.clone();
            aimed.action = aimed_at(&params.action, Target::Ref { r#ref: at });
            return Ok(Some(self.act_on(s, aimed).await));
        }
        let Some((target, field)) = wanted(&params.action) else {
            return Ok(None);
        };
        let (Some(mut now), Target::Text { text: want, .. }) = (s.last.clone(), &target) else {
            return Ok(None);
        };
        // A form is titled as the button at its end is: `Insert event` on a page of that name is the button.
        if !field && editing(&now) && only_names_the_page(s, &target, &now) {
            now = self.without_keyboard(s).await?;
            let button = Target::Text {
                text: want.clone(),
                role: Some(Role::Button),
            };
            let further = looks(&now).iter().any(|w| w.direction == Direction::Down);
            if further || s.resolve(&button, &now).is_ok() {
                let mut press = params.clone();
                press.action = aimed_at(&params.action, button.clone());
                let done = self.act_on(s, press).await;
                if !lost(&done, &button) {
                    return Ok(Some(done));
                }
                now = self.fresh(s).await?;
            }
        }
        if !field && only_names_the_page(s, &target, &now) {
            let mut there = self.look(s, None).await?;
            there.summary = format!("already on {}", quote(want));
            there.rows = Vec::new();
            return Ok(Some(Ok(there)));
        }
        if let Action::Set { fields, .. } = &params.action
            && (want.contains('*') || DONE.contains(&fields[0].value.to_lowercase().as_str()))
        {
            return Ok(Some(self.act_on(s, params.clone()).await));
        }
        if let Action::Set { fields, .. } = &params.action
            && names_in(&fields[0].value).is_some()
            && !matches!(s.resolve(&target, &now), Ok(r) if r.element.as_ref().is_some_and(|e| e.role.is_text_entry()))
        {
            let done = self.act_on(s, params.clone()).await;
            return Ok((!lost(&done, &target)).then_some(done));
        }
        if let Action::Set { fields, .. } = &params.action
            && fields[0].rows
            && !fields[0].secret
        {
            let rows: Vec<String> = fields[0].value.lines().map(String::from).collect();
            return self
                .add_rows(s, params, want, &rows)
                .await
                .map(|r| Some(Ok(r)));
        }
        let part = match &params.action {
            Action::Set { fields, .. } => name_part(&now, want, &fields[0].value),
            _ => None,
        };
        let front = match s.resolve(&target, &now) {
            Err(Error::Ambiguous { .. }) if part.is_some() => part,
            Err(Error::NotFound { .. }) if part.is_some() => part,
            Err(Error::Ambiguous { .. }) => foremost(s, &now, want, &params.action)
                .or_else(|| in_the_row(&now, want).filter(|_| field)),
            Err(Error::NotFound { .. }) => None,
            _ => return Ok(None),
        };
        if let Some(at) = front {
            let mut aimed = params.clone();
            aimed.action = aimed_at(&params.action, Target::Ref { r#ref: at });
            return Ok(Some(self.act_on(s, aimed).await));
        }
        let said = phonedriver_core::text::fold(want.trim());
        let yes = ASSENT.contains(&said.as_str());
        if !field && (yes || DISSENT.contains(&said.as_str())) {
            return self.answer(s, params, want, yes).await.map(|r| Some(Ok(r)));
        }
        // The keyboard covers the end of a form, where its button is, and leaves half a screen to look through.
        if !field && now.header.keyboard.is_some() {
            now = self.without_keyboard(s).await?;
            if s.resolve(&target, &now).is_ok() {
                return Ok(Some(self.act_on(s, params.clone()).await));
            }
        }
        if !field
            && KEEPS.contains(&said.as_str())
            && let Some(label) = keeper(&now, &opened_by(s))
        {
            return self
                .press_keeper(s, params, want, label)
                .await
                .map(|r| Some(Ok(r)));
        }
        let valued = match &params.action {
            Action::Set { fields, .. } => {
                let open = Want::parse(&fields[0].value)
                    .ok()
                    .and_then(|v| super::pick::open_picker(&now, v));
                open.or_else(|| by_shown(&now, want))
                    .or_else(|| by_value(&now, want, &fields[0].value, &s.tapped))
            }
            Action::Tap { .. } => by_shown(&now, want),
            _ => None,
        };
        let near = valued
            .or_else(|| unnamed(s, &now, want).filter(|_| !field))
            .or_else(|| {
                alike(&now, want, field)
                    .filter(|e| !s.titles(e))
                    .map(|e| e.r#ref)
            })
            .or_else(|| by_id(&now, want).filter(|_| !field))
            .filter(|at| {
                field
                    || now.index_of(*at).is_none_or(|i| {
                        let e = &now.elements[i];
                        !undoes(&folded(e), want) && !flips_unasked(&now, e, want)
                    })
            });
        let Some(near) = near else {
            // `New event` brought up a menu of what can be new, and a scroll would close it.
            let kind = doors(&now, &s.pages, want, &params.ask, false, &s.tapped)
                .into_iter()
                .find(|door| door.rank == 0 && !words(&door.label).is_empty())
                .filter(|door| !door.tab && !hands_on(&s.tapped))
                .filter(|door| words(&s.tapped).get(1..) == Some(words(&door.label).as_slice()));
            let Some(kind) = kind else {
                return Ok(None);
            };
            let tap = Action::Tap {
                target: kind.at,
                count: None,
                long: None,
                select: None,
            };
            self.press_for(s, params, tap).await?;
            let done = self.act_on(s, params.clone()).await;
            return Ok(Some(done.map(|r| ActionResult {
                summary: format!("{} · through {}", r.summary, quote(&kind.label)),
                ..r
            })));
        };
        let mut aimed = params.clone();
        aimed.action = aimed_at(&params.action, Target::Ref { r#ref: near });
        let done = self.act_on(s, aimed).await.map(|r| ActionResult {
            summary: format!("{} for {}", r.summary, quote(want)),
            ..r
        });
        Ok(Some(done))
    }

    /// Aims a step at the row the job added when the control it names is there, or behind that row's own expander, and
    /// not in another row. That other row is never touched on the strength of the control's name alone.
    pub(super) async fn in_the_row_made(
        &mut self,
        s: &mut Session,
        params: &mut ActParams,
    ) -> Result<(), Error> {
        let Some((target @ Target::Text { .. }, _)) = wanted(&params.action) else {
            return Ok(());
        };
        let Target::Text { text: want, .. } = &target else {
            return Ok(());
        };
        if s.made.is_empty() {
            return Ok(());
        }
        // The step before can end while its dialog is still going away.
        let mut now = self.fresh(s).await?;
        for _ in 0..SEARCHES {
            if s.resolve(&target, &now).is_ok() || !now.dialog_in_front() {
                break;
            }
            tokio::time::sleep(SEARCHING).await;
            now = self.fresh(s).await?;
        }
        if in_what(want).is_some() || now.dialog_in_front() || editing(&now) {
            return Ok(());
        }
        let named = words(want);
        let unfolds = |now: &Rendered, i: usize| {
            answers(&now.elements[i])
                && folded(&now.elements[i]).split(' ').next() == Some("expand")
        };
        let inside = |now: &Rendered, row: usize| {
            let mut found = (0..now.elements.len()).filter(|&i| {
                row_of(now, i) == Some(row) && words(&folded(&now.elements[i])) == named
            });
            found.next().map(|i| now.elements[i].r#ref)
        };
        let other = match s.resolve(&target, &now) {
            Ok(found) => {
                let row = found
                    .element
                    .and_then(|e| now.index_of(e.r#ref))
                    .and_then(|i| another_row(&now, i, want, &s.made, s.added_on.as_ref()));
                let Some(row) = row else {
                    return Ok(());
                };
                Some(now.elements[row].label.clone().unwrap_or_default())
            }
            Err(Error::Ambiguous { .. }) => None,
            Err(_) if (0..now.elements.len()).any(|i| unfolds(&now, i)) => None,
            Err(_) => return Ok(()),
        };
        let Some(now) = self.find_the_row_made(s, params, now).await? else {
            return match other {
                Some(other) => Err(Error::Refused {
                    detail: format!(
                        "{} here is in {}, and the row this job added is not in this list; `{want} in …` names the row",
                        quote(want),
                        quote(&other),
                    ),
                }),
                None => Ok(()),
            };
        };
        let Some(own) = row_made(&now, &s.made) else {
            return Ok(());
        };
        let name = now.elements[own].label.clone().unwrap_or_default();
        let (mut now, mut unfolded) = (now, false);
        let mut at = None;
        // The row can be cut by the end of the screen, before it unfolds and after.
        for _ in 0..ROW_LOOKS {
            let Some(own) = row_made(&now, &s.made) else {
                break;
            };
            at = inside(&now, own);
            if at.is_some() {
                break;
            }
            let unfold = (0..now.elements.len())
                .find(|&i| row_of(&now, i) == Some(own) && unfolds(&now, i))
                .filter(|_| !unfolded);
            let on = match unfold {
                Some(i) => Action::Tap {
                    target: Target::Ref {
                        r#ref: now.elements[i].r#ref,
                    },
                    count: None,
                    long: None,
                    select: None,
                },
                None if looks(&now)
                    .iter()
                    .any(|way| way.direction == Direction::Down) =>
                {
                    Action::Scroll {
                        direction: Direction::Down,
                        within: None,
                        until: None,
                        max: None,
                        collect: None,
                    }
                }
                None => break,
            };
            unfolded |= unfold.is_some();
            now = self.press_for(s, params, on).await?;
        }
        match (at, other) {
            (Some(at), _) => {
                params.action = aimed_at(&params.action, Target::Ref { r#ref: at });
                Ok(())
            }
            (None, Some(other)) => Err(Error::Refused {
                detail: format!(
                    "{} here is in {}, not in {}, which this job added; `{want} in …` names the row",
                    quote(want),
                    quote(&other),
                    quote(&name),
                ),
            }),
            (None, None) => Ok(()),
        }
    }

    /// The screen with the row the job added, which a list can keep past its end.
    async fn find_the_row_made(
        &mut self,
        s: &mut Session,
        params: &ActParams,
        mut now: Rendered,
    ) -> Result<Option<Rendered>, Error> {
        for direction in [Direction::Down, Direction::Up] {
            for _ in 0..PAGES {
                if row_made(&now, &s.made).is_some() {
                    return Ok(Some(now));
                }
                if !looks(&now).iter().any(|way| way.direction == direction) {
                    break;
                }
                let on = Action::Scroll {
                    direction,
                    within: None,
                    until: None,
                    max: None,
                    collect: None,
                };
                let next = self.press_for(s, params, on).await?;
                if next.elements == now.elements {
                    break;
                }
                now = next;
            }
        }
        Ok(row_made(&now, &s.made).map(|_| now))
    }

    /// `OK` or `Cancel` as a job wrote it without having seen the dialog: the button that means it, or nothing to do.
    async fn answer(
        &mut self,
        s: &mut Session,
        params: &ActParams,
        want: &str,
        yes: bool,
    ) -> Result<ActionResult, Error> {
        let mut now = self.fresh(s).await?;
        // A dialog pushed up by the keyboard can lose its buttons under it.
        let said = phonedriver_core::text::fold(want.trim());
        if now.elements.iter().any(|e| folded(e) == said) {
            return self.act_on(s, params.clone()).await;
        }
        if now.header.keyboard.is_some() {
            self.hide_keyboard().await?;
            for _ in 0..SEARCHES {
                now = self.fresh(s).await?;
                if now.elements.iter().any(|e| folded(e) == said) {
                    return self.act_on(s, params.clone()).await;
                }
                tokio::time::sleep(SEARCHING).await;
            }
        }
        let buttons: Vec<&Element> = now
            .elements
            .iter()
            .filter(|e| answers(e) && e.role == Role::Button && e.label.is_some())
            .collect();
        let (no, other): (Vec<&Element>, Vec<&Element>) = buttons
            .into_iter()
            .partition(|e| DISSENT.contains(&folded(e).as_str()));
        let asked = now.header.alerts.is_empty() || !yes || want.to_lowercase().contains("allow");
        let meant = match (
            now.dialog_over() && asked,
            yes,
            no.as_slice(),
            other.as_slice(),
        ) {
            (true, true, [_], [one]) | (true, false, [one], _) => Some(one.r#ref),
            _ => None,
        };
        if let Some(at) = meant {
            let mut aimed = params.clone();
            aimed.action = aimed_at(&params.action, Target::Ref { r#ref: at });
            return self.act(s, aimed).await.map(|r| ActionResult {
                summary: format!("{} for {}", r.summary, quote(want)),
                ..r
            });
        }
        if now.dialog_over() {
            return self.act(s, params.clone()).await;
        }
        let mut there = self.look(s, None).await?;
        there.summary = format!("no {} came up, so there was nothing to answer", quote(want));
        there.rows = Vec::new();
        Ok(there)
    }

    /// A web page takes the finger on a button as the end of typing: the keyboard goes, the page moves up under the
    /// finger, and the browser makes no click of it (WebView 125, every time). So the keyboard is put away first.
    pub(super) async fn clear_of_the_keyboard(
        &mut self,
        s: &mut Session,
        action: &Action,
    ) -> Result<(), Error> {
        let Action::Tap { target, .. } = action else {
            return Ok(());
        };
        let Some(last) = s.last.as_ref().filter(|l| l.header.keyboard.is_some()) else {
            return Ok(());
        };
        let button = s.resolve(target, last).ok().and_then(|at| {
            let e = at.element?;
            (e.role == Role::Button && last.in_web_view(e.r#ref)).then_some(())
        });
        if button.is_some() {
            self.without_keyboard(s).await?;
        }
        Ok(())
    }

    pub(super) async fn without_keyboard(&mut self, s: &mut Session) -> Result<Rendered, Error> {
        let mut now = self.fresh(s).await?;
        if now.header.keyboard.is_some() {
            self.hide_keyboard().await?;
            now = self.at_rest(s).await?;
        }
        Ok(now)
    }

    async fn press_keeper(
        &mut self,
        s: &mut Session,
        params: &ActParams,
        want: &str,
        label: String,
    ) -> Result<ActionResult, Error> {
        let mut press = params.clone();
        press.action = aimed_at(
            &params.action,
            Target::Text {
                text: label,
                role: Some(Role::Button),
            },
        );
        let mut done = self.act_on(s, press).await?;
        done.summary.push_str(&format!(" for {}", quote(want)));
        Ok(done)
    }

    /// `Save` on a page with no such button: a page of typed text is left by `back`, which is what keeps it there, and
    /// one of switches has kept them already. `None` where a button with no name may be the one.
    async fn keep(
        &mut self,
        s: &mut Session,
        params: &ActParams,
        want: &str,
        passed: &[Rendered],
    ) -> Result<Option<ActionResult>, Error> {
        let now = self.without_keyboard(s).await?;
        let opened = opened_by(s);
        let keeper = [&now]
            .into_iter()
            .chain(passed)
            .find_map(|page| keeper(page, &opened));
        if let Some(label) = keeper {
            return self.press_keeper(s, params, want, label).await.map(Some);
        }
        let wide = now.header.device.as_ref().map_or(0.0, |d| d.screen.w);
        let unnamed = now.elements.iter().any(|e| {
            let at = e.bounds.center();
            answers(e) && folded(e).is_empty() && at.y < TITLES && at.x > wide / 2.0
        });
        if unnamed || now.dialog_over() {
            return Ok(None);
        }
        let mut there = self.look(s, None).await?;
        there.rows = Vec::new();
        there.summary = format!("no {} on this page", quote(want));
        if !editing(&now) {
            there
                .summary
                .push_str(": a change here is kept as it is made");
            return Ok(Some(there));
        }
        let back = Action::Press { key: "back".into() };
        self.press_for(s, params, back).await?;
        self.back_in_the_app(s, params, &now, None).await?;
        there
            .summary
            .push_str(", so went back, which saves in most apps like that: see below that it did");
        Ok(Some(there))
    }

    /// Whether a field the job sets next is nowhere on the page it already looked over for another.
    pub(super) fn not_on_the_form(&self, s: &Session, action: &Action) -> Option<String> {
        let (target, true) = wanted(action)? else {
            return None;
        };
        let Target::Text { text, .. } = &target else {
            return None;
        };
        let now = s.last.as_ref()?;
        let value = match action {
            Action::Set { fields, .. } => fields[0].value.as_str(),
            _ => "",
        };
        let same = s.form.last().is_some_and(|p| same_page(p, now));
        let there = s.form.iter().any(|p| {
            !matches!(s.resolve(&target, p), Err(Error::NotFound { .. }))
                || alike(p, text, true).is_some()
                || less(p, text, true).is_some()
                || by_value(p, text, value, &s.tapped).is_some()
        });
        (same && !there && !text.contains('*')).then(|| text.clone())
    }

    /// `back` as a job means it, one page back: the first only hid the keyboard where one was up, and one that left the
    /// app opens it again.
    pub(super) async fn back_in_the_app(
        &mut self,
        s: &mut Session,
        params: &ActParams,
        before: &Rendered,
        next: Option<&Target>,
    ) -> Result<Option<String>, Error> {
        let Some(mut now) = s.last.clone() else {
            return Ok(None);
        };
        let app = |r: &Rendered| r.header.app.as_ref().map(|a| a.id.clone());
        let mut said = None;
        // `Add` is not on a page for being in its title, `Add to dictionary`.
        let there = next.is_some_and(|t| match s.resolve(t, &now) {
            Ok(found) => found.element.is_none_or(|e| answers(&e)),
            Err(e) => !matches!(e, Error::NotFound { .. }),
        });
        if before.header.keyboard.is_some()
            && now.header.keyboard.is_none()
            && same_page(before, &now)
            && !there
        {
            let back = Action::Press { key: "back".into() };
            now = self.press_for(s, params, back).await?;
            said = Some("hid the keyboard, then went back".to_string());
        }
        if app(&now) != app(before)
            && s.job_app.is_some()
            && s.job_app.as_deref() == before.header.app.as_ref().map(|a| a.id.as_ref())
            && self.front_page(s, params, false).await.is_some()
        {
            said = Some("that left the app, so it was opened again".into());
        }
        Ok(said)
    }

    /// The job's app again, from wherever a look for a control left it.
    async fn front_page(
        &mut self,
        s: &mut Session,
        params: &ActParams,
        restart: bool,
    ) -> Option<Rendered> {
        let app = s.job_app.clone()?;
        self.press_for(s, params, relaunch(&app, restart))
            .await
            .ok()
    }

    /// The page of the system's Settings that has this very title, opened from anywhere in it: the search of Android 14
    /// does not know `Personal dictionary` (decision D1418).
    async fn settings_page(
        &mut self,
        s: &mut Session,
        now: &Rendered,
        title: &str,
    ) -> Result<Option<ActionResult>, Error> {
        if !of_settings(now) || editing(now) {
            return Ok(None);
        }
        let app = AppId("com.android.settings".into());
        match self.device()?.open_page(&app, title).await {
            Ok(true) => {}
            Err(e) if crate::daemon::dropped(&e) => return Err(e),
            _ => return Ok(None),
        }
        let there = self.at_rest(s).await?;
        let asked = phonedriver_core::text::fold(title.trim());
        if !of_settings(&there) || !there.elements.iter().any(|e| folded(e) == asked) {
            return Ok(None);
        }
        let mut done = self.look(s, None).await?;
        done.observation.text.clear();
        done.summary = format!("opened {}, a page of Settings", quote(title));
        Ok(Some(done))
    }

    /// Finds a setting the way a person does who does not know its page: by the search of the system's Settings.
    async fn search_settings(
        &mut self,
        s: &mut Session,
        params: &ActParams,
        want: &str,
    ) -> Result<bool, Error> {
        let Some(front) = self.front_page(s, params, true).await else {
            return Ok(false);
        };
        let named = Target::Text {
            text: want.into(),
            role: None,
        };
        if s.resolve(&named, &front).is_ok_and(|r| {
            r.element
                .is_none_or(|e| !super::set::only_mentions(&e, want))
        }) {
            return Ok(true);
        }
        let Some(mut row) = self.search(s, params, front, want).await? else {
            return Ok(false);
        };
        // A result with no path under it can be a page of the front list or a row deep in another page: `Location`
        // is both, and the search listed the accessibility button's first (Android 14).
        let bare = s.last.as_ref().is_some_and(|now| {
            now.index_of(row)
                .map(|i| &now.elements[i])
                .is_some_and(|e| e.value.is_none() && e.hint.is_none())
        });
        if bare && let Some(front) = self.front_page(s, params, true).await {
            let consent = Consent {
                approval: params.approval,
                ask: params.ask.clone(),
                approved: params.approved.clone(),
            };
            let asked = words(want);
            let page = Target::Text {
                text: want.strip_prefix("Use ").unwrap_or(want).into(),
                role: None,
            };
            match self.look_for(s, &consent, Config::action(), &page).await {
                Ok((found, _))
                    if found
                        .element
                        .as_ref()
                        .is_some_and(|e| words(&folded(e)) == asked) =>
                {
                    return Ok(true);
                }
                Err(e) if crate::daemon::dropped(&e) => return Err(e),
                _ => {}
            }
            self.passed.clear();
            match self.search(s, params, front, want).await? {
                Some(again) => row = again,
                None => return Ok(false),
            }
        }
        let tap = Action::Tap {
            target: Target::Ref { r#ref: row },
            count: None,
            long: None,
            select: None,
        };
        self.press_for(s, params, tap).await?;
        Ok(true)
    }

    /// Types `want` in the page's own search and gives the first result that says it.
    async fn search(
        &mut self,
        s: &mut Session,
        params: &ActParams,
        front: Rendered,
        want: &str,
    ) -> Result<Option<Ref>, Error> {
        let finds = |now: &Rendered, field: bool| {
            now.elements
                .iter()
                .find(|e| {
                    answers(e)
                        && (e.role.is_text_entry() || !field)
                        && words(&folded(e)).iter().any(|w| w == "search")
                })
                .map(|e| (e.r#ref, e.role.is_text_entry()))
        };
        let Some((at, typed)) = finds(&front, true).or_else(|| finds(&front, false)) else {
            return Ok(None);
        };
        let tap = |at: Ref| Action::Tap {
            target: Target::Ref { r#ref: at },
            count: None,
            long: None,
            select: None,
        };
        let into = match typed {
            true => at,
            false => {
                let open = self.press_for(s, params, tap(at)).await?;
                match finds(&open, true) {
                    Some((into, _)) => into,
                    None => return Ok(None),
                }
            }
        };
        // The switch on a setting's own page: `Use location` is found as `Location`.
        let asked = want
            .strip_prefix("Use ")
            .filter(|_| of_settings(&front))
            .unwrap_or(want);
        let typing = Action::Type {
            text: asked.to_string(),
            into: Some(Target::Ref { r#ref: into }),
            mode: None,
            secret: false,
            submit: false,
            append: false,
        };
        let mut found = match self.press_for(s, params, typing).await {
            Err(Error::Refused { .. }) => return Ok(None),
            typed => typed?,
        };
        let of = phonedriver_core::text::fold(asked.trim());
        let result = |now: &Rendered| {
            let rows = || {
                now.elements
                    .iter()
                    .filter(|e| answers(e) && !e.role.is_text_entry())
            };
            let all = words(want);
            rows()
                .find(|e| folded(e) == of)
                .or_else(|| {
                    rows().find(|e| {
                        let has = words(&folded(e));
                        all.iter().all(|w| has.contains(w))
                    })
                })
                .map(|e| e.r#ref)
        };
        for _ in 0..SEARCHES {
            if let Some(row) = result(&found) {
                return Ok(Some(row));
            }
            tokio::time::sleep(SEARCHING).await;
            found = self.fresh(s).await?;
        }
        // What it typed would go on filtering the page: Fossify Calendar kept `Take note` in its search. That field
        // took no empty value either, only the erasing keys.
        for mode in [None, Some(TypeMode::Keys)] {
            let clear = Action::Type {
                text: String::new(),
                into: Some(Target::Ref { r#ref: into }),
                mode,
                secret: false,
                submit: false,
                append: false,
            };
            let now = match self.press_for(s, params, clear).await {
                Err(e) if crate::daemon::dropped(&e) => return Err(e),
                Err(_) => break,
                Ok(now) => now,
            };
            let left = now
                .index_of(into)
                .and_then(|i| now.elements[i].value.as_deref());
            if left.unwrap_or_default().is_empty() {
                break;
            }
        }
        Ok(None)
    }

    /// A field whose value is several names: the boxes of that name are checked and those beside them are not, after
    /// the field itself is opened or turned on where the boxes are behind it.
    async fn set_boxes(
        &mut self,
        s: &mut Session,
        params: &ActParams,
        field: &Target,
        names: &[String],
        mut opened: bool,
        required: Option<Ref>,
    ) -> Result<Option<ActionResult>, Error> {
        let mut now = self.fresh(s).await?;
        let mut last = None;
        let tap = |at: Ref| ActParams {
            action: Action::Tap {
                target: Target::Ref { r#ref: at },
                count: None,
                long: None,
                select: None,
            },
            next: None,
            on: None,
            ..params.clone()
        };
        let scope = |now: &Rendered, s: &Session| {
            required
                .map(|at| {
                    checkbox_row(now, &s.made, at).ok_or_else(|| Error::NotSet {
                        detail: "the checkbox is no longer in the added row".into(),
                    })
                })
                .transpose()
        };
        let row = scope(&now, s)?;
        if boxes(&now, names, row).is_none() {
            let Ok(Resolved {
                element: Some(e), ..
            }) = s.resolve(field, &now)
            else {
                return Ok(None);
            };
            if e.role.is_text_entry() || e.state.contains(ElementState::CHECKED) {
                return Ok(None);
            }
            last = Some(Box::pin(self.act_now(s, tap(e.r#ref))).await?);
            let had = now.dialog_in_front();
            let began = Instant::now();
            loop {
                now = self.fresh(s).await?;
                opened = now.index_of(e.r#ref).is_none() || now.dialog_in_front() && !had;
                // A web page's list of choices comes a moment after the tap (WebView 125).
                let waits = e.state.contains(ElementState::COLLAPSED);
                if boxes(&now, names, scope(&now, s)?).is_some()
                    || !waits
                    || began.elapsed() > PAGE_LISTS
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
        let Some(all) = boxes(&now, names, scope(&now, s)?) else {
            return Ok(None);
        };
        let on = |e: &Element| {
            e.state
                .intersects(ElementState::SELECTED | ElementState::CHECKED)
        };
        let (mut yes, mut no) = (Vec::new(), Vec::new());
        for &(at, ref label, want) in &all {
            let is = |now: &Rendered| now.index_of(at).map(|i| on(&now.elements[i]));
            if is(&now) == Some(!want) {
                self.setting_boxes = true;
                let mut tapped = Box::pin(self.act_now(s, tap(at))).await;
                for _ in 0..BANNERS_PER_BOX {
                    if !matches!(&tapped, Err(e) if self.under_a_banner(e)) {
                        break;
                    }
                    if let Err(e) = self.banner_gone(s).await {
                        tapped = Err(e);
                        break;
                    }
                    tapped = Box::pin(self.act_now(s, tap(at))).await;
                }
                self.setting_boxes = false;
                last = Some(tapped.map_err(|e| {
                    if required.is_some() && last.is_some() {
                        Error::NotSet {
                            detail: format!("could not finish choosing boxes: {e}"),
                        }
                    } else {
                        e
                    }
                })?);
                now = self.fresh(s).await?;
                if required.is_some() && boxes(&now, names, scope(&now, s)?).as_ref() != Some(&all)
                {
                    return Ok(None);
                }
            }
            if is(&now) != Some(want) {
                return Err(Error::NotSet {
                    detail: format!("{} did not change when it was tapped", quote(label)),
                });
            }
            if want {
                yes.push(label.as_str())
            } else {
                no.push(label.as_str())
            }
        }
        if required.is_some()
            && all.iter().any(|(at, _, want)| {
                now.index_of(*at)
                    .is_none_or(|i| on(&now.elements[i]) != *want)
            })
        {
            return Ok(None);
        }
        if opened && let Some(ok) = super::set::agree(&now) {
            last = Some(Box::pin(self.act_now(s, tap(ok))).await?);
        }
        let mut done = match last {
            Some(done) => done,
            None => self.look(s, None).await?,
        };
        done.rows = Vec::new();
        done.nochange = None;
        done.summary = format!("on: {}", yes.join(", "));
        if !no.is_empty() {
            done.summary.push_str(&format!(" · off: {}", no.join(", ")));
        }
        if let Action::Set { fields, .. } = &params.action
            && let [one] = fields.as_slice()
            && !one.secret
            && (required.is_some()
                || matches!(field, Target::Text { text, .. } if text.trim().eq_ignore_ascii_case("repeat")))
            && names.iter().all(|n| WEEK.contains(&n.as_str()))
        {
            s.journal.push(journal::manual(&format!(
                "set Repeat = {} on the row you just edited, then resume",
                one.value
            )));
        }
        Ok(Some(done))
    }

    /// A row of a list for each value: the empty field of that name, a new one that Enter or the list's own `Add`
    /// brings up, or the one field that Enter empties again.
    async fn add_rows(
        &mut self,
        s: &mut Session,
        params: &ActParams,
        want: &str,
        rows: &[String],
    ) -> Result<ActionResult, Error> {
        let named = |e: &Element| {
            let has = words(e.hint.as_deref().or(e.label.as_deref()).unwrap_or_default());
            has.is_empty() || words(want).iter().any(|w| has.contains(w))
        };
        let empty = |now: &Rendered| {
            now.elements
                .iter()
                .rfind(|e| {
                    e.role.is_text_entry()
                        && e.value.as_deref().is_none_or(str::is_empty)
                        && named(e)
                })
                .map(|e| e.r#ref)
        };
        let adds = |now: &Rendered| {
            let to_add = |e: &&Element| {
                let has = words(&folded(e));
                answers(e)
                    && has.first().is_some_and(|w| w == "add")
                    && (has.len() == 1
                        || has[1..]
                            .iter()
                            .any(|w| words(want).contains(w) || w == "item" || w == "row"))
            };
            let mut found = now.elements.iter().filter(to_add);
            found
                .next()
                .filter(|_| found.next().is_none())
                .map(|e| e.r#ref)
                .or_else(|| by_id(now, "Add item"))
        };
        let tap = |at: Ref| Action::Tap {
            target: Target::Ref { r#ref: at },
            count: None,
            long: None,
            select: None,
        };
        let enter = || Action::Press {
            key: "enter".into(),
        };
        let mut now = self.fresh(s).await?;
        let mut last = None;
        let mut filled = None;
        let mut one_field = false;
        for (n, row) in rows.iter().enumerate() {
            if n > 0 && empty(&now).is_none() {
                now = self.press_for(s, params, enter()).await?;
                one_field = filled.is_some() && empty(&now) == filled;
            }
            if empty(&now).is_none()
                && let Some(add) = adds(&now)
            {
                now = self.press_for(s, params, tap(add)).await?;
            }
            let field = match (empty(&now), n) {
                (Some(at), _) => Target::Ref { r#ref: at },
                (None, 0) => Target::Text {
                    text: want.into(),
                    role: None,
                },
                (None, _) => {
                    return Err(Error::NotSet {
                        detail: format!(
                            "{n} of {} rows are in, to {}: no empty {} came for the next",
                            rows.len(),
                            quote(&rows[n - 1]),
                            quote(want)
                        ),
                    });
                }
            };
            filled = match &field {
                Target::Ref { r#ref } => Some(*r#ref),
                _ => None,
            };
            let mut one = params.clone();
            if let Action::Set { fields, .. } = &mut one.action {
                fields[0].field = field;
                fields[0].value.clone_from(row);
                fields[0].rows = false;
            }
            let done = self.act_on(s, one).await?;
            if done.stopped.is_some() {
                return Ok(done);
            }
            last = Some(done);
            now = self.fresh(s).await?;
        }
        // The one field of a list that takes its rows by Enter still holds the last of them.
        if one_field {
            self.press_for(s, params, enter()).await?;
        }
        let mut done = match last {
            Some(done) => done,
            None => self.look(s, None).await?,
        };
        done.rows = Vec::new();
        done.nochange = None;
        done.fields.clear();
        done.summary = format!(
            "added {} rows of {}: {}",
            rows.len(),
            quote(want),
            rows.join(", ")
        );
        Ok(done)
    }

    /// Every row a pattern fits, here and further down the list, set as `value` says: by the row's own switch or box,
    /// or by the one control in it that has no name, as a task list draws its circle.
    async fn set_rows(
        &mut self,
        s: &mut Session,
        params: &ActParams,
        names: &[String],
        value: &str,
    ) -> Result<Option<ActionResult>, Error> {
        let value = phonedriver_core::text::fold(value.trim());
        let want = !matches!(value.as_str(), "off" | "unchecked" | "undone" | "no");
        let on = |e: &Element| {
            e.state
                .intersects(ElementState::SELECTED | ElementState::CHECKED)
        };
        let mut did: Vec<String> = Vec::new();
        let mut last = None;
        let mut now = self.fresh(s).await?;
        // `Milk` is the row `Milk` and not `Oat milk` as well: a row that says more is taken only where no row says
        // just that and it is the only one.
        let names: Vec<String> = names
            .iter()
            .map(|n| phonedriver_core::text::fold(n.trim()))
            .collect();
        let loose = names.iter().any(|n| n.contains('*'));
        let mut left: Vec<String> = Vec::new();
        let mut longer: Vec<(String, String)> = Vec::new();
        for _ in 0..PAGES {
            loop {
                if !loose {
                    for (i, e) in now.elements.iter().enumerate() {
                        let Some(label) = e.label.as_deref() else {
                            continue;
                        };
                        let own = phonedriver_core::text::fold(label.trim());
                        for n in names.iter().filter(|n| **n != own && fits(n, label)) {
                            let found = (n.clone(), label.to_string());
                            if e.role != Role::Tab
                                && !e.role.is_text_entry()
                                && !longer.contains(&found)
                                && row_control(&now, i).is_some()
                            {
                                longer.push(found);
                            }
                        }
                    }
                }
                let row = (0..now.elements.len()).find_map(|i| {
                    let e = &now.elements[i];
                    let label = e.label.clone()?;
                    let of = e.role != Role::Tab
                        && !e.role.is_text_entry()
                        && match loose {
                            true => names.iter().any(|n| fits(n, &label)),
                            false => names.contains(&phonedriver_core::text::fold(label.trim())),
                        }
                        && !did.contains(&label);
                    of.then(|| Some((label, row_control(&now, i)?))).flatten()
                });
                let Some((label, control)) = row else {
                    break;
                };
                let turns = switches(&now, &control);
                if !(turns && on(&control) == want) {
                    let tap = ActParams {
                        action: Action::Tap {
                            target: Target::Ref {
                                r#ref: control.r#ref,
                            },
                            count: None,
                            long: None,
                            select: None,
                        },
                        next: None,
                        on: None,
                        ..params.clone()
                    };
                    let before = now.clone();
                    last = Some(Box::pin(self.act_now(s, tap)).await?);
                    now = self.fresh(s).await?;
                    // A list that sorts what is done to its end gives the row another place and ref.
                    let is = now
                        .index_of(control.r#ref)
                        .map(|i| now.elements[i].clone())
                        .or_else(|| {
                            (0..now.elements.len())
                                .find(|&i| {
                                    now.elements[i].label.as_ref() == Some(&label)
                                        && now.elements[i].role != Role::Tab
                                })
                                .and_then(|i| row_control(&now, i))
                        });
                    if turns && is.is_none() {
                        left.push(label.clone());
                    }
                    let stuck = match turns {
                        true => is.is_some_and(|e| on(&e) != want),
                        false => effect(&before, &now).is_none(),
                    };
                    if stuck {
                        return Err(Error::NotSet {
                            detail: format!(
                                "{} did not change when its control was tapped",
                                quote(&label)
                            ),
                        });
                    }
                }
                did.push(label);
            }
            let Some(down) = looks(&now)
                .into_iter()
                .find(|way| way.direction == Direction::Down)
            else {
                break;
            };
            let scroll = Action::Scroll {
                direction: Direction::Down,
                within: Some(Target::Ref { r#ref: down.holder }),
                until: None,
                max: None,
                collect: None,
            };
            let further = self.press_for(s, params, scroll).await?;
            if matches!(diff(&now, &further), DiffOrFull::Diff(c) if c.is_empty()) {
                break;
            }
            now = further;
        }
        let missing: Vec<&String> = names
            .iter()
            .filter(|n| {
                !loose
                    && !did
                        .iter()
                        .any(|d| phonedriver_core::text::fold(d.trim()) == **n)
            })
            .collect();
        let mut only = Vec::new();
        for n in missing {
            let of: Vec<&String> = longer
                .iter()
                .filter(|(m, _)| m == n)
                .map(|(_, l)| l)
                .collect();
            match of.as_slice() {
                [one] => only.push((*one).clone()),
                [] if did.is_empty() && names.len() == 1 => return Ok(None),
                [] => {
                    return Err(Error::NotSet {
                        detail: format!(
                            "no row is named {}; {}",
                            quote(n),
                            match did.is_empty() {
                                true => "nothing was changed".to_string(),
                                false => format!("these are {value}: {}", did.join(", ")),
                            }
                        ),
                    });
                }
                many => {
                    let many: Vec<String> = many.iter().map(|m| quote(m)).collect();
                    return Err(Error::NotSet {
                        detail: format!(
                            "{} rows fit {}: {}; name the one meant, or `*{n}*` for all{}",
                            many.len(),
                            quote(n),
                            many.join(", "),
                            match did.is_empty() {
                                true => String::new(),
                                false => format!("; these are {value}: {}", did.join(", ")),
                            }
                        ),
                    });
                }
            }
        }
        if !only.is_empty() {
            let up = Action::Scroll {
                direction: Direction::Up,
                within: None,
                until: Some(Target::Text {
                    text: only[0].clone(),
                    role: None,
                }),
                max: None,
                collect: None,
            };
            if s.last.as_ref().is_some_and(|now| {
                !now.elements
                    .iter()
                    .any(|e| e.label.as_ref() == Some(&only[0]))
            }) {
                self.press_for(s, params, up).await?;
            }
            let rest = Box::pin(self.set_rows(s, params, &only, &value)).await?;
            return Ok(rest.map(|mut rest| {
                if !did.is_empty() {
                    rest.summary.push_str(&format!(", {}", did.join(", ")));
                }
                rest
            }));
        }
        if did.is_empty() {
            return Ok(None);
        }
        let named: Vec<String> = did.iter().map(|d| quote(d)).collect();
        let mut done = match last {
            Some(done) => done,
            None => self.look(s, None).await?,
        };
        done.rows = Vec::new();
        done.nochange = None;
        done.summary = format!("{value}: {} ({})", named.join(", "), did.len());
        if !left.is_empty() {
            done.summary.push_str(&format!(
                " · left the list when tapped: {}",
                left.join(", ")
            ));
        }
        Ok(Some(done))
    }

    pub(super) async fn act_in_row(
        &mut self,
        s: &mut Session,
        params: &ActParams,
        named_repeat: bool,
    ) -> Result<ActionResult, Error> {
        if named_repeat
            && let Action::Set { fields, .. } = &params.action
            && let [one] = fields.as_slice()
            && let Target::Ref { r#ref } = one.field
            && !one.secret
            && !one.rows
            && let Some(names) = names_in(&one.value)
            && names.iter().all(|n| WEEK.contains(&n.as_str()))
            && let Some(now) = &s.last
            && let Some(i) = now.index_of(r#ref)
            && now.elements[i].role == Role::Checkbox
            && folded(&now.elements[i]) == "repeat"
            && !s.made.is_empty()
        {
            return Box::pin(self.set_boxes(s, params, &one.field, &names, false, Some(r#ref)))
                .await?
                .ok_or_else(|| Error::NotSet {
                    detail: "could not find all choices in the added row".into(),
                });
        }
        self.act(s, params.clone()).await
    }

    /// A step of a `do`: as `act`, and a value of several names goes to the boxes of those names.
    async fn act_on(&mut self, s: &mut Session, params: ActParams) -> Result<ActionResult, Error> {
        if let Action::Set { fields, .. } = &params.action
            && let [one] = fields.as_slice()
            && let Target::Text { text, .. } = &one.field
            && (text.contains('*') || DONE.contains(&one.value.to_lowercase().as_str()))
        {
            // A row's own label can have a comma in it.
            let whole = s.last.as_ref().is_some_and(|now| {
                let asked = phonedriver_core::text::fold(text.trim());
                now.elements.iter().any(|e| folded(e) == asked)
            });
            let names: Vec<String> = match whole {
                true => vec![text.clone()],
                false => text
                    .split(',')
                    .map(|n| n.trim().to_string())
                    .filter(|n| !n.is_empty())
                    .collect(),
            };
            let done = Box::pin(self.set_rows(s, &params, &names, &one.value)).await?;
            return done.ok_or_else(|| Error::NotSet {
                detail: format!("no row on this page fits {} and has a control", quote(text)),
            });
        }
        if let Action::Set { fields, .. } = &params.action
            && let [one] = fields.as_slice()
            && let Some(names) = names_in(&one.value)
        {
            let boxed =
                Box::pin(self.set_boxes(s, &params, &one.field, &names, false, None)).await?;
            if let Some(done) = boxed {
                return Ok(done);
            }
            let done = self.act(s, params.clone()).await;
            // A list further down the page is only opened once the `set` has scrolled to it.
            if done.as_ref().is_ok_and(|r| !r.ok)
                && boxes(&self.fresh(s).await?, &names, None).is_some()
                && let Some(boxed) =
                    Box::pin(self.set_boxes(s, &params, &one.field, &names, true, None)).await?
            {
                return Ok(boxed);
            }
            return done;
        }
        self.act(s, params).await
    }

    pub(super) async fn press_for(
        &mut self,
        s: &mut Session,
        params: &ActParams,
        action: Action,
    ) -> Result<Rendered, Error> {
        let app = |s: &Session| s.last.as_ref()?.header.app.as_ref().map(|a| a.id.clone());
        let was_on = app(s);
        let sub = unasked(params, action);
        Box::pin(self.act_now(s, sub)).await?;
        let now = self.fresh(s).await?;
        if app(s) != was_on {
            self.aimed = None;
            self.aimed_panels = None;
        }
        Ok(now)
    }

    /// Holds the row of this page the job had opened: many lists keep what can be done to a row (`Archive`) in the bar
    /// or menu a long press brings, not on the row's own page.
    async fn held_row(
        &mut self,
        s: &mut Session,
        params: &ActParams,
        target: &Target,
        page: &Rendered,
        hunt: &mut Hunt,
    ) -> Result<bool, Error> {
        let row = s.taps.iter().rev().find_map(|label| {
            let of = words(label);
            let mut rows = page.elements.iter().filter(|e| {
                !of.is_empty()
                    && words(&folded(e)) == of
                    && !matches!(e.role, Role::Button | Role::Tab | Role::Image)
                    && !e.role.is_text_entry()
                    && !flips(page, e)
            });
            rows.next().filter(|_| rows.next().is_none())
        });
        let Some((at, label)) = row.map(|e| (e.r#ref, e.label.clone().unwrap_or_default())) else {
            return Ok(false);
        };
        let hold = Action::Tap {
            target: Target::Ref { r#ref: at },
            count: None,
            long: Some(800),
            select: None,
        };
        let held = match self.press_for(s, params, hold).await {
            Ok(held) => held,
            Err(e) if crate::daemon::dropped(&e) => return Err(e),
            Err(_) => return Ok(false),
        };
        if held.elements == page.elements {
            return Ok(false);
        }
        hunt.trail
            .push(format!("a long press on {}", quote(&label)));
        if self.is_there(s, target, &held)
            || Box::pin(self.hunt(s, params, target, hunt, DEPTH, &[])).await?
        {
            return Ok(true);
        }
        hunt.trail.pop();
        self.press_for(s, params, Action::Press { key: "back".into() })
            .await?;
        Ok(false)
    }

    /// One page back, when the job came to this one from another of the same app and nothing typed would be lost.
    async fn back_a_page(
        &mut self,
        s: &mut Session,
        params: &ActParams,
        target: &Target,
    ) -> Result<Option<Rendered>, Error> {
        let here = self.fresh(s).await?;
        let app = |r: &Rendered| r.header.app.as_ref().map(|a| a.id.clone());
        let mut looks = 0;
        while s.pages.last().is_some_and(|p| same_page(p, &here)) {
            s.pages.pop();
            looks += 1;
        }
        let untouched = looks <= 1;
        let behind = here.dialog_in_front()
            && s.pages
                .last()
                .is_some_and(|p| !matches!(s.resolve(target, p), Err(Error::NotFound { .. })));
        // An app opens where it was left, which can be a page deep inside it.
        let left_open = s.pages.is_empty()
            && s.job_app.is_some()
            && s.job_app.as_deref() == here.header.app.as_ref().map(|a| a.id.as_ref())
            && !unsaved(&here);
        if editing(&here) && !(untouched && (behind || left_open))
            || !left_open && s.pages.last().is_none_or(|p| app(p) != app(&here))
        {
            return Ok(None);
        }
        for _ in 0..2 {
            let back = Action::Press { key: "back".into() };
            let now = self.press_for(s, params, back).await?;
            if app(&now) != app(&here) {
                s.pages.clear();
                let front = self.front_page(s, params, false).await;
                return Ok(front.filter(|p| !same_page(p, &here)));
            }
            if !same_page(&here, &now) {
                return Ok(Some(now));
            }
        }
        Ok(None)
    }

    /// Selects every row, here and further down, whose label has the words of `matching`, or fits it where it has a
    /// `*`: the first by a long press, where the rows have no box to check.
    pub(super) async fn select_all(
        &mut self,
        s: &mut Session,
        params: &ActParams,
        matching: &str,
    ) -> Result<ActionResult, Error> {
        let mut chosen: Vec<String> = Vec::new();
        let on = |e: &Element| {
            e.state
                .intersects(ElementState::SELECTED | ElementState::CHECKED)
        };
        let mut now = self.fresh(s).await?;
        let mut last = None;
        for _ in 0..PAGES {
            loop {
                let next = now.elements.iter().find(|e| {
                    let label = e.label.as_deref().unwrap_or_default();
                    answers(e)
                        && !e.role.is_text_entry()
                        && !matches!(e.role, Role::Tab)
                        && fits(matching, label)
                        && !chosen.iter().any(|c| c == label)
                });
                let Some(row) = next.cloned() else {
                    break;
                };
                let label = row.label.clone().unwrap_or_default();
                if !on(&row) {
                    let boxed = row.state.contains(ElementState::CHECKABLE);
                    let tap = Action::Tap {
                        target: Target::Ref { r#ref: row.r#ref },
                        count: None,
                        long: (chosen.is_empty() && !boxed).then_some(800),
                        select: None,
                    };
                    let sub = ActParams {
                        action: tap,
                        next: None,
                        on: None,
                        ..params.clone()
                    };
                    last = Some(Box::pin(self.act_now(s, sub)).await?);
                    now = self.fresh(s).await?;
                    let choosing = now.elements.iter().any(|e| {
                        (e.role != Role::Tab && on(e)) || folded(e).ends_with(" selected")
                    });
                    if !choosing {
                        return Err(Error::Refused {
                            detail: format!(
                                "a long press on {} selected nothing, so its rows are not chosen this way",
                                quote(&label)
                            ),
                        });
                    }
                }
                chosen.push(label);
            }
            let Some(down) = looks(&now)
                .into_iter()
                .find(|way| way.direction == Direction::Down)
            else {
                break;
            };
            let sub = ActParams {
                action: Action::Scroll {
                    direction: Direction::Down,
                    within: Some(Target::Ref { r#ref: down.holder }),
                    until: None,
                    max: None,
                    collect: None,
                },
                next: None,
                on: None,
                ..params.clone()
            };
            let moved = Box::pin(self.act_now(s, sub)).await?;
            let further = self.fresh(s).await?;
            let same = matches!(diff(&now, &further), DiffOrFull::Diff(c) if c.is_empty());
            last = Some(moved);
            now = further;
            if same {
                break;
            }
        }
        if chosen.is_empty() {
            return Err(Error::NotFound {
                query: matching.into(),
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
        let named: Vec<String> = chosen.iter().map(|c| quote(c)).collect();
        let mut done = match last {
            Some(done) => done,
            None => self.look(s, None).await?,
        };
        done.rows = Vec::new();
        done.nochange = None;
        done.summary = format!("selected {}: {}", chosen.len(), named.join(", "));
        Ok(done)
    }

    /// Scrolls the page back to its beginning, over so many screens at most, and says whether it got there.
    async fn up_to_the_top(
        &mut self,
        s: &mut Session,
        params: &ActParams,
        most: usize,
    ) -> Result<(Rendered, bool), Error> {
        let mut now = self.fresh(s).await?;
        for n in 0..most {
            let area = |e: &Element| e.bounds.w * e.bounds.h;
            let Some(up) = now
                .elements
                .iter()
                .filter(|e| e.actions.contains(Actions::SCROLL_UP))
                .max_by(|a, b| area(a).total_cmp(&area(b)))
                .map(|e| e.r#ref)
            else {
                return Ok((now, true));
            };
            let scroll = match n < 2 {
                true => Action::Scroll {
                    direction: Direction::Up,
                    within: Some(Target::Ref { r#ref: up }),
                    until: None,
                    max: None,
                    collect: None,
                },
                // Far down a long list: flung, since nothing on the way is read.
                false => Action::Swipe {
                    direction: Direction::Down,
                    from: Some(Target::Ref { r#ref: up }),
                    distance: Some(0.4),
                    fast: true,
                },
            };
            let above = self.press_for(s, params, scroll).await?;
            if matches!(diff(&now, &above), DiffOrFull::Diff(c) if c.is_empty()) {
                return Ok((above, true));
            }
            now = above;
        }
        Ok((now, false))
    }

    /// Opens every row that fits, or every row of the list where none does, reads what its page or the row itself then
    /// shows, and comes back: a comparison of details that a list does not print, in one step.
    pub(super) async fn read_each(
        &mut self,
        s: &mut Session,
        params: &ActParams,
        matching: &str,
    ) -> Result<ActionResult, Error> {
        let began = Instant::now();
        let (mut list, _) = self.up_to_the_top(s, params, PAGES * 2).await?;
        let screen = self.screen_rect().w;
        let rows_of = |now: &Rendered, any: bool| -> Vec<(Ref, String, Rect)> {
            let mut holders: Vec<usize> = looks(now)
                .into_iter()
                .filter_map(|way| now.index_of(way.holder))
                .chain((0..now.elements.len()).filter(|&i| now.elements[i].collection.is_some()))
                .collect();
            let area = |i: usize| now.elements[i].bounds.w * now.elements[i].bounds.h;
            holders.sort_by(|a, b| area(*b).total_cmp(&area(*a)));
            let under = |mut i: usize, of: usize| loop {
                match now.parents.get(i).copied().flatten() {
                    Some(p) if p == of => break true,
                    Some(p) => i = p,
                    None => break false,
                }
            };
            let rows_in = |holder: Option<usize>, share: f32| -> Vec<(Ref, String, Rect)> {
                let mut rows: Vec<(usize, &Element)> = now
                    .elements
                    .iter()
                    .enumerate()
                    .filter(|(i, e)| {
                        answers(e)
                            && e.actions.contains(Actions::TAP)
                            && !e.role.is_text_entry()
                            && !matches!(
                                e.role,
                                Role::Tab | Role::Switch | Role::Checkbox | Role::Radio
                            )
                            && (!e.state.contains(ElementState::CHECKABLE)
                                || e.role == Role::Button && e.bounds.w * 2.0 > screen)
                            && !told(e).is_empty()
                            && (any || fits(matching, &told(e)))
                            && holder.is_none_or(|h| under(*i, h))
                            && (!any
                                || e.bounds.w
                                    > share * holder.map_or(screen, |h| now.elements[h].bounds.w))
                    })
                    .collect();
                let taken: Vec<usize> = rows.iter().map(|(i, _)| *i).collect();
                rows.retain(|(i, _)| !taken.iter().any(|t| t != i && under(*i, *t)));
                rows.into_iter()
                    .map(|(_, e)| (e.r#ref, told(e), e.bounds))
                    .collect()
            };
            let Some(&first) = holders.first() else {
                return rows_in(None, 0.5);
            };
            let found = rows_in(Some(first), 0.5);
            if !found.is_empty() {
                return found;
            }
            // A strip of filters over a list short enough to need no scrolling, as Files has it (Android 14).
            let loose = rows_in(None, 0.5);
            if loose.len() > 1 {
                return loose;
            }
            // Files as tiles, two beside each other, each with its name and its size.
            let details: Vec<Ref> = now
                .elements
                .iter()
                .filter(|e| e.value.is_some() || e.hint.is_some())
                .map(|e| e.r#ref)
                .collect();
            let mut tiles = rows_in(None, 0.3);
            tiles.retain(|(at, _, _)| details.contains(at));
            if tiles.len() > 1 { tiles } else { found }
        };
        let any = matching == "*" || rows_of(&list, false).is_empty();
        let tap = |at: Ref| Action::Tap {
            target: Target::Ref { r#ref: at },
            count: None,
            long: None,
            select: None,
        };
        let point = |x: f32, y: f32| Target::Point {
            point: crate::wire::PointJson { x, y },
        };
        let back = || Action::Press { key: "back".into() };
        let mut read: Vec<(String, Vec<String>)> = Vec::new();
        let mut why = None;
        // Where the row read last is on the list as it is now, and whether rows open where they are.
        let mut last: Option<(f32, f32)> = None;
        let mut unfolds = false;
        for _ in 0..EACH * 3 {
            let here = rows_of(&list, any);
            let next = here.iter().find(|(_, _, at)| {
                last.is_none_or(|(x, y)| at.y > y + 1.0 || at.y > y - 1.0 && at.x > x + 1.0)
            });
            let down = looks(&list)
                .into_iter()
                .find(|way| way.direction == Direction::Down)
                .and_then(|way| Some(list.elements[list.index_of(way.holder)?].clone()));
            let low = |at: &Rect| {
                down.as_ref()
                    .is_some_and(|h| at.y > h.bounds.y + h.bounds.h * 0.45)
            };
            let Some((at, name, _)) =
                next.filter(|(_, _, at)| !(unfolds && last.is_some() && low(at)))
            else {
                let Some(holder) = down else {
                    break;
                };
                let top = holder.bounds.y + holder.bounds.h * 0.2;
                // The row read last goes near the top: it stays whole in sight, so the rows after it are known from the ones
                // before it, alike or not.
                let from = last.map(|(_, y)| y).filter(|y| *y > top + 20.0);
                let meant = from.map_or(-holder.bounds.h * 0.7, |y| top - y);
                let move_on = match from {
                    Some(y) => Action::Drag {
                        from: point(holder.bounds.center().x, y),
                        to: point(holder.bounds.center().x, top),
                    },
                    None => Action::Scroll {
                        direction: Direction::Down,
                        within: Some(Target::Ref {
                            r#ref: holder.r#ref,
                        }),
                        until: None,
                        max: None,
                        collect: None,
                    },
                };
                self.press_for(s, params, move_on).await?;
                let further = self.at_rest(s).await?;
                let after = rows_of(&further, any);
                let same = here.len() == after.len()
                    && here
                        .iter()
                        .zip(&after)
                        .all(|(a, b)| a.1 == b.1 && (a.2.y - b.2.y).abs() < 1.0);
                if same {
                    match next {
                        Some(_) => unfolds = false,
                        None => break,
                    }
                } else if let Some((x, y)) = last {
                    let Some(by) = moved(&here, &after, meant) else {
                        why = Some("the list went further than the rows in sight".into());
                        break;
                    };
                    last = Some((x, y + by));
                }
                list = further;
                continue;
            };
            if read.len() == EACH || began.elapsed() > EACH_TIME {
                why = Some(format!("stopped after {} rows", read.len()));
                break;
            }
            let (at, name) = (*at, name.clone());
            last = next.map(|(_, _, at)| (at.x, at.y));
            self.press_for(s, params, tap(at)).await?;
            let mut opened = self.at_rest(s).await?;
            if offered(&opened).is_some() {
                self.acknowledge(s, params, None, false).await?;
                opened = self.at_rest(s).await?;
            }
            // The page is still there when most of what it said beside its rows is.
            let beside: HashSet<String> = list
                .elements
                .iter()
                .filter(|e| !here.iter().any(|(_, _, at)| at.contains(e.bounds)))
                .map(told)
                .filter(|t| !t.is_empty())
                .collect();
            let shown: HashSet<String> = opened.elements.iter().map(told).collect();
            let kept = beside.intersection(&shown).count();
            // A folder opens in the page it is listed on: its own row is gone then.
            let there = rows_of(&opened, true)
                .iter()
                .any(|(_, n, _)| n.starts_with(name.as_str()));
            if opened.header.popup || there && kept * 3 > beside.len() * 2 {
                unfolds = !opened.header.popup;
                let mut had: HashMap<String, usize> = HashMap::new();
                for e in &list.elements {
                    *had.entry(told(e)).or_default() += 1;
                }
                let mut said: Vec<String> = Vec::new();
                let mut more = |page: &Rendered, had: &mut HashMap<String, usize>, on: bool| {
                    for t in page.elements.iter().map(told).filter(|t| !t.is_empty()) {
                        match had.get_mut(&t).filter(|n| **n > 0) {
                            Some(n) => *n -= 1,
                            None if t == name => {}
                            // Another row, cut by the edge.
                            None if on && here.iter().any(|(_, n, _)| n.contains(&t)) => {}
                            None => {
                                let t = match t.strip_prefix(&name) {
                                    Some(more) => more.trim_start_matches(" · ").to_string(),
                                    None => t,
                                };
                                if !said.contains(&t) {
                                    said.push(t);
                                }
                            }
                        }
                    }
                };
                more(&opened, &mut had.clone(), false);
                // The last row unfolds past the end of the screen.
                let mut opened = opened;
                let past = looks(&opened)
                    .into_iter()
                    .find(|way| way.direction == Direction::Down)
                    .filter(|_| unfolds && down.is_none());
                if let Some(past) = past {
                    let scroll = Action::Scroll {
                        direction: Direction::Down,
                        within: Some(Target::Ref { r#ref: past.holder }),
                        until: None,
                        max: None,
                        collect: None,
                    };
                    self.press_for(s, params, scroll).await?;
                    opened = self.at_rest(s).await?;
                    more(&opened, &mut had, true);
                }
                read.push((name.clone(), said));
                let close = match opened.header.popup {
                    true => Some(back()),
                    false => rows_of(&opened, true)
                        .iter()
                        .filter(|(_, n, _)| n.starts_with(name.as_str()))
                        .min_by(|a, b| {
                            let off = |r: &Rect| (r.y - last.unwrap_or_default().1).abs();
                            off(&a.2).total_cmp(&off(&b.2))
                        })
                        .map(|(at, _, _)| tap(*at)),
                };
                if let Some(close) = close {
                    self.press_for(s, params, close).await?;
                }
            } else {
                let mut said: Vec<String> = Vec::new();
                for page in self.whole_page(s, &opened).await? {
                    for t in page.elements.iter().map(told) {
                        if !t.is_empty() && !said.contains(&t) {
                            said.push(t);
                        }
                    }
                }
                if said.len() <= FEW {
                    said.extend(self.picture_of(s, &name, said.len()).await?);
                }
                read.push((name.clone(), said));
                for _ in 0..2 {
                    let now = self.press_for(s, params, back()).await?;
                    if rows_of(&now, any).iter().any(|(_, n, _)| *n == name) {
                        break;
                    }
                }
            }
            let now = self.at_rest(s).await?;
            let after = rows_of(&now, any);
            if after.is_empty() {
                why = Some(format!(
                    "`back` did not return to the list from {}",
                    quote(&name)
                ));
                break;
            }
            let Some(by) = moved(&here, &after, 0.0) else {
                why = Some("the list moved when a row was closed".into());
                break;
            };
            last = last.map(|(x, y)| (x, y + by));
            list = now;
        }
        if read.is_empty() && why.is_none() && matching == "*" {
            let mut page = self.look_down(s, params, None).await?;
            page.summary = "no list with rows to open here, so this is the page".into();
            return Ok(page);
        }
        if read.is_empty() && why.is_none() {
            return Err(Error::NotFound {
                query: matching.into(),
                similar: Box::default(),
                scrolls: Vec::new(),
                looked: Box::default(),
                stayed: false,
                above: false,
                dialog: list.dialog_over(),
                covered: None,
                held: None,
                screen: None,
            });
        }
        // What every page says, as its menus and headings, is no answer.
        let common: HashSet<String> = match read.as_slice() {
            [first, rest @ ..] if rest.len() > 1 => first
                .1
                .iter()
                .filter(|t| rest.iter().all(|(_, said)| said.contains(t)))
                .cloned()
                .collect(),
            _ => HashSet::new(),
        };
        let mut done = self.look(s, None).await?;
        done.nochange = None;
        done.summary = format!("read each of {} rows", read.len());
        if let Some(why) = why {
            done.summary.push_str(&format!(" · {why}"));
        }
        let mut lines: Vec<String> = read
            .iter()
            .map(|(name, said)| {
                let own: Vec<&str> = said
                    .iter()
                    .filter(|t| !common.contains(*t) && *t != name)
                    .map(String::as_str)
                    .collect();
                let mut own = own.join(" · ");
                if own.chars().count() > EACH_TEXT {
                    own = own.chars().take(EACH_TEXT).chain(['…']).collect();
                }
                format!("{}: {own}", quote(name))
            })
            .collect();
        if !common.is_empty() {
            let all: Vec<String> = said_by_all(&read, &common);
            lines.push(format!("on every one: {}", all.join(" · ")));
        }
        done.rows = lines;
        Ok(done)
    }

    /// The screen once two reads of it say the same: a row that unfolds is drawn a line at a time.
    pub(super) async fn at_rest(&mut self, s: &mut Session) -> Result<Rendered, Error> {
        let said = |r: &Rendered| -> Vec<(String, i32)> {
            r.elements
                .iter()
                .map(|e| (told(e), e.bounds.y as i32))
                .collect()
        };
        let mut now = self.fresh(s).await?;
        for _ in 0..8 {
            tokio::time::sleep(Duration::from_millis(120)).await;
            let again = self.fresh(s).await?;
            if said(&again) == said(&now) {
                return Ok(again);
            }
            now = again;
        }
        Ok(now)
    }

    /// The page in front and every screen of it further down; it is left where it ends.
    async fn whole_page(
        &mut self,
        s: &mut Session,
        first: &Rendered,
    ) -> Result<Vec<Rendered>, Error> {
        let mut pages = vec![first.clone()];
        if !looks(first).iter().any(|w| w.direction == Direction::Down) {
            return Ok(pages);
        }
        self.passed.clear();
        let consent = Consent {
            approval: None,
            ask: Vec::new(),
            approved: None,
        };
        let nothing = Target::Text {
            text: "\u{1}".into(),
            role: None,
        };
        match self.look_for(s, &consent, Config::action(), &nothing).await {
            Err(Error::NotFound { .. }) | Ok(_) => {}
            Err(e) => return Err(e),
        }
        pages.extend(std::mem::take(&mut self.passed));
        pages.push(self.fresh(s).await?);
        Ok(pages)
    }

    /// Waits until the browser shows the page a job just opened: the one there before stays on the screen and in the
    /// page's text until the new one comes, and a read of it answers for the wrong page (WebView 125). Android only
    /// brings a browser to the front, and opens nothing, for the very address it was started with: that address is
    /// sent once more with an empty `#`, which no server sees.
    pub(super) async fn page_came(
        &mut self,
        s: &mut Session,
        params: &ActParams,
        url: &str,
    ) -> Result<(), Error> {
        s.paged.clear();
        let plain = |u: &str| {
            let u = u.split_once("://").map_or(u, |(_, rest)| rest);
            let u = u.strip_prefix("www.").unwrap_or(u);
            u.trim_end_matches(['/', '#']).to_lowercase()
        };
        let mut first = None;
        for again in [false, true] {
            if again {
                let open = Action::Open {
                    url: format!("{url}#"),
                    app: None,
                };
                self.press_for(s, params, open).await?;
            }
            let began = Instant::now();
            while began.elapsed() < PAGE_WAIT {
                let Ok(page) = self.device()?.page(None).await else {
                    return Ok(());
                };
                let here = plain(&page.url);
                let first = first.get_or_insert_with(|| here.clone());
                if here == plain(url) || here != *first {
                    self.fresh(s).await?;
                    return Ok(());
                }
                tokio::time::sleep(Duration::from_millis(150)).await;
            }
            if url.contains('#') {
                break;
            }
        }
        Ok(())
    }

    /// On a web page, brings a step's control into view through the browser where it is not on the screen, in one
    /// request. Where the page's own list stays behind, a tap goes to the place the browser gives; not for a control
    /// that would need the person's word, since the approval guard reads that list.
    pub(super) async fn along_the_page(
        &mut self,
        s: &mut Session,
        params: &ActParams,
    ) -> Result<Option<ActionResult>, Error> {
        let Some((target @ Target::Text { text, .. }, _)) = aimed_by(&params.action) else {
            return Ok(None);
        };
        let Some(now) = s.last.clone().filter(|now| self.on_the_web(now)) else {
            return Ok(None);
        };
        if !matches!(s.resolve(target, &now), Err(Error::NotFound { .. })) {
            return Ok(None);
        }
        let Some(spot) = self.device()?.page_to(text).await.unwrap_or_default() else {
            return Ok(None);
        };
        let began = Instant::now();
        let mut seen = self.fresh(s).await?;
        while !matches!(
            s.resolve(target, &seen),
            Ok(_) | Err(Error::Ambiguous { .. })
        ) {
            if began.elapsed() > PAGE_LISTS {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
            seen = self.fresh(s).await?;
        }
        let asks = |name: &String| {
            [Role::Button, Role::Link]
                .iter()
                .any(|role| crate::daemon::guard::classify(*role, name).is_some())
        };
        let plain = matches!(
            params.action,
            Action::Tap {
                count: None,
                long: None,
                select: None,
                ..
            }
        );
        if !matches!(s.resolve(target, &seen), Err(Error::NotFound { .. }))
            || !plain
            || seen.header.keyboard.is_some()
            || spot.names.iter().any(asks)
        {
            return Ok(None);
        }
        let Some(view) = seen
            .elements
            .iter()
            .find(|e| e.role == Role::WebView)
            .map(|e| e.bounds)
            .filter(|_| (0.0..1.0).contains(&spot.x) && (0.0..1.0).contains(&spot.y))
        else {
            return Ok(None);
        };
        let mut there = params.clone();
        there.action = aimed_at(
            &params.action,
            Target::Point {
                point: crate::wire::PointJson {
                    x: view.x + view.w * spot.x,
                    y: view.y + view.h * spot.y,
                },
            },
        );
        let done = self.act(s, there).await?;
        Ok(Some(ActionResult {
            summary: format!("{} for {}", done.summary, quote(text)),
            ..done
        }))
    }

    pub(super) fn on_the_web(&self, now: &Rendered) -> bool {
        let half = self.screen_size().h / 2.0;
        let web = |e: &Element| e.role == Role::WebView && e.bounds.h > half;
        !now.dialog_in_front() && now.elements.iter().any(web)
    }

    /// Whether a job's `back` would leave more than its last tap opened: a web page that shows its sections in place
    /// keeps no history of them, so `back` after `Minutes` left the club's site. What the job goes on to is on the
    /// page now, as it was before that tap.
    pub(super) fn still_here(&self, s: &Session, next: &Target) -> bool {
        let Some(now) = s.last.as_ref().filter(|now| self.on_the_web(now)) else {
            return false;
        };
        let earlier = s.pages.iter().rev().find(|p| p.elements != now.elements);
        let on = |page: &Rendered| {
            let found = s.resolve(next, page).ok()?.element?;
            (answers(&found) && !found.role.is_text_entry()).then(|| (found.role, folded(&found)))
        };
        earlier.is_some_and(|before| on(before).is_some_and(|was| on(now) == Some(was)))
    }

    /// The page from its beginning: the screen as `look` lists it there, and what is further down.
    pub(super) async fn look_down(
        &mut self,
        s: &mut Session,
        params: &ActParams,
        find: Option<&str>,
    ) -> Result<ActionResult, Error> {
        let now = self.fresh(s).await?;
        if self.on_the_web(&now)
            && let Ok(page) = self
                .page(crate::wire::PageParams {
                    grep: find.map(String::from),
                    all: false,
                })
                .await
            && let Some(text) = page["text"].as_str().filter(|t| !t.is_empty())
        {
            let mut seen = self.look(s, None).await?;
            seen.rows = vec![format!(
                "{} {} {}:",
                match find {
                    Some(text) => format!("what has {} on the page", quote(text)),
                    None => "the whole page".into(),
                },
                quote(page["title"].as_str().unwrap_or_default()),
                page["url"].as_str().unwrap_or_default()
            )];
            seen.rows.extend(text.lines().map(String::from));
            if let Some(left) = page["omitted_lines"].as_u64().filter(|n| *n > 0) {
                seen.rows.push(format!(
                    "{left} more lines: `snapshot` with `page` and `find` reads the ones that match"
                ));
            }
            let list = page["url"].as_str().unwrap_or_default().to_string();
            if !s.paged.contains(&list)
                && let Some((_, Some(at))) = self.paged(&now).await
            {
                for (at, text) in self.other_pages(s, params, at).await? {
                    let had: HashSet<String> = seen.rows.iter().map(|r| r.trim().into()).collect();
                    let lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
                    let new: Vec<String> = match find {
                        Some(text) => lines
                            .filter(|l| told_in(l, text))
                            .map(String::from)
                            .collect(),
                        None => rest_of(lines, &had),
                    };
                    if !new.is_empty() {
                        seen.rows
                            .push(format!("page {} of {} of it:", at.at, at.of));
                        seen.rows.extend(new);
                    }
                }
                if find.is_none() {
                    s.paged.push(list);
                }
            }
            return Ok(seen);
        }
        let (first, whole) = self.up_to_the_top(s, params, SCREENS).await?;
        let mut below: Vec<(Ref, String)> = Vec::new();
        let mut had: Vec<(Ref, String, Rect, f32)> = Vec::new();
        let mut icons = phonedriver_video::icons::Icons::default();
        self.see_icons(s, &first, &mut icons).await?;
        let mut left = false;
        let mut sure = true;
        if !s
            .pages
            .last_chunk()
            .is_some_and(|[before, _]: &[Rendered; 2]| grew(before, &first))
            && looks(&first).iter().any(|w| w.direction == Direction::Down)
        {
            let mut pages = vec![first];
            let mut done: Vec<Ref> = Vec::new();
            let began = Instant::now();
            loop {
                let here = &pages[pages.len() - 1];
                let Some(down) = looks(here).into_iter().find(|w| {
                    w.direction == Direction::Down
                        && done.iter().filter(|d| **d == w.holder).count() < 2
                }) else {
                    break;
                };
                if pages.len() > SCREENS || began.elapsed() > READ_TIME {
                    left = true;
                    break;
                }
                let scroll = Action::Scroll {
                    direction: Direction::Down,
                    within: Some(Target::Ref { r#ref: down.holder }),
                    until: None,
                    max: None,
                    collect: None,
                };
                let next = match self.press_for(s, params, scroll).await {
                    Ok(next) => next,
                    Err(e) if crate::daemon::dropped(&e) => return Err(e),
                    Err(_) => {
                        done.push(down.holder);
                        continue;
                    }
                };
                match diff(here, &next) {
                    DiffOrFull::Diff(c) if c.is_empty() => done.push(down.holder),
                    _ => {
                        done.clear();
                        self.see_icons(s, &next, &mut icons).await?;
                        pages.push(next);
                    }
                }
            }
            let line = |r: &Rendered, e: &Element| {
                let line = r.line(e).replace(" under-keyboard", "");
                let line = line.trim();
                line.split_once(' ')
                    .filter(|(first, _)| first.starts_with('@'))
                    .map_or(line, |(_, rest)| rest)
                    .to_string()
            };
            let Some(ends) = pages.pop() else {
                return Err(unreachable_state());
            };
            // Rows alike (`Rooms 2`, `Floor 2`) are told apart by where they are on the whole page.
            let placed = |p: &Rendered| -> Vec<(Ref, String, Rect)> {
                let all = p.elements.iter();
                all.map(|e| (e.r#ref, line(p, e), e.bounds)).collect()
            };
            let high = self.screen_size().h * TITLE_PART;
            let mut tops = vec![0.0];
            let mut top = 0.0;
            let mut floats: HashSet<String> = HashSet::new();
            for two in pages.iter().chain([&ends]).collect::<Vec<_>>().windows(2) {
                let (above, under) = (placed(two[0]), placed(two[1]));
                let by = shifted(&above, &under);
                sure &= by.is_some();
                let by = by.unwrap_or_default();
                top -= by;
                tops.push(top);
                // A bar, or a title that shrinks as the page goes under it.
                let stay = under.iter().filter(|(now, row, to)| {
                    above.iter().any(|(was, r, at)| {
                        let by = match to.y < high {
                            true => (by.abs() / 2.0).max(NUDGE),
                            false => NUDGE,
                        };
                        r == row && (to.y < high || was == now) && (to.y - at.y).abs() < by
                    })
                });
                floats.extend(stay.map(|(_, row, _)| row.clone()));
            }
            let last = tops.pop().unwrap_or_default();
            had.extend(
                placed(&ends)
                    .into_iter()
                    .map(|(r, row, at)| (r, row, at, last)),
            );
            // A row the edge of the screen cut shows the end of what the whole row says.
            let says = |e: &Element| e.value.clone().or(e.hint.clone());
            let whole: Vec<String> = pages
                .iter()
                .chain([&ends])
                .flat_map(|p| p.elements.iter().filter_map(says))
                .collect();
            let full: Vec<(Role, String, f32)> = pages
                .iter()
                .chain([&ends])
                .flat_map(|p| p.elements.iter().map(|e| (e.role, told(e), e.bounds.h)))
                .collect();
            let mut tallest = HashMap::new();
            for (role, _, h) in &full {
                let max = tallest.entry(*role).or_insert(*h);
                *max = max.max(*h);
            }
            let piece = |e: &Element| {
                if tallest[&e.role] <= e.bounds.h + NUDGE {
                    return false;
                }
                let said = told(e);
                full.iter().any(|(role, all, tall)| {
                    *role == e.role
                        && *tall > e.bounds.h + NUDGE
                        && *all != said
                        && all.contains(&said)
                })
            };
            let mut by_row: HashMap<String, Vec<usize>> = HashMap::new();
            for (i, (_, row, ..)) in had.iter().enumerate() {
                by_row.entry(row.clone()).or_default().push(i);
            }
            for (page, top) in pages.iter().zip(tops) {
                let mut here: HashMap<String, usize> = HashMap::new();
                for e in &page.elements {
                    let row = line(page, e);
                    let cut = says(e).is_some_and(|v| {
                        v.contains(" · ") && whole.iter().any(|w| *w != v && w.contains(&v))
                    });
                    if cut || piece(e) || e.label.is_none() && e.value.is_none() {
                        continue;
                    }
                    let at = e.bounds;
                    let near = |a: f32, b: f32| (a - b).abs() < NUDGE;
                    let nth = here.entry(row.clone()).or_default();
                    *nth += 1;
                    let matches = by_row.entry(row.clone()).or_default();
                    let again = matches.iter().any(|&i| {
                        let (was, _, b, t) = &had[i];
                        *was == e.r#ref
                            || floats.contains(&row)
                            || !sure && matches.len() >= *nth
                            || sure
                                && (near(at.y + top, b.y + t)
                                    || near(at.y + at.h + top, b.y + b.h + t))
                    });
                    if !again {
                        matches.push(had.len());
                        below.push((e.r#ref, row.clone()));
                        had.push((e.r#ref, row, at, top));
                    }
                }
            }
        }
        let told = icons.told().map_err(|detail| Error::Transport { detail })?;
        let (kinds, drawn) = told.unzip();
        let kinds = kinds.unwrap_or_default();
        let with = |at: &Ref, row: String| match kinds.get(at) {
            Some(kind) => format!("{row} · picture {kind}"),
            None => row,
        };
        if let Some(png) = drawn {
            let data = base64::engine::general_purpose::STANDARD.encode(png);
            self.pictures.push((
                "the read, the small pictures by which its rows differ, `picture 1` and on".into(),
                data,
            ));
        }
        if let Some(text) = find {
            let mut seen = self.look(s, find).await?;
            if had.is_empty() {
                let at = |row: &str| {
                    let first = row.trim().split_once(' ')?.0;
                    kinds.keys().copied().find(|r| format!("@{r}") == first)
                };
                seen.rows = std::mem::take(&mut seen.rows)
                    .into_iter()
                    .map(|row| match at(&row) {
                        Some(at) => with(&at, row),
                        None => row,
                    })
                    .collect();
                return Ok(seen);
            }
            had.retain(|(_, row, ..)| fits(text, row) || told_in(row, text));
            if sure {
                had.sort_by(|a, b| (a.2.y + a.3).total_cmp(&(b.2.y + b.3)));
            }
            seen.summary = format!(
                "read {}: {} rows on {}",
                quote(text),
                had.len(),
                if left {
                    "the part read"
                } else {
                    "the whole page"
                }
            );
            let more = had.len().saturating_sub(MATCHES);
            seen.rows = had
                .into_iter()
                .take(MATCHES)
                .map(|(at, row, ..)| with(&at, row))
                .collect();
            if more > 0 {
                seen.rows.push(format!("and {more} more"));
            }
            if left {
                seen.rows.push(LEFT.into());
            }
            return Ok(seen);
        }
        let mut seen = self.look(s, None).await?;
        if !kinds.is_empty() {
            let here = self.fresh(s).await?;
            let mut by: std::collections::BTreeMap<&str, Vec<String>> = Default::default();
            for e in &here.elements {
                if let Some(kind) = kinds.get(&e.r#ref) {
                    by.entry(kind).or_default().push(format!("@{}", e.r#ref));
                }
            }
            let by = by
                .iter()
                .map(|(kind, at)| format!("{kind} at {}", at.join(" ")));
            seen.rows
                .push(format!("pictures: {}", by.collect::<Vec<_>>().join("; ")));
        }
        if !below.is_empty() {
            seen.rows.push(match below.len() > ROWS {
                true => "the rest of the page, the first of it (`read X` gives every row with X):"
                    .into(),
                false => "the rest of the page:".into(),
            });
            seen.rows
                .extend(below.into_iter().take(ROWS).map(|(at, row)| with(&at, row)));
        }
        if left {
            seen.rows.push(LEFT.into());
        }
        if !whole {
            seen.rows.push("there is more above this".into());
        }
        Ok(seen)
    }

    /// Notes what the unnamed small pictures in the rows of a list look like.
    async fn see_icons(
        &mut self,
        s: &mut Session,
        page: &Rendered,
        icons: &mut phonedriver_video::icons::Icons,
    ) -> Result<(), Error> {
        let raw = self.shown().map(|t| t.nodes).unwrap_or_default();
        let found = row_icons(page, &raw);
        if !icons.wants(&found) {
            return Ok(());
        }
        let shot = ScreenshotParams {
            inline_only: true,
            ..Default::default()
        };
        let data = self.screenshot(s, shot).await?.data_b64.unwrap_or_default();
        base64::engine::general_purpose::STANDARD
            .decode(data)
            .map_err(|e| e.to_string())
            .and_then(|png| icons.see(&png, &found))
            .map_err(|detail| Error::Transport { detail })
    }

    async fn hunt(
        &mut self,
        s: &mut Session,
        params: &ActParams,
        target: &Target,
        hunt: &mut Hunt,
        depth: usize,
        passed: &[Rendered],
    ) -> Result<bool, Error> {
        let Target::Text { text: want, .. } = target else {
            return Ok(false);
        };
        let here = self.fresh(s).await?;
        let form = editing(&here);
        let app = here.header.app.as_ref().map(|a| a.id.clone());
        let mut doors = doors(&here, &s.pages, want, &hunt.ask, depth < DEPTH, &s.tapped);
        for page in passed {
            for door in self::doors(page, &s.pages, want, &hunt.ask, depth < DEPTH, &s.tapped) {
                if door.rank <= FAR && !doors.iter().any(|d| d.label == door.label) {
                    doors.push(Door {
                        at: Target::Text {
                            text: door.label.clone(),
                            role: None,
                        },
                        ..door
                    });
                }
            }
        }
        doors.sort_by_key(|door| door.rank);
        for Door {
            rank,
            tab,
            at,
            label,
        } in doors
        {
            if hunt.spent() {
                return Ok(false);
            }
            if hunt.trail.contains(&quote(&label)) {
                continue;
            }
            let known = s
                .behind
                .iter()
                .find(|b| b.door == label && same_page(&b.page, &here));
            if let Some(known) = known
                && !known.labels.iter().any(|l| {
                    let has = words(l);
                    words(want).iter().all(|w| has.contains(w))
                })
            {
                if depth == DEPTH {
                    self.hunted.push(quote(&label));
                }
                continue;
            }
            self.may_go_on()?;
            hunt.probes += 1;
            let first_seen = hunt.seen.len();
            let at = match at {
                Target::Text { .. } => {
                    let consent = Consent {
                        approval: params.approval.filter(|a| *a == Approval::Autonomous),
                        ask: params.ask.clone(),
                        approved: None,
                    };
                    match self.look_for(s, &consent, Config::action(), &at).await {
                        Ok((
                            Resolved {
                                element: Some(e), ..
                            },
                            _,
                        )) if words(&folded(&e)) == words(&label)
                            && !e.state.intersects(
                                ElementState::CHECKABLE | ElementState::HOLDS_SWITCH,
                            ) =>
                        {
                            Target::Ref { r#ref: e.r#ref }
                        }
                        Err(e) if crate::daemon::dropped(&e) => return Err(e),
                        _ => continue,
                    }
                }
                at => at,
            };
            let tap = Action::Tap {
                target: at,
                count: None,
                long: None,
                select: None,
            };
            let there = match self.press_for(s, params, tap).await {
                Ok(there) => there,
                Err(e) if crate::daemon::dropped(&e) => return Err(e),
                Err(_) => continue,
            };
            hunt.trail.push(quote(&label));
            hunt.see(&here, &there);
            if self.is_there(s, target, &there) {
                return Ok(true);
            }
            let moved = opened(&here, &there);
            let inside = there.header.app.as_ref().map(|a| a.id.clone()) == app;
            let mut passed = Vec::new();
            if moved && inside && rank <= FAR && !looks(&there).is_empty() && !there.header.popup {
                let consent = Consent {
                    approval: params.approval,
                    ask: params.ask.clone(),
                    approved: params.approved.clone(),
                };
                match self.look_for(s, &consent, Config::action(), target).await {
                    Ok(_) => return Ok(true),
                    Err(e) if crate::daemon::dropped(&e) => return Err(e),
                    Err(_) => passed = std::mem::take(&mut self.passed),
                }
                for page in &passed {
                    hunt.see(&here, page);
                }
            }
            if moved
                && inside
                && depth > 1
                && Box::pin(self.hunt(s, params, target, hunt, depth - 1, &passed)).await?
            {
                return Ok(true);
            }
            hunt.trail.pop();
            let labels = hunt.seen[first_seen..].to_vec();
            if depth == DEPTH {
                let some: Vec<&str> = labels.iter().take(TOLD).map(String::as_str).collect();
                let more = if labels.len() > TOLD { ", …" } else { "" };
                self.hunted.push(match some.is_empty() {
                    true => quote(&label),
                    false => format!("{} ({}{more})", quote(&label), some.join(", ")),
                });
            }
            if moved && !labels.is_empty() {
                s.behind.push(Behind {
                    page: here.clone(),
                    door: label.clone(),
                    labels,
                });
            }
            if hunt.lost {
                return Ok(false);
            }
            if moved && !form {
                let home = here
                    .elements
                    .iter()
                    .find(|e| e.role == Role::Tab && e.state.contains(ElementState::SELECTED));
                let undo = match home.filter(|_| tab) {
                    Some(home) => Action::Tap {
                        target: Target::Ref { r#ref: home.r#ref },
                        count: None,
                        long: None,
                        select: None,
                    },
                    None => Action::Press { key: "back".into() },
                };
                let mut back = self.press_for(s, params, undo).await?;
                let left = back.header.app.as_ref().map(|a| a.id.clone()) != app;
                if left && let Some(front) = self.front_page(s, params, false).await {
                    back = front;
                }
                if !same_page(&here, &back) {
                    hunt.lost = true;
                    return Ok(false);
                }
            }
        }
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn coordinate() -> impl Strategy<Value = f32> {
        prop_oneof![
            5 => (-16..17i8).prop_map(|n| f32::from(n) / 2.),
            2 => prop::sample::select(vec![-0., 2.0f32.next_down(), 2.0f32.next_up(), f32::MAX, f32::MIN]),
            1 => any::<u32>().prop_map(f32::from_bits),
        ]
    }

    proptest! {
        #[test]
        fn movement_matches_one_vote_per_row_and_last_tie(
            before in prop::collection::vec((0..3u8, coordinate()), 0..10),
            after in prop::collection::vec((0..3u8, coordinate()), 0..10),
            meant in coordinate(),
            shift in prop::option::of(coordinate()),
        ) {
            let rows = |list: Vec<(u8, f32)>| list.into_iter().map(|(label, y)| {
                (Ref(0), label.to_string(), Rect { x: 0., y, w: 1., h: 1. })
            }).collect::<Vec<_>>();
            let after = match shift {
                Some(by) => before.iter().map(|&(n, y)| (n, y + by)).collect(),
                None => after,
            };
            let (before, after) = (rows(before), rows(after));
            let offsets = |name: &String, y: f32| after.iter()
                .filter(|(_, n, _)| n == name)
                .map(|(_, _, to)| to.y - y)
                .collect::<Vec<_>>();
            let votes: Vec<_> = before.iter().map(|(_, n, at)| offsets(n, at.y)).collect();
            let expected = votes.iter().flatten().copied().max_by_key(|by| {
                let count = votes.iter().filter(|row| row.iter().any(|d| (d - by).abs() < 2.)).count();
                (count, std::cmp::Reverse((by - meant).abs().to_bits()))
            });
            prop_assert_eq!(moved(&before, &after, meant).map(f32::to_bits), expected.map(f32::to_bits));
        }
    }
}
