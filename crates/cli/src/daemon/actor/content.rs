//! The reply made from the screen's content: the tree is read from the moment the input was sent, and the reply
//! goes out once it has changed and then held still (decisions D1356, D1368).

use super::*;

/// How long a changed screen holds still before it is the reply's, with the windows it had.
const HELD: Duration = Duration::from_millis(50);
/// The same for a screen whose windows changed: a page adds its last rows after its first.
const HELD_NEW: Duration = Duration::from_millis(100);
/// Between the end of one read and the start of the next.
const PAUSE: Duration = Duration::from_millis(10);
/// The same while something on it says it is loading. Settings' `Internet` lists its whole page 1.3 s after the tap
/// and shows a scanning bar for as long as it is open (API 37 emulator); its `Loading…` page stood for 0.8 s.
const HELD_LOADING: Duration = Duration::from_secs(1);
/// How long content that keeps changing or loading is followed from its first change before the settle on frames
/// takes over. An app busy with its next page keeps the first read of it waiting, 1.1 s on a loaded emulator.
const FOLLOWED: Duration = Duration::from_millis(1500);
/// How long a field that has just taken focus is given to bring its keyboard, and a leaving keyboard to go. The
/// keyboard's window came 324 ms after a tap on Clock's `Add city` whose page was whole at 160 ms (API 37 emulator).
const KEYBOARD: Duration = Duration::from_millis(600);

/// How long a drag is given to move a row before the settle on frames takes over.
const DRAG_SHOWS: Duration = Duration::from_millis(250);

/// How old the read a tap was aimed on may be and still be the screen before it. A read took 50 to 80 ms on an Honor X8.
const JUST_READ: Duration = Duration::from_millis(150);
/// A large change this long after the last input, with none of ours to answer for it, is the screen's own.
const OURS: Duration = Duration::from_secs(1);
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
        let device = self
            .device()
            .ok()
            .filter(|d| d.tree_leads() && frames_flow(&**d))?;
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
            !ours && self.now().saturating_sub(t) < STILL_FOR
        })
    }

    pub(super) async fn content(
        &mut self,
        s: &mut Session,
        before: &RawTree,
        next: Option<&crate::wire::Next>,
        cfg: Config,
        started: Duration,
    ) -> Option<(State, Probe)> {
        let device = self.device().ok()?;
        let first = cfg.expect_change.unwrap_or_default();
        let mut held = self.launched_on.take();
        let from = self.now();
        let mut changed: Option<Duration> = None;
        let dragged = std::mem::take(&mut self.dragged);
        loop {
            let (at, heard) = (self.now(), self.windows_heard);
            let read = self.watching(device.tree()).await.ok()?;
            // A page that slides in has its whole content from the first read that has any of it (decision D1362).
            let rest = read.at_rest();
            let moving = read.moving_in();
            let tree = rest.unwrap_or(read);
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
            if same && !bounced {
                // Pixels that changed and went quiet, or no change at all, are the settle's to judge.
                if spent >= first || self.drew_and_went_quiet(cfg) {
                    return None;
                }
                held = None;
            } else if let Some((_, since, heard)) = held.as_ref().filter(|(t, ..)| t.agrees(&tree))
            {
                let hold = if tree.loading() {
                    HELD_LOADING
                } else if same_windows(before, &tree) && !moving {
                    HELD
                } else {
                    HELD_NEW
                };
                let keyboard = keyboard_due(before, &tree) && spent < KEYBOARD;
                let stood = at.saturating_sub(*since);
                pause = hold.saturating_sub(stood).clamp(PAUSE, HELD_NEW);
                if stood >= hold && !keyboard && !(moving && next.is_some()) {
                    let heard = *heard;
                    let now = self.rendered(s, &tree, None);
                    let diff = s.last.as_ref().map(|prev| diff(prev, &now));
                    let shows = !matches!(&diff, Some(DiffOrFull::Diff(c)) if c.is_empty());
                    let arrived = !matches!(diff, Some(DiffOrFull::Diff(_)));
                    let to_next = next.is_some_and(|next| {
                        self.place(s, next, &tree).is_some_and(|(_, holds)| holds)
                    });
                    if next.is_some() && !to_next && at.saturating_sub(*since) >= CONTENT_HELD {
                        return None;
                    }
                    if next.is_none() && shows && arrived && bare(&now) {
                        return None;
                    }
                    if bounced || shows && (to_next || next.is_none()) {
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
                        self.replied_early = Some(self.now());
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
        let (st, at_the_end) = self.after_the_drag(before.as_ref(), cfg, started).await;
        Ok(Scrolled {
            st,
            now: self.fresh(s).await?,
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
    ) -> (State, bool) {
        if let (Some(before), Ok(device)) = (before, self.device()) {
            let from = self.now();
            let mut held: Option<(RawTree, Duration)> = None;
            let mut moved = false;
            loop {
                let at = self.now();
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
                match held.as_ref().filter(|(t, _)| t.agrees(&tree)) {
                    Some((_, since)) if moved && at.saturating_sub(*since) >= HELD => {
                        let st = State::Done {
                            settled: true,
                            changed: true,
                            still_changing: None,
                            elapsed: self.now().saturating_sub(started),
                        };
                        return (st, same);
                    }
                    Some(_) => {}
                    None => held = Some((tree, at)),
                }
                self.watching(tokio::time::sleep(PAUSE)).await;
            }
        }
        (self.settle(cfg, started).await, false)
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

fn whole(tree: &RawTree) -> bool {
    !tree.nodes.is_empty() && !tree.cut && tree.unread.is_none() && !tree.screen_off
}

fn paged(tree: &RawTree) -> bool {
    tree.nodes.iter().any(|n| n.role == Role::WebView)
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
