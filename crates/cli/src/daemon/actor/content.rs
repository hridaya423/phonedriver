//! The reply made from the screen's content: the tree is read from the moment the input was sent, and the reply
//! goes out once it has changed and then held still (decisions D1356, D1368).

use phonedriver_core::raw::{NodeFlags, RawNode};

use super::*;

/// How long a changed screen holds still before it is the reply's, with the windows it had.
const HELD: Duration = Duration::from_millis(50);
/// The same for a screen whose windows changed: a page adds its last rows after its first.
const HELD_NEW: Duration = Duration::from_millis(100);
/// The same for an iOS page that slides in: it is whole from the first or second read that has any of it, and XCTest
/// takes 65 to 80 ms for a read meanwhile (decision D1374).
const HELD_SLIDING: Duration = Duration::from_millis(75);
/// The same for the first page of an iOS app: Contacts lists a card's `Message` and `Mail` 130 to 150 ms after the
/// rest of the card (iOS 26.5, 4 of 4 launches).
const HELD_LAUNCHED: Duration = Duration::from_millis(250);
/// How long after an iOS page has slid in the toolbar of the page it covers may still be listed (decision D1392).
const BAR_LEAVES: Duration = Duration::from_millis(400);
/// Between the end of one read and the start of the next.
const PAUSE: Duration = Duration::from_millis(10);
/// The same while something on it says it is loading. Settings' `Internet` lists its whole page 1.3 s after the tap
/// and shows a scanning bar for as long as it is open (API 37 emulator); its `Loading…` page stood for 0.8 s.
const HELD_LOADING: Duration = Duration::from_secs(1);
/// The same while the page that a new one fades in over is still listed. Compose shows both for up to
/// 0.7 s and nothing in the tree moves meanwhile (a tab of OpenOdo, Android 14).
const HELD_FADING: Duration = Duration::from_secs(1);
/// How long content that keeps changing or loading is followed from its first change before the settle on frames
/// takes over. An app busy with its next page keeps the first read of it waiting, 1.1 s on a loaded emulator.
const FOLLOWED: Duration = Duration::from_millis(1500);
/// How long a field that has just taken focus is given to bring its keyboard, and a leaving keyboard to go. The
/// keyboard's window came 324 ms after a tap on Clock's `Add city` whose page was whole at 160 ms (API 37 emulator).
const KEYBOARD: Duration = Duration::from_millis(600);

/// How long a drag is given to move a row before the settle on frames takes over.
const DRAG_SHOWS: Duration = Duration::from_millis(250);

/// Android stretches a list a drag took past its end, and a touch made while the stretch goes back stops it and is no
/// tap (Contacts, API 34: 10 of 10 taps on `More fields` after the scroll to it, decision D1515). It draws until it is
/// gone, so the screen having drawn nothing for this long says so.
const DRAWN_OUT: Duration = Duration::from_millis(100);
/// The longest the stretch is waited for, on a screen where something else draws on.
const STRETCHED: Duration = Duration::from_millis(600);

/// How old the read a tap was aimed on may be and still be the screen before it. A read took 50 to 80 ms on an Honor X8.
const JUST_READ: Duration = Duration::from_millis(150);
/// A large change this long after the last input, with none of ours to answer for it, is the screen's own.
const OURS: Duration = Duration::from_secs(1);
/// The same after a reply, on a device that is asked for its pictures: it is not asked while a call reads the tree, so
/// the first picture after the call shows what the action did as a change of the screen's own (decision D1377).
const OURS_AFTER: Duration = Duration::from_millis(800);
/// How long a screen has shown no change of its own before one that follows an input is taken for its answer.
const STILL_FOR: Duration = Duration::from_millis(1500);

/// What a drag along a list left.
pub(super) struct Scrolled {
    pub st: State,
    pub now: Rendered,
    pub at_the_end: bool,
}

impl Actor {
    /// The screen before an input, for `content` to tell a change by. Nothing for a device or a screen whose tree
    /// cannot say when the app has answered: one that moves by itself, or a web page.
    pub(super) async fn before_the_input(&mut self, s: &Session, settle: bool) -> Option<RawTree> {
        if !settle || self.moves_by_itself() {
            return None;
        }
        s.last.as_ref()?;
        let device = self.device().ok().filter(|d| d.tree_leads())?;
        let tree = match self.just_read() {
            Some(tree) => tree,
            None => device.tree().await.ok()?,
        };
        (whole(&tree) && !paged(&tree)).then_some(tree)
    }

    /// The read this call aimed on, when it is recent enough to be the screen the input goes to.
    fn just_read(&self) -> Option<RawTree> {
        let seen = self.front_seen.lock().unwrap_or_else(|e| e.into_inner());
        seen.as_ref()
            .filter(|seen| seen.read_since(self.now().saturating_sub(JUST_READ)))
            .and_then(|seen| seen.held(self.windows_heard))
            .cloned()
    }

    fn moves_by_itself(&self) -> bool {
        self.moved_idle_at.is_some_and(|t| {
            let ours = self
                .action_began
                .is_some_and(|began| t < self.now().saturating_sub(began.elapsed()) + OURS);
            let ours = ours
                || self.device().is_ok_and(|d| !frames_flow(&*d))
                    && self.answered.is_some_and(|sent| t < sent + OURS_AFTER);
            !ours && self.now().saturating_sub(t) < STILL_FOR
        })
    }

    pub(super) async fn content(
        &mut self,
        s: &mut Session,
        before: &RawTree,
        next: Option<&crate::wire::Next>,
        verify: Option<&Verify>,
        cfg: Config,
        started: Duration,
    ) -> Option<(State, Probe)> {
        let device = self.device().ok()?;
        // A `type` gives its settle 150 ms for the first change, and one read of an iPhone takes 100.
        let first = match verify {
            Some(_) => CONTENT_HELD,
            None => cfg.expect_change.unwrap_or_default(),
        };
        let mut held = self.launched_on.take();
        let launched = held.is_some();
        let from = self.now();
        let mut changed: Option<Duration> = None;
        let dragged = std::mem::take(&mut self.dragged);
        let mut going = false;
        let mut arrived_at: Option<Duration> = None;
        let ios = !device.info().id.starts_with("android:");
        let screen = self.screen_size();
        loop {
            let (at, heard) = (self.now(), self.windows_heard);
            let read = self.watching(device.tree()).await.ok()?;
            // A page that slides in has its whole content from the first read that has any of it (decision D1362).
            let rest = read.at_rest(screen);
            let moving = read.moving_in(screen);
            // UIKit gives a page its touches while it slides in: 48 of 48 landed (iOS 26.5, decision D1368).
            let away = moving && !ios;
            let mut tree = rest.unwrap_or(read);
            let leaving = ios && drop_left_back_button(before, &mut tree);
            if tree.arriving {
                arrived_at = Some(at);
            }
            let lately = arrived_at.is_some_and(|then| at.saturating_sub(then) < BAR_LEAVES);
            let old_bar = ios && (lately || going) && old_bar_stays(before, &mut tree, &mut going);
            let mut pause = PAUSE;
            let spent = self.now().saturating_sub(from);
            let followed = if tree.loading() {
                LOADING_WAIT
            } else {
                FOLLOWED
            };
            let same = tree.agrees(before);
            if !same {
                changed.get_or_insert(self.now());
            }
            let since_change = changed.map_or(Duration::ZERO, |at| self.now().saturating_sub(at));
            if spent >= cfg.timeout || since_change >= followed || !whole(&tree) || paged(&tree) {
                return None;
            }
            let bounced = dragged && same && changed.is_some();
            // A phone's home screen is in front once the app has left it, with every icon where it stays (3 of 3 on an
            // iPhone 13 Pro Max, iOS 27.0.1, decision D1388).
            let front = |t: &RawTree| t.windows.first().and_then(|w| w.package.clone());
            let home = !frames_flow(&*device)
                && front(&tree).as_deref() == Some(SPRINGBOARD)
                && front(before).as_deref() != Some(SPRINGBOARD);
            // A page iOS goes back to is where it stays from the first read, so once it has all the agent saw of it
            // there is nothing to wait for (decision D1392).
            let seen = (ios && !same).then(|| self.rendered(s, &tree, None));
            let back = seen.and_then(|now| s.back_without(&now));
            if home && held.is_none() || back == Some(0) {
                held = Some((tree.clone(), Duration::ZERO, heard));
            }
            if same && !bounced {
                // Pixels that changed and went quiet, or no change at all, are the settle's to judge.
                if spent >= first || verify.is_none() && self.drew_and_went_quiet(cfg) {
                    return None;
                }
                held = None;
            } else if let Some((_, since, heard)) = held.as_ref().filter(|(t, ..)| match ios {
                true => at_rest_or_nearly(t, &tree),
                false => t.agrees(&tree),
            }) {
                let hold = if tree.loading() {
                    HELD_LOADING
                } else if !ios && fading(before, &tree) {
                    HELD_FADING
                } else if launched && ios {
                    HELD_LAUNCHED
                } else if same_windows(before, &tree) && !moving {
                    HELD
                } else if tree.arriving && ios {
                    HELD_SLIDING
                } else {
                    HELD_NEW
                };
                let keyboard = keyboard_due(before, &tree) && spent < KEYBOARD;
                let stood = at.saturating_sub(*since);
                pause = hold.saturating_sub(stood).clamp(PAUSE, HELD_NEW);
                if stood >= hold
                    && !keyboard
                    && !old_bar
                    && !(away && next.is_some())
                    && !(dragged && self.stretched(before, &tree, from))
                {
                    let heard = *heard;
                    let now = self.rendered(s, &tree, None);
                    let diff = s.last.as_ref().map(|prev| diff(prev, &now));
                    let shows = !matches!(&diff, Some(DiffOrFull::Diff(c)) if c.is_empty());
                    let arrived = !matches!(diff, Some(DiffOrFull::Diff(_)));
                    let to_next = next.is_some_and(|next| {
                        self.place(s, next, &tree).is_some_and(|(_, holds)| holds)
                    });
                    // Typed text is answered for once its field shows it (decision D1381).
                    let typed = verify.is_none_or(|v| v.check(&now, false) == Verdict::Landed);
                    // A phone's pictures are polled, so the settle on them says nothing more of a target this page at
                    // rest does not list, and the search for it reads the page again (decision D1393).
                    let not_here = next.is_some() && !to_next && !frames_flow(&*device);
                    let short = next.is_some() && !to_next && !not_here || !typed;
                    if short && at.saturating_sub(*since) >= CONTENT_HELD {
                        return None;
                    }
                    if next.is_none() && shows && arrived && bare(&now) {
                        return None;
                    }
                    let filling = leaving && back.is_some_and(|lacks| lacks > 0);
                    if typed
                        && !filling
                        && (bounced || shows && (to_next || not_here || next.is_none()))
                    {
                        let st = State::Done {
                            settled: true,
                            changed: true,
                            still_changing: None,
                            elapsed: self.now().saturating_sub(started),
                        };
                        let probe = Probe {
                            ready: to_next || tree.loading(),
                            tree,
                            at,
                            heard,
                            stable: true,
                        };
                        self.replied_early = (!ios && (moving || arrived)).then(|| self.now());
                        return Some((st, probe));
                    }
                }
            } else {
                held = Some((tree, at, heard));
            }
            self.watching(tokio::time::sleep(pause)).await;
        }
    }

    /// Plays a drag that rests before it lifts, then reads the screen it left.
    pub(super) async fn scrolled(
        &mut self,
        s: &mut Session,
        cfg: Config,
        drag: Gesture,
    ) -> Result<Scrolled, Error> {
        let device = self.device()?;
        let before = self.before_the_input(s, true).await;
        let started = self.begin_action();
        self.watching(device.scroll(drag)).await?;
        let (st, at_the_end, read) = self.after_the_drag(before.as_ref(), cfg, started).await;
        let now = match read {
            Some((tree, heard)) => self.aimable(s, tree, heard).await?,
            None => self.fresh(s).await?,
        };
        Ok(Scrolled {
            st,
            now,
            at_the_end,
        })
    }

    /// Waits until what a drag moved holds still, and says whether it came back to where it was, as an iOS list does
    /// at its end. A list that rests under the finger is where it stays from the lift on (decision D1369), so its rows
    /// say so before the pixels do. A screen the drag never moved is the settle's to judge.
    pub(super) async fn after_the_drag(
        &mut self,
        before: Option<&RawTree>,
        cfg: Config,
        started: Duration,
    ) -> (State, bool, Option<(RawTree, u64)>) {
        if let (Some(before), Ok(device)) = (before, self.device()) {
            let from = self.now();
            let mut held: Option<(RawTree, Duration)> = None;
            let mut moved = false;
            let ios = !device.info().id.starts_with("android:");
            loop {
                let (at, heard) = (self.now(), self.windows_heard);
                let spent = at.saturating_sub(from);
                let Ok(tree) = self.watching(device.tree()).await else {
                    break;
                };
                let same = tree.agrees(before);
                moved |= !same;
                if !whole(&tree)
                    || paged(&tree)
                    || tree.loading()
                    || spent >= if moved { FOLLOWED } else { DRAG_SHOWS }
                {
                    break;
                }
                let still = |t: &RawTree| t.agrees_within(&tree, |_| if ios { EASES } else { 1.0 });
                match held.as_ref().filter(|(t, _)| still(t)) {
                    Some((_, since))
                        if moved
                            && at.saturating_sub(*since) >= HELD
                            && !self.stretched(before, &tree, from) =>
                    {
                        let st = State::Done {
                            settled: true,
                            changed: true,
                            still_changing: None,
                            elapsed: self.now().saturating_sub(started),
                        };
                        let read = (!super::observe::keyboard_up(&tree)).then_some((tree, heard));
                        return (st, same, read);
                    }
                    Some(_) => {}
                    None => held = Some((tree, at)),
                }
                self.watching(tokio::time::sleep(PAUSE)).await;
            }
        }
        (self.settle(cfg, started).await, false, None)
    }

    /// Whether the list a drag brought to its end, as it says by scrolling one way no longer, may still be stretched.
    /// `lifted` is when the finger left it.
    fn stretched(&self, before: &RawTree, now: &RawTree, lifted: Duration) -> bool {
        let Some(device) = self
            .device()
            .ok()
            .filter(|d| d.info().id.starts_with("android:"))
        else {
            return false;
        };
        let can = |t: &RawTree, way| t.nodes.iter().any(|n| n.actions.contains(way));
        let ended = [
            Actions::SCROLL_UP,
            Actions::SCROLL_DOWN,
            Actions::SCROLL_LEFT,
            Actions::SCROLL_RIGHT,
        ]
        .into_iter()
        .any(|way| can(before, way) && !can(now, way));
        if !ended || self.now().saturating_sub(lifted) >= STRETCHED {
            return false;
        }
        let drew = self.during.iter().rev().find(|(_, input)| {
            matches!(input, Input::Frame { changed_area_pt2, .. } if *changed_area_pt2 > 0.0)
        });
        !frames_flow(&*device)
            || drew.is_some_and(|(at, _)| self.now().saturating_sub(*at) < DRAWN_OUT)
    }

    fn drew_and_went_quiet(&self, cfg: Config) -> bool {
        let drew = self.during.iter().rev().find(|(_, input)| match input {
            Input::WindowChanged => true,
            Input::Frame {
                changed_area_pt2, ..
            } => *changed_area_pt2 > cfg.first_change_area,
        });
        drew.is_some_and(|(at, _)| self.now().saturating_sub(*at) >= cfg.quiet)
    }
}

/// How far iOS 26 stretches a toolbar's edges while the page it belongs to comes or leaves: 8 points at most in
/// Settings and Contacts.
const BAR_STRETCH: f32 = 12.0;

/// How far a list that eases to its rest moves between two reads by the time an agent has nothing left to wait for: one
/// pulled past its top took 0.5 s to its place and 0.2 s more for the last 6 points (Settings, iOS 26.5).
const EASES: f32 = 4.0;

/// The same content in the same places, or within what the end of an iOS ease still moves it; a toolbar that iOS 26 is
/// stretching into its shape may be further off. Views that say nothing and do nothing are left out, as a reply leaves
/// them out: a page of Settings that stood still from its first read went on dropping and moving them for 0.7 s
/// (iPhone 13 Pro Max, iOS 27.0.1, decision D1377).
pub(super) fn at_rest_or_nearly(a: &RawTree, b: &RawTree) -> bool {
    fn told(tree: &RawTree) -> Vec<(&RawNode, f32)> {
        let bottom = bottom_of(tree);
        let mut bar = vec![false; tree.nodes.len()];
        let mut told = Vec::new();
        for (i, n) in tree.nodes.iter().enumerate() {
            let is_bar = n.class.ends_with("Toolbar");
            bar[i] = is_bar || n.parent.is_some_and(|p| bar[p]);
            let says = n.label.is_some() || n.value.is_some() || n.hint.is_some();
            if is_bar || !says && n.actions.is_empty() && !n.flags.contains(NodeFlags::FOCUSED) {
                continue;
            }
            let by = match bar[i] || n.label.is_none() || n.bounds.y >= bottom - BAR_ZONE {
                true => BAR_STRETCH,
                false => EASES,
            };
            told.push((n, by));
        }
        told
    }
    let (a, b) = (told(a), told(b));
    a.len() == b.len()
        && a.iter().zip(&b).all(|((a, by), (b, _))| {
            let near = |a: f32, b: f32| (a - b).abs() <= *by;
            near(a.bounds.x, b.bounds.x)
                && near(a.bounds.y, b.bounds.y)
                && near(a.bounds.w, b.bounds.w)
                && near(a.bounds.h, b.bounds.h)
                && a.says_the_same(b)
        })
}

/// How far up from the bottom of the screen iOS 26 floats a page's toolbar.
const BAR_ZONE: f32 = 100.0;

/// While a page slides in, the toolbar of the page it covers is still listed (iOS 26.5, decision D1374): first as it
/// was, then stretched, then empty. What of it has begun to go is taken out of `tree`, and `going` remembers that for
/// the reads after. True while a part is as it was, or a bar is empty that has not been seen to go: that may be the
/// new page's own.
fn old_bar_stays(before: &RawTree, tree: &mut RawTree, going: &mut bool) -> bool {
    let bottom = bottom_of(tree);
    let near = |a: &Rect, b: &Rect, by: f32| {
        (a.x - b.x).abs() <= by
            && (a.y - b.y).abs() <= by
            && (a.x + a.w - b.x - b.w).abs() <= by
            && (a.y + a.h - b.y - b.h).abs() <= by
    };
    let mut in_tabs = vec![false; tree.nodes.len()];
    let mut named = vec![false; tree.nodes.len()];
    let mut stays = false;
    let mut gone = Vec::new();
    for (i, n) in tree.nodes.iter().enumerate() {
        in_tabs[i] = n.class.ends_with("TabBar") || n.parent.is_some_and(|p| in_tabs[p]);
        let Some(label) = n.label.as_ref().filter(|_| !in_tabs[i]) else {
            continue;
        };
        if n.bounds.y < bottom - BAR_ZONE || n.class.ends_with("Toolbar") {
            continue;
        }
        let was = |by: f32| {
            before.nodes.iter().any(|b| {
                b.class == n.class
                    && b.label.as_ref() == Some(label)
                    && near(&n.bounds, &b.bounds, by)
            })
        };
        if was(0.5) {
            stays = true;
            named[i] = true;
        } else if was(BAR_STRETCH) {
            *going = true;
            gone.push(i);
        } else {
            named[i] = true;
        }
    }
    // An app busy with its next page answers the first read once the bar has emptied already (Settings, 430 ms).
    let floats = |t: &RawTree| {
        t.nodes
            .iter()
            .any(|n| n.class.ends_with("SearchField") && n.bounds.y >= bottom - BAR_ZONE)
    };
    *going |= floats(before) && !floats(tree);
    for i in (1..tree.nodes.len()).rev() {
        if let (true, Some(p)) = (named[i], tree.nodes[i].parent) {
            named[p] = true;
        }
    }
    for (i, n) in tree.nodes.iter().enumerate() {
        if n.class.ends_with("Toolbar") && n.bounds.y >= bottom - BAR_ZONE && !named[i] {
            match going {
                true => gone.push(i),
                false => stays = true,
            }
        }
    }
    if !gone.is_empty() {
        tree.remove(&gone);
    }
    stays
}

fn bottom_of(tree: &RawTree) -> f32 {
    tree.windows
        .iter()
        .fold(0.0f32, |h, w| h.max(w.bounds.y + w.bounds.h))
}

fn whole(tree: &RawTree) -> bool {
    !tree.nodes.is_empty() && !tree.cut && tree.unread.is_none() && !tree.screen_off
}

fn paged(tree: &RawTree) -> bool {
    tree.nodes.iter().any(|n| n.role == Role::WebView)
}

fn is_back_button(n: &RawNode) -> bool {
    n.resource_id.as_deref() == Some("BackButton")
}

/// Takes out the back button of the page that left, which loses its name at once and stays listed for up to 1 s
/// (Settings on an iPhone 13 Pro Max, iOS 27.0.1, decision D1392), and says whether it was there.
fn drop_left_back_button(before: &RawTree, tree: &mut RawTree) -> bool {
    let named = |t: &RawTree, named: bool| {
        let found = |n: &RawNode| is_back_button(n) && n.label.is_some() == named;
        t.nodes.iter().position(found)
    };
    if let (Some(_), Some(left)) = (named(before, true), named(tree, false)) {
        tree.remove(&[left]);
        return true;
    }
    false
}

/// Whether the page there was before is still listed under one that came. Compose lists only the parts of a text that
/// nothing opaque covers, so one of its lines is where it was and cut to a sliver; or a new title lies on the old one
/// (decision D1530).
fn fading(before: &RawTree, now: &RawTree) -> bool {
    let text = |n: &&RawNode| n.role == Role::Text && n.label.is_some();
    // Android lists a text wholly off the screen with a width or height below zero.
    let drawn = |n: &&RawNode| n.bounds.w > 0.0 && n.bounds.h > 0.0;
    let was = |n: &RawNode| {
        let same = |b: &&RawNode| b.label == n.label && b.window == n.window;
        before
            .nodes
            .iter()
            .filter(text)
            .filter(same)
            .filter(|b| b.bounds.contains(n.bounds))
            .map(|b| n.bounds.area() / b.bounds.area())
            .reduce(f32::max)
    };
    let (mut stayed, mut came) = (Vec::new(), Vec::new());
    for n in now.nodes.iter().filter(text).filter(drawn) {
        match was(n) {
            Some(left) if left < 0.8 => return true,
            Some(_) => stayed.push(n),
            None => came.push(n),
        }
    }
    stayed.iter().any(|old| {
        came.iter().any(|new| {
            let (a, b) = (old.bounds, new.bounds);
            old.window == new.window
                && old.label != new.label
                && (a.x - b.x).abs() < 1.0
                && (a.h - b.h).abs() < 1.0
                && (a.y - b.y).abs() < a.h / 2.0
        })
    })
}

fn same_windows(a: &RawTree, b: &RawTree) -> bool {
    a.windows
        .iter()
        .map(|w| w.id)
        .eq(b.windows.iter().map(|w| w.id))
}

fn keyboard_due(before: &RawTree, now: &RawTree) -> bool {
    use super::observe::{field_focused, keyboard_up};
    match keyboard_up(now) {
        true => keyboard_up(before) && field_focused(before) && !field_focused(now),
        false => field_focused(now) && !field_focused(before),
    }
}
