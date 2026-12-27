//! Touches: resolving a target, the actions themselves, focus, and scrolling to an element.

use super::aim::{exit_of, only_the_signal};
use super::content::Scrolled;
use super::look::{Skip, differs, usual_wait};
use super::ops::SYSTEM_UI;
use super::typing::{
    Enter, NO_FIELD_THERE, RUN_CHARS, SECRET_AS_KEYS, Typing, may_replace, no_adding, no_erasing,
    no_field_for_secret, not_set, one_run, runs_outgrow, too_long_for_runs,
};
use super::*;
use crate::daemon::repeats_after_a_drop;
use crate::daemon::session::inner_controls;
use crate::daemon::verify::takes_keys_of;
use phonedriver_core::aim::Aim;
use phonedriver_core::device::{
    FieldWindow, KEYS_ELSEWHERE, KEYS_IN_WINDOW, LONG_ERASE, NO_INPUT_FOCUS,
};
use phonedriver_core::raw::{IOS_VALUE_UNITS, RawNode};

/// The share of its container a `scroll` keeps from each end.
const GESTURE_AREA: &str = "system gesture area";
const SCROLL_MARGIN: f32 = (1.0 - gesture::SCROLL_DISTANCE) / 2.0;

/// How many screens of rows away a row is for a fling to reach it sooner than drags do. A fling coasts for 2 to 3 s and
/// often passes the row: row 80 took 1.9 to 3.5 s by drags and 3.4 to 4.2 s by flings, and row 150 about 4 to 6 s
/// either way (three testbeds of 14 rows a screen, API 37 emulator, decision D1369).
const FLING_SCREENS: i64 = 6;

fn focus_not_taken(field: Ref, is_field: bool, kept: Ref, clearing: bool) -> Error {
    let (done, then) = match clearing {
        true => ("cleared", "clear"),
        false => ("typed", "type into"),
    };
    Error::Refused {
        detail: match is_field {
            true => format!(
                "@{field} did not take focus after the tap: focus is still on @{kept}, so nothing was {done}; tap @{field} again, then {}",
                then.trim_end_matches(" into")
            ),
            false => format!(
                "@{field} is not a text field, and the tap on it left focus on @{kept}, so nothing was {done}; {then} @{kept}, or name the field you mean"
            ),
        },
    }
}

fn is_a_field(e: &Element) -> bool {
    e.role.is_text_entry() || e.actions.contains(Actions::EDIT)
}

/// The refusal of text for an element that only shows text: a native one that is no field, holds none, and takes no
/// touch itself or through what is around it, so the keys would go to whichever field has focus (decision D977). A web
/// page's label can give its field focus, and text read from pixels says nothing of what is under it: neither is refused.
fn only_shows_text(now: &Rendered, e: &Element, clearing: bool) -> Option<Error> {
    let i = now.index_of(e.r#ref)?;
    let touched = |j: usize| {
        now.elements[j]
            .actions
            .intersects(Actions::TAP | Actions::LONG_PRESS)
    };
    if !matches!(e.role, Role::Text | Role::Heading | Role::Image)
        || is_a_field(e)
        || e.source == Source::Ocr
        || now.in_web_view(e.r#ref)
        || std::iter::successors(Some(i), |&j| now.parents[j]).any(touched)
        || text_entry_within(now, e.r#ref).is_some()
    {
        return None;
    }
    let mut fields: Vec<&Element> = now
        .elements
        .iter()
        .filter(|f| f.role.is_text_entry())
        .collect();
    fields.sort_by_key(|f| !f.state.contains(ElementState::FOCUSED));
    let named: Vec<String> = fields
        .iter()
        .take(NOT_FOCUSED_FIELDS)
        .map(|f| now.line(f).trim_start().to_string())
        .collect();
    let (done, verb) = match clearing {
        true => ("cleared", "clear"),
        false => ("typed", "type into"),
    };
    let instead = match named.is_empty() {
        true => "this screen lists no text field".to_string(),
        false => format!("{verb} {}", named.join(" or ")),
    };
    Some(Error::Refused {
        detail: format!(
            "{} is not a text field, so nothing was {done}; {instead}",
            now.line(&now.elements[i]).trim_start()
        ),
    })
}

fn field_with_focus(s: &Session) -> Option<Ref> {
    s.last.as_ref().and_then(focused_field)
}

/// The app a call's keys are meant for (decision D924): that of the field's window, which in split screen need not be
/// the one in front, or the app in front on the screen the field was read from.
fn keys_meant_for(s: &Session, field: Option<&Element>) -> Option<String> {
    field
        .and_then(|f| s.refs.package_of(f.r#ref))
        .or_else(|| s.last.as_ref()?.header.app.as_ref().map(|a| a.id.as_str()))
        .map(str::to_string)
}

/// Where a tap meant for a field left the focus.
enum AfterTap {
    Settled,
    Kept(Ref),
    /// A field of a window that came up since the call aimed.
    Opened(Box<Element>),
}

/// What a field has to be for the text to go into it. `adds_in_place`: a secret set after what the field holds.
fn may_take(
    field: Option<&Element>,
    text: &str,
    secret: bool,
    secret_field_only: bool,
    adds_in_place: bool,
) -> Result<(), Error> {
    if !secret
        && !text.is_empty()
        && let Some((f, kind)) = field.and_then(|f| secret_field::kind(f).map(|k| (f, k)))
    {
        return Err(Error::SecretField {
            r#ref: f.r#ref,
            kind,
        });
    }
    if secret_field_only && !field.is_some_and(|f| is_secure(f) || secret_field::kind(f).is_some())
    {
        let which = field.map_or_else(
            || "no field has focus".to_string(),
            |f| format!("@{} is neither", f.r#ref),
        );
        return Err(Error::Refused {
            detail: format!(
                "a replayed secret is typed only into a password or one-time code field, and {which}; set PHONEDRIVER_REPLAY_SECRET_ANY_FIELD=1 where the replay runs to type it into any field"
            ),
        });
    }
    if let Some(f) = field.filter(|f| adds_in_place && is_secure(f) && f.value.is_some()) {
        return Err(Error::Refused {
            detail: format!(
                "nothing was typed: @{} is a password field that holds text, which reads only as dots, so a secret cannot be added to it; type into it without append, which replaces what it holds",
                f.r#ref
            ),
        });
    }
    Ok(())
}

/// Another text field reads as focused: one in the window of `field`, or in one that came up since the call aimed.
fn another_has_focus(s: &Session, field: Option<Ref>, aimed: Option<&FieldWindow>) -> bool {
    let own = field.and_then(|f| s.refs.window_of(f));
    s.last.iter().flat_map(|l| &l.elements).any(|e| {
        Some(e.r#ref) != field
            && e.state.contains(ElementState::FOCUSED)
            && e.role.is_text_entry()
            && s.refs.window_of(e.r#ref).is_some_and(|w| {
                Some(w) == own || aimed.is_some_and(|a| a.id != w && !a.beside.contains(&w))
            })
    })
}

/// How much of a cover's label a refusal quotes.
const COVER_NAME: usize = 40;

fn focused_field(screen: &Rendered) -> Option<Ref> {
    screen
        .elements
        .iter()
        .find(|e| e.state.contains(ElementState::FOCUSED) && e.role.is_text_entry())
        .map(|e| e.r#ref)
}

/// ` as Android user N` on a lane that has a profile, so the reply says which account's app it was.
fn as_the_profile(device: &dyn Device) -> String {
    device
        .profile()
        .map(|p| format!(" as Android user {}", p.user))
        .unwrap_or_default()
}

pub(super) const PROCESS_ENDED: &str =
    "the app's process ended during this step; macOS had written no crash report yet";

/// How long a launch looks for a Simulator app's crash report after the app is gone: 4 looks, 250 ms apart.
pub(super) const SIMULATOR_CRASH_LOOKS: usize = 4;
pub(super) const SIMULATOR_CRASH_LOOK_EVERY: Duration = Duration::from_millis(250);

/// How long a Simulator takes after its lock screen is gone before its app takes touches.
const SIMULATOR_UNLOCK_SETTLE: Duration = Duration::from_millis(1_000);
const ERASE_WAIT: Duration = Duration::from_secs(1);

/// The step a guarded tap leaves in a session's journal (decision D1323): a replay cannot tell whether the row still
/// stands, so it stops there rather than tapping the row unguarded.
const A_BOUND_TAP: &str = "a tap of a row checked against the screen it was read on; read the screen and tap the row again";

/// The row this call's tap is bound to, when this action is that tap (decision D1323). The session holds it for the
/// one call a `tap_observed` step makes, so an ordinary tap, an order's tap and every other action has none.
fn bound_to(action: &Action, s: &Session) -> Option<Ref> {
    let row = s.bound?;
    match action {
        Action::Tap {
            target: Target::Ref { r#ref },
            ..
        } if *r#ref == row => Some(row),
        _ => None,
    }
}

/// The one app the semantic long press is tried on (decision D1328): the testbed's own `hold` tab, where a row
/// advertises a long press and the app's own log says whether its listener ran. Every other app keeps the touch path.
const TRIAL_APP: &str = "dev.phonedriver.testbed";

/// How long after the finger went down a held thing shows where it can be dropped.
const HELD: Duration = Duration::from_millis(1300);
/// The launcher of Android 14 showed `Item removed · Undo`, and none of its icons, for about 9 s.
const UNDO_WAIT: Duration = Duration::from_secs(16);
/// Android keeps a message at the bottom of a page (`Alarm set for 7 hours from now`) for up to 2.75 s, and Clock's
/// lay over the button of the row beneath it, which got no tap.
const MESSAGE_READS: u32 = 12;
const MESSAGE_EVERY: Duration = Duration::from_millis(300);
const MESSAGE_HIGH: f32 = 100.0;

/// Whether a wide line of text that takes no touch is drawn over the place a tap on element `i` goes.
fn under_a_message(now: &Rendered, i: usize, at: Point, screen: f32) -> bool {
    let own = now.elements[i].bounds;
    now.elements.iter().enumerate().any(|(j, e)| {
        e.role == Role::Text
            && !e.takes_touch()
            && e.bounds.w * 2.0 > screen
            && e.bounds.h < MESSAGE_HIGH
            && e.bounds.contains_point(at)
            && !own.contains(e.bounds)
            && now.above(j, i) == Some(true)
    })
}

/// Whether a message with a button is all a screen lists: a launcher that says `Item removed · Undo` leaves out its
/// icons until that is gone.
fn only_a_message(now: &Rendered) -> bool {
    let all = now.elements.iter();
    let named: Vec<&Element> = all.filter(|e| now.listed(e)).collect();
    named.len() == 2
        && named
            .iter()
            .all(|e| matches!(e.role, Role::Text | Role::Button))
        && named.iter().any(|e| e.actions.contains(Actions::TAP))
}

impl Actor {
    /// The app and the node the platform is asked for, for the trial's semantic long press (decision D1328): the ref
    /// is named back to the read `ops::rendered` wrote — the tree the agent was shown, the screen the session holds
    /// and the table that assigned the refs — and refused before anything is sent when that read has moved on, when
    /// the node carries no identity of its own, or when the row is not the testbed's own hold surface.
    fn pressing_node(&self, s: &Session, r: Ref) -> Result<(AppId, RawNode), Error> {
        let tree = self.shown().ok_or_else(|| Error::Refused {
            detail: format!(
                "@{r} was named on a screen this session has not read, so nothing was sent"
            ),
        })?;
        let screen = s.last.as_ref().ok_or_else(|| Error::Refused {
            detail: format!(
                "@{r} was named on a screen this session no longer holds, so nothing was sent"
            ),
        })?;
        let node = s
            .refs
            .raw_node(screen, &tree, r)
            .map_err(|why| Error::Refused { detail: why.say(r) })?;
        let trial = tree
            .windows
            .iter()
            .find(|w| w.id == node.window)
            .and_then(|w| w.package.clone())
            .filter(|package| package == TRIAL_APP);
        let app = trial.map(AppId).ok_or_else(|| Error::Refused {
            detail: format!(
                "@{r} is not a row of the testbed's own hold surface, the one screen the semantic long press is tried on ({TRIAL_APP}); nothing was sent"
            ),
        })?;
        Ok((app, node.clone()))
    }

    /// Where a target is now. Only a ref or text target needs the screen, so a point costs no tree read.
    pub(super) async fn resolve_target(
        &mut self,
        s: &mut Session,
        target: &Target,
    ) -> Result<Resolved, Error> {
        self.resolve_target_as(s, target, false).await
    }

    /// The screen while what is at `at` is held up: a launcher shows Remove and Uninstall only then.
    async fn while_held(&mut self, s: &mut Session, at: Point) -> Result<Rendered, Error> {
        let device = self.device()?;
        let holding = tokio::spawn(async move { device.drag(gesture::held_up(at)).await });
        tokio::time::sleep(HELD).await;
        let now = self.fresh(s).await;
        s.unsure = true;
        holding.await.map_err(|e| Error::Transport {
            detail: format!("the hold failed: {e}"),
        })??;
        now
    }

    async fn resolve_target_as(
        &mut self,
        s: &mut Session,
        target: &Target,
        tap: bool,
    ) -> Result<Resolved, Error> {
        if let Target::Point { point } = target {
            let screen = self.screen_rect();
            let inside = (screen.x..=screen.x + screen.w).contains(&point.x)
                && (screen.y..=screen.y + screen.h).contains(&point.y);
            if !inside {
                return Err(Error::PointOffScreen {
                    x: point.x,
                    y: point.y,
                    w: screen.w.round(),
                    h: screen.h.round(),
                });
            }
            return Ok(Resolved {
                at: Point {
                    x: point.x,
                    y: point.y,
                },
                element: None,
                line: None,
                under_keyboard: false,
                covered: None,
                beside_bar: false,
            });
        }
        let was = s.seen_as(target);
        let began = Instant::now();
        loop {
            let now = self.fresh(s).await?;
            let resolved = if tap {
                s.resolve_tap(target, &now)
            } else {
                s.resolve(target, &now)
            };
            let missing = matches!(
                resolved,
                Err(Error::NotFound { .. } | Error::StaleRef { .. })
            );
            if missing
                && began.elapsed() < HIDDEN_WAIT
                && was.as_ref().is_some_and(|e| self.hidden_in_place(e))
            {
                tokio::time::sleep(TREE_STEP).await;
                continue;
            }
            self.aimed_on = Some(now);
            return resolved;
        }
    }

    /// The element `e`, which the keyboard covers, as it reads once the keyboard is hidden; an error when it is still
    /// behind it. A touch there presses a key, which types into the field that has focus (decision D852).
    async fn out_from_under_keyboard(
        &mut self,
        s: &mut Session,
        cfg: Config,
        settle: bool,
        e: &Element,
    ) -> Result<Resolved, Error> {
        let behind = Error::OffScreen {
            r#ref: e.r#ref,
            scroll_hint: Direction::Down,
            behind_keyboard: true,
            covered_by: None,
            tap_at: None,
            hid_keyboard: false,
        };
        if !settle {
            return Err(behind);
        }
        // Agents answered "under the keyboard" with a hide-keyboard call and the same tap, two calls for one intent
        // (iOS Contacts, run i2c). The tap does both and finds the element again, since the form moves when the
        // keyboard goes.
        let started = self.begin_action();
        self.hide_keyboard().await?;
        self.settle_probing(cfg, started, false, None).await;
        let now = self.fresh(s).await?;
        let r = s.resolve(&Target::Ref { r#ref: e.r#ref }, &now)?;
        if r.under_keyboard
            || now.header.keyboard.is_some()
                && r.at.y >= now.header.keyboard.map_or(f32::MAX, |k| k.y)
        {
            return Err(behind);
        }
        Ok(r)
    }

    /// The field `type --into` or `clear` is about to tap, uncovered, and whether the keyboard was hidden for it: a
    /// touch under a bar presses the bar, and a bar on the keyboard (Safari's form bar) goes with it (decision D886).
    async fn uncovered(
        &mut self,
        s: &mut Session,
        cfg: Config,
        settle: bool,
        r: Resolved,
    ) -> Result<(Resolved, bool), Error> {
        let Some(e) = r.element.clone() else {
            return Ok((r, false));
        };
        let keyboard = s.last.as_ref().is_some_and(|l| l.header.keyboard.is_some());
        let barred = r.covered.is_some() && !r.beside_bar;
        let (r, hid) = match r.under_keyboard || barred && keyboard && settle {
            true => (
                self.out_from_under_keyboard(s, cfg, settle, &e).await?,
                true,
            ),
            false => (r, false),
        };
        match (&r.covered, &r.element, r.beside_bar) {
            (Some((bar, toward)), Some(e), false) => Err(Error::OffScreen {
                r#ref: e.r#ref,
                scroll_hint: *toward,
                behind_keyboard: false,
                covered_by: Some(bar.clone()),
                tap_at: None,
                hid_keyboard: hid,
            }),
            _ => Ok((r, hid)),
        }
    }

    /// The screen a `type` judges its field on: the one this call's `into` was resolved on, else the one the agent was
    /// last shown. `aimed_on` stays from an earlier call and is no use to a call that named no field.
    fn typed_on<'a>(&'a self, s: &'a Session, aimed: bool) -> Option<&'a Rendered> {
        aimed
            .then_some(self.aimed_on.as_ref())
            .flatten()
            .or(s.last.as_ref())
    }

    /// The field that had focus before a tap on `target`. A target that is no field, tapped before the agent has read
    /// the screen, is judged against the read that found it: otherwise the field that kept focus gets the text.
    fn focus_before(&self, s: &Session, target: Option<&Element>) -> Option<Ref> {
        field_with_focus(s).or_else(|| {
            target.filter(|e| !is_a_field(e))?;
            self.aimed_on.as_ref().and_then(focused_field)
        })
    }

    /// Waits for the tap at `at` to give `field` focus before `type --into` or `clear` sends anything, and gives the
    /// field a web page focused for it. An error when focus stayed on another field, whose text would be replaced.
    async fn focused_by_tap(
        &mut self,
        s: &mut Session,
        field: Option<&Element>,
        had_focus: Option<Ref>,
        at: Point,
        clearing: bool,
        aim: Option<(&FieldWindow, Option<&str>)>,
    ) -> Result<Option<Element>, Error> {
        let device = self.device()?;
        let in_page =
            field.is_some_and(|f| s.last.as_ref().is_some_and(|l| l.in_web_view(f.r#ref)));
        let mut followed = match in_page {
            true => self.follow_focus(s, field).await?,
            false => None,
        };
        // A tap the page did not get leaves focus where it was (decision D851).
        if let Some(target) = field.map(|t| t.r#ref)
            && followed
                .as_ref()
                .is_some_and(|f| f.r#ref != target && had_focus == Some(f.r#ref))
        {
            let is_field = field.is_some_and(is_a_field);
            let mut after = self.await_focus(s, target, had_focus, None).await?;
            if let AfterTap::Kept(_) = after
                && is_field
                && device.info().id.starts_with("android:")
            {
                // A list of suggestions open over a page takes the tap that closes it (WebView 125, a `datalist`).
                device.gesture(gesture::tap(at, 1, None)).await?;
                after = self.await_focus(s, target, had_focus, None).await?;
            }
            if let AfterTap::Kept(kept) = after {
                return Err(focus_not_taken(target, is_field, kept, clearing));
            }
            followed = self.follow_focus(s, field).await?;
        }
        if !in_page
            && device.info().id.starts_with("android:")
            && let Some(f) = field.filter(|f| !f.state.contains(ElementState::FOCUSED))
        {
            let mut after = self.await_focus(s, f.r#ref, had_focus, aim).await?;
            if let AfterTap::Kept(_) = after
                && is_a_field(f)
            {
                // Contacts' new contact form, `set` of three fields, once: the tap on the second field
                // left focus on the first, and the text overwrote it.
                device.gesture(gesture::tap(at, 1, None)).await?;
                after = self.await_focus(s, f.r#ref, had_focus, aim).await?;
            }
            match after {
                AfterTap::Kept(kept) => {
                    return Err(focus_not_taken(f.r#ref, is_a_field(f), kept, clearing));
                }
                AfterTap::Opened(there) => followed = Some(*there),
                AfterTap::Settled => {}
            }
        }
        Ok(followed)
    }

    /// The field that is typed into after the tap on `tapped`, read until a read agrees with the one before:
    /// `tapped` as it now reads, or, where the tap took it off the screen, the native field that has focus.
    async fn read_after_tap(
        &mut self,
        s: &mut Session,
        tapped: &Element,
    ) -> Result<Element, Error> {
        let started = Instant::now();
        let mut last = tapped.clone();
        loop {
            let now = self.read_front(s).await?;
            let own = now
                .index_of(tapped.r#ref)
                .map(|i| &now.elements[i])
                .filter(|e| e.role.is_text_entry());
            let found = own.or_else(|| {
                now.elements.iter().find(|e| {
                    e.state.contains(ElementState::FOCUSED)
                        && e.role.is_text_entry()
                        && !now.in_web_view(e.r#ref)
                })
            });
            let read = found.cloned().unwrap_or_else(|| last.clone());
            let agreed = read.r#ref == last.r#ref && read.value == last.value;
            if agreed || started.elapsed() >= FOCUS_FOLLOW_WAIT {
                return Ok(read);
            }
            last = read;
            tokio::time::sleep(TREE_STEP).await;
        }
    }

    /// One plain read of the tree for the keys about to go, with the app in front checked against the one they are
    /// for. Plain: `fresh` waits for a software keyboard, which an iPhone with the daemon's own keyboard attached
    /// does not show, and those waits made a 1 s check 4 s on an iPhone 13 Pro Max.
    async fn read_front(&mut self, s: &mut Session) -> Result<Rendered, Error> {
        let heard = self.windows_heard;
        let tree = self.device()?.tree().await?;
        let now = self.build(s, &tree, None);
        self.see(&tree, heard);
        match (self.typing_app(s), now.header.app.as_ref()) {
            (Some(want), Some(front)) if !takes_keys_of(&want, &front.id) => {
                Err(self.focus_moved(&front.id))
            }
            _ => Ok(now),
        }
    }

    /// A field the agent last saw focused can be typed into without a tap, so that no tap of ours lands on a banner
    /// or brings another app up: this read, right before the keys, gives the field when it is still focused in the
    /// aimed app (decision D921). On an iPhone or Simulator a web page's field is tapped: Safari lists one as focused
    /// when none is being typed into. On Android, where the tree does not say which window has input focus, the field
    /// must be the only one that reads as focused, in the window on top.
    async fn holds_focus(&mut self, s: &mut Session, field: Ref) -> Result<Option<Element>, Error> {
        let apple = self.asks_front_each_touch();
        if s.last
            .as_ref()
            .is_none_or(|l| apple && l.in_web_view(field))
        {
            return Ok(None);
        }
        let now = self.read_front(s).await?;
        let held = now
            .index_of(field)
            .map(|i| &now.elements[i])
            .filter(|e| e.state.contains(ElementState::FOCUSED) && e.role.is_text_entry())
            .filter(|_| !(apple && now.in_web_view(field)))
            .cloned();
        Ok(held.filter(|e| apple || self.sole_focus_on_top(e.bounds)))
    }

    /// `type` with no `--into` goes to whatever has the keyboard, so right before the keys the aimed app must be in
    /// front with something to type into (decision D922).
    async fn keyboard_still_there(&mut self, s: &mut Session) -> Result<(), Error> {
        let now = self.read_front(s).await?;
        if focused_field(&now).is_some()
            || now.header.keyboard.is_some()
            || self.read_a_focused_field()
        {
            return Ok(());
        }
        Err(Error::Refused {
            detail: "no field has focus any more, so nothing was typed; tap the field, then type"
                .to_string(),
        })
    }

    /// Keys go to whatever has the keyboard, so after the tap for them on an iPhone or Simulator the field must have
    /// focus in the app the call was aimed at: a tap that landed on a notification banner as it arrived opened the
    /// sender's app, and the keys went into it (decision D891). A field that had focus before the tap is judged
    /// only once an app the tap opened would show.
    async fn focus_stayed(
        &mut self,
        s: &mut Session,
        field: Option<&Element>,
        had_focus: Option<Ref>,
        clearing: bool,
    ) -> Result<(), Error> {
        if self.typing_app(s).is_none() {
            return Ok(());
        }
        let target = field.map(|f| f.r#ref);
        let had_it = had_focus.is_some() && had_focus == target;
        let started = Instant::now();
        if had_it {
            tokio::time::sleep(LEFT_SHOWS).await;
        }
        loop {
            let waited = started.elapsed();
            let now = self.read_front(s).await?;
            let focused = focused_field(&now);
            let on_target = target.is_some_and(|t| {
                now.index_of(t)
                    .is_some_and(|i| now.elements[i].state.contains(ElementState::FOCUSED))
            });
            // The keyboard can push the field off the screen (a SwiftUI stack on an iOS 26.5 Simulator), where
            // only the device's own tree still has it.
            let pushed_off = focused.is_none()
                && target.is_some_and(|t| now.index_of(t).is_none())
                && self.read_a_focused_field();
            // A tap can open another field to type in, as a search button does.
            let took = on_target
                || focused.is_some_and(|r| Some(r) != had_focus)
                || (pushed_off && waited >= LEFT_SHOWS);
            if took {
                return Ok(());
            }
            if waited >= LEFT_SHOWS + FOCUS_WAIT {
                let name = target.map_or_else(|| "no field".to_string(), |t| format!("@{t}"));
                let did = if target.is_some() {
                    "did not take focus"
                } else {
                    "took focus"
                };
                let (done, then) = match clearing {
                    true => ("cleared", "clear"),
                    false => ("typed", "type"),
                };
                return Err(Error::Refused {
                    detail: format!(
                        "{name} {did} after the tap, so nothing was {done}; look at the screen, then {then} again"
                    ),
                });
            }
            tokio::time::sleep(FOCUS_STEP).await;
        }
    }

    /// Wakes a dark screen, swipes a swipe-only lock screen away, and refuses a PIN lock (architecture 6.3).
    pub(super) async fn prepare(&mut self, action: &Action) -> Result<(bool, bool), Error> {
        if matches!(action, Action::Press { key } if key == "lock") {
            self.awake = None;
            return Ok((false, false));
        }
        if self
            .awake
            .is_some_and(|at| self.power_is_pushed() || self.now().saturating_sub(at) < AWAKE_REUSE)
        {
            return Ok((false, false));
        }
        let device = self.device()?;
        let mut state = device.screen_state().await?;
        let (mut woke, mut unlocked) = (false, false);
        if !state.on {
            device.wake().await?;
            woke = true;
            state = self.until_screen(true, "the screen to turn on").await?;
            // Observed on API 26: the keyguard reports locked a few hundred ms after the screen reports on.
            let started = Instant::now();
            while !state.locked && started.elapsed() < KEYGUARD_WAIT {
                tokio::time::sleep(Duration::from_millis(100)).await;
                state = device.screen_state().await?;
            }
        }
        if state.locked && state.assumed {
            state = self.until_lock_known().await?;
        }
        if state.locked {
            if matches!(action, Action::Press { key } if key == "fingerprint" || key == "wrong-fingerprint")
            {
                return Ok((woke, false));
            }
            // Seen on a HONOR X8 (Android 13, PIN), 2026-11-16: while the phone is locked a hidden display shows
            // the keyguard's clock and starts no app, and a swipe on it unlocks nothing.
            if state.secure || device.hidden_display().is_some() {
                return Err(Error::NeedsUser {
                    action: UserAction::UnlockDevice,
                });
            }
            let tree = device.tree().await?;
            let front = phonedriver_core::taken::front(&tree, self.screen_size());
            if front.call {
                return Err(self.took(
                    phonedriver_core::taken::Took::Call,
                    front.package.as_deref(),
                ));
            }
            let screen = self.screen_rect();
            // A drag that starts on a notification card (the middle of the screen on API 26) does not unlock.
            // An iPhone's lock screen opens only for a swipe that starts on its home indicator, at the very bottom.
            let start = Point {
                x: screen.w / 2.0,
                y: if device.info().id.starts_with("sim:") {
                    screen.h - 4.0
                } else {
                    screen.h * 0.9
                },
            };
            device
                .gesture(gesture::swipe_from(start, screen, Direction::Up, 0.6, true))
                .await?;
            self.until_screen(false, "the lock screen to go away")
                .await?;
            if device.info().id.starts_with("sim:") {
                // Observed on the iOS 26.5 Simulator: the app is drawn and the lock is gone about 1.7 s before the app
                // is active again, and a tap sent in between reaches nothing, though the reply says it was made.
                tokio::time::sleep(SIMULATOR_UNLOCK_SETTLE).await;
            }
            unlocked = true;
        }
        if woke || unlocked {
            self.until_app_content(None, SCREEN_WAIT).await?;
        }
        self.awake = Some(self.now());
        Ok((woke, unlocked))
    }

    /// Waits out a lock screen the device only assumes (decision D778): nothing is swiped, and nothing says it is
    /// locked.
    async fn until_lock_known(&self) -> Result<ScreenState, Error> {
        let device = self.device()?;
        let started = Instant::now();
        loop {
            let state = device.screen_state().await?;
            if !(state.locked && state.assumed) {
                return Ok(state);
            }
            if started.elapsed() >= ASSUMED_LOCK_WAIT {
                return Err(Error::Timeout {
                    waited_ms: started.elapsed().as_millis() as u32,
                    condition: "System UI to come back: Android reports a lock screen though no PIN, pattern or password is set, as it does while System UI restarts (a SIM PIN does too)".into(),
                });
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }

    /// The app in front, once System UI no longer shows the screen it puts over an app it has just updated (API 37).
    /// About 2 s after an `adb install -r` it ends that app's task and starts the app from its launcher entry, which
    /// replaced what a launch or link sent meanwhile had opened (the testbed's form came up on its first tab, 4 runs
    /// of 5). That screen is System UI's, so the screen is read only while System UI is in front (decision D1175).
    async fn front_past_update_screen(&self) -> Result<Option<AppId>, Error> {
        let device = self.device()?;
        let front = device.foreground().await?;
        if front.as_ref().is_none_or(|f| f.0 != SYSTEM_UI) {
            return Ok(front);
        }
        let started = Instant::now();
        while started.elapsed() < UPDATE_WAIT {
            let tree = device.tree().await?;
            if !tree
                .nodes
                .iter()
                .any(|n| n.resource_id.as_deref() == Some(UPDATE_SCREEN))
            {
                break;
            }
            tokio::time::sleep(TREE_STEP).await;
        }
        device.foreground().await
    }

    /// Whether the app drew something to read or tap within `bound`.
    pub(super) async fn until_app_content(
        &self,
        leaving: Option<&AppId>,
        bound: Duration,
    ) -> Result<bool, Error> {
        let seen = app_content(&*self.device()?, self.screen_size(), leaving, bound).await?;
        Ok(seen.is_some())
    }

    pub(super) async fn until_screen(
        &self,
        wait_for_on: bool,
        what: &str,
    ) -> Result<ScreenState, Error> {
        let device = self.device()?;
        let started = Instant::now();
        loop {
            let state = device.screen_state().await?;
            let done = if wait_for_on { state.on } else { !state.locked };
            if done {
                return Ok(state);
            }
            if started.elapsed() > SCREEN_WAIT {
                return Err(Error::Timeout {
                    waited_ms: started.elapsed().as_millis() as u32,
                    condition: what.to_string(),
                });
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// A replayed step runs only on the kind of screen it was saved on: the same app, and a dialog in front exactly
    /// when there was one. It reads the screen only when the session has none it is sure of, or when that one
    /// differs: then it reads until the screen is the saved kind or `SCREEN_KIND_WAIT` is over.
    pub(super) async fn on_screen(
        &mut self,
        s: &mut Session,
        saved: &OnScreen,
    ) -> Result<(), Error> {
        let mut differs = match s.last.as_ref().filter(|_| !s.unsure) {
            Some(last) => saved.differs(last),
            None => saved.differs(&self.fresh(s).await?),
        };
        if differs.is_none() {
            differs = self.another_app_in_front(saved).await?;
        }
        let started = Instant::now();
        while differs.is_some() && started.elapsed() < SCREEN_KIND_WAIT {
            tokio::time::sleep(TREE_STEP).await;
            let tree = self.device()?.tree().await?;
            differs = saved.differs(&self.build(s, &tree, None));
            if differs.is_none() {
                differs = self.another_app_in_front(saved).await?;
            }
        }
        let Some(differs) = differs else {
            return Ok(());
        };
        let was = saved.app.as_deref().unwrap_or("its app");
        Err(Error::Refused {
            detail: format!("this step was saved on {was}, and {differs}; nothing was touched"),
        })
    }

    async fn another_app_in_front(&self, saved: &OnScreen) -> Result<Option<String>, Error> {
        if !self.asks_front_each_touch() {
            return Ok(None);
        }
        let Some(was) = &saved.app else {
            return Ok(None);
        };
        Ok(self
            .device()?
            .foreground()
            .await?
            .filter(|front| front.0 != *was)
            .map(|front| format!("{} is in front", front.0)))
    }

    /// `act_through`, with what was pushed of the action's apps that no reply has said: in the result, or on a
    /// failure in `owed`. The caller whose reply holds it says so with [`Actor::said`] (decision D835). An action the
    /// connection dropped under is not sent again (a `type` is answered by what its field shows, and the daemon
    /// repeats a launch that restarts), so its failure says it may have landed (D741).
    pub(super) async fn act(
        &mut self,
        s: &mut Session,
        p: ActParams,
    ) -> Result<ActionResult, Error> {
        let launches = matches!(&p.action, Action::Launch { .. });
        let front = s.last.as_ref().and_then(|last| last.header.app.as_ref());
        self.asked = front
            .filter(|_| !launches)
            .map(|app| app.id.clone())
            .into_iter()
            .collect();
        self.owed = None;
        let began = Instant::now();
        let action = p.action.clone();
        let mut done = match Box::pin(self.act_through(s, p)).await {
            Err(lost) if self.can_come_back(&lost) && !repeats_after_a_drop(&action) => {
                self.live = None;
                let kind = serde_json::to_value(&action)
                    .ok()
                    .and_then(|a| a["kind"].as_str().map(str::to_string))
                    .unwrap_or_else(|| "action".into());
                Err(Error::Interrupted {
                    detail: format!(
                        "the connection to {} dropped during this {kind} ({lost}): it may or may not have landed, and it is not sent again",
                        self.id
                    ),
                })
            }
            other => other,
        };
        match &mut done {
            Ok(r) => {
                if let Some(app) = &r.observation.header.app {
                    self.asked.push(app.id.clone());
                }
                if r.crashed.is_none() {
                    r.crashed = self.unsaid_fault(&self.asked, began);
                }
            }
            // No reply prints these as they are: a dropped connection may be tried again, and a held tap is asked
            // about.
            Err(e) if crate::daemon::dropped(e) || matches!(e, Error::NeedsApproval { .. }) => {}
            Err(_) => self.owed = self.unsaid_fault(&self.asked, began),
        }
        done
    }

    pub(super) fn can_come_back(&self, e: &Error) -> bool {
        self.id.to_string().starts_with("android:") && crate::daemon::dropped(e)
    }

    async fn act_through(
        &mut self,
        s: &mut Session,
        mut p: ActParams,
    ) -> Result<ActionResult, Error> {
        s.acted_at = Some(self.now());
        s.came_back = false;
        self.zones = None;
        let bound = bound_to(&p.action, s);
        let reads_before = self.seen_serial();
        let t = Instant::now();
        let prepared = self.prepare(&p.action).await;
        self.lap("prepare", t);
        let (woke, unlocked) = prepared?;
        self.still_in_the_approved_app(s, &p).await?;
        if let Some(scope) = self.scope.clone()
            && !matches!(&p.action, Action::Launch { .. } | Action::Open { .. })
            && !matches!(&p.action, Action::Press { key } if matches!(key.as_str(), "back" | "home" | "lock"))
        {
            let outside = self.device()?.tree().await?.outside;
            if !outside.is_empty() {
                return Err(crate::daemon::scope::refusal(
                    &scope,
                    &outside,
                    "this action",
                ));
            }
        }
        if !matches!(
            &p.action,
            Action::Tap {
                target: Target::Point { .. },
                ..
            }
        ) {
            self.guard_view = None;
        }
        let leaves = matches!(&p.action, Action::Launch { .. } | Action::Open { .. });
        let launches = matches!(&p.action, Action::Launch { .. });
        let link = match &p.action {
            Action::Open { url, .. } => Some(url.clone()),
            _ => None,
        };
        self.opened = None;
        let mut standing = Standing::of(&p, leaves, s.last.clone())?;
        if matches!(p.action, Action::Set { .. }) {
            standing.orders.clear();
        }
        let front = s
            .last
            .as_ref()
            .and_then(|last| last.header.app.as_ref())
            .map(|app| app.id.clone());
        let began = Instant::now();
        let sent = std::time::Instant::now();
        self.working_on = front.clone().filter(|_| !launches);
        let to_home = matches!(&p.action, Action::Press { key } if key == "home");
        if let Some(on) = &p.on {
            self.on_screen(s, on).await?;
        }
        let kept = Kept::of(&p.action, s);
        let watched = matches!(p.action, Action::Launch { .. }) && every_request(&p.expect);
        let before = s
            .last
            .as_ref()
            .filter(|_| !s.unsure)
            .map(|last| json!(last.elements));
        self.ready = p.next.take().map(|next| {
            let arrives = s.last.as_ref().filter(|_| !s.unsure).is_some_and(|last| {
                matches!(s.resolve(&next.target, last), Err(Error::NotFound { .. }))
            });
            (next, arrives)
        });
        self.warm = (!standing.orders.is_empty()).then_some(false);
        let typed = matches!(p.action, Action::Type { .. }).then(|| p.clone());
        self.typing = None;
        let inputs = self.inputs.load(Ordering::SeqCst);
        let mut acted = Box::pin(self.act_now(s, p)).await;
        if let Some(again) = typed
            && let Err(lost) = &acted
            && self.can_come_back(lost)
        {
            let lost = lost.clone();
            if self.inputs.load(Ordering::SeqCst) == inputs {
                (self.once_spent, self.guarded_out) = (false, false);
            }
            acted = self.after_a_drop(s, again, lost).await;
        }
        self.typing = None;
        self.working_on = None;
        self.ready = None;
        standing.page = leaves && self.warm.take() != Some(true);
        self.started_cold = standing.page && !standing.orders.is_empty();
        if let Err(Error::NotReached { scrolls, end, .. }) = &acted {
            let moved = match end {
                ScrollEnd::Stuck => 0,
                ScrollEnd::Ended => scrolls.saturating_sub(2),
                ScrollEnd::Limit => *scrolls,
            };
            for step in kept.scrolled(moved) {
                s.journal.push(step);
            }
        }
        if acted.is_err() || acted.as_ref().is_ok_and(|r| r.stopped.is_some()) {
            self.awake = None;
            s.unsure = true;
        }
        if let Err(Error::NotReached { .. }) = &acted
            && let Ok(state) = self.device()?.screen_state().await
            && (!state.on || state.locked)
        {
            return Err(self.refusal(if !state.on {
                "the screen turned off during the search".to_string()
            } else if state.assumed {
                format!("{ASSUMED_LOCK} during the search")
            } else {
                "the screen locked during the search".to_string()
            }));
        }
        let mut result = acted?;
        if let Some(taping) = &mut self.recording {
            taping.step(began, &self.secrets.masked(&result.summary), result.at);
        }
        let kept_step = match bound {
            Some(_) => Some(journal::manual(A_BOUND_TAP)),
            None => kept.step(&result),
        };
        if let Some(mut step) = kept_step {
            if watched {
                step["expect"] = json!(["net"]);
            }
            s.journal.push_act(step, before);
        }
        result.woke = woke;
        result.unlocked = unlocked;
        if !unanswering(&result) {
            result = match self.obey(s, result, standing).await {
                Ok(r) => r,
                Err(e) => {
                    s.unsure = true;
                    return Err(e);
                }
            };
        }
        if result.crashed.is_none() {
            result.crashed = self.unsaid_fault(&self.asked, began);
        }
        let stayed = s
            .last
            .as_ref()
            .and_then(|last| last.header.app.as_ref())
            .map(|now| now.id.as_str())
            == front.as_deref();
        let unread = result.crashed.is_none()
            && (result.observation.kind == Kind::Full || s.came_back)
            && !self.told(began, stayed);
        let was_front = front.clone();
        if let Some(app) = front.filter(|_| !launches && unread) {
            let t = Instant::now();
            let asked = LogRequest {
                app: AppId(app.clone()),
                since: began.elapsed() + CRASH_MARGIN,
                crashes: true,
            };
            let device = self.device()?;
            let simulator = device.info().id.starts_with("sim:");
            let mut crash = device
                .logs(&asked)
                .await
                .ok()
                .and_then(|r| self.unsaid_crash(&app, r));
            let gone = simulator
                && !to_home
                && app != SPRINGBOARD
                && s.last
                    .as_ref()
                    .and_then(|last| last.header.app.as_ref())
                    .is_some_and(|now| now.id == SPRINGBOARD);
            if gone && crash.is_none() {
                let exit = exit_of(&*device, &app, began.elapsed() + CRASH_MARGIN).await;
                if let Some(AppExit::Crashed(signal)) = &exit {
                    crash = Some(only_the_signal(signal));
                } else if !matches!(exit, Some(AppExit::Alive | AppExit::Stopped))
                    // Observed on the iOS 26.5 Simulator: 6 of 6 taps that crashed the app replied before macOS had
                    // written the report, and the app was already out of `launchctl list` (decision D393).
                    && device.running(&AppId(app.clone())).await.ok().flatten() == Some(false)
                {
                    crash = Some(PROCESS_ENDED.into());
                }
                if crash.is_some() || exit.is_none() {
                    self.why.went_home(app.clone(), sent);
                }
            }
            if let Some(what) = crash {
                result.crashed = Some(Crashed::stopped(app, what));
            }
            self.lap("crash_log", t);
        }
        if let Some(link) = link.filter(|_| result.crashed.is_none()) {
            let t = Instant::now();
            result.crashed = self
                .linked_app_crashed(s, &link, was_front.as_deref(), began, sent)
                .await?;
            self.lap("link_crash", t);
        }
        s.idle = match s.idle.take() {
            _ if !result.settled || result.changed => None,
            Some((summary, n)) if summary == result.summary => Some((summary, n + 1)),
            _ => Some((result.summary.clone(), 1)),
        };
        result.unchanged_repeats = s.idle.as_ref().map(|(_, n)| *n).filter(|n| *n >= 3);
        if let Some(over) = self.over_the_screen(reads_before) {
            result.summary = format!("{} · {over}", result.summary);
        }
        Ok(result)
    }

    /// `act_once`, run again once from the start when the device refused the first touch of it because a window had
    /// appeared since the check (decision D517); a call that had sent a touch already ends there instead.
    pub(super) async fn act_now(
        &mut self,
        s: &mut Session,
        p: ActParams,
    ) -> Result<ActionResult, Error> {
        let again = p.clone();
        let allowed = (self.once_spent, self.guarded_out);
        let aim_changed = |e: &Error| matches!(e, Error::Refused { detail } if detail == phonedriver_core::device::AIM_CHANGED);
        match self.act_once(s, p).await {
            Err(e) if aim_changed(&e) && self.aimed_sent == 1 && !s.semantic => {
                (self.once_spent, self.guarded_out) = allowed;
                match self.act_once(s, again).await {
                    Err(e) if aim_changed(&e) => {
                        self.aimed_sent = self.aimed_sent.saturating_sub(1);
                        Err(self.refusal(phonedriver_core::device::AIM_CHANGED.into()))
                    }
                    other => other,
                }
            }
            Err(e) if aim_changed(&e) => {
                self.aimed_sent = self.aimed_sent.saturating_sub(1);
                Err(self.refusal(phonedriver_core::device::AIM_CHANGED.into()))
            }
            Err(Error::Refused { detail }) if detail.starts_with(KEYS_ELSEWHERE) => {
                Err(self.focus_moved(&detail[KEYS_ELSEWHERE.len()..]))
            }
            Err(Error::Refused { detail }) if detail.starts_with(KEYS_IN_WINDOW) => {
                Err(self.window_holds_focus(&detail[KEYS_IN_WINDOW.len()..]))
            }
            Err(Error::Refused { detail }) if detail == NO_INPUT_FOCUS => Err(self.refusal(
                "no field has input focus, so the text had nowhere to go; tap the field, then type"
                    .to_string(),
            )),
            Err(e) => Err(self.or_took(e).await),
            ok => ok,
        }
    }

    /// The action, its reply told against the screen the agent has where it was judged against a later one.
    async fn act_once(&mut self, s: &mut Session, p: ActParams) -> Result<ActionResult, Error> {
        let done = Box::pin(self.act_aimed(s, p)).await;
        match self.made_way.take() {
            Some(seen) => since(s, seen, done),
            None => done,
        }
    }

    async fn act_aimed(&mut self, s: &mut Session, p: ActParams) -> Result<ActionResult, Error> {
        if let Some(c) = &self.stuck {
            return Err(faults::left_unread(c));
        }
        self.aim_afresh();
        let bound = bound_to(&p.action, s);
        if let Action::Clear { target } = p.action.clone()
            && !self
                .device()?
                .info()
                .capabilities
                .contains(Capabilities::TEXT_SET)
        {
            let replaced = ActParams {
                drawn: false,
                action: Action::Type {
                    text: String::new(),
                    into: Some(target),
                    mode: None,
                    secret: false,
                    submit: false,
                    append: false,
                },
                ..p
            };
            let mut r = Box::pin(self.act_now(s, replaced)).await?;
            r.summary = r.summary.replacen("typed into", "cleared", 1);
            return Ok(r);
        }
        if let Action::Set { fields, persona } = p.action.clone() {
            return Box::pin(self.set(s, p, fields, persona)).await;
        }
        if let Action::Tap {
            target,
            select: Some(value),
            ..
        } = &p.action
        {
            let want = pick::Want::parse(value).map_err(|detail| Error::Refused { detail })?;
            let (approval, approved, ask) = (p.approval, p.approved.clone(), p.ask.clone());
            let timeout_ms = p.timeout_ms;
            let sub = move |action: Action| ActParams {
                drawn: false,
                action,
                approval,
                approved: approved.clone(),
                ask: ask.clone(),
                settle: true,
                timeout_ms,
                expect_change_ms: None,
                secret_field_only: false,
                on: None,
                next: None,
                expect: Vec::new(),
            };
            let open = sub(Action::Tap {
                target: target.clone(),
                count: None,
                long: None,
                select: None,
            });
            return Box::pin(self.pick(s, open, want, sub)).await;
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
        let device = self.device()?;
        let consent = Consent {
            approval: p.approval,
            ask: p.ask.clone(),
            approved: p.approved.clone(),
        };
        let action = match p.action {
            Action::Clear { target }
                if !device.info().capabilities.contains(Capabilities::TEXT_SET) =>
            {
                Action::Type {
                    text: String::new(),
                    into: Some(target),
                    mode: None,
                    secret: false,
                    submit: false,
                    append: false,
                }
            }
            other => other,
        };
        match action {
            Action::Tap {
                target,
                count,
                long,
                select: _,
            } => {
                self.need(
                    Capabilities::GESTURE,
                    Op::Gesture,
                    "this device cannot inject touches",
                )?;
                let mut looked = String::new();
                let mut hid = false;
                let chromium = p.settle && device.info().id.starts_with("android:");
                let Resolved {
                    at,
                    line: element,
                    element: found,
                    under_keyboard,
                    covered,
                    beside_bar,
                } = {
                    let t = Instant::now();
                    let mut r = self.resolve_target_as(s, &target, true).await;
                    if matches!(&r, Err(Error::NotFound { similar, scrolls, .. })
                        if p.settle && similar.is_empty() && scrolls.is_empty())
                        && Box::pin(self.device()?.read_what_scrolls()).await
                    {
                        r = Box::pin(self.resolve_target_as(s, &target, true)).await;
                    }
                    self.lap("resolve", t);
                    // Searched with the keyboard down: the focused field would pull a web page back at the tap.
                    if chromium
                        && s.last.as_ref().is_some_and(web_keyboard)
                        && matches!(&r, Err(Error::NotFound { similar, held: None, .. }) if similar.is_empty())
                    {
                        self.without_keyboard(s).await?;
                        hid = true;
                        r = Box::pin(self.resolve_target_as(s, &target, true)).await;
                    }
                    match r {
                        Err(Error::NotFound {
                            similar,
                            scrolls,
                            held: None,
                            ..
                        }) if p.settle && similar.is_empty() && !scrolls.is_empty() => {
                            let (r, said) = self.look_for(s, &consent, cfg, &target).await?;
                            looked = said;
                            r
                        }
                        Ok(r)
                            if p.settle
                                && !r.under_keyboard
                                && !r.beside_bar
                                && matches!(r.covered, Some((_, Direction::Down))) =>
                        {
                            let clear = match &r.element {
                                Some(e) => {
                                    self.clear_of_the_bar(s, &consent, cfg, &target, e).await?
                                }
                                None => None,
                            };
                            if clear.is_some() {
                                looked = "scrolled down, then ".into();
                            }
                            clear.unwrap_or(r)
                        }
                        r => r?,
                    }
                };
                // Calendar's "Add" on a Simulator without calendar access: the tap waited 2 s for nothing.
                if let Some(e) = found.as_ref().filter(|e| {
                    !e.state.contains(ElementState::ENABLED)
                        && !matches!(target, Target::Point { .. })
                }) {
                    return Err(Error::Disabled { r#ref: e.r#ref });
                }
                let mut jumps = false;
                if let Some(e) = found
                    .as_ref()
                    .filter(|_| chromium && !hid && s.last.as_ref().is_some_and(web_keyboard))
                {
                    let now = self.fresh(s).await?;
                    jumps = scrolls_back_on_tap(&now, e, under_keyboard) && s.refs.hold(e.r#ref);
                }
                let (at, element, found, covered, beside_bar) = match &found {
                    Some(e) if under_keyboard || jumps => {
                        let r = match self.out_from_under_keyboard(s, cfg, p.settle, e).await {
                            Err(Error::StaleRef { .. }) if jumps => {
                                let same = Target::Ref { r#ref: e.r#ref };
                                self.look_for(s, &consent, cfg, &same)
                                    .await
                                    .map(|(r, said)| {
                                        looked = said;
                                        r
                                    })
                            }
                            r => r,
                        };
                        s.refs.release();
                        let r = r?;
                        hid = true;
                        (r.at, r.line, r.element, r.covered, r.beside_bar)
                    }
                    _ => (at, element, found, covered, beside_bar),
                };
                if let (Some((bar, scroll_hint)), Some(e), false) = (covered, &found, beside_bar) {
                    return Err(Error::OffScreen {
                        r#ref: e.r#ref,
                        scroll_hint,
                        behind_keyboard: false,
                        covered_by: Some(bar),
                        tap_at: None,
                        hid_keyboard: hid,
                    });
                }
                let at = match &found {
                    Some(e) => {
                        let at = self.beside_popup(s, e).await?.unwrap_or(at);
                        let zones = self.zones().await?;
                        let at = gesture::tap_clear(e.bounds, at, &zones)
                            .ok_or_else(|| self.under_gesture_area(e, at, &zones, hid))?;
                        let at = gesture::below_top_bar(e.bounds, at, &device.system_bars());
                        self.aim_past(s, e, at, hid).await?
                    }
                    None => at,
                };
                if let Some(row) = bound {
                    let now = self.screen_for_guard(s).await?;
                    s.stands_up(row, &now)?;
                }
                if let (Target::Text { text, .. }, Some(e), Some(now)) = (&target, &found, &s.last)
                    && let Some(i) = now.index_of(e.r#ref)
                    && reach::another_row(now, i, text, &s.made, s.added_on.as_ref()).is_some()
                {
                    return Err(Error::Refused {
                        detail: reach::ANOTHER_ROW.into(),
                    });
                }
                let approved = self
                    .guard_tap(s, &consent, &target, found.as_ref(), at)
                    .await?;
                // The trial's one press, and the only way to make it (decision D1328): the row is named back to the
                // node of the read the screen the agent was shown came from, after the approval guard has set the aim
                // and before anything is begun. A refusal here is the last word — no finger follows it.
                let semantic = match s.semantic {
                    true => {
                        let r = found.as_ref().map(|e| e.r#ref).ok_or_else(|| {
                            Error::Refused {
                                detail: "the trial's long press names the row it is for, never a point, so nothing was sent".to_string(),
                            }
                        })?;
                        Some(self.pressing_node(s, r)?)
                    }
                    false => None,
                };
                // A tap this call scrolled or hid the keyboard for is judged against the screen it was aimed on, so
                // that what made way for it is not told as its effect (decision D1516).
                if p.settle
                    && (hid || !looked.is_empty())
                    && let Some(aimed) = self.guard_view.as_ref().map(|(_, aimed)| aimed.clone())
                {
                    self.made_way = s.last.clone();
                    s.set_last(Some(aimed));
                }
                let press = Press::of(
                    s,
                    self.aimed_on.as_ref(),
                    found.as_ref(),
                    count.unwrap_or(1),
                    long.is_some() || semantic.is_some(),
                    p.settle,
                );
                let before = self.before_the_input(s, p.settle).await;
                let started = self.begin_action();
                self.before = before;
                self.bars_touched = semantic.is_none()
                    && device
                        .system_bars()
                        .iter()
                        .any(|bar| bar.contains_point(at));
                if semantic.is_none()
                    && let Some(m) = self.motion()
                {
                    m.yield_around(at, TOUCH_RADIUS);
                }
                let t = Instant::now();
                let meant = found
                    .as_ref()
                    .filter(|_| {
                        device.info().id.starts_with("android:")
                            && semantic.is_none()
                            && long.is_none()
                            && count.unwrap_or(1) == 1
                            && !matches!(target, Target::Point { .. })
                    })
                    .and_then(|e| self.meant(s, e.r#ref));
                device.take_clicks();
                let itself = match &meant {
                    Some(meant) => self.pressed_itself(&*device, meant).await?,
                    None => false,
                };
                let sent = match &semantic {
                    Some((app, node)) => self.watching(device.long_click(app, node)).await,
                    None if itself => Ok(()),
                    None => {
                        self.watching(device.gesture(gesture::tap(at, count.unwrap_or(1), long)))
                            .await
                    }
                };
                self.lap("input", t);
                sent?;
                let verb = match (count, long, semantic.is_some()) {
                    (_, _, true) => "long-pressed with the platform's own long click".to_string(),
                    (_, Some(ms), false) => format!("long-pressed {ms} ms"),
                    (Some(n), None, false) if n > 1 => format!("tapped {n} times"),
                    _ => "tapped".to_string(),
                };
                let summary = match &element {
                    Some(line) => format!("{verb} {}", short(line)),
                    None => format!("{verb} at {},{}", at.x.round(), at.y.round()),
                };
                let landed = |r: ActionResult| ActionResult { at: Some(at), ..r };
                let summary = if hid {
                    format!("hid the keyboard, then {summary}")
                } else {
                    summary
                };
                let summary = format!("{looked}{summary}");
                let summary = approved_summary(summary, approved);
                if let Some(e) = found.as_ref().filter(|e| {
                    let can_change = match e.role {
                        Role::Checkbox => true,
                        Role::Radio => !e.state.contains(ElementState::CHECKED),
                        _ => false,
                    };
                    can_change && s.last.as_ref().is_some_and(|l| l.in_web_view(e.r#ref))
                }) {
                    let t = Instant::now();
                    self.await_toggle(s, e.r#ref, e.state.contains(ElementState::CHECKED))
                        .await?;
                    self.lap("await_toggle", t);
                }
                let r = self
                    .finish(s, p.settle, cfg, started, summary.clone(), None, None)
                    .await?;
                let ripple_only = r.settled
                    && r.changed
                    && r.observation.kind == Kind::Diff
                    && r.observation.text.is_empty();
                let target = found.as_ref().map(|e| e.r#ref);
                if let (Some(meant), Some(line), true) = (meant, &element, p.settle) {
                    self.landed(&*device, meant, &short(line)).await?;
                }
                if !p.settle || unanswering(&r) {
                    return Ok(landed(r));
                }
                let t = Instant::now();
                let r = Box::pin(self.after_the_press(s, r, ripple_only, cfg, summary, at, target))
                    .await?;
                self.lap("after_the_press", t);
                match press {
                    Some(press) => {
                        let t = Instant::now();
                        let r = self.confirm(s, press, r).await?;
                        self.lap("confirm", t);
                        Ok(r)
                    }
                    None => Ok(r),
                }
            }
            Action::Swipe {
                direction,
                from,
                distance,
                fast,
            } => {
                self.need(
                    Capabilities::GESTURE,
                    Op::Gesture,
                    "this device cannot inject touches",
                )?;
                let screen = self.screen_rect();
                let (start, line, from_element) = match &from {
                    Some(t) => {
                        let r = self.resolve_target(s, t).await?;
                        (Some(r.at), r.line, r.element)
                    }
                    None => (None, None, None),
                };
                let distance = distance.unwrap_or(0.5);
                let g = match start {
                    Some(at) => gesture::swipe_from(at, screen, direction, distance, fast),
                    None => gesture::swipe(
                        self.drag_room(screen, direction, (1.0 - distance) / 2.0)
                            .await?,
                        direction,
                        distance,
                        fast,
                    ),
                };
                let approved = self
                    .guard_touch(s, &consent, &g, false, None, from_element.as_ref())
                    .await?;
                let ends = ends_of(&g);
                let started = self.begin_action();
                let t = Instant::now();
                let sent = self.watching(device.gesture(g)).await;
                self.lap("gesture", t);
                sent?;
                let from_text = line
                    .map(|l| format!(" from {}", short(&l)))
                    .unwrap_or_default();
                let summary =
                    approved_summary(format!("swiped {}{from_text}", direction.name()), approved);
                self.finish(s, p.settle, cfg, started, summary, None, None)
                    .await
                    .map(|r| ActionResult { path: ends, ..r })
            }
            Action::Drag { from, to } => {
                self.need(
                    Capabilities::GESTURE,
                    Op::Gesture,
                    "this device cannot inject touches",
                )?;
                let began = Instant::now();
                let a = loop {
                    let a = self.resolve_target(s, &from).await;
                    let message = matches!(a, Err(Error::NotFound { .. }))
                        && only_a_message(&self.fresh(s).await?);
                    if !message || began.elapsed() > UNDO_WAIT {
                        break a?;
                    }
                    tokio::time::sleep(Duration::from_millis(300)).await;
                };
                let mut held = None;
                let b = match self.resolve_target(s, &to).await {
                    Err(missing @ Error::NotFound { .. })
                        if device.info().os.starts_with("Android") =>
                    {
                        self.guard_touch(
                            s,
                            &consent,
                            &gesture::held_up(a.at),
                            true,
                            None,
                            a.element.as_ref(),
                        )
                        .await?;
                        let now = self.while_held(s, a.at).await?;
                        let Ok(b) = s.resolve(&to, &now) else {
                            return Err(missing);
                        };
                        held = Some(now);
                        // The launcher of Android 14 took the next finger for a swipe while the icon went back.
                        tokio::time::sleep(HELD / 2).await;
                        self.at_rest(s).await?;
                        b
                    }
                    b => b?,
                };
                let g = gesture::press_drag(a.at, b.at);
                let approved = self
                    .guard_touch(s, &consent, &g, true, held.as_ref(), a.element.as_ref())
                    .await?;
                let started = self.begin_action();
                let t = Instant::now();
                let sent = self.watching(device.drag(g)).await;
                self.lap("gesture", t);
                sent?;
                let label = |r: &Resolved| {
                    r.line.as_deref().map_or_else(
                        || format!("{},{}", r.at.x.round(), r.at.y.round()),
                        |l| short(l).to_string(),
                    )
                };
                let summary =
                    approved_summary(format!("dragged {} to {}", label(&a), label(&b)), approved);
                self.finish(s, p.settle, cfg, started, summary, None, None)
                    .await
                    .map(|r| ActionResult {
                        path: vec![a.at, b.at],
                        ..r
                    })
            }
            Action::Pinch {
                direction,
                at,
                distance,
            } => {
                self.need(
                    Capabilities::MULTI_TOUCH,
                    Op::Gesture,
                    "this device cannot inject two-finger touches",
                )?;
                let screen = self.screen_rect();
                let (center, line, pinched) = match &at {
                    Some(t) => {
                        let r = self.resolve_target(s, t).await?;
                        (r.at, r.line, r.element)
                    }
                    None => (screen.center(), None, None),
                };
                let out = direction == PinchDirection::Out;
                let g = gesture::pinch(center, screen, out, distance.unwrap_or(0.5));
                let approved = self
                    .guard_touch(s, &consent, &g, false, None, pinched.as_ref())
                    .await?;
                let started = self.begin_action();
                device.gesture(g).await?;
                let on = line
                    .map(|l| format!(" on {}", short(&l)))
                    .unwrap_or_default();
                let summary = approved_summary(
                    format!("pinched {}{on}", if out { "out" } else { "in" }),
                    approved,
                );
                self.finish(s, p.settle, cfg, started, summary, None, None)
                    .await
            }
            Action::Gesture { fingers } => {
                self.need(
                    Capabilities::GESTURE,
                    Op::Gesture,
                    "this device cannot inject touches",
                )?;
                let g = Gesture {
                    fingers: fingers
                        .iter()
                        .map(|f| {
                            f.iter()
                                .map(|p| TimedPoint {
                                    at: Point { x: p.x, y: p.y },
                                    t_ms: p.t_ms,
                                })
                                .collect()
                        })
                        .collect(),
                };
                let approved = self.guard_touch(s, &consent, &g, false, None, None).await?;
                let started = self.begin_action();
                let t = Instant::now();
                let sent = self.watching(device.gesture(g)).await;
                self.lap("gesture", t);
                sent?;
                let summary =
                    approved_summary(format!("gestured with {} fingers", fingers.len()), approved);
                self.finish(s, p.settle, cfg, started, summary, None, None)
                    .await
            }
            Action::Launch {
                app,
                grant,
                restart,
                jump,
                source,
            } => {
                self.need(
                    Capabilities::LAUNCH,
                    Op::Launch,
                    "this device cannot launch apps",
                )?;
                if every_request(&p.expect) && device.requests().is_none() {
                    return Err(Error::Unsupported {
                        op: Op::Launch,
                        reason: "this device's requests cannot be seen: an iPhone or iPad is read from its packets, which Apple lets through only on the cable; connect it by cable, or launch without `net`",
                    });
                }
                if source && (jump.is_some() || every_request(&p.expect)) {
                    return Err(Error::Refused {
                        detail: "`--source` starts the app itself, with its Compose reader: launch without `--jump` and `--expect net`".into(),
                    });
                }
                let restart = restart || source;
                let t = Instant::now();
                let mut stands_in = String::new();
                let found = match self.app_named(&*device, &app).await {
                    Err(e @ Error::NoApp { .. }) => {
                        let listed = device.apps().await?;
                        let [only] = same_kind(&listed, &app)[..] else {
                            return Err(e);
                        };
                        stands_in = format!(
                            " (no \"{app}\" is installed: this is the phone's app of that kind)"
                        );
                        only.clone()
                    }
                    other => other?,
                };
                self.lap("apps", t);
                self.asked.push(found.id.0.clone());
                let jump = match jump {
                    Some(_) if every_request(&p.expect) && device.watches_launches() => {
                        return Err(Error::Refused {
                            detail: "`--expect net` watches a launch of the app itself: launch it without `--jump`".into(),
                        });
                    }
                    Some(wanted) => {
                        let t = Instant::now();
                        let shortcut = jumps::find(&*device, &found, &wanted).await?;
                        self.lap("shortcuts", t);
                        Some(shortcut)
                    }
                    None => None,
                };
                if !grant.is_empty() {
                    if self.physical() && !self.installed_by_us(&*device, &found.id).await? {
                        return Err(Error::Unsupported {
                            op: Op::Launch,
                            reason: concat!(
                                "phonedriver did not install this app on this physical device, or it was installed again since, so it will not grant it permissions",
                                own_app_hint!()
                            ),
                        });
                    }
                    device.grant(&found.id, &grant).await?;
                }
                cfg.expect_change = p
                    .expect_change_ms
                    .map(Duration::from_millis)
                    .or(Config::launch().expect_change);
                let t = Instant::now();
                let front = self.front_past_update_screen().await?;
                self.lap("foreground", t);
                let follows = launch_follows(&*device);
                let in_front = !restart && front.as_ref() == Some(&found.id);
                if follows
                    && !restart
                    && jump.is_none()
                    && p.expect_change_ms.is_none()
                    && front.as_ref() == Some(&found.id)
                {
                    cfg.expect_change = Some(IN_FRONT_LAUNCH_WAIT);
                }
                let leaving = front.filter(|f| *f != found.id);
                let (watch, restart_to_watch) =
                    if every_request(&p.expect) && device.watches_launches() {
                        let running = device.running(&found.id).await? == Some(true);
                        let watched = running && device.watching(&found.id).await?;
                        (
                            restart || !watched,
                            running && !watched && device.watch_needs_restart(),
                        )
                    } else {
                        (false, false)
                    };
                let restart = restart || restart_to_watch;
                if self.warm.is_some() {
                    let t = Instant::now();
                    self.warm = Some(!restart && device.running(&found.id).await? == Some(true));
                    self.lap("running", t);
                }
                let started = self.begin_action();
                if restart && !source {
                    let t = Instant::now();
                    // A device with no way of its own to end an app ends it as it launches it afresh.
                    match device.app_op(AppOp::Stop, &found.id).await {
                        Ok(()) | Err(Error::Unsupported { .. }) => {}
                        Err(Error::Transport { detail }) => {
                            return Err(Error::Transport {
                                detail: format!(
                                    "{} was not restarted, since it could not be ended: {detail}",
                                    found.name
                                ),
                            });
                        }
                        Err(e) => return Err(e),
                    }
                    self.lap("stop", t);
                }
                let t = Instant::now();
                let started_launch = t;
                // Observed on Windows (debug build): with these four waits held inline, `act_now`'s future grew
                // until a picker's nested call overflowed the test thread's stack
                // (`pickers::the_reply_after_wheels_…`, STATUS_STACK_OVERFLOW), so each is boxed.
                let screen = self.screen_size();
                let mut shortcut_started = false;
                let launched = async {
                    match &jump {
                        Some(shortcut) => {
                            // Observed on the API 37 emulator: Android drops a shortcut's start, with no error, while
                            // the app that published it shows no activity ("Background activity launch blocked").
                            if !in_front {
                                device.launch(&found.id, false).await?;
                                // `app_content` counts the app being left once `LEAVE_WAIT` has passed, and a cold
                                // Calendar was not visible yet by then.
                                let opening = Instant::now();
                                while device.foreground().await?.as_ref() != Some(&found.id)
                                    && opening.elapsed() < LAUNCH_DRAW_WAIT
                                {
                                    tokio::time::sleep(LATE_START_STEP).await;
                                }
                                Box::pin(app_content(
                                    &*device,
                                    screen,
                                    leaving.as_ref(),
                                    LAUNCH_DRAW_WAIT,
                                ))
                                .await?;
                            }
                            shortcut_started =
                                device.foreground().await?.as_ref() == Some(&found.id);
                            device.start_shortcut(&found.id, &shortcut.id).await
                        }
                        None if source => device.launch_sourced(&found.id).await,
                        None if watch => device.launch_watched(&found.id).await,
                        None => device.launch(&found.id, restart).await,
                    }
                };
                if let Err(e) = Box::pin(self.watching_if(follows, launched)).await {
                    self.forget_apps();
                    return Err(e);
                }
                self.lap("launch", t);
                let t = Instant::now();
                let mut drawn = Box::pin(self.watching_if(
                    follows,
                    app_content(&*device, screen, leaving.as_ref(), LAUNCH_DRAW_WAIT),
                ))
                .await?;
                self.lap("app_content", t);
                self.cold_until = Some(self.now() + COLD_APP_WINDOW);
                s.set_last(None);
                let verb = if restart { "restarted" } else { "launched" };
                let mut summary = format!("{verb} {}", found.name);
                if let Some(shortcut) = &jump {
                    summary.push_str(&format!(" at {}", quote(&shortcut.name)));
                }
                if !grant.is_empty() {
                    summary.push_str(&format!(" (granted {})", grant.join(", ")));
                }
                summary.push_str(&as_the_profile(&*device));
                summary.push_str(&stands_in);
                if source {
                    summary.push_str(" with its Compose reader");
                }
                if watch {
                    summary.push_str(if restart_to_watch {
                        " to watch its requests"
                    } else {
                        ", watching its requests"
                    });
                }
                // Observed on the iOS 26.5 Simulator: Photos crashed at every launch, the home screen stayed, and the
                // agent read "launched Photos" as a launch that worked and tapped the icon again and again.
                // Observed on the API 37 emulator with two lanes opened at once: a hidden display has no application
                // window for seconds after it is created, and a launch there read an empty screen and said `launched`.
                let empty_counts = device.hidden_display().is_some();
                let names_it = |tree: &RawTree| names_app(tree, screen, &found.name);
                let mut front = device.foreground().await?;
                if shortcut_started && elsewhere(&*device, &found.id, &front, empty_counts).await {
                    drawn = Box::pin(self.watching_if(
                        follows,
                        app_content(&*device, screen, Some(&found.id), LAUNCH_DRAW_WAIT),
                    ))
                    .await?;
                    front = device.foreground().await?;
                }
                let launch = Launched {
                    app: &found,
                    at: started_launch,
                    shortcut_started,
                };
                let mut prompted = false;
                let late = Instant::now();
                // A shortcut was started from its app in front, so another app there now is not a slow start.
                while !shortcut_started
                    && late.elapsed() < LATE_START_WAIT
                    && elsewhere(&*device, &found.id, &front, empty_counts).await
                {
                    let (crashed_now, named, covered) = {
                        let tree = device.tree().await?;
                        // No app comes to the front of an iPhone under a prompt of the system's (decision D1376).
                        let covered = !device.info().id.starts_with("android:")
                            && !phonedriver_core::alert::find(&tree, screen).is_empty();
                        let named = names_it(&tree);
                        (crash_named(&tree, screen, &found.name), named, covered)
                    };
                    if crashed_now || covered && !named {
                        break;
                    }
                    if named {
                        prompted = true;
                        break;
                    }
                    Box::pin(self.watching_if(follows, tokio::time::sleep(LATE_START_STEP))).await;
                    front = device.foreground().await?;
                    if front.as_ref() == Some(&found.id) {
                        drawn = Box::pin(self.watching_if(
                            follows,
                            app_content(&*device, screen, leaving.as_ref(), LAUNCH_DRAW_WAIT),
                        ))
                        .await?;
                    }
                }
                let mut crashed = None;
                let gone_before =
                    !prompted && elsewhere(&*device, &found.id, &front, empty_counts).await;
                if drawn.is_none() && !gone_before && !prompted {
                    summary = format!(
                        "{summary}, but {} has not drawn its first screen after {} s: `snapshot` reads it once it has",
                        found.name,
                        started_launch.elapsed().as_secs()
                    );
                }
                if gone_before {
                    let (but, crash) =
                        Box::pin(not_in_front(&*device, &launch, &front, screen)).await;
                    summary.push_str(&but);
                    crashed = crash;
                }
                // Observed on the API 37 emulator: 8 of 20 cold launches of the Flutter testbed read its tree before
                // Flutter listed anything, after the launch's drawing had gone quiet (D289).
                if follows
                    && drawn.is_some()
                    && !gone_before
                    && !prompted
                    && front.as_ref().is_none_or(|f| *f == found.id)
                    && device.info().id.starts_with("android:")
                {
                    let t = Instant::now();
                    let wait = cfg.expect_change.unwrap_or_default();
                    Box::pin(self.watching(until_app_lists(&*device, screen, &found.id, wait)))
                        .await?;
                    self.lap("app_lists", t);
                }
                cfg.timeout += self.now().saturating_sub(started);
                // The app's own window is listed by now, so any screen that holds still is its first.
                if let Some((tree, read_at)) =
                    drawn.filter(|_| !gone_before && !prompted && device.tree_leads())
                {
                    self.before = Some(RawTree::default());
                    let at = self.now().saturating_sub(read_at.elapsed());
                    self.launched_on = Some((tree, at, self.windows_heard));
                }
                let mut r = self
                    .finish(s, p.settle, cfg, started, summary, None, None)
                    .await?;
                if unanswering(&r) {
                    return Ok(r);
                }
                // Observed on the API 37 emulator: Clock crashed about 300 ms after its process appeared, after the
                // check above had found it in front, and the reply said `launched Clock` over the launcher (D314).
                let crash_shown = r.observation.header.alerts.iter().any(|a| {
                    a.crash && a.title.as_deref().is_some_and(|t| t.contains(&found.name))
                });
                if !gone_before
                    && !prompted
                    && let Some((but, crash)) = Box::pin(self.left_front(
                        &*device,
                        &launch,
                        screen,
                        empty_counts,
                        crash_shown,
                    ))
                    .await?
                {
                    r.summary.push_str(&but);
                    crashed = crash;
                }
                r.crashed = crashed.map(|what| Crashed::stopped(found.id.0.clone(), what));
                Ok(r)
            }
            Action::Open { url, app } => {
                self.need(
                    Capabilities::OPEN_URL,
                    Op::OpenUrl,
                    "this device cannot open links",
                )?;
                if self.physical()
                    && consent.approval != Some(Approval::Autonomous)
                    && let Some(action) =
                        shell::intent_action(&url).filter(|a| shell::places_a_call(a))
                {
                    return Err(Error::Refused {
                        detail: format!(
                            "on a physical device an intent: link does not place a call, and this one has {action}, which dials without a tap; open a tel: link, which shows the number in the dialer"
                        ),
                    });
                }
                cfg.expect_change = p
                    .expect_change_ms
                    .map(Duration::from_millis)
                    .or(Config::launch().expect_change);
                let target = match &app {
                    Some(name) => Some(self.find_app(&device.apps().await?, name)?.id.clone()),
                    None => None,
                };
                let front = self.front_past_update_screen().await?;
                let leaving = front.clone();
                let running = match &target {
                    Some(app) if self.warm.is_some() => device.running(app).await?,
                    _ => None,
                };
                let started = self.begin_action();
                let t = Instant::now();
                let opened_at = t;
                let handler = device.open_url(&Url(url.clone()), target.as_ref()).await?;
                self.lap("open_url", t);
                self.opened = target.clone().or_else(|| handler.clone());
                if self.warm.is_some() {
                    self.warm =
                        Some(running == Some(true) || (handler.is_some() && handler == leaving));
                }
                let leaving = leaving.filter(|l| handler.as_ref() != Some(l));
                let t = Instant::now();
                self.until_app_content(leaving.as_ref(), SCREEN_WAIT)
                    .await?;
                let mut summary = format!("opened {url}{}", as_the_profile(&*device));
                // Another app's window with content is what the link opened, whatever the old app still shows after
                // `LEAVE_WAIT`: Chrome drew 5 s after a link opened from Settings and the reply listed Settings (D511).
                if let (Some(handler), Some(before)) = (&handler, &front)
                    && handler != before
                    && app_window_drawn(&*device, before, handler, opened_at).await?
                        == Drawn::NotYet
                {
                    summary = format!(
                        "{summary}, but {} has not drawn yet and {} is still shown: `snapshot` reads it once it has",
                        handler.0, before.0
                    );
                }
                self.lap("app_content", t);
                let waited = Instant::now();
                while waited.elapsed() < PAGE_WAIT && device.tree().await?.web_view_pending() {
                    tokio::time::sleep(TREE_STEP).await;
                }
                self.lap("page", waited);
                self.cold_until = Some(self.now() + COLD_APP_WINDOW);
                cfg.timeout += self.now().saturating_sub(started);
                self.finish(s, p.settle, cfg, started, summary, None, None)
                    .await
            }
            Action::Scroll {
                direction,
                within,
                until,
                max,
                collect,
            } => {
                self.need(
                    Capabilities::GESTURE,
                    Op::Gesture,
                    "this device cannot inject touches",
                )?;
                if let Some(limit) = collect {
                    return self
                        .collect(s, &consent, cfg, direction, within, until, limit, max)
                        .await;
                }
                self.scroll(s, &consent, p.settle, cfg, direction, within, until, max)
                    .await
            }
            Action::Press { key } if key == "hide-keyboard" => {
                let mut tree = device.tree().await?;
                let until = Instant::now() + KEYBOARD_APPEARS_WAIT;
                while !observe::keyboard_up(&tree)
                    && observe::field_focused(&tree)
                    && Instant::now() < until
                {
                    self.watching(tokio::time::sleep(TREE_STEP)).await;
                    tree = self.watching(device.tree()).await?;
                }
                if !observe::keyboard_up(&tree) {
                    let st = State::Done {
                        settled: true,
                        changed: false,
                        still_changing: None,
                        elapsed: Duration::ZERO,
                    };
                    return self
                        .report(
                            s,
                            st,
                            None,
                            "keyboard already hidden".into(),
                            None,
                            None,
                            None,
                            None,
                        )
                        .await;
                }
                let started = self.begin_action();
                let via = self.hide_keyboard().await?;
                if p.settle {
                    let until = Instant::now() + KEYBOARD_GONE_WAIT;
                    while Instant::now() < until
                        && self
                            .watching(device.tree())
                            .await?
                            .windows
                            .iter()
                            .any(|w| w.kind == "input_method")
                    {
                        self.watching(tokio::time::sleep(TREE_STEP)).await;
                    }
                }
                let summary = format!("hid the keyboard via {}", via.unwrap_or("back"));
                let result = self
                    .finish(s, p.settle, cfg, started, summary, via, None)
                    .await?;
                if p.settle && result.observation.header.keyboard.is_some() {
                    return Err(Error::Unsupported {
                        op: Op::Key,
                        reason: "this screen kept the keyboard when it was told to hide",
                    });
                }
                Ok(result)
            }
            Action::Press { key } => {
                if matches!(key.as_str(), "landscape" | "portrait")
                    && device.hidden_display().is_some()
                {
                    return Err(Error::Unsupported {
                        op: Op::Button,
                        reason: "a hidden display does not turn, and this key turns the phone's own screen; send it to the device with no lane",
                    });
                }
                let approved = if key == "enter" {
                    self.guard_enter(s, &consent).await?
                } else {
                    None
                };
                let web = s
                    .last
                    .as_ref()
                    .is_some_and(|r| r.elements.iter().any(|e| e.role == Role::WebView));
                let before = self.before_the_input(s, p.settle).await;
                let started = self.begin_action();
                self.before = before;
                self.leaving = s
                    .last
                    .as_ref()
                    .and_then(|l| l.header.app.as_ref())
                    .map(|a| a.id.clone())
                    .filter(|app| {
                        key == "home" && app != SPRINGBOARD && device.info().id.starts_with("sim:")
                    })
                    .map(|app| (app, started));
                device.key_maybe_twice();
                if serde_json::from_value::<Key>(Value::String(key.replace('-', "_"))).is_ok() {
                    self.still_typing_into(s).await?;
                }
                // With a keyboard up Android gives `back` to the keyboard, not to the app.
                let closes_keyboard = key == "back"
                    && !device.key_maybe_twice()
                    && self
                        .shown()
                        .as_ref()
                        .is_some_and(super::observe::keyboard_up);
                let via = self.watching(press(&*device, &key)).await?;
                self.keyboard_hidden = closes_keyboard;
                let mut summary = match via {
                    Some(how) => format!("pressed {key} via {how}"),
                    None => format!("pressed {key}"),
                };
                if device.key_maybe_twice() {
                    summary.push_str(KEY_TWICE);
                }
                let summary = approved_summary(summary, approved);
                let mut r = self
                    .finish(s, p.settle, cfg, started, summary, via, None)
                    .await?;
                if web && via == Some("edge-swipe") && r.settled && !r.changed {
                    r.nochange = Some(nochange::NoChange::WebBack);
                }
                Ok(r)
            }
            Action::Clear { target } => {
                self.need(
                    Capabilities::TEXT_SET,
                    Op::Text,
                    "this device cannot set field values",
                )?;
                let r = self.resolve_target(s, &target).await?;
                if !self.asks_front_each_touch()
                    && let Some(refusal) = r
                        .element
                        .as_ref()
                        .zip(self.aimed_on.as_ref())
                        .and_then(|(e, now)| only_shows_text(now, e, true))
                {
                    return Err(refusal);
                }
                let (r, hid) = self.uncovered(s, cfg, p.settle, r).await?;
                let at = self.focus_point(s, r.element.as_ref(), r.at, hid).await?;
                let hid = if hid { "hid the keyboard, then " } else { "" };
                let meant = keys_meant_for(s, r.element.as_ref());
                let window = r.element.as_ref().and_then(|e| self.field_window(s, e));
                let secure = r.element.as_ref().is_some_and(is_secure);
                let touched = self.aimed_sent;
                let approved = self
                    .guard_tap(s, &consent, &target, r.element.as_ref(), at)
                    .await?;
                let started = self.begin_action();
                let had_focus = self.focus_before(s, r.element.as_ref());
                let mut untapped = None;
                if let Some(f) = r.element.as_ref()
                    && had_focus == Some(f.r#ref)
                    && self.skips_the_tap_on_a_focused_field()
                {
                    let t = Instant::now();
                    untapped = self.holds_focus(s, f.r#ref).await?;
                    if untapped.is_some() {
                        self.aimed_sent = touched;
                    }
                    cfg.timeout += t.elapsed();
                }
                let followed = match untapped {
                    Some(f) => Some(f),
                    None => {
                        device.gesture(gesture::tap(at, 1, None)).await?;
                        let aim = window.as_ref().map(|w| (w, meant.as_deref()));
                        let followed = self
                            .focused_by_tap(s, r.element.as_ref(), had_focus, at, true, aim)
                            .await?;
                        if self.asks_front_each_touch() {
                            let t = Instant::now();
                            let field = followed.as_ref().or(r.element.as_ref());
                            self.focus_stayed(s, field, had_focus, true).await?;
                            self.still_typing_into(s).await?;
                            cfg.timeout += t.elapsed();
                        }
                        followed
                    }
                };
                let secure = secure || followed.as_ref().is_some_and(is_secure);
                device.keys_for(meant, window);
                device
                    .text(TextInput::SetValue(String::new()))
                    .await
                    .map_err(|e| withhold(e, secure))?;
                let label = r
                    .line
                    .as_deref()
                    .map(|l| format!(" {}", short(l)))
                    .unwrap_or_default();
                let verify = Verify {
                    field: followed.or(r.element).map(|e| e.r#ref),
                    expect: Expect::Exactly(String::new()),
                    secure,
                    mode: Some("set"),
                    submitted: false,
                    app: None,
                };
                self.finish(
                    s,
                    p.settle,
                    cfg,
                    started,
                    approved_summary(format!("{hid}cleared{label}"), approved),
                    Some("set"),
                    Some(verify),
                )
                .await
            }
            Action::Set { .. } => unreachable!("a set returns before this match"),
            Action::Type {
                text,
                into,
                mode,
                secret,
                submit,
                append,
            } => {
                let chosen = mode.is_some();
                let mut brought = String::new();
                let mut aimed = false;
                let mut hid_keys = false;
                let (field, tap_at): (Option<Element>, Option<Point>) = match &into {
                    Some(t) => {
                        let lookup = Instant::now();
                        let resolved = self.resolve_target(s, t).await;
                        self.lap("resolve", lookup);
                        let found = match resolved {
                            Err(Error::Ambiguous { .. }) => {
                                let now = self.fresh(s).await?;
                                s.resolve_field(t, &now)
                            }
                            other => other,
                        };
                        let r = match found {
                            Err(missing @ (Error::StaleRef { .. } | Error::NotFound { .. })) => {
                                let gone = match (&missing, t) {
                                    (Error::StaleRef { r#ref, .. }, _) => s.gone_field(*r#ref),
                                    (_, Target::Text { text, .. }) => s.gone_field_named(text),
                                    _ => None,
                                };
                                let Some(gone) = gone.cloned() else {
                                    return Err(missing);
                                };
                                let (r, said) = self.bring_back(s, cfg, &gone, missing).await?;
                                brought = said;
                                r
                            }
                            r => r?,
                        };
                        aimed = brought.is_empty();
                        let inner = r
                            .element
                            .as_ref()
                            .filter(|e| !e.role.is_text_entry())
                            .and_then(|e| {
                                self.typed_on(s, aimed)
                                    .and_then(|now| text_entry_within(now, e.r#ref))
                            });
                        let r = match inner.and_then(|f| s.resolved_ref(f.r#ref)) {
                            Some(f) => Resolved { line: r.line, ..f },
                            None => r,
                        };
                        if !self.asks_front_each_touch()
                            && let Some(refusal) = r
                                .element
                                .as_ref()
                                .zip(self.aimed_on.as_ref())
                                .and_then(|(e, now)| only_shows_text(now, e, false))
                        {
                            return Err(refusal);
                        }
                        let (r, hid) = self.uncovered(s, cfg, p.settle, r).await?;
                        if hid {
                            hid_keys = true;
                            brought = format!("hid the keyboard, then {brought}");
                        }
                        (r.element, Some(r.at))
                    }
                    None => {
                        // The keys are meant for the app the agent last saw, not for one a read made now finds.
                        if self.asks_front_each_touch()
                            && self.aimed.is_none()
                            && !s.unsure
                            && let Some(app) = s.last.as_ref().and_then(|l| l.header.app.as_ref())
                        {
                            self.aimed = Some(phonedriver_core::taken::Front {
                                package: Some(app.id.clone()),
                                call: false,
                            });
                        }
                        let focused = |r: &Rendered| {
                            r.elements
                                .iter()
                                .find(|e| {
                                    e.state.contains(ElementState::FOCUSED)
                                        && e.role.is_text_entry()
                                })
                                .cloned()
                        };
                        let known = s.last.as_ref().filter(|_| !s.unsure).and_then(focused);
                        if known.is_some() {
                            (known, None)
                        } else {
                            // Chrome, a tap on Wikipedia's search icon while the page loaded: no field took focus,
                            // and the text was pasted into nothing and reported as typed.
                            let now = self.fresh(s).await?;
                            if now.header.keyboard.is_none() && focused(&now).is_none() {
                                return Err(Error::NotFocused {
                                    fields: now
                                        .elements
                                        .iter()
                                        .filter(|e| e.role.is_text_entry())
                                        .take(NOT_FOCUSED_FIELDS)
                                        .map(|e| now.line(e).trim_start().to_string())
                                        .collect(),
                                });
                            }
                            (focused(&now), None)
                        }
                    }
                };
                let meant = keys_meant_for(s, field.as_ref());
                let window = into
                    .as_ref()
                    .and(field.as_ref())
                    .and_then(|f| self.field_window(s, f));
                let tap_at = match tap_at {
                    Some(at) => Some(self.focus_point(s, field.as_ref(), at, hid_keys).await?),
                    None => None,
                };
                // A paste in hidden mode still raises the system's clipboard toast on the phone's own screen ("Settings
                // is accessing the clipboard", HONOR X8, Android 13), so a native field there is set instead. A web
                // field keeps paste: set on a WebView falls back to select-all and paste over what it holds.
                let hidden = self
                    .live
                    .as_ref()
                    .is_some_and(|l| l.display == DisplayMode::Hidden);
                let native = field.as_ref().is_some_and(|f| {
                    f.actions.contains(Actions::EDIT)
                        && !self
                            .typed_on(s, aimed)
                            .is_some_and(|l| l.in_web_view(f.r#ref))
                });
                let can_set = device.info().capabilities.contains(Capabilities::TEXT_SET);
                let can_place = device.info().capabilities.contains(Capabilities::FIELD_SET);
                let placed = secret && can_place;
                let masked = secret || field.as_ref().is_some_and(is_secure);
                let whole = into.is_some() && !append;
                let mode = if placed {
                    TypeMode::Set
                } else {
                    // Observed with Termux: it takes keys and drops a paste, which was reported as typed.
                    let keys_only = field.is_none()
                        && !masked
                        && device.info().id.starts_with("android:")
                        && text.chars().all(|c| matches!(c, ' '..='~'));
                    mode.unwrap_or(if keys_only {
                        TypeMode::Keys
                    } else if native && can_set && (whole || (hidden && !masked)) {
                        TypeMode::Set
                    } else {
                        TypeMode::Paste
                    })
                };
                let (cap, reason) = match mode {
                    TypeMode::Paste => (Capabilities::TEXT_PASTE, "this device cannot paste"),
                    TypeMode::Set => (
                        Capabilities::TEXT_SET,
                        "this device cannot set field values",
                    ),
                    TypeMode::Keys => (Capabilities::TEXT_KEYS, "this device cannot type keys"),
                };
                if !placed {
                    self.need(cap, Op::Text, reason)?;
                }
                let adds_in_place = placed && !(into.is_some() && !append);
                may_take(
                    field.as_ref(),
                    &text,
                    secret,
                    p.secret_field_only,
                    adds_in_place,
                )?;
                let web = field.as_ref().is_some_and(|f| {
                    self.typed_on(s, aimed)
                        .is_some_and(|l| l.in_web_view(f.r#ref))
                });
                if placed {
                    let Some(f) = &field else {
                        return Err(no_field_for_secret());
                    };
                    if web {
                        return Err(not_set(f.r#ref, NO_FIELD_THERE));
                    }
                }
                let replace = into.is_some() && !append;
                let sim = device.info().id.starts_with("sim:");
                let cut = field.as_ref().filter(|f| is_cut(f));
                if let Some(f) = cut {
                    if !replace && (append || mode == TypeMode::Set) {
                        return Err(no_adding(f.r#ref, mode == TypeMode::Set));
                    }
                    if replace && !can_set && !device.long_erase_empties() && (!can_place || web) {
                        return Err(no_erasing(f.r#ref));
                    }
                }
                let in_one_piece = |field: Option<&Element>| {
                    let held_units = match field {
                        _ if replace => 0,
                        Some(f) if is_cut(f) => IOS_VALUE_UNITS,
                        Some(f) => f.value_read().map_or(0, |v| v.encode_utf16().count()),
                        None => 0,
                    };
                    let outgrows = sim && mode != TypeMode::Set && runs_outgrow(&text, held_units);
                    match outgrows {
                        true if chosen && mode == TypeMode::Paste => Ok(true),
                        true => Err(too_long_for_runs()),
                        false => Ok(false),
                    }
                };
                let mut one_piece = in_one_piece(field.as_ref())?;
                let touched = self.aimed_sent;
                let focus_tap = match (&into, tap_at) {
                    (Some(t), Some(at)) => {
                        self.guard_tap(s, &consent, t, field.as_ref(), at).await?
                    }
                    _ => None,
                };
                let spent_before_enter = self.once_spent;
                let sent = if submit {
                    self.guard_submit(s, &consent, field.as_ref()).await?
                } else {
                    None
                };
                let approved = focus_tap.or(sent);
                let mut secure = secret || field.as_ref().is_some_and(is_secure);
                let mut held = field
                    .as_ref()
                    .and_then(|f| f.value_read().map(str::to_string))
                    .filter(|v| !v.is_empty());
                let mut wipe = replace && held.is_some() && mode != TypeMode::Set;
                self.typing = Some(Typing::new(
                    field.as_ref(),
                    replace,
                    append,
                    &text,
                    Verify {
                        field: None,
                        expect: Expect::Exactly(String::new()),
                        secure,
                        mode: Some(mode_name(mode)),
                        submitted: submit,
                        app: None,
                    },
                    spent_before_enter,
                ));
                let native = !web && field.as_ref().is_some_and(|f| f.role.is_text_entry());
                let before_typing = match native && !submit {
                    true => self.before_the_input(s, p.settle).await,
                    false => None,
                };
                let started = self.begin_action();
                let mut field = field;
                let mut zoomed = false;
                let had_focus = self.focus_before(s, into.as_ref().and(field.as_ref()));
                let mut untapped = false;
                let shown_before = field.as_ref().and_then(held_by);
                let mut changed_by_tap = false;
                // Only a caret at the end needs the tap on a field that has focus: for an addition, where the device
                // cannot put it there itself (decision D947), and for an erase on a device that can neither set the
                // value nor select all.
                let needs_caret = |held: &Option<String>| {
                    mode != TypeMode::Set
                        && held.is_some()
                        && (append || !(can_set || device.long_erase_empties()))
                };
                if tap_at.is_some()
                    && (!needs_caret(&held) || (append && !self.asks_front_each_touch()))
                    && let Some(f) = field.as_ref().map(|f| f.r#ref)
                    && had_focus == Some(f)
                    && self.skips_the_tap_on_a_focused_field()
                {
                    let t = Instant::now();
                    if let Some(now) = self.holds_focus(s, f).await? {
                        held = now
                            .value_read()
                            .filter(|v| !v.is_empty())
                            .map(str::to_string);
                        wipe = replace && held.is_some() && mode != TypeMode::Set;
                        untapped = !needs_caret(&held)
                            || (append && device.caret_to_end(meant.as_deref()).await?);
                        if untapped {
                            self.aimed_sent = touched;
                        }
                        field = Some(now);
                    }
                    cfg.timeout += t.elapsed();
                    self.lap("focus", t);
                }
                if let Some(at) = tap_at.filter(|_| !untapped) {
                    let to_end =
                        (wipe && !can_set) || (append && held.is_some() && mode != TypeMode::Set);
                    let at = match (&field, to_end) {
                        (Some(f), true) => Point {
                            x: end_of_text(f, s.last.as_ref()),
                            y: at.y,
                        },
                        _ => at,
                    };
                    let t = Instant::now();
                    let tapped = device.gesture(gesture::tap(at, 1, None)).await;
                    self.lap("input", t);
                    tapped?;
                    let focus = Instant::now();
                    let aim = window.as_ref().map(|w| (w, meant.as_deref()));
                    if let Some(f) = self
                        .focused_by_tap(s, field.as_ref(), had_focus, at, false, aim)
                        .await?
                    {
                        let android = device.info().id.starts_with("android:");
                        let opened = android
                            && window
                                .as_ref()
                                .is_some_and(|w| s.refs.window_of(f.r#ref) != Some(w.id));
                        if opened {
                            may_take(Some(&f), &text, secret, p.secret_field_only, adds_in_place)?;
                            secure |= is_secure(&f);
                            if let Some(typing) = &mut self.typing {
                                typing.now_into(&f);
                            }
                        }
                        // Chrome on Android zooms too, but reports where elements are and zooms back in on the
                        // field while the keyboard is up, so a pinch there cost about half a second and did not hold.
                        zoomed = !android
                            && field.as_ref().is_some_and(|before| {
                                before.r#ref == f.r#ref
                                    && f.bounds.w > before.bounds.w * PAGE_ZOOMED
                            });
                        held = f.value_read().filter(|v| !v.is_empty()).map(str::to_string);
                        wipe = replace && held.is_some() && mode != TypeMode::Set;
                        // The tap that put the caret at the end was on the field that is behind now.
                        if opened
                            && append
                            && held.is_some()
                            && mode != TypeMode::Set
                            && !device.caret_to_end(meant.as_deref()).await?
                        {
                            let end = Point {
                                x: end_of_text(&f, s.last.as_ref()),
                                y: f.bounds.center().y,
                            };
                            device.gesture(gesture::tap(end, 1, None)).await?;
                        }
                        field = Some(f);
                    }
                    if self.asks_front_each_touch() {
                        let t = Instant::now();
                        self.focus_stayed(s, field.as_ref(), had_focus, false)
                            .await?;
                        cfg.timeout += t.elapsed();
                    }
                    self.lap("focus", focus);
                    // Safari answers a tap on its closed address bar with another field, which holds the whole
                    // address with all of it selected, where the bar read only the host.
                    if !replace && let Some(tapped) = field.clone() {
                        let t = Instant::now();
                        let now = self.read_after_tap(s, &tapped).await?;
                        cfg.timeout += t.elapsed();
                        self.lap("focus", t);
                        if now.r#ref != tapped.r#ref {
                            may_take(
                                Some(&now),
                                &text,
                                secret,
                                p.secret_field_only,
                                adds_in_place,
                            )?;
                        }
                        secure |= is_secure(&now);
                        if is_cut(&now) {
                            return Err(no_adding(now.r#ref, mode == TypeMode::Set));
                        }
                        one_piece = in_one_piece(Some(&now))?;
                        held = now
                            .value_read()
                            .filter(|v| !v.is_empty())
                            .map(str::to_string);
                        if let Some(typing) = &mut self.typing {
                            typing.now_into(&now);
                        }
                        let shown = held_by(&now);
                        changed_by_tap = shown.is_some() && shown != shown_before;
                        field = Some(now);
                    }
                }
                if append && field.as_ref().is_some_and(shows_its_hint) {
                    held = None;
                }
                let before = held.clone().unwrap_or_default();
                let meant_for = self.typing_app(s);
                if let Some(typing) = &mut self.typing {
                    typing.verify.field = field.as_ref().map(|f| f.r#ref);
                    typing.verify.app = meant_for.clone();
                }
                device.key_maybe_twice();
                if into.is_none() && self.asks_front_each_touch() {
                    let t = Instant::now();
                    self.keyboard_still_there(s).await?;
                    cfg.timeout += t.elapsed();
                } else {
                    self.still_typing_into(s).await?;
                }
                // No route reports what is selected, and a key cannot end a selection in Safari's address field: an
                // addition on a Simulator is written with what the field holds, as a secret is there (D625).
                let place_addition = append
                    && !placed
                    && !chosen
                    && can_place
                    && !web
                    && !before.is_empty()
                    && field.is_some()
                    && meant_for.is_some();
                let may_be_selected = changed_by_tap && !placed && self.asks_front_each_touch();
                if let Some(f) = field
                    .as_ref()
                    .filter(|_| may_be_selected && !place_addition)
                {
                    return Err(may_replace(f.r#ref));
                }
                let mut replaced_in_place = false;
                if let (true, Some(f), Some(app)) = (
                    replace
                        && !placed
                        && !chosen
                        && can_place
                        && !web
                        && !secure
                        && !text.is_empty()
                        && !text.contains(['\n', '\t']),
                    &field,
                    &meant_for,
                ) {
                    replaced_in_place = self.replace_in_place(s, f, app, &text).await?;
                    if !replaced_in_place {
                        self.still_typing_into(s).await?;
                    }
                }
                let mut emptied_in_place = replaced_in_place;
                if let (true, false, Some(f), Some(app)) = (
                    wipe && can_place && !replaced_in_place,
                    web,
                    &field,
                    &meant_for,
                ) {
                    let empty = TextInput::SetValue(String::new());
                    emptied_in_place = match self.set_where_it_is(s, f, app, &empty).await {
                        Err(Error::Unsupported { .. }) => false,
                        set => set?,
                    };
                    if !emptied_in_place || !(replace && text.is_empty()) {
                        self.still_typing_into(s).await?;
                    }
                }
                let input = match (mode, secure) {
                    (TypeMode::Paste, true) => TextInput::PasteSecret(text.clone()),
                    (TypeMode::Paste, false) => TextInput::Paste(text.clone()),
                    (TypeMode::Set, true) if replace => TextInput::SetSecret(text.clone()),
                    (TypeMode::Set, true) => TextInput::SetSecret(format!("{before}{text}")),
                    (TypeMode::Set, false) if replace => TextInput::SetValue(text.clone()),
                    (TypeMode::Set, false) => TextInput::SetValue(format!("{before}{text}")),
                    (TypeMode::Keys, _) => TextInput::Keystrokes(text.clone()),
                };
                struct ClearRuns(Arc<dyn Device>);
                impl Drop for ClearRuns {
                    fn drop(&mut self) {
                        self.0.text_runs_for(None);
                    }
                }
                let typed_as_keys = sim
                    && mode != TypeMode::Set
                    && !text.is_empty()
                    && !placed
                    && !replaced_in_place;
                let _clear_runs = typed_as_keys.then(|| {
                    device.text_runs_for(Some(&input));
                    ClearRuns(Arc::clone(&device))
                });
                let mut kept_back = 0;
                if let Some(held) = held.filter(|_| wipe && !emptied_in_place) {
                    if !can_set
                        && !device.long_erase_empties()
                        && let Some(f) = field.as_ref().filter(|f| is_cut(f))
                    {
                        return Err(no_erasing(f.r#ref));
                    }
                    // With no tap the caret can be anywhere: a long run of backspaces selects all first.
                    let backspaces = match untapped {
                        true => held.chars().count().max(LONG_ERASE + 1),
                        false => held.chars().count(),
                    };
                    let emptied = if can_set {
                        TextInput::SetValue(String::new())
                    } else {
                        TextInput::Keystrokes("\u{8}".repeat(backspaces))
                    };
                    let t = Instant::now();
                    device.keys_for(meant.clone(), window.clone());
                    let wiped = device.text(emptied).await;
                    self.lap("wipe", t);
                    wiped.map_err(|e| withhold(e, secure))?;
                    self.aimed_sent += u32::from(untapped);
                    if !can_set
                        && backspaces > LONG_ERASE
                        && let Some(f) = &field
                        && let Some(left) = self.left_by_erase(s, f.r#ref, &held).await?
                    {
                        self.still_typing_into(s).await?;
                        let rest = TextInput::Keystrokes("\u{8}".repeat(left.max(LONG_ERASE + 1)));
                        device.keys_for(meant.clone(), window.clone());
                        device.text(rest).await.map_err(|e| withhold(e, secure))?;
                        kept_back = self.left_by_erase(s, f.r#ref, &held).await?.unwrap_or(0);
                    }
                    // A Compose `TextField` shows a value it was set to only once it recomposes, and a paste before
                    // that went in after the old text (API 37 emulator, 6 of 30 retypes after a tap, decision D921).
                    if can_set
                        && !(replace && text.is_empty())
                        && let Some(f) = &field
                    {
                        self.left_by_erase(s, f.r#ref, &held).await?;
                    }
                    if !(replace && text.is_empty()) {
                        self.still_typing_into(s).await?;
                    }
                }
                let mut written = replaced_in_place;
                if let (true, Some(f), Some(app)) = (place_addition, &field, &meant_for) {
                    let whole = TextInput::SetValue(format!("{before}{text}"));
                    let t = Instant::now();
                    let set = self.set_where_it_is(s, f, app, &whole).await;
                    self.lap("text", t);
                    written = match set {
                        Err(Error::Unsupported { .. }) => false,
                        set => set.map_err(|e| withhold(e, secure))?,
                    };
                    if !written {
                        if may_be_selected {
                            return Err(may_replace(f.r#ref));
                        }
                        self.still_typing_into(s).await?;
                    }
                }
                let mode = if written { TypeMode::Set } else { mode };
                if placed {
                    let (Some(f), Some(app)) = (&field, &meant_for) else {
                        return Err(no_field_for_secret());
                    };
                    let whole = TextInput::SetSecret(if replace {
                        text.clone()
                    } else {
                        format!("{before}{text}")
                    });
                    let t = Instant::now();
                    let set = self.set_where_it_is(s, f, app, &whole).await;
                    self.lap("text", t);
                    match set {
                        Ok(true) => {}
                        Ok(false) => {
                            self.still_typing_into(s).await?;
                            return Err(not_set(f.r#ref, NO_FIELD_THERE));
                        }
                        Err(Error::Unsupported { reason, .. }) => {
                            return Err(not_set(f.r#ref, reason));
                        }
                        Err(e) => return Err(withhold(e, secure)),
                    }
                } else if !written && !(replace && text.is_empty()) {
                    let t = Instant::now();
                    let in_runs = mode != TypeMode::Set
                        && sim
                        && !one_piece
                        && text.chars().count() > RUN_CHARS;
                    let typed = match (&field, &meant_for) {
                        (Some(f), Some(app)) if in_runs => {
                            let held = if replace {
                                kept_back
                            } else {
                                before.chars().count()
                            };
                            let run = one_run(mode, secure);
                            self.type_in_runs(s, f.r#ref, app, &text, held, run).await
                        }
                        _ => {
                            device.keys_for(meant.clone(), window.clone());
                            self.watching(device.text(input)).await
                        }
                    };
                    self.lap("text", t);
                    typed.map_err(|e| withhold(e, secure))?;
                }
                let unzoom = zoomed
                    && device
                        .info()
                        .capabilities
                        .contains(Capabilities::MULTI_TOUCH);
                if unzoom {
                    let screen = self.screen_rect();
                    let above = s
                        .last
                        .as_ref()
                        .and_then(|l| l.header.keyboard)
                        .map_or(screen.center().y, |k| (screen.y + k.y) / 2.0);
                    let center = Point {
                        x: screen.center().x,
                        y: above,
                    };
                    device
                        .gesture(gesture::pinch(center, screen, false, 0.5))
                        .await?;
                }
                if submit {
                    self.still_typing_into(s).await?;
                    self.entering(Enter::Sending);
                    device.keys_for(meant.clone(), window.clone());
                    self.watching(device.key(Key::Enter)).await?;
                    self.entering(Enter::Sent);
                }
                let what = match &field {
                    Some(f) => format!("into @{}", f.r#ref),
                    None => plural(text.chars().count() as u64, "char"),
                };
                let unzoomed = if unzoom {
                    ", then zoomed the page back out"
                } else {
                    ""
                };
                let twice = if device.key_maybe_twice() {
                    TEXT_TWICE
                } else {
                    ""
                };
                let keyed = if secret && !placed && self.asks_front_each_touch() {
                    SECRET_AS_KEYS
                } else {
                    ""
                };
                let said = match (&field, replace && text.is_empty()) {
                    (Some(f), true) => format!("cleared @{}", f.r#ref),
                    (None, true) => "cleared the field".to_string(),
                    (_, false) => format!("typed {what}{unzoomed}{twice}{keyed}"),
                };
                let summary = approved_summary(format!("{brought}{said}"), approved);
                let expect = if replace {
                    Expect::Exactly(text.clone())
                } else {
                    Expect::Appended {
                        before: field
                            .as_ref()
                            .filter(|f| !(append && shows_its_hint(f)))
                            .and_then(|f| f.value_read().map(str::to_string))
                            .unwrap_or_default(),
                        text: text.clone(),
                        at_end: append,
                    }
                };
                let field_ref = field.map(|f| f.r#ref);
                self.before = before_typing;
                let verify = Verify {
                    field: field_ref,
                    expect,
                    secure,
                    mode: Some(mode_name(mode)),
                    submitted: submit,
                    app: meant_for,
                };
                let again = !chosen && !submit && !text.is_empty();
                let rekey = again
                    && !secure
                    && replace
                    && field_ref.is_some_and(|r| s.last.as_ref().is_some_and(|l| l.in_web_view(r)));
                // Observed in a Flutter app on the API 37 emulator (D273, D278): a paste into a `TextField` changed
                // nothing (4 of 4 into an empty field; also into a password field and after the text a field held),
                // and setting the text landed and read back. Flutter offers setting a field's text only once the field has
                // focus, so the field is judged as the reply read it. A secret is set with the sensitive flag and
                // never typed key by key; a secret is not added to a password field's text, which reads as dots.
                let left = if replace {
                    String::new()
                } else {
                    before.clone()
                };
                let retry = if rekey {
                    Some((TextInput::Keystrokes(text.clone()), TypeMode::Keys))
                } else {
                    let whole = format!("{left}{text}");
                    let input = if secure {
                        TextInput::SetSecret(whole)
                    } else {
                        TextInput::SetValue(whole)
                    };
                    (again && mode == TypeMode::Paste && can_set && (replace || !secure))
                        .then_some((input, TypeMode::Set))
                };
                let cfg = if submit || p.expect_change_ms.is_some() {
                    cfg
                } else {
                    Config {
                        expect_change: Some(TYPED_QUIET),
                        quiet: TYPED_QUIET,
                        ..cfg
                    }
                };
                let mut first = self
                    .finish(
                        s,
                        p.settle,
                        cfg,
                        started,
                        summary.clone(),
                        Some(mode_name(mode)),
                        Some(verify.clone()),
                    )
                    .await?;
                // Observed in Clock's alarm name field (API 37, bench task alarm-gym): enter left the field and its
                // keyboard as they were, the reply showed only the text, and the agent took a snapshot and a
                // screenshot to learn that Save was under the keyboard.
                if submit
                    && first.observation.kind != Kind::Full
                    && first.observation.header.keyboard.is_some()
                {
                    first.summary.push_str(KEYBOARD_STAYED);
                }
                // A second send goes into whatever has focus.
                let elsewhere = device.info().id.starts_with("android:")
                    && another_has_focus(s, field_ref, window.as_ref());
                let Some((input, mode)) = retry.filter(|(_, mode)| {
                    first.verified == Some(false)
                        && !elsewhere
                        && field_shows(s.last.as_ref(), field_ref, &left)
                        && (*mode == TypeMode::Keys || takes_text(s.last.as_ref(), field_ref))
                }) else {
                    return Ok(first);
                };
                let started = self.begin_action();
                self.still_typing_into(s).await?;
                device.keys_for(meant, window);
                device.text(input).await.map_err(|e| withhold(e, secure))?;
                let summary = if device.key_maybe_twice() && !summary.contains(TEXT_TWICE) {
                    format!("{summary}{TEXT_TWICE}")
                } else {
                    summary
                };
                let verify = Verify {
                    mode: Some(mode_name(mode)),
                    ..verify
                };
                let again = self
                    .finish(
                        s,
                        p.settle,
                        cfg,
                        started,
                        summary,
                        Some(mode_name(mode)),
                        Some(verify),
                    )
                    .await?;
                Ok(if mode == TypeMode::Set && again.verified != Some(true) {
                    first
                } else {
                    again
                })
            }
        }
    }

    /// Adds why a settled tap changed nothing the tree shows, when the tree and the frames show it (decision D222). On a
    /// Simulator, whose frames are its screen buffer, a tap after which nothing was drawn claims no change, and taps in
    /// a row on different elements after which nothing was drawn say touches may not be arriving (decision D246).
    async fn explain(
        &mut self,
        s: &Session,
        mut r: ActionResult,
        at: Point,
        target: Option<Ref>,
    ) -> Result<ActionResult, Error> {
        let device = self.device()?;
        let simulator = device.info().id.starts_with("sim:") && device.frames_follow();
        let new_screen = r.observation.kind == Kind::Full
            || target.is_some_and(|t| the_control_changed(&r.observation.text, t));
        let unseen = simulator && r.settled && !self.drew && r.verified.is_none() && !new_screen;
        if unseen && r.changed && self.drawn_before {
            r.changed = false;
            r.observation.changed = false;
            r.nochange = Some(nochange::NoChange::Before);
        }
        if unseen && r.changed && !self.drawn_before {
            r.changed = false;
            r.observation.changed = false;
            r.nochange = Some(nochange::NoChange::Undrawn);
        }
        let mut r = self.reason(s, r, at, target).await?;
        if simulator && r.changed && self.moving_before {
            r.moving = r.animating.is_empty();
        } else if unseen
            && !r.changed
            && matches!(
                r.nochange,
                None | Some(nochange::NoChange::Before | nochange::NoChange::Undrawn)
            )
        {
            self.untouched.push(r.summary.clone());
            let n = self.untouched.len();
            let apart = self.untouched.iter().any(|t| *t != self.untouched[0]);
            r.untouched = (n >= UNTOUCHED_TAPS && apart).then(|| crate::wire::Untouched {
                taps: n as u32,
                device: device.info().id.clone(),
            });
        } else {
            self.untouched.clear();
        }
        Ok(r)
    }

    /// What a tap whose only drawing was its press or ripple shows a moment later: a page or sheet that starts late.
    #[allow(clippy::too_many_arguments)]
    async fn after_the_press(
        &mut self,
        s: &mut Session,
        r: ActionResult,
        ripple_only: bool,
        cfg: Config,
        summary: String,
        at: Point,
        target: Option<Ref>,
    ) -> Result<ActionResult, Error> {
        let landed = |r: ActionResult| ActionResult { at: Some(at), ..r };
        // MagicOS Settings draws the button's ripple, goes quiet for longer than the quiet window, and only
        // then starts the next page (Honor X8: the ripple and `no element changed`, then the page). A
        // Simulator's button draws a press too small to count as a change, and its app may open a sheet
        // after the quiet window (D246).
        // A control that draws no press (a React Native `Pressable` without feedback) waits as long in all as one
        // that draws it: its first window ran to `expect_change`, a press's ended `quiet` after the press (D258).
        // On Android a React Native `TouchableOpacity` fades back before the first window ends, and its sheet 600 ms
        // or more after the tap was answered `no change`, 0 of 10 (D271, D296).
        let device = self.device()?;
        let simulator = device.info().id.starts_with("sim:") && device.frames_follow();
        let watches = simulator || device.info().id.starts_with("android:");
        let mut wait = if watches {
            PRESSED_LATE_WAIT
        } else {
            LATE_PAGE_WAIT
        };
        let r = if ripple_only {
            r
        } else {
            let r = self.explain(s, landed(r), at, target).await?;
            let drew_nothing = r.settled
                && !r.changed
                && r.nochange.is_none()
                && !self.drew
                && s.last
                    .as_ref()
                    .is_some_and(|l| nochange::on_a_control(l, target, at));
            let pressed = r.nochange == Some(nochange::NoChange::Pressed);
            if !watches || !(pressed || drew_nothing) {
                return Ok(r);
            }
            // A press the settle did not count ran the first window out, as a control that drew nothing does.
            if !self.drew {
                let first = cfg.expect_change.unwrap_or_default();
                wait = PRESSED_LATE_WAIT.saturating_sub(first.saturating_sub(cfg.quiet));
            }
            r
        };
        let first = Duration::from_millis(r.settle_ms.into());
        let late_from = self.now();
        let mut press = None;
        let (settled, still_changing, probe) = loop {
            let left = (late_from + wait).saturating_sub(self.now());
            if let Some(press) = press.take_if(|_| left.is_zero()) {
                break press;
            }
            let late = Config {
                expect_change: Some(left),
                ..cfg
            };
            let (st, probe, stalled) = self.settle_probing(late, self.now(), true, None).await;
            if stalled {
                return Err(self.read_interrupted(s, late_from));
            }
            match st {
                // On the API 37 emulator under load the ripple's frames came 1.3 to 2.5 s after the tap, which the app
                // logged within 80 ms, and were answered `changed` 31 of 32 (D296).
                State::Done {
                    settled,
                    changed: true,
                    still_changing,
                    ..
                } if self.drew_only_inside(s, at, target) => {
                    press = Some((settled, still_changing, probe));
                }
                State::Done {
                    settled,
                    changed: true,
                    still_changing,
                    ..
                } => {
                    let st = State::Done {
                        settled,
                        changed: true,
                        still_changing,
                        elapsed: self.now() - late_from + first,
                    };
                    self.late_content = true;
                    let r = self
                        .report(
                            s,
                            st,
                            probe,
                            summary,
                            None,
                            None,
                            None,
                            Some((late_from, cfg.timeout)),
                        )
                        .await?;
                    return self.explain(s, landed(r), at, target).await;
                }
                st => {
                    if let Some(press) = press {
                        break press;
                    }
                    let mut r = r;
                    if let State::Done { elapsed, .. } = st
                        && watches
                    {
                        r.settle_ms += elapsed.as_millis() as u32;
                        r.observation.settle_ms = r.settle_ms;
                    }
                    if !ripple_only {
                        return Ok(r);
                    }
                    let r = self.explain(s, landed(r), at, target).await?;
                    return Ok(if r.nochange == Some(nochange::NoChange::Pressed) {
                        the_press(r)
                    } else {
                        r
                    });
                }
            }
        };
        let st = State::Done {
            settled,
            changed: true,
            still_changing,
            elapsed: self.now() - late_from + first,
        };
        let r = self
            .report(
                s,
                st,
                probe,
                summary,
                None,
                None,
                None,
                Some((late_from, cfg.timeout)),
            )
            .await?;
        let r = self.explain(s, landed(r), at, target).await?;
        let drew = matches!(r.nochange, Some(nochange::NoChange::Drew { .. }));
        Ok(
            if r.changed
                && !drew
                && r.observation.kind == Kind::Diff
                && r.observation.text.is_empty()
            {
                the_press(r)
            } else {
                r
            },
        )
    }

    /// Whether everything drawn since the tap drew inside the tapped element, enough to be its press.
    fn drew_only_inside(&self, s: &Session, at: Point, target: Option<Ref>) -> bool {
        let motion = self.motion();
        s.last.as_ref().is_some_and(|rendered| {
            nochange::only_the_press(rendered, target, at, |region| {
                motion.and_then(|m| m.drawn(region))
            })
        })
    }

    async fn reason(
        &mut self,
        s: &Session,
        mut r: ActionResult,
        at: Point,
        target: Option<Ref>,
    ) -> Result<ActionResult, Error> {
        if r.nochange.is_some() {
            return Ok(r);
        }
        let reply = match (r.changed, r.observation.text.is_empty()) {
            _ if !r.settled || r.observation.kind != Kind::Diff || r.verified.is_some() => {
                return Ok(r);
            }
            (false, _) => nochange::Reply::Unchanged,
            (true, true) => nochange::Reply::Undescribed,
            (true, false) => return Ok(r),
        };
        let Some(rendered) = s.last.as_ref() else {
            return Ok(r);
        };
        let t = Instant::now();
        let tree = match self.shown() {
            Some(tree) => tree,
            None => self.device()?.tree().await?,
        };
        let tap = nochange::Tap { at, target, reply };
        let motion = self.motion().cloned();
        r.nochange = nochange::explain(&tap, rendered, &tree, |region| {
            motion.as_ref().and_then(|m| m.drawn(region))
        });
        if let Some(nochange::NoChange::Covered { by, .. }) = r.nochange
            && let Some(aimed_on) = self.aimed_on.as_ref().filter(|_| target.is_some())
        {
            let frame = |on: &Rendered| on.index_of(by).map(|i| on.elements[i].bounds);
            if frame(aimed_on) != frame(rendered) {
                r.nochange = None;
            }
        }
        self.lap("nochange", t);
        Ok(r)
    }

    /// A Simulator drops the first modified key after an app starts, a bare Shift before it notwithstanding: the
    /// select-all of a long erase then does nothing and its delete takes one character, of one or several `char`s (6
    /// of 6 first replaces after a restart, iOS 26.5, 2026-12-02). What `field` still shows of the `held` it did, once
    /// it stays shorter for two reads or [`ERASE_WAIT`] is over: `None` when it emptied or shows something else.
    async fn left_by_erase(
        &mut self,
        s: &mut Session,
        field: Ref,
        held: &str,
    ) -> Result<Option<usize>, Error> {
        let started = Instant::now();
        let mut last = None;
        loop {
            let tree = self.device()?.tree().await?;
            let now = self.build(s, &tree, None);
            let Some(i) = now.index_of(field) else {
                return Ok(None);
            };
            let value = now.elements[i].value_read().unwrap_or_default().to_string();
            if value.is_empty() || !cut_from(held, &value) {
                return Ok(None);
            }
            let stays = value != held && last.as_ref() == Some(&value);
            if stays || started.elapsed() >= ERASE_WAIT {
                return Ok(Some(value.chars().count()));
            }
            last = Some(value);
            tokio::time::sleep(TREE_STEP).await;
        }
    }

    /// Waits for `field` to take focus, or, with `aim`, for a field of a window that came up to take it. Gives back
    /// `had_focus` as kept when it still has focus after the wait, as the tap did not move focus at all.
    async fn await_focus(
        &mut self,
        s: &mut Session,
        field: Ref,
        had_focus: Option<Ref>,
        aim: Option<(&FieldWindow, Option<&str>)>,
    ) -> Result<AfterTap, Error> {
        let started = Instant::now();
        let mut kept = None;
        let mut opened = None;
        while started.elapsed() < FOCUS_WAIT {
            let now = self.fresh(s).await?;
            let there = now.index_of(field);
            let focused =
                there.is_some_and(|i| now.elements[i].state.contains(ElementState::FOCUSED));
            opened = aim
                .filter(|(window, _)| !(focused && s.refs.window_of(field) == Some(window.id)))
                .and_then(|(window, app)| self.opened_field(s, &now, window, app));
            // A key sent as soon as a window over the tapped field showed its own field focused went nowhere (API 37
            // emulator, once in 40), so while the tapped field is still listed the whole wait passes first.
            if opened.is_some() && (there.is_none() || focused) {
                break;
            }
            let waiting = match there {
                Some(_) => !focused,
                // A screen on its way in can be read before its field has focus.
                None => aim.is_some() && focused_field(&now).is_none(),
            };
            kept = had_focus.filter(|r| {
                waiting
                    && *r != field
                    && now
                        .index_of(*r)
                        .is_some_and(|i| now.elements[i].state.contains(ElementState::FOCUSED))
            });
            if !waiting {
                break;
            }
            tokio::time::sleep(FOCUS_STEP).await;
        }
        Ok(match opened {
            Some(there) => AfterTap::Opened(Box::new(there)),
            None => kept.map_or(AfterTap::Settled, AfterTap::Kept),
        })
    }

    /// A page can answer a tap on its search box by building another field and focusing that one, a few hundred ms
    /// to a few seconds later (Wikipedia, where the old field is gone and the keyboard comes up with the new one).
    /// Text pasted before that goes to the old field. Reads the screen until the same field has been focused twice
    /// in a row with the keyboard up, and returns that field as it now reads.
    pub(super) async fn follow_focus(
        &mut self,
        s: &mut Session,
        field: Option<&Element>,
    ) -> Result<Option<Element>, Error> {
        let started = Instant::now();
        let mut at = field.map(|f| f.r#ref);
        let mut held = None;
        let mut steady = 0;
        loop {
            tokio::time::sleep(TREE_STEP).await;
            let now = self.fresh(s).await?;
            let focused = now
                .elements
                .iter()
                .find(|e| e.state.contains(ElementState::FOCUSED) && e.role.is_text_entry())
                .filter(|e| now.in_web_view(e.r#ref));
            match focused {
                Some(e) if Some(e.r#ref) == at => {
                    held = Some((*e).clone());
                    steady += 1;
                }
                Some(e) => {
                    at = Some(e.r#ref);
                    held = Some((*e).clone());
                    steady = 1;
                }
                None => steady = 0,
            }
            let waited = started.elapsed();
            let keyboard = now.header.keyboard.is_some() || waited >= FOCUS_KEYBOARD_WAIT;
            if (steady >= 2 && keyboard) || waited >= FOCUS_FOLLOW_WAIT {
                return Ok(held);
            }
        }
    }

    pub(super) fn screen_size(&self) -> Size {
        self.live
            .as_ref()
            .map_or(Size { w: 0.0, h: 0.0 }, Live::screen)
    }

    /// The refusal for an element the system's gesture area covers whole: a tap there can be taken as Home, Back or
    /// the notification shade, so it says which way to scroll it clear, or, in a strip along a side that no scroll
    /// leaves, the point to tap.
    fn under_gesture_area(
        &self,
        e: &Element,
        at: Point,
        zones: &[Rect],
        hid_keyboard: bool,
    ) -> Error {
        Error::OffScreen {
            r#ref: e.r#ref,
            scroll_hint: if e.bounds.center().y > self.screen_rect().h / 2.0 {
                Direction::Down
            } else {
                Direction::Up
            },
            behind_keyboard: false,
            covered_by: Some(GESTURE_AREA.into()),
            tap_at: gesture::in_side_strip(e.bounds, at, zones).then_some(at),
            hid_keyboard,
        }
    }

    /// The system's gesture areas, read at the call's first drag or tap and kept for the rest of it (D264): the
    /// navigation state cannot usefully change within one call, and reading it costs 14 to 22 ms on an emulator.
    pub(super) async fn zones(&mut self) -> Result<Vec<Rect>, Error> {
        if let Some(zones) = &self.zones {
            return Ok(zones.clone());
        }
        let t = Instant::now();
        let zones = self.device()?.gesture_zones().await;
        self.lap("zones", t);
        self.zones = Some(zones.clone());
        Ok(zones)
    }

    /// Where the tap goes that gives `e` focus for `type --into` and `clear`: out of a system gesture area and below a
    /// top system bar, as `tap` moves (decisions D264, D833 and D851). `at` is kept where nothing of `e` is out of a
    /// gesture area: an app may still get a touch there, and a field that does not take focus is refused.
    async fn focus_point(
        &mut self,
        s: &mut Session,
        e: Option<&Element>,
        at: Point,
        hid_keyboard: bool,
    ) -> Result<Point, Error> {
        let Some(e) = e else {
            return Ok(at);
        };
        let zones = self.zones().await?;
        let at = gesture::tap_clear(e.bounds, at, &zones).unwrap_or(at);
        let at = gesture::below_top_bar(e.bounds, at, &self.device()?.system_bars());
        self.aim_past(s, e, at, hid_keyboard).await
    }

    /// Where a tap named for the view that closes a popup goes (decision D953); `None` for any other element.
    async fn beside_popup(&mut self, s: &mut Session, e: &Element) -> Result<Option<Point>, Error> {
        if !e.dismisses_a_popup() {
            return Ok(None);
        }
        let now = self.screen_for_guard(s).await?;
        Ok(now.index_of(e.r#ref).and_then(|i| now.beside_popup(i)))
    }

    /// Where a tap named for `e` and aimed at `at` goes: moved off another element that lies over it, or refused when
    /// one lies over all of it (decision D951).
    async fn aim_past(
        &mut self,
        s: &mut Session,
        e: &Element,
        at: Point,
        hid_keyboard: bool,
    ) -> Result<Point, Error> {
        let zones = self.zones().await?;
        let mut now = self.screen_for_guard(s).await?;
        let device = self.device()?;
        let mut at = at;
        let mut waited = 0;
        while waited < MESSAGE_READS
            && now
                .index_of(e.r#ref)
                .is_some_and(|i| under_a_message(&now, i, at, self.screen_size().w))
        {
            waited += 1;
            tokio::time::sleep(MESSAGE_EVERY).await;
            now = self.fresh(s).await?;
            if let Some(there) = now
                .index_of(e.r#ref)
                .map(|i| now.elements[i].bounds.center())
            {
                let was = e.bounds.center();
                at = Point {
                    x: at.x + there.x - was.x,
                    y: at.y + there.y - was.y,
                };
            }
        }
        let Some(i) = now.index_of(e.r#ref) else {
            return Ok(at);
        };
        let rivals = now.rivals(i);
        let unplaced = {
            let here: Vec<bool> = rivals
                .iter()
                .filter(|r| now.elements[r.at].bounds.contains_point(at))
                .map(|r| r.front)
                .collect();
            !here.is_empty() && !here.contains(&true)
        };
        let screen = self.screen_size();
        let hit = match unplaced && screen.w <= screen.h {
            true => {
                let t = Instant::now();
                let hit = device.hit(at).await?;
                self.lap("hit", t);
                hit
            }
            false => None,
        };
        let kept_out: Vec<Rect> = zones
            .into_iter()
            .chain(device.system_bars())
            .chain(now.header.keyboard)
            .chain(inner_controls(&now, i))
            .chain(now.covered_by(i).map(|(_, area, _)| area))
            .collect();
        match now.aim(i, at, &rivals, hit, &kept_out) {
            Aim::Here => Ok(at),
            Aim::There(p) => Ok(p),
            Aim::Covered(j) => {
                let over = &now.elements[j];
                let name = match &over.label {
                    Some(l) if l.chars().count() > COVER_NAME => format!(
                        "{}… {}",
                        l.chars().take(COVER_NAME).collect::<String>(),
                        over.role.name()
                    ),
                    Some(l) => format!("{l} {}", over.role.name()),
                    None => format!("{} @{}", over.role.name(), over.r#ref),
                };
                Err(Error::OffScreen {
                    r#ref: e.r#ref,
                    scroll_hint: match over.bounds.center().y >= screen.h / 2.0 {
                        true => Direction::Down,
                        false => Direction::Up,
                    },
                    behind_keyboard: false,
                    covered_by: Some(name),
                    tap_at: None,
                    hid_keyboard,
                })
            }
        }
    }

    /// `area` less the system's gesture areas along `direction` (decision D264), so a drag phonedriver computes
    /// inside an element goes down where the app gets it; an error when no drag fits.
    pub(super) async fn drag_room(
        &mut self,
        area: Rect,
        direction: Direction,
        margin: f32,
    ) -> Result<Rect, Error> {
        let zones = self.zones().await?;
        gesture::clear_of(area, direction, &zones, margin).ok_or(Error::Unsupported {
            op: Op::Gesture,
            reason: "the system's gesture area covers it: a drag that went down there would be Back, Home or the notification shade",
        })
    }

    pub(super) fn screen_rect(&self) -> Rect {
        let size = self.screen_size();
        Rect {
            x: 0.0,
            y: 0.0,
            w: size.w,
            h: size.h,
        }
    }

    /// Brings back a text field the agent was shown that a later screen dropped: a keyboard that opens shrinks a
    /// form's list, and the fields below it leave the tree (Contacts, run a4). Drags the list toward where the field
    /// was until exactly one field with its role and label shows, and says so for the summary.
    pub(super) async fn bring_back(
        &mut self,
        s: &mut Session,
        cfg: Config,
        gone: &Element,
        stale: Error,
    ) -> Result<(Resolved, String), Error> {
        let mut now = self.fresh(s).await?;
        let mut drags = 0u32;
        let mut direction = Direction::Down;
        loop {
            let same: Vec<Ref> = now
                .elements
                .iter()
                .filter(|e| e.role == gone.role && e.label == gone.label)
                .map(|e| e.r#ref)
                .collect();
            if let [r] = same[..] {
                let said = match drags {
                    0 => String::new(),
                    n => format!(
                        "scrolled {} {} to {}, then ",
                        direction.name(),
                        plural(n.into(), "time"),
                        quote(gone.label.as_deref().unwrap_or_default())
                    ),
                };
                return Ok((s.resolve(&Target::Ref { r#ref: r }, &now)?, said));
            }
            let view = above_keyboard(self.screen_rect(), now.header.keyboard);
            direction = if gone.bounds.center().y > view.y + view.h / 2.0 {
                Direction::Down
            } else {
                Direction::Up
            };
            let Some(list) = scroll_container(&now, direction).filter(|_| drags < BRING_BACK_DRAGS)
            else {
                return Err(stale);
            };
            let area = above_keyboard(list.bounds, now.header.keyboard);
            let area = self.drag_room(area, direction, SCROLL_MARGIN).await?;
            let drag = gesture::scroll(area, direction);
            self.still_aimed(s, &aim::path_of(&drag), None, false)
                .await?;
            drags += 1;
            now = self.scrolled(s, cfg, drag).await?.now;
        }
    }

    /// Scrolls the list a page at a time and gathers its rows, until `limit` rows, the list's end or `max` scrolls
    /// (decision D116). The end is a list that no longer scrolls that way, or two drags in a row that add no row.
    /// The list is the largest element that scrolls that way: a page whose header collapses scrolls up only, around
    /// the list that scrolls down.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn collect(
        &mut self,
        s: &mut Session,
        consent: &Consent,
        cfg: Config,
        direction: Direction,
        within: Option<Target>,
        until: Option<Target>,
        limit: u32,
        max: Option<u32>,
    ) -> Result<ActionResult, Error> {
        let mut now = self.fresh(s).await?;
        let nothing = || Error::Refused {
            detail: format!(
                "nothing on this screen scrolls {}, so there are no rows to collect; nothing was scrolled",
                direction.name()
            ),
        };
        let way = match direction {
            Direction::Up => Actions::SCROLL_UP,
            Direction::Down => Actions::SCROLL_DOWN,
            Direction::Left => Actions::SCROLL_LEFT,
            Direction::Right => Actions::SCROLL_RIGHT,
        };
        let axis = match direction {
            Direction::Up | Direction::Down => Actions::SCROLL_UP | Actions::SCROLL_DOWN,
            Direction::Left | Direction::Right => Actions::SCROLL_LEFT | Actions::SCROLL_RIGHT,
        };
        let chosen = match &within {
            Some(t) => s.resolve(t, &now)?.element.map(|e| e.r#ref),
            None => innermost_scroller(&now, way)
                .or_else(|| innermost_scroller(&now, axis))
                .map(|e| e.r#ref),
        }
        .ok_or_else(nothing)?;
        let forward = matches!(direction, Direction::Down | Direction::Right);
        let limit = limit.max(1) as usize;
        let max = max.unwrap_or(DEFAULT_SCROLLS);
        let mut all = Vec::new();
        let (mut scrolls, mut idle, mut last) = (0u32, 0u32, None);
        let (mut pulls, mut pulling, mut merged, mut ahead) = (0u32, true, None, None);
        let why = loop {
            let holder = now
                .index_of(chosen)
                .or_else(|| scroll_container(&now, direction).and_then(|e| now.index_of(e.r#ref)))
                .ok_or_else(nothing)?;
            let added = merged
                .take()
                .unwrap_or_else(|| collect::merge(&mut all, collect::rows(&now, holder), forward));
            idle = if scrolls > 0 && added == 0 {
                idle + 1
            } else {
                0
            };
            if all.len() >= limit {
                break format!("stopped at the limit of {limit}");
            }
            if let Some(until) = &until
                && matches!(s.resolve(until, &now), Ok(_) | Err(Error::Ambiguous { .. }))
            {
                break "what `until` names is in sight".to_string();
            }
            if !now.elements[holder].actions.contains(way) || idle >= 2 {
                break "the list ended".to_string();
            }
            if scrolls + pulls >= max {
                break format!("stopped after {}", plural(max.into(), "scroll"));
            }
            if crate::daemon::progress::client_gone() {
                break format!(
                    "stopped after {}: the client went away",
                    plural(scrolls.into(), "scroll")
                );
            }
            let area = above_foot(&now, holder, now.elements[holder].bounds);
            let area = above_keyboard(area, now.header.keyboard);
            let area = self
                .drag_room(area, direction, (1.0 - gesture::FLING_DISTANCE) / 2.0)
                .await?;
            let g = gesture::scroll(area, direction);
            self.guard_touch(s, consent, &g, false, Some(&now), None)
                .await?;
            scrolls += 1;
            let Scrolled { st, now: next, .. } = self.scrolled(s, cfg, g).await?;
            last = Some(st);
            let next = Box::new(next);
            let before = ahead.take();
            let skip = match pulling {
                true => {
                    let before = before.as_deref().unwrap_or(&now);
                    Box::pin(self.over_a_skip(s, consent, cfg, before, &next, chosen, direction))
                        .await?
                }
                false => Skip::No,
            };
            let mut page = |from: &Rendered| {
                from.index_of(chosen).map_or(0, |i| {
                    collect::merge(&mut all, collect::rows(from, i), forward)
                })
            };
            now = match skip {
                Skip::No => *next,
                Skip::Pager(back) => {
                    (pulls, pulling) = (pulls + 1, false);
                    merged = Some(page(&next));
                    *back
                }
                Skip::Pulled(back, bridged) => {
                    pulls += 1;
                    merged = Some(match bridged {
                        true => page(&back) + page(&next),
                        false => page(&next) + page(&back),
                    });
                    ahead = bridged.then_some(next);
                    *back
                }
            };
        };
        if forward {
            all.truncate(limit);
        } else {
            all.drain(..all.len().saturating_sub(limit));
        }
        let summary = format!(
            "collected {} in {} {}: {why}",
            plural(all.len() as u64, "row"),
            plural(scrolls.into(), "scroll"),
            direction.name()
        );
        let st = last.unwrap_or(State::Done {
            settled: false,
            changed: false,
            still_changing: None,
            elapsed: Duration::ZERO,
        });
        let mut done = self
            .report(s, st, None, summary, None, None, None, None)
            .await?;
        done.rows = all.into_iter().map(|r| r.text).collect();
        Ok(done)
    }

    /// One drag that stops under the finger, or with `until` drags until the text shows (architecture 10.1). The
    /// end of the content is two drags in a row that change nothing.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn scroll(
        &mut self,
        s: &mut Session,
        consent: &Consent,
        settle: bool,
        cfg: Config,
        direction: Direction,
        within: Option<Target>,
        until: Option<Target>,
        max: Option<u32>,
    ) -> Result<ActionResult, Error> {
        let device = self.device()?;
        let t = Instant::now();
        let mut now = self.fresh(s).await?;
        self.lap("fresh", t);
        let holder = match &within {
            Some(t) => s.resolve(t, &now)?.element,
            None => scroll_container(&now, direction).cloned(),
        };
        let area = holder.as_ref().map_or_else(
            || self.screen_rect(),
            |e| match now.index_of(e.r#ref) {
                Some(i) => above_foot(&now, i, e.bounds),
                None => e.bounds,
            },
        );
        let area = above_keyboard(area, now.header.keyboard);
        let area = self.drag_room(area, direction, SCROLL_MARGIN).await?;
        let area = super::pick::beside_wheels(
            &now,
            area,
            matches!(direction, Direction::Left | Direction::Right),
        );
        let holder = holder.map(|e| e.r#ref);
        let first = gesture::scroll(area, direction);
        let approved = self
            .guard_touch(s, consent, &first, false, Some(&now), None)
            .await?;
        let Some(until) = until else {
            let before = self.before_the_input(s, settle).await;
            let started = self.begin_action();
            self.before = before;
            self.dragged = true;
            let t = Instant::now();
            device.scroll(first).await?;
            self.lap("gesture", t);
            let summary = approved_summary(format!("scrolled {}", direction.name()), approved);
            return self
                .finish(s, settle, cfg, started, summary, None, None)
                .await;
        };
        let (quick, late) = usual_wait(cfg);
        let mut gestures = 0u32;
        let mut idle = 0u32;
        let mut moved_any = false;
        let mut last = None;
        let may_fling = frames_flow(&*device) && device.info().id.starts_with("android:");
        let mut may_position =
            max.is_none() && matches!(direction, Direction::Down | Direction::Up);
        let max = max.unwrap_or_else(|| default_scroll_limit(&until, &now, direction));
        let on_ios = !device.info().id.starts_with("android:");
        let mut cut_short = false;
        let mut sorted = true;
        let (mut pulls, mut pulling, mut ahead) = (0u32, true, None);
        let zones = self.zones().await?;
        loop {
            match s.seek(&until, &now, holder, gestures > 0) {
                Ok(found)
                    if found.element.as_ref().is_some_and(|e| {
                        gesture::tap_clear(e.bounds, found.at, &zones).is_none()
                    }) =>
                {
                    if let Some(e) = found.element.as_ref()
                        && (idle >= 2
                            || (matches!(direction, Direction::Up | Direction::Down)
                                && gesture::in_side_strip(e.bounds, found.at, &zones)))
                    {
                        return Err(self.under_gesture_area(e, found.at, &zones, false));
                    }
                }
                Ok(found) if found.covered.is_none() || idle >= 2 => {
                    let line = found.line.unwrap_or_default();
                    let summary = if gestures == 0 {
                        format!("already on screen, no scroll: {}", short(&line))
                    } else {
                        format!(
                            "scrolled {} {} to {}",
                            direction.name(),
                            plural((gestures - pulls).into(), "time"),
                            short(&line)
                        )
                    };
                    let st = match last {
                        Some(State::Done {
                            settled,
                            still_changing,
                            elapsed,
                            ..
                        }) => State::Done {
                            settled,
                            changed: true,
                            still_changing,
                            elapsed,
                        },
                        _ => State::Done {
                            settled: false,
                            changed: false,
                            still_changing: None,
                            elapsed: Duration::ZERO,
                        },
                    };
                    return self
                        .report(s, st, None, summary, None, None, None, None)
                        .await;
                }
                Ok(_) | Err(Error::NotFound { .. } | Error::StaleRef { .. }) => {}
                Err(Error::Ambiguous { query, matches }) => {
                    return Err(Error::Ambiguous {
                        query,
                        matches: matches
                            .into_iter()
                            .map(|m| match m.split_once(' ') {
                                Some((r, rest)) if r.starts_with('@') => rest.to_string(),
                                _ => m,
                            })
                            .collect(),
                    });
                }
                Err(e) => return Err(e),
            }
            let query = || match &until {
                Target::Text { text, .. }
                | Target::Id {
                    text: Some(text), ..
                } => text.clone(),
                Target::Id { id, .. } => id.clone(),
                Target::Ref { r#ref } => format!("@{}", r#ref),
                Target::Point { .. } => "the target".into(),
            };
            if idle >= 2 {
                return Err(Error::NotReached {
                    query: query(),
                    scrolls: gestures - pulls,
                    end: if moved_any {
                        ScrollEnd::Ended
                    } else {
                        ScrollEnd::Stuck
                    },
                    last: moved_any
                        .then(|| last_label(&now, area, direction))
                        .flatten(),
                });
            }
            if gestures >= max {
                return Err(Error::NotReached {
                    query: query(),
                    scrolls: gestures - pulls,
                    end: ScrollEnd::Limit,
                    last: None,
                });
            }
            if crate::daemon::progress::client_gone() {
                return Err(Error::Refused {
                    detail: format!(
                        "the client went away; stopped after {}",
                        plural((gestures - pulls).into(), "scroll")
                    ),
                });
            }
            let (dir, far) = match numbered_distance(&until, &now, direction) {
                Some((behind, rows, span)) => {
                    let dir = if behind {
                        direction.opposite()
                    } else {
                        direction
                    };
                    (dir, rows > FLING_SCREENS * span)
                }
                None => match sorted_distance(&until, &now, direction, holder).filter(|_| sorted) {
                    Some((behind, far)) if behind => (direction.opposite(), far),
                    Some((_, far)) => (direction, far),
                    None => {
                        // The name falls between two rows on screen (or the rows are not in order): from here
                        // the search goes one way, so a name the list lacks cannot send it back and forth.
                        sorted = false;
                        (direction, false)
                    }
                },
            };
            // A page on a sheet that is dragged down at its top takes the sheet along: Contacts asked whether to
            // discard the new contact. Rows that moved less than the finger did are at the top, whatever the list says.
            if dir == Direction::Up && idle < 2 && on_ios {
                let list = holder.and_then(|h| now.index_of(h));
                let above =
                    list.is_some_and(|i| now.elements[i].actions.contains(Actions::SCROLL_UP));
                if cut_short || !above {
                    idle = 2;
                    continue;
                }
            }
            // A fling moves nothing on the iOS runner, and on a Simulator its coast shows 24 rows a second where drags
            // that rest show 40 (decision D1369).
            let fling = far && may_fling;
            let g = if fling {
                gesture::fling(area, dir)
            } else {
                gesture::scroll(area, dir)
            };
            self.guard_touch(s, consent, &g, false, Some(&now), None)
                .await?;
            let finger = g.fingers.first().and_then(|f| {
                let (from, to) = (f.first()?, f.last()?);
                Some((to.at.y - from.at.y).abs())
            });
            let done = if fling {
                let started = self.begin_action();
                if may_position
                    && let Some(holder) = holder
                    && let Some((prefix, row)) = numbered_row(&until, &now, holder)
                    && let Some(tree) = self.shown()
                    && let Ok(list) = s.refs.checked_node(&now, &tree, holder)
                    && let Some(app) = tree
                        .windows
                        .iter()
                        .find(|w| w.id == list.window)
                        .and_then(|w| w.package.as_deref())
                {
                    may_position = false;
                    device.fling_to_row(g, app, list, prefix, row).await?;
                } else {
                    device.gesture(g).await?;
                }
                Scrolled {
                    st: self.settle(cfg, started).await,
                    now: self.fresh(s).await?,
                    at_the_end: false,
                }
            } else {
                self.scrolled(s, quick, g).await?
            };
            gestures += 1;
            last = Some(done.st);
            let mut next = Box::new(done.now);
            let mut moved = differs(&now, &next);
            if !moved && !fling && !done.at_the_end && idle == 0 {
                *next = self.shown_late(s, cfg, late, *next).await?;
                moved = differs(&now, &next);
            }
            cut_short = holder
                .and_then(|h| super::look::shifted(&now, &next, h, dir))
                .zip(finger)
                .is_some_and(|(by, finger)| by.abs() < finger - 2.0 * gesture::PULL_LEAD);
            idle = match (moved, done.at_the_end) {
                (true, _) => 0,
                (false, true) => idle.max(1) + 1,
                (false, false) => idle + 1,
            };
            moved_any |= moved;
            let before = ahead.take();
            let missing = match s.seek(&until, &next, holder, true) {
                Ok(found) => found.covered.is_some(),
                Err(Error::NotFound { .. } | Error::StaleRef { .. }) => true,
                Err(_) => false,
            };
            if let Some(h) = holder.filter(|_| moved && pulling && missing && !far) {
                let before = before.as_deref().unwrap_or(&now);
                match Box::pin(self.over_a_skip(s, consent, cfg, before, &next, h, dir)).await? {
                    Skip::No => {}
                    Skip::Pager(back) => {
                        (gestures, pulls, pulling, next) = (gestures + 1, pulls + 1, false, back);
                    }
                    Skip::Pulled(back, bridged) => {
                        (gestures, pulls) = (gestures + 1, pulls + 1);
                        let seen = std::mem::replace(&mut next, back);
                        ahead = bridged.then_some(seen);
                    }
                }
            }
            now = *next;
        }
    }
}

/// A reply judged against the screen its tap was aimed on, its lines told against `seen`, the one the agent has.
/// A tap that failed leaves the agent with `seen`.
fn since(
    s: &mut Session,
    seen: Rendered,
    done: Result<ActionResult, Error>,
) -> Result<ActionResult, Error> {
    let mut r = match done {
        Ok(r) => r,
        Err(e) => {
            s.set_last(Some(seen));
            return Err(e);
        }
    };
    if let Some(now) = s.last.as_ref().filter(|_| r.observation.kind == Kind::Diff) {
        if r.changed
            && r.observation.text.is_empty()
            && r.verified.is_none()
            && r.nochange.is_none()
        {
            r.nochange = Some(nochange::NoChange::Unlisted);
        }
        (r.observation.kind, r.observation.text) = match diff(&seen, now) {
            DiffOrFull::Full => (
                Kind::Full,
                now.text(&Filters::default()).unwrap_or_default(),
            ),
            changes => (Kind::Diff, changes.text(now)),
        };
    }
    Ok(r)
}

struct Launched<'a> {
    app: &'a App,
    at: Instant,
    /// A shortcut was started while the app was in front.
    shortcut_started: bool,
}

impl Actor {
    /// After a launch's settle: whether the app it found in front has left it since, and if so what the reply adds.
    async fn left_front(
        &mut self,
        device: &dyn Device,
        launch: &Launched<'_>,
        screen: Size,
        empty_counts: bool,
        crash_shown: bool,
    ) -> Result<Option<(String, Option<String>)>, Error> {
        let found = launch.app;
        let t = Instant::now();
        let front = device.foreground().await?;
        self.lap("foreground", t);
        let gone = elsewhere(device, &found.id, &front, empty_counts).await;
        if !crash_shown && (!gone || names_app(&device.tree().await?, screen, &found.name)) {
            return Ok(None);
        }
        Ok(Some(not_in_front(device, launch, &front, screen).await))
    }
}

/// Whether `front` says `app` is not in front: another app is, and not on a screen `app` opened in its own task, as
/// Settings' search is another package's (decision D979). With nothing in front, `empty_counts` decides.
async fn elsewhere(
    device: &dyn Device,
    app: &AppId,
    front: &Option<AppId>,
    empty_counts: bool,
) -> bool {
    match front {
        Some(f) => f != app && !device.shows_within(app, f).await.unwrap_or(false),
        None => empty_counts,
    }
}

fn names_app(tree: &RawTree, screen: Size, name: &str) -> bool {
    phonedriver_core::alert::find(tree, screen)
        .iter()
        .any(|(_, a)| !a.crash && a.title.as_deref().is_some_and(|t| t.contains(name)))
}

/// Whether the wait for this reply ended because Android declared the app unanswering.
pub(super) fn unanswering(r: &ActionResult) -> bool {
    r.crashed
        .as_ref()
        .is_some_and(|c| c.not_responding && !c.earlier)
}

/// Android's own dialog for an app that crashed names the app as a prompt of the app's does; it says the app is gone.
fn crash_named(tree: &RawTree, screen: Size, name: &str) -> bool {
    phonedriver_core::alert::find(tree, screen)
        .iter()
        .any(|(_, a)| a.crash && a.title.as_deref().is_some_and(|t| t.contains(name)))
}

/// What a launch adds when the app it launched is not in front: that it crashed at start, with its crash log, or which
/// app is in front instead.
async fn not_in_front(
    device: &dyn Device,
    launch: &Launched<'_>,
    front: &Option<AppId>,
    screen: Size,
) -> (String, Option<String>) {
    let Launched {
        app: found,
        at: started_launch,
        shortcut_started,
    } = *launch;
    let asked = LogRequest {
        app: found.id.clone(),
        since: started_launch.elapsed() + CRASH_MARGIN,
        crashes: true,
    };
    let mut crashed = device.logs(&asked).await.ok().and_then(|r| r.crash);
    let mut looks = 0;
    if crashed.is_none() && device.info().id.starts_with("sim:") {
        match exit_of(device, &found.id.0, started_launch.elapsed() + CRASH_MARGIN).await {
            Some(AppExit::Crashed(signal)) => crashed = Some(only_the_signal(&signal)),
            Some(AppExit::Alive | AppExit::Stopped | AppExit::Ended) => {}
            None => looks = SIMULATOR_CRASH_LOOKS,
        }
    }
    // Observed on the iOS 26.5 Simulator: macOS wrote the crash report a moment after the launch had waited out its
    // 11 s, and 1 of 2 replies said `still starting` for an app that had crashed.
    for _ in 0..looks {
        tokio::time::sleep(SIMULATOR_CRASH_LOOK_EVERY).await;
        crashed = device.logs(&asked).await.ok().and_then(|r| r.crash);
        if crashed.is_some() {
            break;
        }
    }
    let alert = match crashed {
        Some(_) => None,
        None => device.tree().await.ok().and_then(|tree| {
            phonedriver_core::alert::find(&tree, screen)
                .into_iter()
                .find(|(_, a)| !a.crash)
                .map(|(_, a)| a.title)
        }),
    };
    let but = match &crashed {
        Some(what) if device.info().id.starts_with("sim:") => {
            format!(", but {} crashed at start: {what}", found.name)
        }
        Some(_) => format!(
            ", but {} crashed at start (`logs {}` prints its last lines)",
            found.name, found.id.0
        ),
        None => match &alert {
            Some(title) => format!(
                ", but an alert is in front{} and {} is not: answer it first; `snapshot` shows what is behind it",
                title
                    .as_deref()
                    .map_or(String::new(), |t| format!(" (\"{t}\")")),
                found.name
            ),
            None if shortcut_started && front.is_some() => format!(
                ", and {} is in front",
                front.as_ref().map_or("", |f| f.0.as_str())
            ),
            None => format!(
                ", but {} is not in front after {} s ({} is): it is still starting, or it quit at start; `snapshot` shows which",
                found.name,
                started_launch.elapsed().as_secs(),
                front.as_ref().map_or("nothing", |f| f.0.as_str())
            ),
        },
    };
    (but, crashed)
}

fn launch_follows(device: &dyn Device) -> bool {
    let id = &device.info().id;
    (id.starts_with("sim:") || id.starts_with("android:emulator-")) && device.frames_follow()
}

/// Where a tap puts the caret after a field's text: 4 points inside its right edge, or 4 points left of where the
/// first element drawn in the field's right half takes touches. On iOS a control takes them 22 points out from its
/// center (Apple's 44-point target), past what it draws: Settings' search on iOS 27 draws Dictate 17 points wide at
/// its right edge, and taps 11 points right of it and 4 points left of it started dictation (decision D262).
fn end_of_text(field: &Element, now: Option<&Rendered>) -> f32 {
    let middle = field.bounds.center().x;
    now.into_iter()
        .flat_map(|n| &n.elements)
        .filter(|e| {
            e.r#ref != field.r#ref && e.bounds.x > middle && field.bounds.contains(e.bounds)
        })
        .map(|e| e.bounds.x.min(e.bounds.center().x - 22.0))
        .fold(field.bounds.x + field.bounds.w, f32::min)
        - 4.0
}

/// Where the first finger of `g` went down and came up.
fn ends_of(g: &Gesture) -> Vec<Point> {
    g.fingers
        .first()
        .and_then(|f| Some(vec![f.first()?.at, f.last()?.at]))
        .unwrap_or_default()
}

/// How long a launch waits between two reads. Android answers a read in 7 to 27 ms (API 37 emulator).
fn launch_step(device: &dyn Device) -> Duration {
    match device.info().id.starts_with("android:") {
        true => Duration::from_millis(20),
        false => TREE_STEP,
    }
}

async fn until_app_lists(
    device: &dyn Device,
    screen: Size,
    app: &AppId,
    wait: Duration,
) -> Result<(), Error> {
    let started = Instant::now();
    loop {
        let tree = device.tree().await?;
        if app_lists(&tree, screen, app) || started.elapsed() >= wait {
            return Ok(());
        }
        tokio::time::sleep(launch_step(device)).await;
    }
}

fn app_lists(tree: &RawTree, screen: Size, app: &AppId) -> bool {
    let own = tree.nodes.iter().any(|n| {
        n.flags.contains(NodeFlags::VISIBLE_TO_USER)
            && (n.label.is_some() || n.value.is_some() || n.actions.contains(Actions::TAP))
            && tree.windows.iter().any(|w| {
                w.id == n.window
                    && w.kind == "application"
                    && w.package.as_deref() == Some(app.0.as_str())
            })
    });
    own || !phonedriver_core::alert::find(tree, screen).is_empty()
}

async fn app_content(
    device: &dyn Device,
    screen: Size,
    leaving: Option<&AppId>,
    bound: Duration,
) -> Result<Option<(RawTree, Instant)>, Error> {
    // Observed on API 26 and 37: input sent as soon as the screen is on and unlocked is rejected
    // by the dispatcher until a window has input focus again, and on API 26 the tree lists only
    // system windows, then part of the app, until the app's window is back. A cold-started Settings
    // on API 37 likewise reports an empty tree for a second after its first frame.
    let started = Instant::now();
    let mut last_len = 0;
    let mut equal_reads = 0;
    // Observed on the iOS Simulator: Settings adds a Toolbar group 300 ms to 1 s after its first frame, which
    // made the first refs stale at once, so a polled device must read the same count three times in a row. A
    // device with frames settles on them after this wait and reads again until two reads agree, so one read that
    // shows the app is enough here; a second matching read cost about 200 ms per launch on the emulator.
    // A reply from the content holds its first screen still by itself (decision D1377).
    let needed = if frames_flow(device) || device.tree_leads() {
        0
    } else {
        3
    };
    while started.elapsed() < bound {
        let read_at = Instant::now();
        let tree = device.tree().await?;
        equal_reads = if tree.nodes.len() == last_len {
            equal_reads + 1
        } else {
            0
        };
        let stable = equal_reads >= needed;
        let page_pending = tree
            .nodes
            .iter()
            .enumerate()
            .any(|(i, n)| n.role == Role::WebView && tree.children(i).next().is_none());
        last_len = tree.nodes.len();
        // Observed on the API 37 emulator: for about a second after a cold launch, Chrome's first-run screen had
        // its texts and buttons in the tree but not yet visible, and the launch reply listed only an empty pager.
        let app_is_back = tree.nodes.iter().any(|n| {
            n.flags.contains(NodeFlags::VISIBLE_TO_USER)
                && (n.label.is_some()
                    || n.value.is_some()
                    || n.actions.contains(Actions::TAP)
                    || n.role == Role::ProgressIndicator)
                && tree.windows.iter().any(|w| {
                    w.id == n.window
                        && w.kind == "application"
                        && (started.elapsed() > LEAVE_WAIT
                            || leaving.is_none_or(|l| w.package.as_deref() != Some(l.0.as_str())))
                })
        });
        // Observed on the iOS 26.5 Simulator: Maps asked for the location at start, and SpringBoard, the app
        // in front before the launch, held the prompt in front of it, so nothing new came to the front.
        let alert_up = !phonedriver_core::alert::find(&tree, screen).is_empty();
        if (app_is_back || alert_up)
            && stable
            && !page_pending
            && device.screen_state().await?.focused
        {
            return Ok(Some((tree, read_at)));
        }
        tokio::time::sleep(launch_step(device)).await;
    }
    Ok(None)
}

/// Waits up to `LAUNCH_DRAW_WAIT` for an application window of another app than `before` with something visible to
/// read or tap, or for the log to say that `opening` crashed.
async fn app_window_drawn(
    device: &dyn Device,
    before: &AppId,
    opening: &AppId,
    opened_at: Instant,
) -> Result<Drawn, Error> {
    let started = Instant::now();
    // A Simulator's crash report is written seconds after the crash (D393), and a read of it is slow.
    let id = &device.info().id;
    let logs_name_it = !id.starts_with("sim:") && !id.starts_with("ios:");
    let mut read_at: Option<Instant> = None;
    loop {
        let tree = device.tree().await?;
        let drawn = tree.nodes.iter().any(|n| {
            n.flags.contains(NodeFlags::VISIBLE_TO_USER)
                && (n.label.is_some() || n.value.is_some() || n.actions.contains(Actions::TAP))
                && tree.windows.iter().any(|w| {
                    w.id == n.window
                        && w.kind == "application"
                        && w.package.as_deref() != Some(before.0.as_str())
                })
        });
        if drawn {
            return Ok(Drawn::Yes);
        }
        if logs_name_it && read_at.is_none_or(|at| at.elapsed() >= CRASH_LOOK_EVERY) {
            read_at = Some(Instant::now());
            let asked = LogRequest {
                app: opening.clone(),
                since: opened_at.elapsed(),
                crashes: true,
            };
            if device.logs(&asked).await.is_ok_and(|r| r.crash.is_some()) {
                return Ok(Drawn::Crashed);
            }
        }
        if started.elapsed() >= LAUNCH_DRAW_WAIT {
            return Ok(Drawn::NotYet);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// What a wait for the app that took a link ended on.
#[derive(PartialEq)]
enum Drawn {
    Yes,
    Crashed,
    NotYet,
}

/// How often the log is asked, while that app draws nothing, whether it crashed (decision D912).
const CRASH_LOOK_EVERY: Duration = Duration::from_secs(1);

/// Whether a difference lists the tapped control itself as changed or gone: the app took the touch, whatever the
/// frames drew. A tap that was dropped leaves its control as it was (D530).
fn the_control_changed(diff: &str, tapped: Ref) -> bool {
    diff.lines().any(|l| {
        l.strip_prefix("~ @")
            .or_else(|| l.strip_prefix("- @"))
            .is_some_and(|rest| {
                rest.strip_prefix(&tapped.to_string())
                    .is_some_and(|after| after.is_empty() || after.starts_with(' '))
            })
    })
}

/// A reply whose only drawing was the press: no change.
fn the_press(mut r: ActionResult) -> ActionResult {
    r.changed = false;
    r.observation.changed = false;
    r.nochange = Some(nochange::NoChange::Pressed);
    r
}
/// Whether `value` is `held` with one stretch of it taken out, or nothing.
fn cut_from(held: &str, value: &str) -> bool {
    let (held, value): (Vec<char>, Vec<char>) = (held.chars().collect(), value.chars().collect());
    let ahead = held.iter().zip(&value).take_while(|(a, b)| a == b).count();
    let behind = held
        .iter()
        .rev()
        .zip(value.iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    value.len() <= held.len() && ahead + behind >= value.len()
}

fn web_keyboard(now: &Rendered) -> bool {
    now.header.keyboard.is_some() && now.elements.iter().any(|e| e.role == Role::WebView)
}

/// Chromium scrolls a focused field that is not wholly in view back into it when the focus leaves, between a tap's
/// touch and its release, so the click lands elsewhere (decision D1560). It does so too when the keyboard goes.
fn scrolls_back_on_tap(now: &Rendered, e: &Element, under_keyboard: bool) -> bool {
    if now.header.keyboard.is_none() || e.role.is_text_entry() && !under_keyboard {
        return false;
    }
    let Some(web) = now.index_of(e.r#ref).and_then(|i| {
        now.ancestors(i)
            .find(|&a| now.elements[a].role == Role::WebView)
    }) else {
        return false;
    };
    let web = now.elements[web].bounds;
    under_keyboard
        || !now.elements.iter().any(|f| {
            f.role.is_text_entry()
                && f.state.contains(ElementState::FOCUSED)
                && f.bounds.y > web.y + 1.0
                && f.bounds.y + f.bounds.h < web.y + web.h - 1.0
        })
}
