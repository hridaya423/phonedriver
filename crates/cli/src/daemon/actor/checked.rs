//! A tap asked for one control's own state (`ActParams::until_checked`): the state is read from the app's tree as soon
//! as the app shows it, instead of the reply waiting for the whole screen to go quiet (plan 2 of the 0.25 speed plan).
//!
//! The value comes only from a fresh read of the tree. A frame is the cue that the app presented something, never the
//! proof of the state: the sixteen switch taps traced on win-pc raised no window event at all, and their first frame
//! past the settle's own 128 pt² came a median 107.8 ms after the input, so a read begun before the presentation is
//! expected and is remembered rather than believed. Two fresh reads that still hold the same control, in the same
//! place, in the state the tap was for, the later one begun after the presentation, are what the reply says. Anything
//! else — the control gone or moved, a dialog that was not there before, another app in front, a read cut short, a
//! dropped event, a screen that went off, an app that stopped answering, no presentation before the settle's own
//! first-change window is over — prevents the early answer, and the ordinary settle then answers the call as it always
//! has. Nothing is sent twice and no reply claims a state the device did not show.
//!
//! A settle that was asked for the early answer (`PHONEDRIVER_EARLY_SETTLE=1`) binds a tap to the one node its control
//! is on the platform's own identity — the window and the id the newest tree of the screen the tap was aimed on gave
//! that node — and may end on two reads after the first frame that agree on exactly this control's state and nothing
//! else (`observe::one_control_only`).

use super::*;

/// The one node a tap's control is, on the platform's own identity: the window it stood in and the id the platform gave
/// it there, taken from the newest tree of the screen the tap's aimed read showed, and the state the tap is to give it.
/// Nothing of it is written to a reply or kept in the session, and it dies with the tap.
pub(super) struct Native {
    window: i32,
    source: String,
    want: bool,
}

impl Native {
    /// The identity the newest tree gives the control `r` of the read a tap was aimed on, when that read names exactly
    /// one node for it, in the app in front's own window, with the state the read shows. Anything less binds none, and
    /// the tap is answered by the two reads it was answered by before this path existed.
    pub(super) fn of(
        s: &Session,
        aimed: Option<&Rendered>,
        tree: &RawTree,
        r: Ref,
        app: Option<&str>,
        want: bool,
    ) -> Option<Native> {
        let (now, app) = (aimed?, app?);
        let (source, window) = node_of(s, now, tree, r)?;
        let own = tree
            .windows
            .iter()
            .find(|w| w.id == window)
            .and_then(|w| w.package.as_deref())?;
        if own != app {
            return None;
        }
        Some(Native {
            window,
            source: source.to_string(),
            want,
        })
    }

    /// The window the device is asked to check the node in.
    pub(super) fn window(&self) -> i32 {
        self.window
    }

    /// The platform's own id for the node.
    pub(super) fn source(&self) -> &str {
        self.source.as_str()
    }

    /// The state the tap is to give it, which the device's own check is asked about.
    pub(super) fn wanted(&self) -> bool {
        self.want
    }
}

/// The node of `tree` that `r` was drawn from on the read `now` holds, as the platform's own id and the window the read
/// put it in, when that one node can say the state the element shows: the table's own identity for the ref (`checked_node`)
/// — never the raw tree matched against how the element looks, since a node's bounds are clipped to the screen and an
/// element's name may be a child's — with the node's own state the state the element shows, and an id the whole raw tree
/// gives to no other node. Anything else names none — a state read from pixels, a ref the screen has read past, an id two
/// nodes share, a read the device cut short — and a tap from which no one node can be named is answered by the reads it
/// was answered by before.
fn node_of<'a>(s: &Session, now: &Rendered, tree: &'a RawTree, r: Ref) -> Option<(&'a str, i32)> {
    let node = s.refs.checked_node(now, tree, r).ok()?;
    let e = now.elements.get(now.index_of(r)?)?;
    if !node.flags.contains(NodeFlags::CHECKABLE)
        || node.flags.contains(NodeFlags::CHECKED) != e.state.contains(ElementState::CHECKED)
    {
        return None;
    }
    Some((node.source_id.as_deref()?, node.window))
}

/// A tap bound, before anything is sent, to the one control whose state it was asked to show: the state one tap gives
/// it, and the app that was in front and the control's identity from the read the tap was aimed on.
pub(super) struct Checked {
    press: Press,
    /// The app in front on that read: a state read from another app is not this tap's.
    app: Option<String>,
}

/// What a refusal calls an element: its label or id, or the ref it was named by.
fn called(e: &Element) -> String {
    e.label
        .clone()
        .or_else(|| e.id.clone())
        .map(|name| quote(&name))
        .unwrap_or_else(|| format!("@{}", e.r#ref))
}

impl Checked {
    /// The refusal of a request for a state this action cannot show: nothing has been sent when it is made.
    pub(super) fn refusal(detail: &str) -> Error {
        Error::Refused {
            detail: format!("{detail}; nothing was sent"),
        }
    }

    /// Binds `want` to the control the fresh read `before` found: a native switch or check box that reports its own
    /// state, tapped once and not held, on a screen of the app in front. Anything else is refused here, before the
    /// touch: a state no single tap gives, and one this reply could not answer.
    pub(super) fn armed(
        before: Option<&Rendered>,
        target: Option<&Element>,
        count: u32,
        long: bool,
        settle: bool,
        want: bool,
    ) -> Result<Checked, Error> {
        let Some((before, e)) = before.zip(target) else {
            return Err(Self::refusal(
                "a point names no control, and until reads a switch's or a check box's own state: name it by ref or by text",
            ));
        };
        if !settle {
            return Err(Self::refusal(
                "until asks for a state the reply has to read, and settle:false sends the tap without looking",
            ));
        }
        if long || count != 1 {
            return Err(Self::refusal(
                "until is the state one tap gives it, and a tap held or sent more than once gives another",
            ));
        }
        match e.role {
            Role::Switch | Role::Checkbox if e.state.contains(ElementState::CHECKABLE) => {}
            Role::Radio => {
                return Err(Self::refusal(&format!(
                    "{} is a radio button, whose state comes with the others in its group: until reads a switch's or a check box's own state",
                    called(e)
                )));
            }
            Role::Switch | Role::Checkbox => {
                return Err(Self::refusal(&format!(
                    "{} reports no state of its own, so the tree cannot say what a tap gave it",
                    called(e)
                )));
            }
            role => {
                return Err(Self::refusal(&format!(
                    "{} is a {}, and until reads a switch's or a check box's own state",
                    called(e),
                    role.name()
                )));
            }
        }
        if before.in_web_view(e.r#ref) {
            return Err(Self::refusal(&format!(
                "{} is a web page's control, whose state is read from its pixels: until covers a native switch or a check box",
                called(e)
            )));
        }
        if e.label.is_none() && e.id.is_none() {
            return Err(Self::refusal(
                "the control has no label and no id, so a reply could not say which one it read",
            ));
        }
        let press = Press::of(Some(before), Some(e), 1, false, true).ok_or_else(|| {
            Self::refusal("this device reports no state of its own for the control")
        })?;
        if press.wanted() != want {
            return Err(Error::Refused {
                detail: format!(
                    "{} already shows {}: a tap would leave it {}, and until asks for it {} — set the control instead of tapping it, or tap it plainly",
                    press.showed(),
                    press.state(!press.wanted()),
                    press.state(press.wanted()),
                    press.state(want)
                ),
            });
        }
        Ok(Checked {
            app: before.header.app.as_ref().map(|app| app.id.clone()),
            press,
        })
    }

    /// Whether a fresh read `now` says the state the tap was for: `Some(state)` only while the read is whole, holds
    /// the same app in front — the app it was bound to, never an app on neither side — and still holds this control,
    /// same role, same place, same name, with no dialog that was not there before. `None` when the screen cannot say,
    /// which is no proof either way.
    pub(super) fn witnessed(&self, now: Option<&Rendered>) -> Option<bool> {
        let now = now?;
        let app = self.app.as_ref()?;
        if now.header.cut
            || now.header.too_large
            || now.header.partial
            || now.header.unread.is_some()
            || now.header.popup
        {
            return None;
        }
        if now.header.app.as_ref().map(|front| &front.id) != Some(app) {
            return None;
        }
        self.press.witnessed(now)
    }

    /// The short reply of a tap whose one effect was witnessed: the control and the state, read at that moment, and
    /// that the screen may still change. It is the reply a delivered action gets, and it says of itself that it is an
    /// observation and not a promise that the state stays. It carries no diff, and the screen the agent was last
    /// shown stays what the next diff is against.
    pub(super) fn reply(
        &self,
        after: &Rendered,
        s: &Session,
        summary: String,
        ms: u32,
    ) -> ActionResult {
        let mut r = delivered(
            s,
            format!(
                "{summary} · {}, observed {ms} ms after the tap; the screen may still change",
                self.press.showed()
            ),
            None,
        );
        r.verified = Some(true);
        r.changed = true;
        r.observation.changed = true;
        r.observation.header = after.header.clone();
        r
    }

    /// The ordinary reply of a tap that asked for `until`, when the settle could not prove the state early: a screen
    /// that settled on the control in the state the tap was for still says so. A reply that already says something of
    /// the state — the confirmed `not confirmed` — is left as it is.
    pub(super) fn reported(&self, r: ActionResult, on: Option<&Rendered>) -> ActionResult {
        if r.verified.is_some() || self.witnessed(on) != Some(true) {
            return r;
        }
        let summary = format!("{} · {}", r.summary, self.press.showed());
        ActionResult {
            summary,
            verified: Some(true),
            ..r
        }
    }
}

/// What the device reported while a read was in flight, or between two of them.
#[derive(Default)]
struct Heard {
    /// The app presented something: a window that changed, or a frame that drew more than the first-change area.
    presented: bool,
    /// A window changed, or frames went by unseen: a read made before it may be of the screen before it. A frame
    /// drawn by an animation after the presentation is not this: a screen that keeps drawing is a screen the tree of
    /// which still says what one control shows.
    moved: bool,
    /// An event no fast answer can stand on: an event channel that dropped what it could not keep, the screen going
    /// off, another display, or a device that went away. What the reads here see may be a screen to answer from only
    /// by the settle.
    unsure: bool,
}

impl Actor {
    /// One signal the device reported: fed to the settle that may follow, where the wait around an input puts what it
    /// hears, so no event this answer used is taken from that settle, and classified.
    fn keep(&mut self, sig: Signal, at: Duration, floor: f32) -> Heard {
        let mut heard = Heard::default();
        match &sig {
            Signal::Window => {
                heard.presented = true;
                heard.moved = true;
            }
            Signal::Lost | Signal::Power | Signal::Display(_) | Signal::Gone | Signal::Stopped => {
                heard.unsure = true;
            }
            // A frame whose number jumps over one or more the actor never took says frames went by unseen, and one of
            // them may have drawn what this answer is waiting for. The number is the one `absorb` keeps, read before
            // it takes this frame, so a frame any other reader of the device consumed is no gap here.
            Signal::Frame(frame)
                if self
                    .frame_seq
                    .is_some_and(|seen| frame.seq > seen.saturating_add(1)) =>
            {
                heard.moved = true;
            }
            // A frame says what it drew below, which is the only thing about it this answer can read.
            Signal::Frame(_) => {}
        }
        if let Some(input) = self.absorb(sig, at) {
            if matches!(input, Input::Frame { changed_area_pt2, .. } if changed_area_pt2 > floor) {
                heard.presented = true;
            }
            self.during.push((at, input));
        }
        heard
    }

    /// Everything the device has already reported and this actor has not taken, classified, without waiting for any
    /// of it: a device that keeps sending frames cannot hold the answer up, and the call's own window is what ends it.
    fn heard_now(&mut self, floor: f32) -> Heard {
        let mut all = Heard::default();
        while let Some(sig) = self.signal_now() {
            let heard = self.keep(sig, self.now(), floor);
            all.presented |= heard.presented;
            all.moved |= heard.moved;
            all.unsure |= heard.unsure;
        }
        all
    }

    /// The next thing the device has already reported and this actor has not taken: `next_signal` with no future in
    /// it. `absorb` reads a dropped event channel as a window change, so `Lost` is kept apart here: it is an event the
    /// answer cannot stand on, never a presentation.
    pub(super) fn signal_now(&mut self) -> Option<Signal> {
        let Live {
            device,
            frames,
            events,
            ..
        } = self.live.as_mut()?;
        if let Some(frame) = frames.try_next(&**device) {
            return Some(Signal::Frame(frame));
        }
        match events.try_recv() {
            Ok(DeviceEvent::WindowChanged { .. }) => Some(Signal::Window),
            Ok(DeviceEvent::DisplayChanged { screen, .. }) => Some(Signal::Display(screen)),
            Ok(DeviceEvent::Gone | DeviceEvent::DensityChanged) => Some(Signal::Gone),
            Ok(DeviceEvent::Locked(_)) => Some(Signal::Power),
            Ok(DeviceEvent::Stopped { .. }) => Some(Signal::Stopped),
            Err(broadcast::error::TryRecvError::Lagged(_)) => Some(Signal::Lost),
            // Nothing queued, or the device's channel is gone: the wait that reads the screen finds that out.
            Err(broadcast::error::TryRecvError::Empty | broadcast::error::TryRecvError::Closed) => {
                None
            }
        }
    }

    /// The state a tap on `to`'s control was asked to show, from the app's own tree as soon as it shows it: `Some` of
    /// the read that held it, `None` when the screen cannot say before the settle's own first-change window is over.
    ///
    /// Two waits. The first is for the presentation: until the app has drawn something after the tap, no read is
    /// believed and none is made, because a tree read of a screen that has presented nothing is of the screen before
    /// the tap. On win-pc the sixteen switch taps traced there raised no window event at all and drew their first
    /// frame past the settle's own 128 pt² at a median 107.8 ms, with the switch's own value in the tree at 22 ms, so
    /// this is where the time goes: the read that follows is the one that answers. The second is for two fresh reads
    /// there that both hold the control in the state, with no window change, no unseen frame and no loss between the
    /// presentation and them; an animation frame drawn by something else does not spoil either, or a screen that keeps
    /// drawing could never answer.
    ///
    /// The window is the shorter of the settle's first-change window and the action's own timeout, counted from the
    /// action's start, so a call that ends here and one that falls back spend no more than they would have. Nothing is
    /// sent from here and no input is ever sent twice. Its phases are measured under the caller's own `witness` lap:
    /// `witness_wait` for the wait for the presentation, then `witness_tree` for each read.
    pub(super) async fn witnessed_soon(
        &mut self,
        s: &mut Session,
        to: &Checked,
        cfg: Config,
        started: Duration,
    ) -> Result<Option<Rendered>, Error> {
        let window = cfg.expect_change.unwrap_or_default().min(cfg.timeout);
        let left = window.saturating_sub(self.now().saturating_sub(started));
        if left.is_zero() {
            return Ok(None);
        }
        let deadline = Instant::now() + left;
        let floor = cfg.first_change_area;
        // A frame the tap drew while its input was still in flight already says the app presented something: `absorb`
        // reads a dropped event channel as a window change, so only a frame there can.
        let mut presented = self.during.iter().any(|(_, input)| {
            matches!(input, Input::Frame { changed_area_pt2, .. } if *changed_area_pt2 > floor)
        });
        // When the wait for the presentation began, so the wait is one measure and not one per signal: nothing is
        // measured for it when the tap's own input already drew one.
        let mut waiting = (!presented).then(Instant::now);
        let mut shown = 0;
        let mut missing = 0;
        // An app that stops answering while its screen is read is not read: a read of it does not return (D682).
        let mut hung = Box::pin(self.until_unanswering(self.working_on.as_deref()));
        let mut stopped = None;
        loop {
            self.may_go_on()?;
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            if !presented {
                let from = *waiting.get_or_insert_with(Instant::now);
                tokio::select! {
                    biased;
                    heard = &mut hung => {
                        stopped = Some(heard);
                        break;
                    }
                    sig = next_signal(&mut self.live) => {
                        let heard = self.keep(sig, self.now(), floor);
                        presented |= heard.presented;
                        if heard.unsure {
                            break;
                        }
                    }
                    // Nothing was drawn before the window ended: the settle answers what the screen holds.
                    () = tokio::time::sleep(left) => break,
                }
                if presented {
                    self.lap("witness_wait", from);
                    waiting = None;
                }
                continue;
            }
            // `fresh` takes the device's own events as it starts (`hear_events`), so a window change, a dropped event
            // channel, a display change or a lock that arrives during this read leaves a counter here and nothing
            // else: what it left is judged with what this wait heard itself.
            let (windows, screen) = (self.windows_heard, self.screen_size());
            let began = Instant::now();
            let read = tokio::select! {
                biased;
                heard = &mut hung => {
                    stopped = Some(heard);
                    break;
                }
                read = tokio::time::timeout(left, self.fresh(s)) => read,
            };
            self.lap("witness_tree", began);
            let now = match read {
                Ok(read) => read?,
                // The read did not come back inside the call's window: the settle answers what it can.
                Err(_) => break,
            };
            // A window change, a dropped channel, another display or frames gone by unseen during that read make it
            // a read of the screen before them: it counts for nothing.
            let heard = self.heard_now(floor);
            if heard.unsure || self.power_heard {
                break;
            }
            if heard.moved || self.windows_heard != windows || self.screen_size() != screen {
                shown = 0;
                missing = 0;
                continue;
            }
            match to.witnessed(Some(&now)) {
                Some(true) => {
                    shown += 1;
                    missing = 0;
                }
                Some(false) => {
                    shown = 0;
                    missing += 1;
                    // Two reads of the screen after the presentation say the state did not show: this tap is given
                    // the ordinary settle, which reads on and answers what the screen holds.
                    if missing >= 2 {
                        break;
                    }
                }
                None => break,
            }
            if shown >= 2 {
                self.device()?.landed().await?;
                let (windows, screen) = (self.windows_heard, self.screen_size());
                let heard = self.heard_now(floor);
                if heard.unsure || self.power_heard {
                    break;
                }
                if heard.moved || self.windows_heard != windows || self.screen_size() != screen {
                    shown = 0;
                    missing = 0;
                    continue;
                }
                if Instant::now() >= deadline {
                    break;
                }
                return Ok(Some(now));
            }
            // The first read that shows the state is confirmed at once, by the next one. Any other read is given
            // the step a reply's reads are given.
            let step = if shown == 1 {
                Duration::ZERO
            } else {
                left.min(TREE_STEP)
            };
            tokio::select! {
                biased;
                heard = &mut hung => {
                    stopped = Some(heard);
                    break;
                }
                sig = next_signal(&mut self.live) => {
                    let heard = self.keep(sig, self.now(), floor);
                    if heard.unsure {
                        break;
                    }
                    // A window changed or frames went unseen between the two reads: the screen they are to agree on
                    // is a new one, so neither counts yet.
                    if heard.moved {
                        shown = 0;
                        missing = 0;
                    }
                }
                () = tokio::time::sleep(step) => {}
            }
        }
        // The window ended, a loss ended it, or the app stopped answering, before anything was drawn: the wait for the
        // presentation is the whole attempt, and it is measured once.
        if let Some(from) = waiting.take() {
            self.lap("witness_wait", from);
        }
        let Some((app, what)) = stopped else {
            return Ok(None);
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
}

#[cfg(test)]
mod tests {
    use phonedriver_core::geometry::Scale;
    use phonedriver_core::prune::prune;
    use phonedriver_core::raw::{NodeFlags, RawNode, RawTree};
    use phonedriver_core::render::Header;

    use super::*;

    /// The first switch uses Pixel_API_37's measured bounds. At 420 dpi, clipping changes its height by one rounded step.
    const SETTINGS: &str = r#"{"windows":[{"id":41,"type":"application","package":"dev.phonedriver.testbed","layer":1,"bounds":[0,0,1080,2340]}],"nodes":[
        {"p":-1,"w":41,"cls":"android.widget.LinearLayout","b":[0,0,1080,2340],"f":"vV","n":"-4294967296"},
        {"p":0,"w":41,"cls":"android.widget.Switch","text":"Airplane mode","res":"id/airplane","b":[0,268,1080,339],"f":"vVce","a":["tap"],"n":"-4294967255"},
        {"p":0,"w":41,"cls":"android.widget.CheckBox","text":"Accept terms","b":[42,546,1032,672],"f":"vVce","a":["tap"],"n":"-4294967254"},
        {"p":0,"w":41,"cls":"android.widget.RadioButton","text":"Small","b":[42,756,1032,882],"f":"vVce","a":["tap"],"n":"-4294967253"},
        {"p":0,"w":41,"cls":"android.widget.Switch","text":"Wi-Fi","b":[42,966,1032,1092],"f":"vVcCe","a":["tap"],"n":"-4294967252"}]}"#;

    /// The app the screen helpers here show in front.
    const APP: &str = "dev.phonedriver.testbed";

    fn tree() -> RawTree {
        RawTree::from_android_json(SETTINGS, Scale { density: 2.625 }).unwrap()
    }

    /// One read of `tree` on `s`'s own table: every ref comes from the session, as a real read's does, so a ref names the
    /// window the platform's tree put its node in.
    fn read_on(s: &mut Session, tree: &RawTree) -> Rendered {
        let nodes = prune(tree);
        let refs = s.refs.assign(tree, &nodes);
        let mut now = Rendered::build(nodes, &refs, Header::default());
        now.header.app = Some(AppLine {
            id: APP.into(),
            name: Some("Testbed".into()),
        });
        now
    }

    /// The screen `tree` shows, on a table no test reads back.
    fn render(tree: &RawTree) -> Rendered {
        read_on(&mut Session::default(), tree)
    }

    /// The node of `tree` drawn with `label`, for a test to take its identity or give it another.
    fn node_drawn<'a>(tree: &'a mut RawTree, label: &str) -> &'a mut RawNode {
        tree.nodes
            .iter_mut()
            .find(|n| n.label.as_deref() == Some(label))
            .unwrap_or_else(|| panic!("no node reads {label:?}"))
    }

    /// The identity a tap on the control `label` is bound to, out of the read `now` of `tree` on `s`.
    fn bound(s: &Session, now: &Rendered, tree: &RawTree, label: &str) -> Native {
        Native::of(s, Some(now), tree, named(now, label).r#ref, Some(APP), true)
            .unwrap_or_else(|| panic!("the read names no one node for {label:?}"))
    }

    /// The same screen with the off switch flipped, as the app reports its own state.
    fn flipped(tree: &RawTree) -> RawTree {
        let mut flipped = tree.clone();
        let switch = flipped
            .nodes
            .iter_mut()
            .find(|n| n.label.as_deref() == Some("Airplane mode"))
            .unwrap();
        switch.flags.insert(NodeFlags::CHECKED);
        flipped
    }

    fn named<'a>(now: &'a Rendered, label: &str) -> &'a Element {
        now.elements
            .iter()
            .find(|e| e.label.as_deref() == Some(label))
            .unwrap_or_else(|| panic!("no element reads {label:?}"))
    }

    fn refusal(armed: Result<Checked, Error>) -> String {
        match armed {
            Ok(_) => panic!("the request was taken"),
            Err(Error::Refused { detail }) => detail,
            Err(why) => panic!("not a refusal: {why:?}"),
        }
    }

    /// One tap gives a switch one state and the other: a request for the state it already shows is no tap this reply
    /// can confirm, and it is refused before the touch rather than answered off the screen it was aimed on.
    #[test]
    fn a_state_the_control_already_shows_is_refused_both_ways() {
        let now = render(&tree());
        let taken = |label: &str, want: bool| {
            Checked::armed(Some(&now), Some(named(&now, label)), 1, false, true, want)
        };
        assert!(
            refusal(taken("Wi-Fi", true)).contains("already shows on"),
            "{}",
            refusal(taken("Wi-Fi", true))
        );
        assert!(
            refusal(taken("Airplane mode", false)).contains("already shows off"),
            "{}",
            refusal(taken("Airplane mode", false))
        );
        let to = taken("Airplane mode", true).unwrap();
        assert!(to.press.wanted());
        assert_eq!(to.press.showed(), "\"Airplane mode\" is on");
        assert_eq!(to.app.as_deref(), Some("dev.phonedriver.testbed"));
    }

    /// A radio, a point, a tap sent twice or held, and a tap that does not wait are no `until`: the reply would be a
    /// claim about a state the tree does not hold, or about a touch that gives it another.
    #[test]
    fn a_touch_that_gives_another_state_is_not_until() {
        let now = render(&tree());
        let radio = Some(named(&now, "Small"));
        let terms = Some(named(&now, "Accept terms"));
        let taken = |target: Option<&Element>, count: u32, long: bool, settle: bool| {
            Checked::armed(Some(&now), target, count, long, settle, true)
        };
        assert!(refusal(taken(radio, 1, false, true)).contains("radio button"));
        assert!(refusal(taken(None, 1, false, true)).contains("a point names no control"));
        assert!(refusal(taken(terms, 2, false, true)).contains("sent more than once"));
        assert!(refusal(taken(terms, 1, true, true)).contains("held"));
        assert!(refusal(taken(terms, 1, false, false)).contains("settle:false"));
    }

    /// The state is the control's, in its place, on its own app: a read of another app, of a dialog that came up, of a
    /// screen the device cut short, or of a place the control left says nothing either way.
    #[test]
    fn a_read_that_is_not_the_same_control_is_no_proof() {
        let tree = tree();
        let before = render(&tree);
        let to = Checked::armed(
            Some(&before),
            Some(named(&before, "Airplane mode")),
            1,
            false,
            true,
            true,
        )
        .unwrap();
        assert_eq!(to.witnessed(Some(&before)), Some(false), "still off");
        let after = render(&flipped(&tree));
        assert_eq!(to.witnessed(Some(&after)), Some(true), "the switch is on");
        assert_eq!(to.witnessed(None), None, "no read at all");
        let mut elsewhere = after.clone();
        elsewhere.header.app = Some(AppLine {
            id: "com.android.settings".into(),
            name: Some("Settings".into()),
        });
        assert_eq!(to.witnessed(Some(&elsewhere)), None, "another app");
        let mut nothing = before.clone();
        nothing.header.app = None;
        let unbound = Checked::armed(
            Some(&nothing),
            Some(named(&nothing, "Airplane mode")),
            1,
            false,
            true,
            true,
        )
        .unwrap();
        assert_eq!(
            unbound.witnessed(Some(&after)),
            None,
            "a screen that named no app is no proof, not a match of two absences"
        );
        let mut dialog = after.clone();
        let box_at = dialog
            .index_of(named(&after, "Accept terms").r#ref)
            .unwrap();
        dialog.elements[box_at].role = Role::Dialog;
        assert_eq!(to.witnessed(Some(&dialog)), None, "a dialog came up");
        let mut cut = after.clone();
        cut.header.cut = true;
        assert_eq!(to.witnessed(Some(&cut)), None, "a read cut short");
        let mut moved = after.clone();
        let at = moved
            .index_of(named(&after, "Airplane mode").r#ref)
            .unwrap();
        moved.elements[at].bounds.y += 120.0;
        assert_eq!(to.witnessed(Some(&moved)), None, "the ref is another row");
    }

    /// A native switch a tap is aimed at, on a tree that carries the platform's own ids, is bound to the one node the
    /// read drew it from: the window the read put it in and the id the platform gave it there. A check box is bound the
    /// same way, and the state the tap is for is no part of the identity. A tree that gives the control no id of its own
    /// names none at all.
    #[test]
    fn a_tap_on_a_native_switch_is_bound_to_the_one_node_the_read_drew_it_from() {
        let tree = tree();
        let mut s = Session::default();
        let before = read_on(&mut s, &tree);
        let switch = bound(&s, &before, &tree, "Airplane mode");
        assert_eq!(switch.window(), 41);
        assert_eq!(switch.source(), "-4294967255");
        assert!(switch.wanted(), "one tap turns it on");
        assert_eq!(
            bound(&s, &before, &tree, "Accept terms").source(),
            "-4294967254"
        );
        let on = flipped(&tree);
        let after = read_on(&mut s, &on);
        assert_eq!(
            bound(&s, &after, &on, "Airplane mode").source(),
            switch.source(),
            "the state a tap gives it is no part of the identity"
        );
        let mut anonymous = tree.clone();
        node_drawn(&mut anonymous, "Airplane mode").source_id = None;
        let mut fresh = Session::default();
        let unnamed = read_on(&mut fresh, &anonymous);
        let aimed = named(&unnamed, "Airplane mode").r#ref;
        assert!(
            Native::of(&fresh, Some(&unnamed), &anonymous, aimed, Some(APP), true).is_none(),
            "an id the platform never gave names no node"
        );
    }

    /// An id two nodes of one window share names neither: the identity has to name one node, so a tap on a control whose
    /// id another node carries binds nothing.
    #[test]
    fn an_id_two_nodes_share_names_no_node() {
        let tree = tree();
        let mut s = Session::default();
        let before = read_on(&mut s, &tree);
        let switch = bound(&s, &before, &tree, "Airplane mode");
        let mut twice = flipped(&tree);
        node_drawn(&mut twice, "Accept terms").source_id = Some(switch.source().into());
        let after = read_on(&mut s, &twice);
        let aimed = named(&after, "Airplane mode").r#ref;
        assert!(
            Native::of(&s, Some(&after), &twice, aimed, Some(APP), true).is_none(),
            "an id two nodes share binds no tap"
        );
    }

    /// The window is part of the identity: a control whose own window belongs to another app is no control of the app
    /// the tap was aimed in, and the same node on the app that owns the window is bound.
    #[test]
    fn the_window_is_part_of_the_identity() {
        let tree = tree();
        let mut s = Session::default();
        let before = read_on(&mut s, &tree);
        let aimed = named(&before, "Airplane mode").r#ref;
        let mut settings = tree.clone();
        settings.windows[0].package = Some("com.android.settings".into());
        assert!(
            Native::of(&s, Some(&before), &settings, aimed, Some(APP), true).is_none(),
            "the control's window is another app's"
        );
        assert!(
            Native::of(
                &s,
                Some(&before),
                &settings,
                aimed,
                Some("com.android.settings"),
                true
            )
            .is_some(),
            "the same node, on the app that owns the window"
        );
    }

    /// A ref the session's read has past names no node: the app dropped the control from its tree, so no read here
    /// holds the ref, and a tap aimed at the screen before it binds nothing.
    #[test]
    fn a_ref_the_read_has_past_binds_nothing() {
        let tree = tree();
        let mut s = Session::default();
        let before = read_on(&mut s, &tree);
        let aimed = named(&before, "Airplane mode").r#ref;
        let mut without = tree.clone();
        node_drawn(&mut without, "Airplane mode").flags = NodeFlags::empty();
        let after = read_on(&mut s, &without);
        assert!(
            !after.elements.iter().any(|e| e.r#ref == aimed),
            "the read does not draw the ref"
        );
        assert!(
            Native::of(&s, Some(&before), &without, aimed, Some(APP), true).is_none(),
            "the session's newest read names no window for the ref"
        );
        assert!(
            Native::of(&s, Some(&after), &without, aimed, Some(APP), true).is_none(),
            "the read this tap would be answered from does not draw it"
        );
    }
}
