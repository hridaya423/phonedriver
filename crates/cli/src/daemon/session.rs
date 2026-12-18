//! What one named session remembers about one device: its refs and the last screen it was shown.

use phonedriver_core::diff::{BACK_CALLS, Change, DiffOrFull, back_to, diff_below};
use phonedriver_core::element::{Actions, Element, ElementState, Ref, Role, Source};
use phonedriver_core::error::{Category, Direction, Error};
use phonedriver_core::geometry::{Point, Rect};
use phonedriver_core::refs::RefTable;
use phonedriver_core::render::{Rendered, TextMatch, shown_value};
use phonedriver_core::similar::{SUGGEST_WITHIN, normalized_distance};

use super::verify::same_phone_number;
use crate::wire::{PointJson, Target};

/// The screen a new one replaced, kept while the agent is still shown that new one (`covering` is its refs).
#[derive(Clone)]
struct Below {
    covering: Vec<Ref>,
    screen: Rendered,
}

/// A screen the agent was shown whole and then left, and the call that last showed it.
#[derive(Clone)]
struct Left {
    at: u32,
    screen: Rendered,
}

/// What a session remembers of the screens it showed, as it was when a call of several steps began (decision D1318).
pub struct HistoryMark {
    pub baseline: Option<Rendered>,
    below: Option<Below>,
    left: std::collections::VecDeque<Left>,
    calls: u32,
    shown_at: u32,
    whole: bool,
    came_back: bool,
}

fn refs_of(r: &Rendered) -> Vec<Ref> {
    r.elements.iter().map(|e| e.r#ref).collect()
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

    pub fn mark_history(&self) -> HistoryMark {
        HistoryMark {
            baseline: self.last.clone(),
            below: self.below.clone(),
            left: self.left.clone(),
            calls: self.calls,
            shown_at: self.shown_at,
            whole: self.whole,
            came_back: self.came_back,
        }
    }

    /// A call of several steps showed the agent one screen, the one it ended on, against the screen the call began
    /// on (`mark.baseline`): the screens its steps passed through leave the history, and the call counts as one reply.
    pub fn close_history(&mut self, mark: HistoryMark, shown: bool) {
        self.below = mark.below;
        self.left = mark.left;
        self.calls = mark.calls;
        self.shown_at = mark.shown_at;
        self.whole = mark.whole;
        self.came_back = mark.came_back;
        let Some(now) = self.last.clone() else {
            return;
        };
        match mark.baseline {
            Some(base) => {
                self.last = Some(base);
                self.reply_diff(&now, true);
                self.last = Some(now);
            }
            None => self.was_shown(true),
        }
        if !shown {
            self.whole_unless(false);
        }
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
            _ => plain,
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
    let Some((bar, toward)) = now.covered_by(i) else {
        return resolved;
    };
    let (b, e) = (bar.bounds, e.bounds);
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

fn further(now: &Rendered, forward: Actions, fits: impl Fn(&Element) -> bool) -> Option<&Element> {
    now.elements
        .iter()
        .filter(|e| e.actions.contains(forward) && fits(e))
        .max_by(|a, b| a.bounds.area().total_cmp(&b.bounds.area()))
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
    let down = further(now, Actions::SCROLL_DOWN, |_| true);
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
                    Pass::Words => holds_as_words(&l_norm, &q, extra_words),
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

    fn sought(labels: &[&str], target: &str) -> Result<String, Error> {
        let now = screen(labels);
        Session::default()
            .seek(&text(target), &now, None, true)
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
    fn a_search_does_not_stop_at_a_sentence_that_a_tap_on_the_same_text_would_not_take() {
        let labels = [
            "If you choose to 'Reject all', we will not use cookies or IP addresses for these additional purposes.",
            "Accept all",
        ];
        let first_screen = |target: &str| {
            Session::default()
                .seek(&text(target), &screen(&labels), None, false)
                .map(|r| r.line.unwrap_or_default())
        };
        assert!(picked(&labels, "Reject all").is_err());
        assert!(first_screen("Reject all").is_err());
        assert!(
            sought(&labels, "Reject all")
                .unwrap()
                .contains("If you choose")
        );
        let with_button = [labels[0], "Reject all"];
        assert_eq!(
            sought(&with_button, "Reject all").unwrap(),
            "@e2 button \"Reject all\""
        );
    }

    #[test]
    fn a_search_for_either_of_two_texts_stops_at_the_first_on_screen() {
        let labels = ["Battery", "Wi-Fi", "Airplane Mode"];
        assert_eq!(
            sought(&labels, "Airplane|Wi-Fi").unwrap(),
            "@e2 button \"Wi-Fi\""
        );
        assert_eq!(
            sought(&labels, "Bluetooth | battery").unwrap(),
            "@e1 button \"Battery\""
        );
        assert!(sought(&labels, "Bluetooth|Cellular").is_err());
        let found = Session::default().find(&screen(&labels), "airplane|wi-fi", None);
        assert_eq!(
            found,
            ["@e2 button \"Wi-Fi\"", "@e3 button \"Airplane Mode\""]
        );
    }

    #[test]
    fn a_find_of_refs_lists_those_elements_and_nothing_else() {
        let labels = ["Battery", "Wi-Fi", "Airplane Mode"];
        let now = screen(&labels);
        let find = |q: &str| Session::default().find(&now, q, None);
        assert_eq!(find("@e3"), ["@e3 button \"Airplane Mode\""]);
        assert_eq!(
            find("@E1|@e3"),
            ["@e1 button \"Battery\"", "@e3 button \"Airplane Mode\""]
        );
        assert!(find("@e4|@e43").is_empty());
        assert_eq!(find("@e1|wi-fi"), find("battery|@e2"));
    }

    #[test]
    fn a_search_finds_a_word_inside_a_long_sentence() {
        let sentence = "The Snapdragon system on chip was announced in November 2006 and included the Scorpion processor";
        let line = sought(&["History", sentence], "announced").unwrap();
        assert!(line.contains("was announced in"), "{line}");
        assert!(picked(&[sentence], "announced").is_err());
    }

    #[test]
    fn a_search_that_matches_twice_stops_at_the_first() {
        let line = sought(
            &["It was announced in 2006", "Scorpion was announced in 2007"],
            "announced",
        )
        .unwrap();
        assert!(line.contains("2006"), "{line}");
    }

    #[test]
    fn a_target_copied_with_the_quotes_the_screen_prints_around_labels_still_matches() {
        let line = picked(
            &["Display & brightness", "Battery"],
            "\"Display & brightness\"",
        )
        .unwrap();
        assert!(line.ends_with("\"Display & brightness\""), "{line}");
        assert!(picked(&["Battery"], "\u{201c}Battery\u{201d}").is_ok());
        assert!(
            picked(&["\"Hi\" she said", "Hi"], "\"Hi\" she said")
                .unwrap()
                .contains("she said")
        );
    }

    #[test]
    fn a_tap_on_a_card_lands_on_the_card_not_on_a_control_inside_it() {
        let json = r#"{"windows":[{"id":1,"type":"application","bounds":[0,0,400,800]}],"nodes":[
            {"p":-1,"w":1,"cls":"android.view.View","b":[0,100,400,400],"f":"vVe","a":["tap"]},
            {"p":0,"w":1,"cls":"android.widget.TextView","text":"Wikipedia","b":[60,110,300,140],"f":"vVe"},
            {"p":0,"w":1,"cls":"android.widget.Button","text":"Install","b":[310,110,390,150],"f":"vVe","a":["tap"]},
            {"p":0,"w":1,"cls":"androidx.recyclerview.widget.RecyclerView","b":[0,160,400,200],"f":"vVeS","a":["scroll_fwd"]},
            {"p":0,"w":1,"cls":"android.widget.TextView","text":"Yes, the app has voice search","b":[0,210,400,290],"f":"vVe"},
            {"p":0,"w":1,"cls":"android.widget.EditText","hint":"Ask a question","b":[0,300,400,400],"f":"vVe","a":["tap","set_text"]}
        ]}"#;
        let tree = RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap();
        let nodes = prune(&tree);
        let refs = RefTable::default().assign(&tree, &nodes);
        let now = Rendered::build(nodes, &refs, Header::default());
        let at = Session::default()
            .resolve(&text("Wikipedia"), &now)
            .unwrap()
            .at;
        let card = now.elements[0].bounds;
        assert!(
            card.x <= at.x && at.x <= card.x + card.w && card.y <= at.y && at.y <= card.y + card.h,
            "{at:?}"
        );
        assert!(
            at.y < 160.0,
            "the card's own title band, above the ratings: {at:?}"
        );
        for e in &now.elements[1..] {
            let b = e.bounds;
            let inside = b.x <= at.x && at.x <= b.x + b.w && b.y <= at.y && at.y <= b.y + b.h;
            assert!(!inside, "{at:?} is on {:?}", e.label);
        }
        let plain = Session::default()
            .resolve(&text("Install"), &now)
            .unwrap()
            .at;
        assert_eq!((plain.x, plain.y), (350.0, 130.0));
    }

    #[test]
    fn a_web_element_cut_off_at_the_left_edge_of_a_zoomed_page_is_tapped_near_that_edge() {
        let json = r#"{"app":{"bundle_id":"com.apple.mobilesafari","pid":1},"nodes":[
            {"p":-1,"cls":"XCUIElementTypeApplication","text":"Safari","b":[0,0,402,874],"f":"vVe"},
            {"p":0,"cls":"XCUIElementTypeWebView","b":[0,0,402,874],"f":"vVe"},
            {"p":1,"cls":"XCUIElementTypeTextField","text":"Customer name:","b":[88,95,315,125],"f":"vVeE","a":["tap"]},
            {"p":1,"cls":"XCUIElementTypeOther","text":"Medium","sd":"0","b":[0,394,153,435],"f":"vVe"}
        ]}"#;
        let tree = RawTree::from_ios_json(json).unwrap();
        let nodes = prune(&tree);
        let refs = RefTable::default().assign(&tree, &nodes);
        let now = Rendered::build(nodes, &refs, Header::default());
        let radio = Session::default()
            .resolve(&text("Medium"), &now)
            .unwrap()
            .at;
        assert!(radio.x <= WEB_LEFT_EDGE_TAP, "{radio:?}");
        assert_eq!(radio.y, 414.5);
        let field = Session::default()
            .resolve(&text("Customer name:"), &now)
            .unwrap()
            .at;
        assert_eq!((field.x, field.y), (201.5, 110.0));
    }

    #[test]
    fn a_search_keeps_word_boundaries() {
        assert!(sought(&["Row 364"], "Row 3").is_err());
    }

    /// A saved flow reads back the number it typed (`wait "{{phone}}"`), and Contacts shows it formatted. A `+1` in
    /// front of a number typed with its leading 0 is another number (issue #41), so the wait must not end on it.
    #[test]
    fn a_wait_for_a_typed_phone_number_finds_it_formatted_but_not_behind_a_country_code() {
        let line = sought(&["Mobile", "065-555-5552"], "0655555552").unwrap();
        assert!(line.contains("065-555-5552"), "{line}");
        let line = sought(&["Call mobile (065) 555 5552"], "0655555552").unwrap();
        assert!(line.contains("5552"), "{line}");
        assert!(sought(&["+1 065-555-5552"], "0655555552").is_err());
        assert!(sought(&["Mobile 065-555-5553"], "0655555552").is_err());
        let line = sought(&["+1 371-065-8"], "3710658").unwrap();
        assert!(line.contains("371-065-8"), "{line}");
        assert!(sought(&["2026"], "202").is_err());
    }

    #[test]
    fn a_label_inside_the_target_but_not_on_a_word_end_is_not_close_so_the_list_is_searched() {
        let tree = RawTree::from_android_json(
            include_str!("../../../core/tests/fixtures/android/rn_list.json"),
            Scale { density: 2.625 },
        )
        .unwrap();
        let nodes = prune(&tree);
        let refs = RefTable::default().assign(&tree, &nodes);
        let now = Rendered::build(nodes, &refs, Header::default());
        let Err(err) = Session::default().resolve(&text("Row 150 Kestrel"), &now) else {
            panic!("found")
        };
        let Error::NotFound {
            similar, scrolls, ..
        } = err
        else {
            panic!("{err:?}")
        };
        assert!(similar.is_empty(), "{similar:?}");
        assert!(!scrolls.is_empty());
        let err = picked(&["Row 1", "Settings"], "Settings button").unwrap_err();
        let Error::NotFound { similar, .. } = err else {
            panic!("{err:?}")
        };
        assert!(
            similar.iter().any(|l| l.contains("Settings")),
            "{similar:?}"
        );
    }

    #[test]
    fn a_target_missed_with_an_alert_in_front_is_answered_with_the_alerts_buttons() {
        let json = r#"{"windows":[{"id":1,"type":"application","package":"com.apple.Maps","bounds":[0,0,400,800]}],"nodes":[
            {"p":-1,"w":1,"cls":"XCUIElementTypeOther","b":[0,0,400,800],"f":"vVe"},
            {"p":0,"w":1,"cls":"XCUIElementTypeSearchField","text":"Apple Maps","b":[0,700,400,760],"f":"vVe","a":["tap"]},
            {"p":0,"w":1,"cls":"XCUIElementTypeAlert","text":"Allow Maps to use your location?","b":[50,300,350,500],"f":"vVe"},
            {"p":2,"w":1,"cls":"XCUIElementTypeStaticText","text":"Your location is used to improve search results.","b":[60,310,340,350],"f":"vVe"},
            {"p":2,"w":1,"cls":"XCUIElementTypeButton","text":"Allow Once","b":[60,360,340,400],"f":"vVe","a":["tap"]},
            {"p":2,"w":1,"cls":"XCUIElementTypeButton","text":"Don\u2019t Allow","b":[60,410,340,450],"f":"vVe","a":["tap"]}]}"#;
        let tree = RawTree::from_ios_json(json).unwrap();
        let nodes = prune(&tree);
        let refs = RefTable::default().assign(&tree, &nodes);
        let now = Rendered::build(nodes, &refs, Header::default());
        let Err(Error::NotFound { similar, .. }) =
            Session::default().resolve(&text("Search"), &now)
        else {
            panic!("found")
        };
        assert_eq!(similar.len(), 2, "{similar:?}");
        assert!(similar[0].contains("Allow Once"), "{similar:?}");
        assert!(similar[1].contains("Allow"), "{similar:?}");
    }

    #[test]
    fn a_target_missed_with_a_sheet_in_front_is_answered_with_the_sheets_buttons() {
        let json = r#"{"windows":[{"id":1,"type":"application","package":"com.example","bounds":[0,0,400,800]}],"nodes":[
            {"p":-1,"w":1,"cls":"XCUIElementTypeOther","b":[0,0,400,800],"f":"vVe"},
            {"p":0,"w":1,"cls":"XCUIElementTypeOther","text":"dismiss pop-up","id":"PopoverDismissRegion","b":[0,0,400,800],"f":"vVe"},
            {"p":0,"w":1,"cls":"XCUIElementTypeStaticText","text":"Try the new layout?","b":[60,310,340,350],"f":"vVe"},
            {"p":0,"w":1,"cls":"XCUIElementTypeButton","text":"Not now","b":[60,360,340,400],"f":"vVe","a":["tap"]},
            {"p":0,"w":1,"cls":"XCUIElementTypeButton","text":"Try it","b":[60,410,340,450],"f":"vVe","a":["tap"]}]}"#;
        let tree = RawTree::from_ios_json(json).unwrap();
        let nodes = prune(&tree);
        let refs = RefTable::default().assign(&tree, &nodes);
        let now = Rendered::build(nodes, &refs, Header::default());
        let Err(Error::NotFound { similar, .. }) =
            Session::default().resolve(&text("Search"), &now)
        else {
            panic!("found")
        };
        assert!(
            similar.len() == 2 && similar[0].contains("Not now"),
            "{similar:?}"
        );
    }

    #[test]
    fn a_paragraph_that_merely_holds_the_word_is_not_offered_for_it() {
        let paragraph = "Your location is used to show your position on the map, get directions, estimate travel times, improve search results and display relevant ads where available in Maps.";
        let err = picked(&[paragraph, "Allow Once"], "Search").unwrap_err();
        let Error::NotFound { similar, .. } = err else {
            panic!("{err:?}")
        };
        assert!(similar.is_empty(), "{similar:?}");
    }

    #[test]
    fn a_list_scrolled_to_its_end_says_the_text_may_be_above() {
        let json = r#"{"windows":[{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}],"nodes":[
            {"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"},
            {"p":0,"w":1,"cls":"android.widget.ListView","b":[0,0,360,700],"f":"vVe","a":["scroll_up"]},
            {"p":1,"w":1,"cls":"android.widget.Button","text":"Zebra","b":[0,100,360,160],"f":"vVe","a":["tap"]}]}"#;
        let tree = RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap();
        let nodes = prune(&tree);
        let refs = RefTable::default().assign(&tree, &nodes);
        let now = Rendered::build(nodes, &refs, Header::default());
        let Err(err) = Session::default().resolve(&text("General"), &now) else {
            panic!("found")
        };
        assert!(
            err.hint()
                .contains("`phonedriver scroll up --until \"General\"`"),
            "{}",
            err.hint()
        );
    }

    #[test]
    fn a_flutter_tab_is_found_by_its_name_and_not_by_a_word_of_another_label() {
        let tree = RawTree::from_android_json(
            include_str!("../../../core/tests/fixtures/android/flutter_taps.json"),
            Scale { density: 2.625 },
        )
        .unwrap();
        let nodes = prune(&tree);
        let refs = RefTable::default().assign(&tree, &nodes);
        let now = Rendered::build(nodes, &refs, Header::default());
        let line = |t: &str| {
            Session::default()
                .resolve(&text(t), &now)
                .ok()
                .and_then(|r| r.line)
        };
        assert!(line("Taps").is_some_and(|l| l.ends_with("group \"Taps\"")));
        for tab in ["Form", "List", "Sheet", "Deep"] {
            let got = line(tab).unwrap_or_default();
            assert!(got.contains(&format!("\"{tab} · Tab ")), "{tab}: {got}");
        }
        assert!(line("Elevated").is_some_and(|l| l.contains("\"Elevated\"")));
        assert_eq!(line("For"), None);
        assert_eq!(line("Tab"), None);
        let got = picked(&["Form", "Form · Tab 2 of 5"], "Form").unwrap();
        assert!(got.ends_with("\"Form\""), "{got}");
    }

    #[test]
    fn a_target_is_not_found_inside_a_longer_number() {
        let err = picked(&["Row 364", "Row 30"], "Row 3").unwrap_err();
        let Error::NotFound { similar, .. } = err else {
            panic!("{err:?}")
        };
        assert!(similar.iter().any(|l| l.contains("Row 364")), "{similar:?}");
    }

    /// A contact list's section letters are inside every name; a letter is no suggestion for a name (decision D312).
    #[test]
    fn a_label_inside_the_query_is_close_only_as_whole_words() {
        let err = picked(&["A", "B"], "Test030 Fanuro").unwrap_err();
        let Error::NotFound { similar, .. } = err else {
            panic!("{err:?}")
        };
        assert!(similar.is_empty(), "{similar:?}");
        let err = picked(&["Save", "Cancel"], "Save draft").unwrap_err();
        let Error::NotFound { similar, .. } = err else {
            panic!("{err:?}")
        };
        assert!(similar.iter().any(|l| l.contains("Save")), "{similar:?}");
    }

    #[test]
    fn a_target_that_is_not_on_screen_names_the_scroll_that_can_bring_it() {
        let json = r#"{"windows":[{"id":1,"type":"application","bounds":[0,0,400,800]}],"nodes":[
            {"p":-1,"w":1,"cls":"android.widget.HorizontalScrollView","b":[0,0,400,60],"f":"vVeS","a":["scroll_right"]},
            {"p":0,"w":1,"cls":"android.widget.Button","text":"Taps","b":[0,0,100,60],"f":"vVe","a":["tap"]},
            {"p":-1,"w":1,"cls":"androidx.recyclerview.widget.RecyclerView","b":[0,60,400,800],"f":"vVeS","a":["scroll_fwd"]},
            {"p":2,"w":1,"cls":"android.widget.Button","text":"Row 1","b":[0,60,400,120],"f":"vVe","a":["tap"]}]}"#;
        let tree = RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap();
        let nodes = prune(&tree);
        let refs = RefTable::default().assign(&tree, &nodes);
        let now = Rendered::build(nodes, &refs, Header::default());
        let Err(err) = Session::default().resolve(&text("Signup"), &now) else {
            panic!("found")
        };
        let hint = err.hint();
        assert!(
            hint.contains("`phonedriver scroll down --until \"Signup\"`")
                && hint.contains("`phonedriver scroll right --within @e1 --until \"Signup\"`"),
            "{hint}"
        );
        let err = picked(&["Taps"], "Signup").unwrap_err();
        assert_eq!(
            err.hint(),
            "Run `phonedriver snapshot` to see what is on screen."
        );
    }

    #[test]
    fn typing_into_a_name_shared_by_a_button_and_one_field_means_the_field() {
        let screen = |second: &str| {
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
        let now = screen("android.widget.ImageView");
        let s = Session::default();
        assert!(matches!(
            s.resolve(&text("Search"), &now),
            Err(Error::Ambiguous { .. })
        ));
        let field = s.resolve_field(&text("Search"), &now).ok().unwrap();
        assert!(field.element.unwrap().role.is_text_entry());
        let two = screen("android.widget.EditText");
        assert!(matches!(
            s.resolve_field(&text("Search"), &two),
            Err(Error::Ambiguous { .. })
        ));
    }

    #[test]
    fn an_exact_label_wins_over_longer_labels_that_contain_it() {
        let line = picked(&["Row 364", "Row 3", "Row 30"], "Row 3").unwrap();
        assert!(line.ends_with("\"Row 3\""), "{line}");
        let line = picked(&["List view", "List"], "list").unwrap();
        assert!(line.ends_with("\"List\""), "{line}");
    }

    #[test]
    fn a_short_target_is_not_found_inside_a_long_sentence() {
        let sentence =
            "Allow phonedriver to read the list of apps on this device so that it can open them";
        let err = picked(&[sentence, "Allow"], "list").unwrap_err();
        assert!(matches!(err, Error::NotFound { .. }), "{err:?}");
        let err = picked(&[sentence], "list").unwrap_err();
        assert!(matches!(err, Error::NotFound { .. }), "{err:?}");
    }

    fn session_that_lost_fields(labels: &[&str]) -> Session {
        let mut shown = screen(labels);
        for e in &mut shown.elements {
            e.role = phonedriver_core::element::Role::TextField;
        }
        let mut s = Session::default();
        s.set_last(Some(shown));
        s.set_last(Some(screen(&[])));
        s
    }

    #[test]
    fn a_dropped_field_is_named_by_whole_words_as_a_visible_one_is() {
        let s = session_that_lost_fields(&["Network", "Row 364"]);
        assert!(s.gone_field_named("net").is_none());
        assert!(s.gone_field_named("Row 3").is_none());
        assert_eq!(
            s.gone_field_named("network")
                .and_then(|e| e.label.as_deref()),
            Some("Network")
        );
        assert_eq!(
            s.gone_field_named("row  364")
                .and_then(|e| e.label.as_deref()),
            Some("Row 364")
        );
    }

    #[test]
    fn a_target_matches_whole_words_of_a_short_label() {
        let line = picked(&["Network & internet", "Display"], "network").unwrap();
        assert!(line.ends_with("\"Network & internet\""), "{line}");
        let line = picked(&["Save and continue", "Cancel"], "Save").unwrap();
        assert!(line.contains("Save and continue"), "{line}");
        assert!(picked(&["Network & internet"], "net").is_err());
    }

    #[test]
    fn whitespace_does_not_tell_two_labels_apart() {
        let line = picked(&["Dark \u{a0} theme"], " dark theme").unwrap();
        assert!(line.contains("theme"), "{line}");
    }

    #[test]
    fn text_without_spaces_still_matches_inside_a_label() {
        let line = picked(&["网络设置", "显示"], "设置").unwrap();
        assert!(line.contains("网络设置"), "{line}");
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

    fn told(s: &mut Session, now: Rendered) -> String {
        let reply = s.diff_for_reply(&now);
        reply_text(s, now, reply)
    }

    fn told_by_snapshot(s: &mut Session, now: Rendered) -> String {
        let reply = s.diff_for_snapshot(&now);
        reply_text(s, now, reply)
    }

    fn reply_text(s: &mut Session, now: Rendered, reply: Option<DiffOrFull>) -> String {
        let text = match reply {
            Some(DiffOrFull::Diff(c)) => DiffOrFull::Diff(c).text(&now),
            _ => now
                .text(&phonedriver_core::render::Filters::default())
                .unwrap(),
        };
        s.set_last(Some(now));
        text
    }

    const ROWS: [&str; 10] = ["A", "B", "C", "D", "E", "F", "G", "H", "I", "J"];
    const FORM: [&str; 3] = ["Save", "Delete", "Label"];

    fn on_the_list(s: &mut Session) -> Rendered {
        let list = titled(s, "Alarms", &ROWS);
        s.set_last(Some(list.clone()));
        list
    }

    fn is_whole(reply: &str) -> bool {
        reply.lines().any(|l| l.starts_with("@e"))
    }

    fn three_screens_on(s: &mut Session) {
        let detail = titled(s, "Edit alarm", &FORM);
        assert!(is_whole(&told(s, detail)));
        let sound = titled(s, "Sound", &["Radar", "Bell", "Chime"]);
        assert!(is_whole(&told(s, sound)));
    }

    #[test]
    fn a_list_the_agent_left_three_calls_ago_is_told_as_back() {
        let mut s = Session::default();
        on_the_list(&mut s);
        three_screens_on(&mut s);
        let list = titled(&mut s, "Alarms", &ROWS);
        assert_eq!(
            told(&mut s, list),
            "screen from 3 calls ago (\"Alarms\") is back, unchanged"
        );
    }

    #[test]
    fn a_detail_opened_again_after_going_back_to_the_list_is_told_as_back() {
        let mut s = Session::default();
        on_the_list(&mut s);
        let detail = titled(&mut s, "Edit alarm", &FORM);
        told(&mut s, detail);
        let list = titled(&mut s, "Alarms", &ROWS);
        assert_eq!(
            told(&mut s, list),
            "the screen before the last one is back, unchanged"
        );
        let detail = titled(&mut s, "Edit alarm", &FORM);
        assert_eq!(
            told(&mut s, detail),
            "screen from 2 calls ago (\"Edit alarm\") is back, unchanged"
        );
    }

    #[test]
    fn a_screen_left_more_than_eight_calls_ago_or_before_a_restart_is_printed_whole() {
        let mut s = Session::default();
        on_the_list(&mut s);
        for i in 0..8 {
            let other = titled(
                &mut s,
                &format!("Page {i}"),
                &[&format!("X{i}"), &format!("Y{i}")],
            );
            told(&mut s, other);
        }
        let list = titled(&mut s, "Alarms", &ROWS);
        assert!(is_whole(&told(&mut s, list)));

        let mut s = Session::default();
        on_the_list(&mut s);
        three_screens_on(&mut s);
        s.set_last(None);
        let list = titled(&mut s, "Alarms", &ROWS);
        assert!(is_whole(&told(&mut s, list)));
    }

    #[test]
    fn a_screen_the_agent_saw_only_in_part_is_not_remembered() {
        let mut s = Session::default();
        on_the_list(&mut s);
        s.whole_unless(false);
        three_screens_on(&mut s);
        let list = titled(&mut s, "Alarms", &ROWS);
        assert!(is_whole(&told(&mut s, list)));
    }

    #[test]
    fn snapshot_diff_does_not_tell_a_screen_from_several_calls_ago_as_back() {
        let mut s = Session::default();
        on_the_list(&mut s);
        three_screens_on(&mut s);
        let list = titled(&mut s, "Alarms", &ROWS);
        assert!(is_whole(&told_by_snapshot(&mut s, list)));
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
}
