//! What one named session remembers about one device: its refs and the last screen it was shown.

use phonedriver_core::diff::{BACK_CALLS, Change, DiffOrFull, back_to, diff_below};
use phonedriver_core::element::{Actions, Element, ElementState, Ref, Role, Source};
use phonedriver_core::error::{Category, Direction, Error};
use phonedriver_core::geometry::{Point, Rect};
use phonedriver_core::refs::RefTable;
use phonedriver_core::render::{Rendered, TextMatch, quote, shown_value};
use phonedriver_core::similar::{SUGGEST_WITHIN, normalized_distance};
use phonedriver_core::text::fold;

use super::verify::same_phone_number;
use crate::wire::{PointJson, Target};

/// The screen a new one replaced, kept while the agent is still shown that new one (`covering` is its refs).
struct Below {
    covering: Vec<Ref>,
    screen: Rendered,
}

/// A screen the agent was shown whole and then left, and the call that last showed it.
struct Left {
    at: u32,
    screen: Rendered,
}

fn refs_of(r: &Rendered) -> Vec<Ref> {
    r.elements.iter().map(|e| e.r#ref).collect()
}

pub struct Behind {
    pub page: Rendered,
    pub door: String,
    pub labels: Vec<String>,
}

#[derive(Default)]
pub struct Session {
    pub refs: RefTable,
    /// What the last layout check saw, for the next one to tell a frozen frame by.
    pub layout: Option<phonedriver_core::layout::Before>,
    pub last: Option<Rendered>,
    below: Option<Below>,
    /// The screens the agent was shown whole and then left, oldest first (decision D546).
    left: std::collections::VecDeque<Left>,
    /// Replies that showed a screen, and the one that last showed `last`.
    calls: u32,
    shown_at: u32,
    /// The agent was shown all of `last`: a snapshot with `--interactive`, `--within` or `--max-lines` leaves lines out.
    whole: bool,
    /// The last diff for a reply was of a screen the agent had left, back again: to the app, a new screen.
    pub came_back: bool,
    /// The agent the person was last asked about, when a call of this session needed their answer (decision D929).
    pub asked_of: Option<Option<String>>,
    /// The last snapshot merged text from pixels, so target resolution does too.
    pub ocr: bool,
    /// The categories of guarded tap the human allowed for the rest of this session; it ends with the daemon.
    pub guard_allowed: Vec<Category>,
    /// Text fields the agent was shown that later screens dropped, newest last, with the ref they had.
    gone: Vec<Element>,
    /// The hint each text field with an id showed while it was empty, by app and id (decision D349): Flutter drops a
    /// field's hint once it holds text, and the name that was on the empty field still names it. Hints only, never a
    /// field's text; it ends with the daemon.
    hints: std::collections::HashMap<(String, String), String>,
    /// The summary of the last action that settled with no change, and how many times in a row it has.
    pub idle: Option<(String, u32)>,
    pub journal: super::journal::Journal,
    /// The last action failed, perhaps after its tap had moved the focus, so `last` may not be the device's screen.
    pub unsure: bool,
    /// The row the tap of this call is bound to, from a `tap_observed` step (decision D1323): set for that one call
    /// and cleared by it, and read from no request, so no client can be told a guard the daemon does not keep.
    pub bound: Option<Ref>,
    /// This call is the trial's semantic long press (decision D1328): set for the one call a `long_press_observed`
    /// step makes and cleared by it, and read from no request, so an ordinary tap, an order's tap, a saved step and
    /// every other action has none and no client can be told a press the daemon does not keep.
    pub semantic: bool,
    /// The screens the steps of a `do` ended on since its app was launched, the latest last.
    pub pages: Vec<Rendered>,
    /// The app the last `launch` of a `do` opened.
    pub job_app: Option<String>,
    /// Every screen of the page on which a `do` last looked for a field and did not find it.
    pub form: Vec<Rendered>,
    /// The addresses of the lists shown a page at a time whose every page a `read` has given.
    pub paged: Vec<String>,
    /// The words of the last tap a `do` made by name.
    pub tapped: String,
    /// Every one of them, the latest last.
    pub taps: Vec<String>,
    /// What a `do` set since its last tap that adds something: the row of a list that says it is the one it added.
    pub made: Vec<String>,
    /// The switch set last closed its own page, so a `back` after it is done already.
    pub closed: bool,
    /// The screen that tap was made on: the list the new row comes to stand in.
    pub added_on: Option<Rendered>,
    /// What each control a `do` looked behind led to, so its next field is not looked for there again.
    pub behind: Vec<Behind>,
    /// When this session's last action began, on the actor's clock: a wait for a notification counts the ones
    /// posted since then.
    pub acted_at: Option<std::time::Duration>,
    /// The human allowed this session to list the names of the files on their phone; it ends with the daemon.
    pub files_listed: bool,
    /// A person took the device over and handed it back since this session's last call (decision D172).
    pub handed_back: bool,
    /// When this session first called on the device: `logs --net` lists the requests seen since.
    pub opened: Option<tokio::time::Instant>,
    /// What the actions run under the `perf` order cost the app (decision D445).
    pub perf: phonedriver_core::perf::Log,
    /// The data an app had when `storage --begin` was asked, held in memory only (decision D453).
    pub storage: Option<(String, phonedriver_core::storage::Snapshot)>,
    /// The counters of an app when `drain --begin` was asked (decision D450).
    pub drain: Option<(String, phonedriver_core::drain::Reading)>,
}

/// How many dropped text fields a session remembers.
const GONE_FIELDS: usize = 32;

pub struct Resolved {
    pub at: Point,
    pub element: Option<Element>,
    /// The element's rendered line, such as `@e6 button "Display & touch"`.
    pub line: Option<String>,
    /// The keyboard covers the element's bounds.
    pub under_keyboard: bool,
    /// A bar covers the element's center: its name and the way to scroll the element clear.
    pub covered: Option<(String, Direction)>,
    /// `at` is in the part of a covered element that the bar leaves showing, which is tall enough to tap.
    pub beside_bar: bool,
}

impl Session {
    /// Replaces the screen the agent was last shown, remembering the text fields it drops. A keyboard that opens
    /// shrinks a form's list, and the fields below it leave the tree while the agent still holds their refs.
    pub fn set_last(&mut self, next: Option<Rendered>) {
        self.unsure = false;
        if next.is_none() {
            self.ocr = false;
            self.left.clear();
        }
        if let Some(now) = &next {
            self.learn_hints(now);
        }
        match (&self.last, &next) {
            (Some(prev), Some(now)) if prev.header.app == now.header.app => {
                let dropped = prev
                    .elements
                    .iter()
                    .filter(|e| e.role.is_text_entry() && e.label.is_some())
                    .filter(|e| now.index_of(e.r#ref).is_none())
                    .cloned();
                self.gone.retain(|g| now.index_of(g.r#ref).is_none());
                self.gone.extend(dropped);
                let over = self.gone.len().saturating_sub(GONE_FIELDS);
                self.gone.drain(..over);
            }
            _ => self.gone.clear(),
        }
        if self.last.is_none() && next.is_some() {
            self.was_shown(true);
        }
        self.last = next;
    }

    fn learn_hints(&mut self, now: &Rendered) {
        let Some(app) = now.header.app.as_ref() else {
            return;
        };
        for e in &now.elements {
            if let (true, Some(id), Some(hint), None) = (
                e.role.is_text_entry(),
                e.id.as_deref(),
                e.hint.as_deref(),
                &e.value,
            ) {
                self.hints
                    .insert((app.id.clone(), id.to_string()), hint.to_string());
            }
        }
    }

    /// The text fields on `now` that hold text and no hint now, and showed `text` as their hint while empty.
    fn named_by_remembered_hint(
        &self,
        now: &Rendered,
        text: &str,
        role: Option<Role>,
    ) -> Vec<usize> {
        let (Some(app), q) = (now.header.app.as_ref(), normalize(text)) else {
            return Vec::new();
        };
        (0..now.elements.len())
            .filter(|&i| {
                let e = &now.elements[i];
                e.role.is_text_entry()
                    && role.is_none_or(|r| e.role == r)
                    && e.hint.is_none()
                    && e.id.as_deref().is_some_and(|id| {
                        self.hints
                            .get(&(app.id.clone(), id.to_string()))
                            .is_some_and(|h| normalize(h) == q)
                    })
            })
            .collect()
    }

    /// `target` names a text field only by the hint it showed while it was empty (decision D349).
    pub fn named_by_memory(&self, target: &Target, now: &Rendered) -> bool {
        let Target::Text { text, role } = target else {
            return false;
        };
        matches!(
            find_text(now, text, *role, Some(EXTRA_WORDS)),
            TextMatch::None
        ) && self.named_by_remembered_hint(now, text, *role).len() == 1
    }

    /// The text field `r` named before a later screen dropped it.
    pub fn gone_field(&self, r: Ref) -> Option<&Element> {
        self.gone.iter().rev().find(|e| e.r#ref == r)
    }

    /// The one dropped text field that `text` names by D33's rules: its whole label, else whole words of a short one.
    pub fn gone_field_named(&self, text: &str) -> Option<&Element> {
        let q = normalize(text);
        let named = |whole: bool| -> Vec<&Element> {
            self.gone
                .iter()
                .rev()
                .filter(|e| {
                    e.label.as_deref().is_some_and(|l| {
                        let l = normalize(l);
                        if whole {
                            l == q
                        } else {
                            holds_as_words(&l, &q, Some(EXTRA_WORDS))
                        }
                    })
                })
                .collect()
        };
        let named = Some(named(true))
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| named(false));
        let first = *named.first()?;
        named
            .iter()
            .all(|e| e.role == first.role && e.label == first.label)
            .then_some(first)
    }

    /// What `now` changed since the screen the agent was last shown. A dialog or menu is a window of its own whose
    /// tree has none of the screen under it, so when it closes the screen is back as a new one: say so instead. A
    /// screen the agent left up to `BACK_CALLS` calls ago is told the same way (decision D546).
    pub fn diff_for_reply(&mut self, now: &Rendered) -> Option<DiffOrFull> {
        self.reply_diff(now, true)
    }

    /// `diff_for_reply` for `snapshot --diff`, which remembers only the one screen before the last.
    pub fn diff_for_snapshot(&mut self, now: &Rendered) -> Option<DiffOrFull> {
        self.reply_diff(now, false)
    }

    /// What `now` lacks of a screen the agent left, when it has nothing that screen did not have.
    pub fn back_without(&self, now: &Rendered) -> Option<usize> {
        let left = self.left.iter().map(|l| &l.screen);
        left.chain(self.below.as_ref().map(|b| &b.screen))
            .filter_map(|was| match diff_below(was, now, None) {
                DiffOrFull::Diff(changes) => changes
                    .iter()
                    .all(|c| matches!(c, Change::Removed(_)))
                    .then_some(changes.len()),
                DiffOrFull::Full => None,
            })
            .min()
    }

    /// The agent was shown `last` by a call that did not go through `diff_for_reply`.
    pub fn was_shown(&mut self, whole: bool) {
        self.calls += 1;
        self.shown_at = self.calls;
        self.whole = whole;
    }

    /// A snapshot that left lines out (`--interactive`, `--within`, `--max-lines`) did not show the agent the whole screen.
    pub fn whole_unless(&mut self, whole: bool) {
        self.whole = self.whole && whole;
    }

    fn reply_diff(&mut self, now: &Rendered, deep: bool) -> Option<DiffOrFull> {
        let prev = self.last.as_ref()?;
        let below = self
            .below
            .as_ref()
            .filter(|b| b.covering == refs_of(prev))
            .map(|b| &b.screen);
        let had_below = below.is_some();
        // A turn or a fold. A diff names no size, and a screen that turned with its elements alike was told as
        // unchanged (decision D847).
        let size = |r: &Rendered| r.header.device.as_ref().map(|d| d.screen);
        let resized = size(prev) != size(now);
        let mut reply = match resized {
            true => DiffOrFull::Full,
            false => diff_below(prev, now, below),
        };
        match &reply {
            DiffOrFull::Full if resized => self.below = None,
            DiffOrFull::Full => {
                self.below = Some(Below {
                    covering: refs_of(now),
                    screen: prev.clone(),
                });
            }
            DiffOrFull::Diff(changes) if matches!(changes.first(), Some(Change::Uncovered)) => {
                self.below = None;
            }
            DiffOrFull::Diff(_) if had_below => {
                if let Some(b) = self.below.as_mut() {
                    b.covering = refs_of(now);
                }
            }
            DiffOrFull::Diff(_) => {}
        }
        self.calls += 1;
        let call = self.calls;
        let prev_whole = self.whole;
        if deep && !resized && matches!(reply, DiffOrFull::Full) {
            let shown: Vec<(u32, &Rendered)> =
                self.left.iter().map(|l| (call - l.at, &l.screen)).collect();
            if let Some((at, back)) = back_to(now, &shown) {
                self.left.remove(at);
                reply = back;
            }
        }
        let same_screen = matches!(
            &reply,
            DiffOrFull::Diff(c) if !matches!(c.first(), Some(Change::Uncovered | Change::Back { .. }))
        );
        if !same_screen {
            self.whole = true;
        }
        self.came_back = !same_screen && matches!(reply, DiffOrFull::Diff(_));
        let ocr = prev.elements.iter().any(|e| e.source == Source::Ocr);
        if !same_screen {
            let here = refs_of(now);
            self.left.retain(|l| refs_of(&l.screen) != here);
        }
        if !same_screen && prev_whole && !ocr {
            self.left.push_back(Left {
                at: self.shown_at,
                screen: prev.clone(),
            });
            while self.left.len() > BACK_CALLS as usize {
                self.left.pop_front();
            }
        }
        self.shown_at = call;
        Some(reply)
    }

    /// `resolve` for a search (`scroll --until`, `wait`): a text may sit anywhere in a long sentence or in what a
    /// field holds (never a password field's), and when it is on screen more than once the first one ends the search. With `within`, only that element and what is inside it
    /// count: a scroll looks in what it scrolls, not at a toolbar that slides back over it (Chrome's address bar, whose
    /// hint is "Search Google or type URL").
    pub fn seek(
        &self,
        target: &Target,
        now: &Rendered,
        within: Option<Ref>,
        sentences: bool,
    ) -> Result<Resolved, Error> {
        let Target::Text { text, role } = target else {
            return self.resolve(target, now);
        };
        let matches = |extra: Option<usize>| -> Vec<Ref> {
            std::iter::once(text.as_str())
                .chain(either(text))
                .flat_map(|t| match find_text(now, t, *role, extra) {
                    TextMatch::None => Vec::new(),
                    TextMatch::One { r#ref, .. } => vec![r#ref],
                    TextMatch::Many(refs) => refs,
                })
                .collect()
        };
        let mut refs = matches(Some(EXTRA_WORDS));
        if refs.is_empty() && sentences {
            refs = matches(None);
        }
        if refs.is_empty() {
            let q = normalize(text);
            refs = now
                .elements
                .iter()
                .filter(|e| role.is_none_or(|r| e.role == r))
                .filter(|e| {
                    shown_value(e).is_some_and(|v| {
                        let v = normalize(&v);
                        v == q || (sentences && holds_as_words(&v, &q, None))
                    })
                })
                .map(|e| e.r#ref)
                .collect();
        }
        if refs.is_empty() && phone_number(text) {
            refs = now
                .elements
                .iter()
                .filter(|e| role.is_none_or(|r| e.role == r))
                .filter(|e| {
                    e.label
                        .iter()
                        .cloned()
                        .chain(shown_value(e))
                        .any(|t| phone_runs(&t).any(|run| same_phone_number(text, run)))
                })
                .map(|e| e.r#ref)
                .collect();
        }
        let holder = within.and_then(|r| now.index_of(r));
        let inside = |i: usize| {
            holder
                .is_none_or(|h| std::iter::successors(Some(i), |&j| now.parents[j]).any(|j| j == h))
        };
        refs.iter()
            .filter_map(|r| now.index_of(*r))
            .filter(|&i| inside(i))
            .min()
            .map(|i| element_at(now, i))
            .ok_or_else(|| not_found(now, text))
    }

    /// The text field a `type` names. When the text names several elements and one of them is a text field, that one
    /// is meant: iOS Settings has a row "Search" and a search field "Search", and `type --into Search` was refused
    /// as ambiguous.
    pub fn resolve_field(&self, target: &Target, now: &Rendered) -> Result<Resolved, Error> {
        let plain = self.resolve(target, now);
        let (Err(Error::Ambiguous { .. }), Target::Text { text, role: None }) = (&plain, target)
        else {
            return plain;
        };
        let mut fields = [Role::TextField, Role::SearchField, Role::SecureField]
            .into_iter()
            .filter_map(|role| {
                let named = Target::Text {
                    text: text.clone(),
                    role: Some(role),
                };
                self.resolve(&named, now).ok()
            });
        match (fields.next(), fields.next()) {
            (Some(one), None) => Ok(one),
            _ => {
                // `Font size` is the heading and the slider under it.
                let TextMatch::Many(refs) = find_text(now, text, None, Some(EXTRA_WORDS)) else {
                    return plain;
                };
                let mut controls = refs
                    .iter()
                    .filter_map(|r| now.index_of(*r))
                    .filter(|&i| now.elements[i].role != Role::Text);
                match (controls.next(), controls.next()) {
                    (Some(i), None) => Ok(element_at(now, i)),
                    _ => plain,
                }
            }
        }
    }

    /// The element a `check` names. A text that names elements inside one another names one thing to read: Android
    /// Settings has a row "Dark theme" holding a switch "Dark theme", and `check "Dark theme"` was refused as
    /// ambiguous.
    pub fn resolve_read(&self, target: &Target, now: &Rendered) -> Result<Resolved, Error> {
        let plain = self.resolve(target, now);
        let (Err(Error::Ambiguous { .. }), Target::Text { text, role }) = (&plain, target) else {
            return plain;
        };
        let TextMatch::Many(refs) = find_text(now, text, *role, Some(EXTRA_WORDS)) else {
            return plain;
        };
        let found: Vec<usize> = refs.iter().filter_map(|r| now.index_of(*r)).collect();
        match super::check::nested(now, &found) {
            Some(i) => Ok(element_at(now, i)),
            None => plain,
        }
    }

    /// The element a `tap` names. A text that names a row and the one switch or checkbox inside it names the switch:
    /// the README's own `tap "Dark theme"` on Android's Display screen was refused as ambiguous, and `check` of the
    /// same text reads the switch.
    pub fn resolve_tap(&self, target: &Target, now: &Rendered) -> Result<Resolved, Error> {
        let plain = self.resolve(target, now);
        let (Err(Error::Ambiguous { .. }), Target::Text { text, role }) = (&plain, target) else {
            return plain;
        };
        let TextMatch::Many(refs) = find_text(now, text, *role, Some(EXTRA_WORDS)) else {
            return plain;
        };
        let found: Vec<usize> = refs.iter().filter_map(|r| now.index_of(*r)).collect();
        match super::check::nested(now, &found) {
            Some(i) if now.elements[i].state.contains(ElementState::CHECKABLE) => {
                Ok(element_at(now, i))
            }
            _ => plain,
        }
    }

    /// The element a ref or text target names on the screen last shown.
    pub fn seen_as(&self, target: &Target) -> Option<Element> {
        match target {
            Target::Ref { .. } | Target::Text { .. } => {
                self.resolve(target, self.last.as_ref()?).ok()?.element
            }
            Target::Point { .. } | Target::Id { .. } => None,
        }
    }

    /// The element `r` of the screen last shown, as a target that names it resolves on that screen.
    pub fn resolved_ref(&self, r: phonedriver_core::element::Ref) -> Option<Resolved> {
        let now = self.last.as_ref()?;
        now.index_of(r).map(|i| element_at(now, i))
    }

    /// Whether `row` still stands where the screen this session was shown had it (decision D1323): the same app, no
    /// dialog come or gone, the row in the same place of the same list, and every row of that list reading as it read
    /// then. `now` is the read the touch is aimed at. A refusal is a touch not sent: a rival row that became cheaper,
    /// a row that appeared or went, a row whose own text moved, or no whole screen in hand, all stop here.
    ///
    /// The list is the nearest thing above the row that scrolls, and a row is everything under one of its children:
    /// what a person reads there. Nothing off the screen is claimed: a row scrolled out of view was never read.
    pub fn stands_up(&self, row: Ref, now: &Rendered) -> Result<(), Error> {
        let Some(was) = self.last.as_ref().filter(|_| !self.unsure) else {
            return Err(no_screen(
                "no screen of this session is in hand to compare the row with",
            ));
        };
        if !self.whole {
            return Err(no_screen(
                "the screen in hand was read with lines left out, so its rows cannot be compared",
            ));
        }
        let app = |r: &Rendered| r.header.app.as_ref().map(|a| a.id.clone());
        if app(was) != app(now) {
            return Err(no_screen(&match (&app(was), &app(now)) {
                (_, Some(now)) => format!(
                    "{now} is in front, and the row was read on {}",
                    was_app(&app(was))
                ),
                (_, None) => format!(
                    "no app is in front, and the row was read on {}",
                    was_app(&app(was))
                ),
            }));
        }
        if was.dialog_in_front() != now.dialog_in_front() {
            return Err(no_screen(match now.dialog_in_front() {
                true => "a dialog is in front, which was not there when the row was read",
                false => "the dialog the row was read in is not in front",
            }));
        }
        let here = was.index_of(row).ok_or_else(|| {
            no_screen(&format!(
                "@{row} is not on the screen this session was shown"
            ))
        })?;
        let Some(theirs) = list_above(was, here) else {
            return Err(no_screen(
                "the row is not in a list that scrolls, so nothing here can say another row did not become the answer",
            ));
        };
        let list = was.elements[theirs].r#ref;
        let their_rows = rows_of(was, theirs);
        let Some(ours) = now
            .index_of(list)
            .filter(|&i| now.elements[i].actions.intersects(Actions::SCROLL))
        else {
            return Err(no_screen(
                "the list the row was read in is not on the screen now",
            ));
        };
        let our_rows = rows_of(now, ours);
        if their_rows.len() != our_rows.len() {
            return Err(no_screen(&format!(
                "the list holds {} rows now and held {} when the row was read",
                our_rows.len(),
                their_rows.len()
            )));
        }
        let Some(slot) = their_rows.iter().position(|&r| holds(was, here, r)) else {
            return Err(no_screen("the row is not under the list it was read in"));
        };
        if !row_shows_text(was, their_rows[slot]) {
            return Err(no_screen(
                "the row shows no text to read, so there was nothing to choose it by",
            ));
        }
        for (n, (&before, &after)) in their_rows.iter().zip(&our_rows).enumerate() {
            let (read, reads) = (row_reads(was, before), row_reads(now, after));
            if read != reads {
                return Err(no_screen(&format!(
                    "row {} of the list reads {} now and read {} when this session was shown the screen, so the row this step chose may no longer be the answer",
                    n + 1,
                    quote(&readable(&reads)),
                    quote(&readable(&read))
                )));
            }
        }
        let moved = now
            .index_of(row)
            .and_then(|i| our_rows.iter().position(|&r| holds(now, i, r)));
        if moved != Some(slot) {
            return Err(no_screen(
                "the row is no longer in the place the list had it, so this step cannot say it is the row that was read",
            ));
        }
        Ok(())
    }

    /// Whether this is the title of the page a job's last tap opened: `Privacy` on the page `Security & privacy` is a
    /// row further down, not the title.
    pub fn titles(&self, e: &Element) -> bool {
        matches!(e.role, Role::Other | Role::Text)
            && e.label.as_deref().is_some_and(|l| {
                !self.tapped.is_empty() && fold(l.trim()) == fold(self.tapped.trim())
            })
    }

    /// Finds where a target is on `now`. A ref the screen no longer has fails with the closest current element.
    pub fn resolve(&self, target: &Target, now: &Rendered) -> Result<Resolved, Error> {
        match target {
            Target::Point {
                point: PointJson { x, y },
            } => Ok(Resolved {
                at: Point { x: *x, y: *y },
                element: None,
                line: None,
                under_keyboard: false,
                covered: None,
                beside_bar: false,
            }),
            Target::Ref { r#ref } => match now.index_of(*r#ref) {
                Some(i) => Ok(element_at(now, i)),
                None => Err(Error::StaleRef {
                    r#ref: *r#ref,
                    closest: self.closest(*r#ref, now),
                    unseen: self.unseen(*r#ref),
                    screen: None,
                }),
            },
            Target::Id { id, text, role } => {
                let with: Vec<usize> = (0..now.elements.len())
                    .filter(|&i| now.elements[i].has_id(id))
                    .collect();
                let ambiguous = |many: &[usize]| Error::Ambiguous {
                    query: id.clone(),
                    matches: many.iter().map(|&i| now.line(&now.elements[i])).collect(),
                };
                let typed = text.as_deref() == Some(&format!("#{id}"));
                match (with.as_slice(), text) {
                    ([one], _) => Ok(element_at(now, *one)),
                    ([], Some(text)) => self
                        .resolve(
                            &Target::Text {
                                text: text.clone(),
                                role: *role,
                            },
                            now,
                        )
                        .map_err(|mut e| {
                            if let Error::NotFound { scrolls, .. } = &mut e
                                && typed
                            {
                                scrolls.clear();
                            }
                            e
                        }),
                    (many, Some(text)) => self
                        .resolve(
                            &Target::Text {
                                text: text.clone(),
                                role: *role,
                            },
                            now,
                        )
                        .map_err(|_| ambiguous(many)),
                    ([], None) => Err(not_found(now, id)),
                    (many, None) => Err(ambiguous(many)),
                }
            }
            Target::Text { text, role } => match find_text(now, text, *role, Some(EXTRA_WORDS)) {
                TextMatch::One { r#ref, .. } => {
                    let i = now.index_of(r#ref).ok_or_else(|| not_found(now, text))?;
                    if self.titles(&now.elements[i])
                        && fold(text.trim()) != fold(self.tapped.trim())
                    {
                        return Err(not_found(now, text));
                    }
                    Ok(element_at(now, i))
                }
                TextMatch::None => match self.named_by_remembered_hint(now, text, *role).as_slice()
                {
                    [] => Err(not_found(now, text)),
                    [one] => Ok(element_at(now, *one)),
                    many => Err(Error::Ambiguous {
                        query: text.clone(),
                        matches: many.iter().map(|&i| now.line(&now.elements[i])).collect(),
                    }),
                },
                TextMatch::Many(refs) => {
                    let actionable: Vec<_> = refs
                        .iter()
                        .copied()
                        .filter(|r| {
                            now.index_of(*r)
                                .is_some_and(|i| !now.elements[i].actions.is_empty())
                        })
                        .collect();
                    match actionable.as_slice() {
                        [one] => Ok(element_at(
                            now,
                            now.index_of(*one).ok_or_else(|| not_found(now, text))?,
                        )),
                        _ => Err(Error::Ambiguous {
                            query: text.clone(),
                            matches: lines(now, &refs),
                        }),
                    }
                }
            },
        }
    }

    /// The rendered lines of the elements whose label, hint or value contains `text`, in any case. An alternative that no
    /// label holds and that is a role word (`radio|checkbox`, as agents wrote it in run a5b) stands for that role, and
    /// one that is a ref (`@e43|@e48`, as agents wrote it in the 0.2.0 token audit) stands for that element.
    pub fn find(&self, now: &Rendered, text: &str, role: Option<Role>) -> Vec<String> {
        let qs: Vec<String> = std::iter::once(text)
            .chain(either(text))
            .map(str::to_lowercase)
            .collect();
        let refs: Vec<phonedriver_core::element::Ref> =
            qs.iter().filter_map(|q| ref_query(q)).collect();
        let holds = |e: &Element, q: &str| {
            parts(e)
                .chain(e.value.as_deref())
                .any(|p| p.to_lowercase().contains(q))
        };
        let roles: Vec<Role> = qs
            .iter()
            .filter(|q| !now.elements.iter().any(|e| holds(e, q)))
            .filter_map(|q| Role::from_word(q))
            .collect();
        now.elements
            .iter()
            .filter(|e| role.is_none_or(|r| e.role == r))
            .filter(|e| {
                qs.iter().any(|q| holds(e, q)) || roles.contains(&e.role) || refs.contains(&e.r#ref)
            })
            .map(|e| now.line(e))
            .collect()
    }

    /// The session was never shown this ref: it has seen no screen yet, or never issued a ref that high.
    pub fn unseen(&self, r: phonedriver_core::element::Ref) -> bool {
        self.last.is_none() || !self.refs.issued(r)
    }

    fn closest(&self, r: phonedriver_core::element::Ref, now: &Rendered) -> Option<String> {
        let old = self.last.as_ref()?.elements.iter().find(|e| e.r#ref == r)?;
        let label = old.label.as_deref()?.to_lowercase();
        now.elements
            .iter()
            .filter(|e| e.label.as_deref().map(str::to_lowercase).as_deref() == Some(&label))
            .min_by(|a, b| {
                let da = a.bounds.center().distance(old.bounds.center());
                let db = b.bounds.center().distance(old.bounds.center());
                da.total_cmp(&db)
            })
            .map(|e| now.line(e))
    }
}

fn element_at(now: &Rendered, i: usize) -> Resolved {
    let e = &now.elements[i];
    let mut at = free_point(now, i);
    // Safari on iOS, page zoomed after a field took focus: WebKit reports an element that runs past the left edge with
    // x = 0 and its whole width, so the middle of that frame can be empty page while its visible part hugs the edge.
    if e.bounds.x <= 0.0 && now.in_web_view(e.r#ref) {
        at.x = at.x.min(e.bounds.x + WEB_LEFT_EDGE_TAP);
    }
    // iOS Contacts: the "add phone" row sat half under the keyboard, and taps at its center typed letters into the
    // focused field.
    if let Some(k) = now.header.keyboard.filter(|_| e.role != Role::Keyboard)
        && at.y >= k.y
        && !now.under_keyboard(e)
    {
        at.y = (e.bounds.y + k.y) / 2.0;
    }
    let mut resolved = Resolved {
        at,
        element: Some(e.clone()),
        line: Some(now.line(e)),
        under_keyboard: now.under_keyboard(e)
            || (e.role != Role::Keyboard && now.header.keyboard.is_some_and(|k| at.y >= k.y)),
        covered: None,
        beside_bar: false,
    };
    let Some((bar, area, toward)) = now.covered_by(i) else {
        return resolved;
    };
    let (b, e) = (area, e.bounds);
    let (top, bottom) = match toward {
        Direction::Down => (e.y, e.y.max(b.y).min(e.y + e.h)),
        _ => (e.y.max(b.y + b.h).min(e.y + e.h), e.y + e.h),
    };
    if bottom - top >= MIN_BAND {
        resolved.at.y = (top + bottom) / 2.0;
        resolved.beside_bar = true;
    }
    resolved.covered = Some((
        bar.label.clone().unwrap_or_else(|| "page's bar".into()),
        toward,
    ));
    resolved
}

/// How far in from the screen's left edge a web element that starts there is tapped.
const WEB_LEFT_EDGE_TAP: f32 = 8.0;

/// The element `@e43` names, in any case.
pub fn ref_query(q: &str) -> Option<phonedriver_core::element::Ref> {
    let n = q.trim().strip_prefix('@')?;
    let n = n.strip_prefix('e').or_else(|| n.strip_prefix('E'))?;
    if n.is_empty() || !n.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    n.parse().ok().map(phonedriver_core::element::Ref)
}

/// The texts of a search for `A|B`; agents write alternatives that way. Empty when there is no `|`.
fn either(text: &str) -> Vec<&str> {
    if !text.contains('|') {
        return Vec::new();
    }
    text.split('|')
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .collect()
}

/// Points of free height that hold a line of text.
const MIN_BAND: f32 = 12.0;

pub(super) fn inner_controls(now: &Rendered, i: usize) -> Vec<Rect> {
    let mut inner: Vec<Rect> = Vec::new();
    let mut stack = now.elements[i].children.clone();
    while let Some(c) = stack.pop() {
        let child = &now.elements[c];
        if child.actions.is_empty() {
            stack.extend(&child.children);
        } else {
            inner.push(child.bounds);
        }
    }
    inner
}

/// A control inside an element takes a tap at its own bounds, and so may a panel around it. The Play Store result card
/// spans the whole result: an Install button, a row of ratings that scrolls, and an "Ask Play" panel whose text does
/// not open the app. A card's own title is on top, so an element with controls inside is tapped in the middle of the
/// first free band on its vertical center line. Failing that, the tap goes to the free point nearest the center, and
/// with none free, to the center.
fn free_point(now: &Rendered, i: usize) -> Point {
    let b = now.elements[i].bounds;
    let center = b.center();
    let inner = inner_controls(now, i);
    let free = |p: Point| {
        !inner
            .iter()
            .any(|r| p.x >= r.x && p.x <= r.x + r.w && p.y >= r.y && p.y <= r.y + r.h)
    };
    if inner.is_empty() {
        return center;
    }
    const STEP: f32 = 4.0;
    let mut run: Option<(f32, f32)> = None;
    let mut y = b.y + STEP / 2.0;
    while y < b.y + b.h {
        let open = free(Point { x: center.x, y });
        match (open, run) {
            (true, None) => run = Some((y, y)),
            (true, Some((top, _))) => run = Some((top, y)),
            (false, Some((top, bottom))) if bottom - top >= MIN_BAND => break,
            (false, _) => run = None,
        }
        y += STEP;
    }
    if let Some((top, bottom)) = run
        && bottom - top >= MIN_BAND
    {
        return Point {
            x: center.x,
            y: (top + bottom) / 2.0,
        };
    }
    let mut best: Option<(f32, Point)> = None;
    let mut y = b.y + STEP / 2.0;
    while y < b.y + b.h {
        let mut x = b.x + STEP / 2.0;
        while x < b.x + b.w {
            let p = Point { x, y };
            let d = (x - center.x).powi(2) + (y - center.y).powi(2);
            if free(p) && best.is_none_or(|(bd, _)| d < bd) {
                best = Some((d, p));
            }
            x += STEP;
        }
        y += STEP;
    }
    best.map_or(center, |(_, p)| p)
}

fn lines(now: &Rendered, refs: &[phonedriver_core::element::Ref]) -> Vec<String> {
    refs.iter()
        .filter_map(|r| now.index_of(*r))
        .map(|i| now.line(&now.elements[i]))
        .collect()
}

fn parts(e: &Element) -> impl Iterator<Item = &str> {
    e.label
        .iter()
        .map(String::as_str)
        .chain(e.hint.as_deref().into_iter().flat_map(|h| h.split(" · ")))
        .chain(
            e.id.as_deref()
                .filter(|_| e.role.is_text_entry())
                .map(|id| id.rsplit(":id/").next().unwrap_or(id)),
        )
}

/// With an alert in front nothing under it takes a tap, so what the alert offers is what a missed target can be
/// replaced by.
fn alert_buttons(now: &Rendered) -> Option<Vec<String>> {
    let Some(alert) = now.elements.iter().rposition(|e| e.role == Role::Alert) else {
        return sheet_buttons(now);
    };
    let inside = |mut i: usize| loop {
        if i == alert {
            return true;
        }
        match now.parents[i] {
            Some(p) => i = p,
            None => return false,
        }
    };
    let buttons: Vec<String> = (0..now.elements.len())
        .filter(|&i| i != alert && inside(i) && now.elements[i].actions.contains(Actions::TAP))
        .take(5)
        .map(|i| now.line(&now.elements[i]))
        .collect();
    (!buttons.is_empty()).then_some(buttons)
}

/// An iOS sheet puts a view named `dismiss popup` over the app, and the page under it is not listed: what can be
/// tapped is the sheet's.
fn sheet_buttons(now: &Rendered) -> Option<Vec<String>> {
    now.elements
        .iter()
        .any(Element::dismisses_a_popup)
        .then_some(())?;
    let buttons: Vec<String> = now
        .elements
        .iter()
        .filter(|e| e.actions.contains(Actions::TAP) && !e.dismisses_a_popup())
        .take(5)
        .map(|e| now.line(e))
        .collect();
    (!buttons.is_empty()).then_some(buttons)
}

/// Why a guarded tap stopped before its touch (decision D1323): the reason, and that nothing was sent.
fn no_screen(why: &str) -> Error {
    Error::Refused {
        detail: format!("{why}; nothing was touched"),
    }
}

/// The app a screen was on, as a refusal names it.
fn was_app(app: &Option<String>) -> String {
    app.clone().unwrap_or_else(|| "its app".to_string())
}

/// Whether element `i` is `of` or sits under it.
fn holds(r: &Rendered, i: usize, of: usize) -> bool {
    std::iter::successors(Some(i), |&j| r.parents[j]).any(|j| j == of)
}

/// The nearest thing above element `i` that scrolls: the list a row is a row of.
fn list_above(r: &Rendered, i: usize) -> Option<usize> {
    std::iter::successors(r.parents[i], |&j| r.parents[j])
        .find(|&j| r.elements[j].actions.intersects(Actions::SCROLL))
}

/// The rows of the list at `list`: its own children, in the order the screen shows them.
fn rows_of(r: &Rendered, list: usize) -> Vec<usize> {
    (0..r.elements.len())
        .filter(|&i| r.parents[i] == Some(list))
        .collect()
}

/// Element `i` as a person reads it: its role and the text it shows. A password field's text is left out, so a
/// refusal cannot print one.
fn reads_as(r: &Rendered, i: usize) -> String {
    let e = &r.elements[i];
    let secret = e.role == Role::SecureField || e.state.contains(ElementState::PASSWORD);
    let text: Vec<&str> = match secret {
        true => Vec::new(),
        false => [e.label.as_deref(), e.value.as_deref(), e.hint.as_deref()]
            .into_iter()
            .flatten()
            .collect(),
    };
    match text.is_empty() {
        true => e.role.name().to_string(),
        false => format!("{} {}", e.role.name(), text.join(" · ")),
    }
}

/// Everything one row of a list reads as, its own element first.
fn row_reads(r: &Rendered, slot: usize) -> Vec<String> {
    (slot..r.elements.len())
        .filter(|&i| i == slot || holds(r, i, slot))
        .map(|i| reads_as(r, i))
        .collect()
}

/// Whether the row at `slot` shows any text at all: a row with none is no evidence to have chosen it by.
fn row_shows_text(r: &Rendered, slot: usize) -> bool {
    (slot..r.elements.len())
        .filter(|&i| i == slot || holds(r, i, slot))
        .any(|i| {
            let e = &r.elements[i];
            let secret = e.role == Role::SecureField || e.state.contains(ElementState::PASSWORD);
            !secret
                && [e.label.as_deref(), e.value.as_deref(), e.hint.as_deref()]
                    .into_iter()
                    .flatten()
                    .any(|t| !t.trim().is_empty())
        })
}

/// A row's facts on one line of a refusal, capped so a long sentence cannot fill a reply.
fn readable(facts: &[String]) -> String {
    let all = facts.join(" · ");
    match all.chars().count() > 140 {
        true => format!("{}…", all.chars().take(140).collect::<String>()),
        false => all,
    }
}

fn not_found(now: &Rendered, text: &str) -> Error {
    let q = normalize(text);
    let mut close: Vec<(f32, &Element)> = now
        .elements
        .iter()
        .filter_map(|e| {
            parts(e)
                .map(|p| {
                    let p = normalize(p);
                    let contained = holds_as_words(&p, &q, Some(SUGGEST_EXTRA_WORDS))
                        || holds_as_words(&q, &p, Some(SUGGEST_EXTRA_WORDS));
                    let d = normalized_distance(text, &p);
                    if contained { d.min(SUGGEST_WITHIN) } else { d }
                })
                .filter(|d| *d <= SUGGEST_WITHIN)
                .min_by(f32::total_cmp)
                .map(|d| (d, e))
        })
        .collect();
    close.sort_by(|a, b| a.0.total_cmp(&b.0));
    let similar = match alert_buttons(now) {
        Some(buttons) => buttons,
        None => close
            .into_iter()
            .take(5)
            .map(|(_, e)| now.line(e))
            .collect(),
    };
    let scrolls = ways(now).iter().map(Way::words).collect();
    let held = now
        .elements
        .iter()
        .filter(|e| {
            e.role.is_text_entry()
                && e.role != Role::SecureField
                && !e.state.contains(ElementState::PASSWORD)
        })
        .find(|e| {
            e.value
                .as_deref()
                .is_some_and(|v| holds_as_words(&normalize(v), &q, Some(EXTRA_WORDS)))
        })
        .map(|e| now.line(e).trim_start().into());
    Error::NotFound {
        query: text.into(),
        similar: similar.into(),
        scrolls,
        looked: Box::default(),
        stayed: false,
        above: further(now, Actions::SCROLL_UP, |_| true).is_some(),
        dialog: now.dialog_over(),
        covered: None,
        held,
        screen: None,
    }
}

/// A way a screen can still scroll forward: the largest element that scrolls that way, which `scroll` is told by
/// name when it is not the one that scrolls down.
#[derive(Debug, Clone, Copy)]
pub struct Way {
    pub direction: Direction,
    pub holder: Ref,
    pub named: bool,
}

impl Way {
    /// As `scroll` arguments: `down`, `right --within @e1`.
    pub fn words(&self) -> String {
        match self.named {
            false => self.direction.name().to_string(),
            true => format!("{} --within @{}", self.direction.name(), self.holder),
        }
    }

    pub fn goes_on(&self, now: &Rendered) -> bool {
        let forward = match self.direction {
            Direction::Down => Actions::SCROLL_DOWN,
            Direction::Up => Actions::SCROLL_UP,
            Direction::Right => Actions::SCROLL_RIGHT,
            Direction::Left => Actions::SCROLL_LEFT,
        };
        now.index_of(self.holder)
            .is_some_and(|i| now.elements[i].actions.contains(forward))
    }
}

/// A row that scrolls sideways is looked along when it is at least this many times as wide as it is tall: the
/// testbed's row of tabs is 411 by 48 points, and the pager of Chrome's first-run screen, 411 by 845, was dragged
/// twice for a text it could not hold and did not move (API 37 emulator).
const STRIP: f32 = 4.0;

/// The largest element that goes on that way, or the list that fills most of it: a page around a list can say it
/// scrolls and stay where it is (OpenTracks).
fn further(now: &Rendered, forward: Actions, fits: impl Fn(&Element) -> bool) -> Option<&Element> {
    let going = |i: &usize| {
        let e = &now.elements[*i];
        e.actions.contains(forward) && fits(e)
    };
    let area = |i: usize| now.elements[i].bounds.area();
    let largest =
        |of: &mut dyn Iterator<Item = usize>| of.max_by(|&a, &b| area(a).total_cmp(&area(b)));
    let mut found = largest(&mut (0..now.elements.len()).filter(&going))?;
    while let Some(inner) = largest(
        &mut (0..now.elements.len())
            .filter(&going)
            .filter(|&i| now.ancestors(i).any(|a| a == found)),
    )
    .filter(|&i| area(i) * 2.0 >= area(found))
    {
        found = inner;
    }
    Some(&now.elements[found])
}

fn each_way(down: Option<&Element>, right: Option<&Element>) -> Vec<Way> {
    [(down, Direction::Down), (right, Direction::Right)]
        .into_iter()
        .filter_map(|(holder, direction)| {
            let holder = holder?.r#ref;
            Some(Way {
                direction,
                holder,
                named: down.is_none_or(|d| d.r#ref != holder),
            })
        })
        .collect()
}

/// The ways a screen can still scroll forward, down before right.
pub fn ways(now: &Rendered) -> Vec<Way> {
    each_way(
        further(now, Actions::SCROLL_DOWN, |_| true),
        further(now, Actions::SCROLL_RIGHT, |_| true),
    )
}

/// The ways a `tap` looks for text that is not on screen (decision D140): down the largest list, along the largest
/// strip, and back along a strip that is part of the way along, which is where a tap that scrolled it has left the
/// tabs before the ones it shows. Not back up a list: a drag that reaches the top goes on pulling, which is how a
/// feed is told to refresh.
pub fn looks(now: &Rendered) -> Vec<Way> {
    let strip = |e: &Element| e.bounds.w >= STRIP * e.bounds.h;
    // A scroll on a picker's wheel sets it: a look for a name on Fossify Calendar's date dialog left it 21 years back.
    let wheel = |e: &Element| {
        now.elements.iter().enumerate().any(|(i, w)| {
            w.id.as_deref()
                .is_some_and(|id| id.ends_with("numberpicker_input"))
                && now.parents[i].is_some_and(|p| now.elements[p].r#ref == e.r#ref)
        })
    };
    let down = further(now, Actions::SCROLL_DOWN, |e| !wheel(e));
    let mut ways = each_way(down, further(now, Actions::SCROLL_RIGHT, strip));
    if let Some(back) = further(now, Actions::SCROLL_LEFT, strip) {
        ways.push(Way {
            direction: Direction::Left,
            holder: back.r#ref,
            named: down.is_none_or(|d| d.r#ref != back.r#ref),
        });
    }
    ways
}

/// Exact label first (core), then the same label in any case and spacing, then a label that holds the text as whole
/// words and not much else (decision D33).
/// Labels print inside quotes, so an agent that copies one often keeps them.
fn unquoted(text: &str) -> Option<&str> {
    let t = text.trim();
    [('"', '"'), ('\'', '\''), ('\u{201c}', '\u{201d}')]
        .iter()
        .find_map(|&(a, b)| t.strip_prefix(a)?.strip_suffix(b))
        .filter(|inner| !inner.trim().is_empty())
}

fn find_text(
    now: &Rendered,
    text: &str,
    role: Option<phonedriver_core::element::Role>,
    extra_words: Option<usize>,
) -> TextMatch {
    let exact = now.resolve_text(text, role);
    if exact != TextMatch::None {
        return exact;
    }
    if let Some(inner) = unquoted(text) {
        return find_text(now, inner, role, extra_words);
    }
    let q = normalize(text);
    for pass in [Pass::Whole, Pass::Line, Pass::Words] {
        let mut labels: Vec<&str> = Vec::new();
        for e in &now.elements {
            for l in parts(e) {
                let l_norm = normalize(l);
                let hit = match pass {
                    Pass::Whole => l_norm == q,
                    Pass::Line => l_norm.split(" · ").any(|line| line == q),
                    Pass::Words => holds_as_words(&l_norm, &q, extra_words) && !undoes(&l_norm, &q),
                };
                if hit && !labels.contains(&l) {
                    labels.push(l);
                }
            }
        }
        let mut refs = Vec::new();
        for l in labels {
            match now.resolve_text(l, role) {
                TextMatch::One { r#ref, .. } => refs.push(r#ref),
                TextMatch::Many(many) => refs.extend(many),
                TextMatch::None => {}
            }
        }
        refs.sort();
        refs.dedup();
        match refs.as_slice() {
            [] => continue,
            [r] => {
                let at = now.elements[now.index_of(*r).unwrap_or(0)].bounds.center();
                return TextMatch::One { r#ref: *r, at };
            }
            _ => return TextMatch::Many(refs),
        }
    }
    TextMatch::None
}

const EXTRA_WORDS: usize = 4;

/// How `find_text` compares a text with a label, in turn: the whole label, one line of a label on several lines
/// (Flutter names a tab `Form` and `Tab 2 of 5` on two lines; D280), the text's words inside the label.
#[derive(Clone, Copy)]
enum Pass {
    Whole,
    Line,
    Words,
}

/// A search text that is a phone number: digits, perhaps with `+-(). `, six or more of them.
fn phone_number(text: &str) -> bool {
    text.chars()
        .all(|c| c.is_ascii_digit() || "+-(). ".contains(c))
        && text.chars().filter(char::is_ascii_digit).count() >= 6
}

/// The stretches of `text` written as a phone number is, each starting and ending with a digit or a `+`.
fn phone_runs(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !(c.is_ascii_digit() || "+-(). ".contains(c)))
        .map(|run| run.trim_matches(|c: char| !(c.is_ascii_digit() || c == '+')))
        .filter(|run| run.chars().any(|c| c.is_ascii_digit()))
}

fn normalize(s: &str) -> String {
    phonedriver_core::text::fold(s)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn joins_a_word(c: char) -> bool {
    let unspaced =
        matches!(c, '\u{0e00}'..='\u{0e7f}' | '\u{3040}'..='\u{30ff}' | '\u{3400}'..='\u{9fff}');
    c.is_alphanumeric() && !unspaced
}

/// `label` has `query` at word boundaries and, with `extra_words`, at most that many other words. Both are normalized.
/// A label that holds the query among this many other words is offered for it; a paragraph that mentions the word is not.
const SUGGEST_EXTRA_WORDS: usize = 8;

/// Whether a control takes away what `query` only names: a job's `Queue`, meant for the tab, tapped `Remove from queue`
/// in a menu AntennaPod had left open.
pub(crate) fn undoes(label: &str, query: &str) -> bool {
    const UNDO: [&str; 12] = [
        "remove",
        "delete",
        "clear",
        "erase",
        "discard",
        "reset",
        "uninstall",
        "unsubscribe",
        "block",
        "leave",
        "cancel",
        "empty",
    ];
    let first = |t: &str| {
        t.split(|c: char| !c.is_alphanumeric())
            .find(|w| !w.is_empty())
            .map(str::to_lowercase)
    };
    first(label).is_some_and(|w| UNDO.contains(&w.as_str()))
        && !query
            .split(|c: char| !c.is_alphanumeric())
            .any(|w| UNDO.contains(&w.to_lowercase().as_str()))
}

pub(super) fn distinct_search_buttons(now: &Rendered, text: &str) -> bool {
    let TextMatch::Many(refs) = find_text(now, text, None, Some(EXTRA_WORDS)) else {
        return false;
    };
    let mut first = None;
    let mut distinct = false;
    for r in refs {
        let Some(i) = now.index_of(r) else {
            return false;
        };
        let e = &now.elements[i];
        if e.role != Role::Button
            || !e.state.contains(ElementState::ENABLED)
            || !e.actions.contains(Actions::TAP)
        {
            return false;
        }
        let Some(label) = &e.label else { return false };
        let label = normalize(label);
        distinct |= first.get_or_insert_with(|| label.clone()) != &label;
    }
    distinct
}

fn holds_as_words(label: &str, query: &str, extra_words: Option<usize>) -> bool {
    let (Some(first), Some(last)) = (query.chars().next(), query.chars().next_back()) else {
        return false;
    };
    let extra = label
        .split(' ')
        .count()
        .saturating_sub(query.split(' ').count());
    extra_words.is_none_or(|cap| extra <= cap)
        && label.match_indices(query).any(|(at, _)| {
            let before = label[..at].chars().next_back();
            let after = label[at + query.len()..].chars().next();
            !(joins_a_word(first) && before.is_some_and(joins_a_word))
                && !(joins_a_word(last) && after.is_some_and(joins_a_word))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use phonedriver_core::geometry::Scale;
    use phonedriver_core::prune::prune;
    use phonedriver_core::raw::RawTree;
    use phonedriver_core::render::Header;

    fn screen(labels: &[&str]) -> Rendered {
        let nodes: Vec<String> = labels
            .iter()
            .enumerate()
            .map(|(i, l)| {
                let y = i * 40;
                format!(
                    r#"{{"p":-1,"w":1,"cls":"android.widget.Button","text":{},"b":[0,{y},400,{}],"f":"vVe","a":["tap"]}}"#,
                    serde_json::to_string(l).unwrap(),
                    y + 30
                )
            })
            .collect();
        let json = format!(
            r#"{{"windows":[{{"id":1,"type":"application","bounds":[0,0,400,800]}}],"nodes":[{}]}}"#,
            nodes.join(",")
        );
        let tree = RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap();
        let nodes = prune(&tree);
        let refs = RefTable::default().assign(&tree, &nodes);
        Rendered::build(nodes, &refs, Header::default())
    }

    fn text(t: &str) -> Target {
        Target::Text {
            text: t.into(),
            role: None,
        }
    }

    fn picked(labels: &[&str], target: &str) -> Result<String, Error> {
        let now = screen(labels);
        Session::default()
            .resolve(&text(target), &now)
            .map(|r| r.line.unwrap_or_default())
    }

    #[test]
    fn a_search_finds_text_typed_into_a_field_but_never_a_password() {
        let json = r#"{"windows":[{"id":1,"type":"application","bounds":[0,0,400,800]}],"nodes":[
            {"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,400,800],"f":"vVe"},
            {"p":0,"w":1,"cls":"android.widget.EditText","text":"hello from CI","hint":"plain","b":[0,100,400,160],"f":"vVeE","a":["tap","set_text"]},
            {"p":0,"w":1,"cls":"android.widget.EditText","text":"hunter2","hint":"password","b":[0,200,400,260],"f":"vVeEP","a":["tap","set_text"]}]}"#;
        let tree = RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap();
        let nodes = prune(&tree);
        let refs = RefTable::default().assign(&tree, &nodes);
        let now = Rendered::build(nodes, &refs, Header::default());
        let seek = |t: &str| Session::default().seek(&text(t), &now, None, true);
        let line = seek("hello from CI").map(|r| r.line.unwrap_or_default());
        assert!(
            line.as_deref()
                .is_ok_and(|l| l.contains("textbox \"hello from CI\"")),
            "{line:?} in {}",
            now.text(&Default::default()).unwrap()
        );
        assert!(seek("from CI").is_ok());
        assert!(seek("hunter2").is_err());
    }

    #[test]
    fn typing_into_a_name_shared_by_a_button_and_one_field_means_the_field() {
        let scene = |second: &str| {
            let json = format!(
                r#"{{"windows":[{{"id":1,"type":"application","bounds":[0,0,400,800]}}],"nodes":[
                {{"p":-1,"w":1,"cls":"android.widget.Button","text":"Search","b":[0,0,400,60],"f":"vVe","a":["tap"]}},
                {{"p":-1,"w":1,"cls":"android.widget.EditText","desc":"Search","b":[0,100,400,160],"f":"vVeE","a":["tap","set_text"]}},
                {{"p":-1,"w":1,"cls":"{second}","desc":"Search","b":[0,200,400,260],"f":"vVeE","a":["tap"]}}]}}"#
            );
            let tree = RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap();
            let nodes = prune(&tree);
            let refs = RefTable::default().assign(&tree, &nodes);
            Rendered::build(nodes, &refs, Header::default())
        };
        let now = scene("android.widget.ImageView");
        let s = Session::default();
        assert!(matches!(
            s.resolve(&text("Search"), &now),
            Err(Error::Ambiguous { .. })
        ));
        let field = s.resolve_field(&text("Search"), &now).ok().unwrap();
        assert!(field.element.unwrap().role.is_text_entry());
        let two = scene("android.widget.EditText");
        assert!(matches!(
            s.resolve_field(&text("Search"), &two),
            Err(Error::Ambiguous { .. })
        ));

        let mut fields = screen(&["Network", "Row 364"]);
        for e in &mut fields.elements {
            e.role = phonedriver_core::element::Role::TextField;
        }
        let mut s = Session::default();
        s.set_last(Some(fields));
        s.set_last(Some(screen(&[])));
        let named = |s: &Session, q: &str| s.gone_field_named(q).and_then(|e| e.label.clone());
        assert_eq!(named(&s, "network").as_deref(), Some("Network"));
        assert_eq!(named(&s, "row  364").as_deref(), Some("Row 364"));
        assert_eq!(named(&s, "net"), None);
        assert_eq!(named(&s, "Row 3"), None);
        let other_app = titled(&mut s, "Other", &[]);
        s.set_last(Some(other_app));
        assert_eq!(named(&s, "row 364"), None, "a field of another app is gone");
    }

    #[test]
    fn an_exact_label_wins_over_longer_labels_that_contain_it() {
        let line = picked(&["Row 364", "Row 3", "Row 30"], "Row 3").unwrap();
        assert!(line.ends_with("\"Row 3\""), "{line}");
        let line = picked(&["List view", "List"], "list").unwrap();
        assert!(line.ends_with("\"List\""), "{line}");
    }

    #[test]
    fn several_whole_word_matches_are_ambiguous_and_listed() {
        let err = picked(&["Row 1", "Row 2"], "Row").unwrap_err();
        let Error::Ambiguous { matches, .. } = err else {
            panic!("{err:?}")
        };
        assert_eq!(matches.len(), 2, "{matches:?}");
    }

    fn titled(s: &mut Session, title: &str, labels: &[&str]) -> Rendered {
        let mut nodes = vec![format!(
            r#"{{"p":-1,"w":1,"cls":"android.widget.TextView","text":"{title}","b":[0,0,400,30],"f":"vVe"}}"#
        )];
        nodes.extend(labels.iter().enumerate().map(|(i, l)| {
            let y = 40 + i * 40;
            format!(
                r#"{{"p":-1,"w":1,"cls":"android.widget.Button","text":"{l}","b":[0,{y},400,{}],"f":"vVe","a":["tap"]}}"#,
                y + 30
            )
        }));
        let json = format!(
            r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,400,800]}}],"nodes":[{}]}}"#,
            nodes.join(",")
        );
        let tree = RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap();
        let nodes = prune(&tree);
        let refs = s.refs.assign(&tree, &nodes);
        let header = Header {
            app: Some(phonedriver_core::render::AppLine {
                id: "com.example".into(),
                name: None,
            }),
            ..Header::default()
        };
        Rendered::build(nodes, &refs, header)
    }

    const ROWS: [&str; 10] = ["A", "B", "C", "D", "E", "F", "G", "H", "I", "J"];

    fn on_the_list(s: &mut Session) -> Rendered {
        let list = titled(s, "Alarms", &ROWS);
        s.set_last(Some(list.clone()));
        list
    }

    type Picture = std::collections::BTreeMap<u32, String>;

    fn picture(now: &Rendered) -> Picture {
        now.elements
            .iter()
            .filter(|e| now.listed(e))
            .map(|e| (e.r#ref.0, now.line(e)))
            .collect()
    }

    /// What an agent holds after a reply: the picture it started from with the reply's changes applied. A line the
    /// reply does not mention is left as it was, so a stale one would show up against a full render.
    fn applied(mut base: Picture, changes: &[Change], now: &Rendered) -> Picture {
        for c in changes {
            let r = match c {
                Change::Removed(r) => {
                    base.remove(&r.0);
                    continue;
                }
                Change::Added(r) | Change::Changed { r#ref: r, .. } => *r,
                _ => continue,
            };
            if let Some(i) = now.index_of(r).filter(|&i| now.listed(&now.elements[i])) {
                base.insert(r.0, now.line(&now.elements[i]));
            }
        }
        base
    }

    #[test]
    fn over_thousands_of_random_returns_every_line_a_short_reply_leaves_out_is_the_line_a_full_screen_prints()
     {
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut roll = move |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n as u64) as usize
        };
        let (mut backs, mut uncovered) = (0, 0);
        for _walk in 0..200 {
            let mut s = Session::default();
            let first = on_the_list(&mut s);
            let mut seen = vec![picture(&first)];
            let mut below = None;
            for _step in 0..60 {
                let page = roll(4);
                let title = format!("Page {page}");
                let mut rows: Vec<String> = (0..10).map(|i| format!("P{page} row {i}")).collect();
                match roll(5) {
                    0 => rows[roll(10)] = format!("changed {}", roll(3)),
                    1 => {
                        rows.remove(roll(10));
                    }
                    2 => rows.swap(roll(10), roll(10)),
                    _ => {}
                }
                let labels: Vec<&str> = rows.iter().map(String::as_str).collect();
                let now = titled(&mut s, &title, &labels);
                let before = seen.last().unwrap().clone();
                let call = seen.len();
                let reply = s.diff_for_reply(&now).unwrap();
                let after = match &reply {
                    DiffOrFull::Full => {
                        below = Some(before);
                        picture(&now)
                    }
                    DiffOrFull::Diff(c) => {
                        let base = match c.first() {
                            Some(Change::Back { calls, .. }) => {
                                below = Some(before.clone());
                                backs += 1;
                                assert!((2..=BACK_CALLS).contains(calls), "{calls}");
                                seen[call - *calls as usize].clone()
                            }
                            Some(Change::Uncovered) => {
                                uncovered += 1;
                                below.take().unwrap()
                            }
                            _ => before,
                        };
                        applied(base, c, &now)
                    }
                };
                assert_eq!(after, picture(&now), "{}", reply.text(&now));
                seen.push(after);
                s.set_last(Some(now));
            }
        }
        assert!(backs > 1000 && uncovered > 100, "{backs} {uncovered}");
    }

    #[test]
    fn a_screen_is_told_as_back_only_if_the_agent_was_shown_all_of_it() {
        let told_back = |partial: bool| {
            let mut s = Session::default();
            on_the_list(&mut s);
            s.whole_unless(!partial);
            for (title, rows) in [
                ("Edit alarm", ["Save", "Delete", "Label"]),
                ("Sound", ["Radar", "Bell", "Chime"]),
            ] {
                let now = titled(&mut s, title, &rows);
                s.diff_for_reply(&now);
                s.set_last(Some(now));
            }
            let list = titled(&mut s, "Alarms", &ROWS);
            matches!(
                s.diff_for_reply(&list),
                Some(DiffOrFull::Diff(c)) if matches!(c.first(), Some(Change::Back { calls: 3, .. }))
            )
        };
        assert!(told_back(false));
        assert!(!told_back(true));
    }
}
