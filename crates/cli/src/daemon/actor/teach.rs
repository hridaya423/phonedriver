use std::collections::BTreeSet;
use std::hash::{Hash, Hasher};

use phonedriver_core::device::Touch;

use super::*;
use crate::daemon::progress::Sink;
use crate::wire::{PersonInput, PointJson, TeachParams};

/// A finger that moved less than this many points touched one place.
const SLOP: f32 = 12.0;
/// A touch held this long in one place is a long press (Android's long-press timeout is 400 to 500 ms).
const LONG_MS: u32 = 500;
/// A swipe that starts this close to a side of the screen is the system's back gesture, and from this close to its
/// bottom, the home gesture.
const EDGE: f32 = 24.0;
/// After a change the screen is read again once it has been still this long, so what a person typed is seen before
/// a key that takes the screen away.
const QUIET: Duration = Duration::from_millis(300);
/// A touch the screen showed nothing under is told after this long if nothing had the screen read before: a keyboard
/// takes keys before the element list has it.
const HELD: Duration = Duration::from_secs(2);
/// Teaching ends by itself after this long with no touch, so a terminal that was closed does not keep the device.
const IDLE: Duration = LEASE_TTL;
/// A blank is named after its field's label, cut to this many characters.
const BLANK_CHARS: usize = 24;

/// A person showing a flow on a device (decision D229). The call that began it gets its reply when it ends.
pub(super) struct Teaching {
    pub session: String,
    touches: Option<mpsc::UnboundedReceiver<(Instant, Touch)>>,
    pub reply: Option<oneshot::Sender<super::Answer>>,
    pub tell: Option<Sink>,
    steps: Vec<Value>,
    unmapped: u32,
    seen: Option<Screen>,
    /// The screen changed after `seen` was read, last at this moment.
    stale: Option<Instant>,
    /// The screen as it was when the finger went down.
    down: Option<Screen>,
    /// The last step and the screen it was done on, until a read shows whether it changed the screen.
    open: Option<(usize, Rendered)>,
    /// The screen the last step with a screen was done on, for the landmark to be told from (D263).
    before: Option<Rendered>,
    typing: Option<Typing>,
    blanks: BTreeSet<String>,
    last_touch: Instant,
    /// Touches the screen showed nothing under, and when each ended, told at the next read.
    held: Vec<(Point, Instant)>,
    from: usize,
    pub ghost: Option<super::ghost::Watch>,
}

impl Teaching {
    pub fn screen(&self) -> Option<&Rendered> {
        self.seen.as_ref().map(|s| &s.now)
    }
}

#[derive(Clone)]
struct Screen {
    now: Rendered,
    /// Where the keyboard's action key is (Go, Search, Send, Done, Next), on a keyboard that names it.
    action_key: Option<Rect>,
    /// A sum of what each password, code or card-code field held: their text is compared and never kept.
    sums: HashMap<Ref, u64>,
}

/// A field whose text a person is changing: named on the screen before they began.
struct Typing {
    field: Ref,
    into: Target,
    secret: bool,
    value: String,
    /// The device cut the value, so what was typed is not known whole.
    cut: bool,
    label: String,
    on: Rendered,
}

pub(super) enum Event {
    Touch(Option<(Instant, Touch)>),
    Quiet,
    Idle,
    Close,
}

/// What the teaching waits for next: a touch, the screen going still after a change, or too long with no touch.
pub(super) async fn next(teaching: &mut Option<Teaching>) -> Event {
    let Some(t) = teaching else {
        return pending().await;
    };
    let quiet = t
        .stale
        .map(|at| at + QUIET)
        .into_iter()
        .chain(t.held.first().map(|(_, at)| *at + HELD))
        .min();
    let idle = t.last_touch + IDLE;
    let close = t.ghost.as_ref().and_then(super::ghost::Watch::close_at);
    tokio::select! {
        touch = async {
            match t.touches.as_mut() {
                Some(rx) => rx.recv().await,
                None => pending().await,
            }
        } => Event::Touch(touch),
        () = async {
            match quiet {
                Some(at) => tokio::time::sleep_until(at).await,
                None => pending().await,
            }
        } => Event::Quiet,
        () = async {
            match close {
                Some(at) => tokio::time::sleep_until(at).await,
                None => pending().await,
            }
        } => Event::Close,
        () = tokio::time::sleep_until(idle) => Event::Idle,
    }
}

/// What a touch was, read against the screen under it.
#[derive(Debug, PartialEq)]
enum Reading {
    Step(Action, String),
    Typing,
    Nothing,
}

impl Actor {
    /// Begins watching the device for a person's touches (decision D229). With `page`, the touches come from the
    /// live page's takeover and the device need not give its own.
    pub(super) async fn teach_start(
        &mut self,
        s: &mut Session,
        session: &str,
        asked: &TeachParams,
    ) -> Result<Value, Error> {
        if let Some(t) = &self.teaching {
            let (already, verb) = if t.ghost.is_some() {
                ("a ghost already watches this device", "ghost")
            } else {
                ("this device is already being taught", "teach")
            };
            return Err(Error::Refused {
                detail: format!(
                    "{already} (session {}); `phonedriver {verb} --stop` ends that first",
                    t.session
                ),
            });
        }
        let device = self.device()?;
        let touches = match device.touches().await {
            Ok(rx) => Some(rx),
            Err(_) if asked.page => None,
            Err(Error::Unsupported { .. }) if asked.ghost => {
                return Err(Error::Unsupported {
                    op: Op::Ghost,
                    reason: if device.hidden_display().is_some() {
                        "a hidden display has no glass to touch; ghost watches the device's own screen"
                    } else {
                        "ghost watches the phone's own touches and frame times: an Android device gives both, an iOS Simulator or iPhone neither"
                    },
                });
            }
            Err(e) => return Err(e),
        };
        if asked.check {
            return Ok(json!({}));
        }
        let tree = device.tree().await?;
        let now = self.build(s, &tree, None);
        let screen = self.screen_of(&tree, now);
        let ghost = if asked.ghost {
            let app = screen.now.header.app.as_ref();
            let mut watch = self.watch_start(app.map(|a| AppId(a.id.clone()))).await?;
            watch.read(&tree, &screen.now);
            Some(watch)
        } else {
            None
        };
        crate::daemon::progress::say(format!("watching {}", device.info().model));
        self.teaching = Some(Teaching {
            session: session.to_string(),
            touches,
            reply: None,
            tell: None,
            before: None,
            steps: Vec::new(),
            unmapped: 0,
            seen: Some(screen),
            stale: None,
            down: None,
            open: None,
            typing: None,
            blanks: BTreeSet::new(),
            last_touch: Instant::now(),
            held: Vec::new(),
            from: asked.from,
            ghost,
        });
        Ok(json!({}))
    }

    /// `teach --stop` and `ghost --stop`: each ends only what it names.
    pub(super) async fn teach_stop(&mut self, asked: &TeachParams) -> Result<Value, Error> {
        let detail = match &self.teaching {
            None if asked.ghost => format!("nothing is being watched on {}", self.id),
            Some(t) if t.ghost.is_some() && !asked.ghost => format!(
                "a ghost watches {} (session {}), nothing is being taught there: `phonedriver ghost --stop` ends the watching",
                self.id, t.session
            ),
            Some(t) if t.ghost.is_none() && asked.ghost => format!(
                "{} is being taught (session {}), no ghost watches it: `phonedriver teach --stop` ends the teaching",
                self.id, t.session
            ),
            _ => return self.teach_end(asked.discard, None).await,
        };
        Err(Error::Refused { detail })
    }

    /// Ends the teaching: reads the screen a last time and answers the call that began it with the steps, or with
    /// nothing when `discard`. `why` says why it ended when no one asked.
    pub(super) async fn teach_end(
        &mut self,
        discard: bool,
        why: Option<&str>,
    ) -> Result<Value, Error> {
        if self.teaching.is_none() {
            return Err(Error::Refused {
                detail: format!("nothing is being taught on {}", self.id),
            });
        }
        if !discard {
            self.teach_read().await;
            self.flush_typing(None);
            let due = self
                .teaching
                .as_ref()
                .and_then(|t| t.ghost.as_ref()?.close_at());
            if let Some(due) = due {
                self.watch_seal(due <= Instant::now(), Instant::now());
                self.watch_read_out().await;
            }
        }
        let Some(mut t) = self.teaching.take() else {
            return Ok(json!({}));
        };
        for s in self.sessions.values_mut() {
            s.set_last(None);
        }
        let count = t.steps.len();
        let answer = if discard {
            Err(Error::Refused {
                detail: "the teaching was stopped and nothing was kept".into(),
            })
        } else {
            let mut done = json!({"steps": std::mem::take(&mut t.steps), "unmapped": t.unmapped, "over": false});
            if let Some(why) = why {
                done["ended"] = json!(why);
            }
            if let Some(before) = t.before.take() {
                done["before"] = json!(before.elements);
            }
            if let Some(watch) = t.ghost.take() {
                super::ghost::finish(watch, &mut done);
            }
            Ok(done)
        };
        if let Some(reply) = t.reply.take() {
            let _ = reply.send((answer, Vec::new(), Vec::new()));
        }
        if let Some(l) = self.lease.as_mut().filter(|l| l.session == t.session) {
            l.last_call = Instant::now();
        }
        Ok(json!({"stopped": true, "steps": count}))
    }

    pub(super) async fn teach_event(&mut self, event: Event) {
        match event {
            Event::Touch(Some((arrived, touch))) => self.teach_touch(arrived, touch).await,
            Event::Touch(None) => {
                if let Some(t) = &mut self.teaching {
                    t.touches = None;
                }
                let ghost = self.teaching.as_ref().is_some_and(|t| t.ghost.is_some());
                self.tell(if ghost {
                    "the device stopped sending its touches; `phonedriver ghost --stop` keeps what was seen".into()
                } else {
                    "the device stopped sending its touches; `phonedriver teach --stop` keeps what was taught".into()
                });
            }
            Event::Quiet => self.teach_read().await,
            Event::Idle => {
                let _ = self.teach_end(false, Some("no touch for 10 minutes")).await;
            }
            Event::Close => {
                if !self.watch_waits() {
                    self.teach_read().await;
                    if self.watch_at_rest().await && !self.teach_queued().await {
                        self.watch_seal(true, Instant::now());
                        self.watch_read_out().await;
                    }
                }
            }
        }
    }

    async fn teach_touch(&mut self, arrived: Instant, touch: Touch) {
        match touch {
            Touch::Down { at } => {
                self.teach_down(at, arrived).await;
                self.watch_read_out().await;
            }
            Touch::Up {
                from,
                to,
                ms,
                fingers,
            } => self.teach_up(from, to, ms, fingers),
            Touch::Unplaced { why } => {
                self.watch_seal(false, arrived);
                self.unmapped(why.to_string());
                self.watch_read_out().await;
            }
        }
    }

    /// Reads the touches that have arrived and wait to be read, and says whether there were any.
    async fn teach_queued(&mut self) -> bool {
        let mut any = false;
        while let Some((arrived, touch)) = self
            .teaching
            .as_mut()
            .and_then(|t| t.touches.as_mut()?.try_recv().ok())
        {
            any = true;
            self.teach_touch(arrived, touch).await;
        }
        any
    }

    /// A significant change of the screen while teaching: it is read again once it is still. Touches already queued
    /// are read first, against the screen as it was (decision D291): a busy daemon finds a touch and the change it
    /// caused waiting side by side, and the touch's path from the glass is the faster of the two.
    pub(super) async fn teach_saw_change(&mut self) {
        self.teach_queued().await;
        if let Some(t) = &mut self.teaching {
            t.stale = Some(Instant::now());
            if let Some(watch) = &mut t.ghost {
                watch.saw_change();
            }
        }
    }

    /// A touch from the live page's takeover, while teaching: the same as one from the glass.
    pub(super) async fn teach_person(&mut self, input: &PersonInput) {
        let PersonInput::Touch { path } = input else {
            return;
        };
        let (Some(first), Some(last)) = (path.first(), path.last()) else {
            return;
        };
        let screen = self.screen_size();
        let at = |p: &[f32; 3]| Point {
            x: p[0].clamp(0.0, 1.0) * screen.w,
            y: p[1].clamp(0.0, 1.0) * screen.h,
        };
        self.teach_down(at(first), Instant::now()).await;
        let ms = (last[2] - first[2]).max(0.0) as u32;
        self.teach_up(at(first), at(last), ms, 1);
    }

    fn screen_of(&self, tree: &RawTree, now: Rendered) -> Screen {
        let sums = now
            .elements
            .iter()
            .filter(|e| secret_field::kind(e).is_some())
            .map(|e| {
                let mut h = std::collections::hash_map::DefaultHasher::new();
                e.value.hash(&mut h);
                (e.r#ref, h.finish())
            })
            .collect();
        Screen {
            now,
            action_key: action_key(tree),
            sums,
        }
    }

    /// Sends a line to the call that began the teaching. A step can quote a label that shows a secret, and these
    /// lines leave by the connection, not by `Daemon::call`'s mask (found by the secrets property).
    pub(super) fn tell(&self, line: String) {
        if let Some(sink) = self.teaching.as_ref().and_then(|t| t.tell.as_ref()) {
            let _ = sink.send(self.secrets.masked(&line));
        }
    }

    fn unmapped(&mut self, why: String) {
        if let Some(t) = &mut self.teaching {
            t.unmapped += 1;
            if let Some(watch) = &mut t.ghost {
                watch.lost_a_touch();
            }
        }
        self.tell(format!("  ? {why}; not saved"));
    }

    /// Tells the touches the screen showed nothing under. Where `now`, read since, has the keyboard over one, it may
    /// have typed before the keyboard could be read. Where a key is says what it types, so no point is given while a
    /// password or code field is on screen.
    fn tell_held(&mut self, held: Vec<(Point, Instant)>, now: Option<&Rendered>) {
        let before = self.teaching.as_ref().and_then(Teaching::screen);
        let secret = before
            .into_iter()
            .chain(now)
            .any(|s| s.elements.iter().any(|e| secret_field::kind(e).is_some()));
        for (at, _) in held {
            let point = format!(" at {:.0},{:.0}", at.x, at.y);
            let (point, comma) = if secret { ("", "") } else { (&*point, ",") };
            if now.is_some_and(|now| on_keyboard(now, at)) {
                self.tell(format!(
                    "  ? a touch{point} before the keyboard could be read: check the typed text for this key"
                ));
            } else {
                self.unmapped(format!(
                    "a touch{point}{comma} where the screen showed nothing"
                ));
            }
        }
    }

    async fn teach_down(&mut self, at: Point, touched: Instant) {
        let Some(t) = &mut self.teaching else { return };
        t.last_touch = touched;
        let unread = t.stale.is_some() || t.seen.is_none();
        let idle = self.watch_idle_frames();
        let (restarted, ()) = tokio::join!(idle, async {
            if unread {
                self.teach_read().await;
            }
        });
        if !restarted {
            self.watch_distrust_frames();
        }
        let seen = self.teaching.as_ref().and_then(|t| t.seen.as_ref());
        let sends = seen.is_some_and(|seen| seen.action_key.is_some_and(|k| holds(&k, at)));
        let on_keys = seen.is_some_and(|seen| on_keyboard(&seen.now, at));
        let unnamed = on_keys && seen.is_some_and(|seen| seen.action_key.is_none());
        let typing_on = on_keys && !sends;
        if unnamed && let Some(watch) = self.teaching.as_mut().and_then(|t| t.ghost.as_mut()) {
            watch.keys_unnamed();
        }
        if !typing_on {
            self.watch_seal(false, touched);
        }
        let Some(t) = &mut self.teaching else { return };
        if let Some(watch) = t.ghost.as_mut().filter(|_| !typing_on) {
            watch.touch_down(touched);
        }
        t.down = t.seen.clone();
        let leaves_field = match (&t.typing, &t.seen) {
            (Some(typing), Some(seen)) => {
                !on_keyboard(&seen.now, at)
                    && !seen
                        .now
                        .index_of(typing.field)
                        .is_some_and(|i| holds(&seen.now.elements[i].bounds, at))
            }
            _ => false,
        };
        if leaves_field {
            self.flush_typing(None);
        }
    }

    fn teach_up(&mut self, from: Point, to: Point, ms: u32, fingers: u8) {
        let screen = self.screen_size();
        let Some(t) = &mut self.teaching else { return };
        let Some(down) = t.down.take() else {
            self.unmapped(format!(
                "a touch at {:.0},{:.0}: the screen under it was not read",
                from.x, from.y
            ));
            return;
        };
        if fingers > 1 {
            self.unmapped(format!(
                "a touch with {fingers} fingers at {:.0},{:.0}",
                from.x, from.y
            ));
            return;
        }
        if ms < LONG_MS
            && down
                .action_key
                .is_some_and(|k| holds(&k, from) && holds(&k, to))
        {
            self.send_off(down.now);
            return;
        }
        let session = t.session.clone();
        let mut s = self.sessions.remove(&session).unwrap_or_default();
        let reading = read(&s, &down.now, screen, from, to, ms);
        match reading {
            Reading::Typing => {}
            Reading::Nothing => {
                if let Some(t) = &mut self.teaching {
                    t.held.push((from, Instant::now()));
                }
            }
            Reading::Step(action, line) => {
                s.set_last(Some(down.now.clone()));
                let step = Kept::of(&action, &s).done(&line, None);
                self.sessions.insert(session, s);
                let tap = matches!(action, Action::Tap { .. }).then_some(from);
                self.push(step, line.clone(), Some(down.now.clone()));
                self.watch_step(line, tap, &down.now);
                return;
            }
        }
        self.sessions.insert(session, s);
    }

    /// The step just saved was done on `on`: a ghost watches what follows it.
    fn watch_step(&mut self, line: String, tap: Option<Point>, on: &Rendered) {
        if let Some(t) = &mut self.teaching {
            let n = t.from + t.steps.len();
            if let Some(watch) = &mut t.ghost {
                let opens = !keyboard_up(on)
                    && tap.and_then(|at| receiver(on, at)).is_some_and(|e| {
                        e.role.is_text_entry() || e.actions.contains(Actions::EDIT)
                    });
                watch.step(n, line, tap, on, opens);
                t.stale = Some(Instant::now());
            }
        }
    }

    /// The keyboard's action key was tapped. What was typed and not yet saved becomes one `type --submit` step;
    /// otherwise the step is the key itself.
    fn send_off(&mut self, on: Rendered) {
        let line = match self.flush_typing(Some(&on)) {
            Some(line) => line,
            None => {
                let Some(t) = &self.teaching else { return };
                let session = t.session.clone();
                let mut s = self.sessions.remove(&session).unwrap_or_default();
                s.set_last(Some(on.clone()));
                let line = "press enter".to_string();
                let key = Action::Press {
                    key: "enter".into(),
                };
                let step = Kept::of(&key, &s).done(&line, None);
                self.sessions.insert(session, s);
                self.push(step, line.clone(), Some(on.clone()));
                line
            }
        };
        self.watch_step(line, None, &on);
    }

    fn push(&mut self, step: Value, line: String, on: Option<Rendered>) {
        let Some(t) = &mut self.teaching else { return };
        t.steps.push(step);
        let n = t.steps.len();
        if let Some(screen) = &on {
            t.before = Some(screen.clone());
        }
        t.open = on.map(|screen| (n - 1, screen));
        let n = n + t.from;
        self.tell(format!("{n:>3} {line}"));
    }

    /// Reads the screen: what a person typed since the last read, and whether the last step changed the screen.
    async fn teach_read(&mut self) {
        let Some(t) = &mut self.teaching else { return };
        t.stale = None;
        let held = std::mem::take(&mut t.held);
        let session = t.session.clone();
        let tree = match self.device() {
            Ok(device) => device.tree().await,
            Err(e) => Err(e),
        };
        let tree = match tree {
            Ok(tree) => tree,
            Err(e) => {
                self.tell_held(held, None);
                self.tell(format!("  ? the screen could not be read: {e}"));
                if let Some(t) = &mut self.teaching {
                    t.seen = None;
                }
                return;
            }
        };
        let mut s = self.sessions.remove(&session).unwrap_or_default();
        let now = self.build(&mut s, &tree, None);
        if let Some(watch) = self.teaching.as_mut().and_then(|t| t.ghost.as_mut()) {
            watch.read(&tree, &now);
        }
        let screen = self.screen_of(&tree, now);
        self.tell_held(held, Some(&screen.now));
        let typed = self
            .teaching
            .as_ref()
            .and_then(|t| t.seen.as_ref())
            .map(|before| typed_into(&s, before, &screen));
        self.sessions.insert(session, s);
        for typing in typed.into_iter().flatten() {
            let same = self
                .teaching
                .as_ref()
                .and_then(|t| t.typing.as_ref())
                .is_some_and(|t| t.field == typing.field);
            if same {
                if let Some(t) = self.teaching.as_mut().and_then(|t| t.typing.as_mut()) {
                    (t.value, t.cut) = (typing.value, typing.cut);
                }
            } else {
                self.flush_typing(None);
                if let Some(t) = &mut self.teaching {
                    t.typing = Some(typing);
                }
            }
        }
        let gone = self.teaching.as_ref().is_some_and(|t| {
            t.typing
                .as_ref()
                .is_some_and(|typing| screen.now.index_of(typing.field).is_none())
        });
        if gone {
            self.flush_typing(None);
        }
        let mut screen = screen;
        self.secrets
            .with(super::wait::typed_secrets(&mut screen.now));
        let Some(t) = &mut self.teaching else { return };
        if let Some((i, before)) = t.open.take() {
            let changed = match diff(&before, &screen.now) {
                DiffOrFull::Full => true,
                DiffOrFull::Diff(changes) => !changes.is_empty(),
            };
            t.steps[i]["changed"] = json!(changed);
        }
        t.seen = Some(screen);
    }

    /// Saves the text a person typed into a field as a step: a blank with what they typed as its example, or, in a
    /// password, code or card-code field, a secret a replay asks for. `sent` is the screen the keyboard's action key
    /// was tapped on right after it: the step then submits, and its line is given.
    fn flush_typing(&mut self, sent: Option<&Rendered>) -> Option<String> {
        let t = self.teaching.as_mut()?;
        let typing = t.typing.take()?;
        let submit = sent.is_some() && (typing.secret || !typing.value.is_empty());
        let flag = if submit { " --submit" } else { "" };
        let (action, line) = if typing.secret {
            (
                Action::Type {
                    text: String::new(),
                    into: Some(typing.into.clone()),
                    mode: None,
                    secret: true,
                    submit,
                    append: false,
                },
                format!("type secret --into{}{flag}", shown(&typing.into)),
            )
        } else if typing.value.is_empty() {
            (
                Action::Clear {
                    target: typing.into.clone(),
                },
                format!("clear{}", shown(&typing.into)),
            )
        } else {
            let name = blank_name(&typing.label, &mut t.blanks);
            let text = if typing.cut || typing.value.contains("}}") {
                format!("{{{{{name}}}}}")
            } else {
                format!("{{{{{name}:{}}}}}", typing.value)
            };
            let line = format!("type {text} --into{}{flag}", shown(&typing.into));
            (
                Action::Type {
                    text,
                    into: Some(typing.into.clone()),
                    mode: None,
                    secret: false,
                    submit,
                    append: false,
                },
                line,
            )
        };
        let session = t.session.clone();
        let mut s = self.sessions.remove(&session).unwrap_or_default();
        s.set_last(Some(typing.on));
        let step = Kept::of(&action, &s).done(&line, None);
        self.sessions.insert(session, s);
        self.push(step, line.clone(), sent.filter(|_| submit).cloned());
        submit.then_some(line)
    }
}

/// The fields whose text changed between two reads of one screen, each named as on the screen before.
fn typed_into(s: &Session, before: &Screen, after: &Screen) -> Vec<Typing> {
    after
        .now
        .elements
        .iter()
        .filter(|e| e.role.is_text_entry() || e.actions.contains(Actions::EDIT))
        .filter_map(|e| {
            let was = &before.now.elements[before.now.index_of(e.r#ref)?];
            let secret = secret_field::kind(e).is_some();
            let changed = if secret {
                before.sums.get(&e.r#ref) != after.sums.get(&e.r#ref)
            } else {
                was.value != e.value
            };
            if !changed {
                return None;
            }
            let into = named(s, &before.now, was).unwrap_or(Target::Point { point: center(was) });
            Some(Typing {
                field: e.r#ref,
                into,
                secret,
                value: if secret {
                    String::new()
                } else {
                    e.value.clone().unwrap_or_default()
                },
                cut: e.state.contains(ElementState::CUT),
                label: was
                    .label
                    .clone()
                    .or_else(|| was.hint.clone())
                    .unwrap_or_default(),
                on: before.now.clone(),
            })
        })
        .collect()
}

/// What a touch from `from` to `to` that lasted `ms` was, on the screen `now` it began on.
fn read(s: &Session, now: &Rendered, screen: Size, from: Point, to: Point, ms: u32) -> Reading {
    let (dx, dy) = (to.x - from.x, to.y - from.y);
    if on_keyboard(now, from) {
        return Reading::Typing;
    }
    if dx.hypot(dy) < SLOP {
        let Some(e) = receiver(now, from) else {
            return Reading::Nothing;
        };
        let target = name(s, now, e, from);
        let long = (ms >= LONG_MS).then_some(ms / 100 * 100);
        let verb = if long.is_some() { "long-press" } else { "tap" };
        let line = format!("{verb}{}", shown(&target));
        return Reading::Step(
            Action::Tap {
                target,
                count: None,
                long,
                select: None,
            },
            line,
        );
    }
    let across = dx.abs() > dy.abs();
    let press =
        |key: &str| Reading::Step(Action::Press { key: key.into() }, format!("press {key}"));
    if across && (from.x < EDGE || from.x > screen.w - EDGE) {
        return press("back");
    }
    if !across && dy < 0.0 && from.y > screen.h - EDGE {
        return press("home");
    }
    let finger = match (across, dx < 0.0, dy < 0.0) {
        (true, true, _) => Direction::Left,
        (true, false, _) => Direction::Right,
        (false, _, true) => Direction::Up,
        (false, _, false) => Direction::Down,
    };
    if let Some(list) = scrolls(now, from, finger.opposite()) {
        let direction = finger.opposite();
        let within = (!largest(now, list)).then(|| named(s, now, list)).flatten();
        let line = format!(
            "scroll {}{}",
            direction.name(),
            within
                .as_ref()
                .map(|w| format!(" --in{}", shown(w)))
                .unwrap_or_default()
        );
        return Reading::Step(
            Action::Scroll {
                direction,
                within,
                until: None,
                max: None,
                collect: None,
            },
            line,
        );
    }
    let start = match receiver(now, from) {
        Some(e) => name(s, now, e, from),
        None => Target::Point {
            point: PointJson {
                x: from.x,
                y: from.y,
            },
        },
    };
    let span = if across { screen.w } else { screen.h };
    let distance = ((dx.hypot(dy) / span.max(1.0)).clamp(0.05, 1.0) * 100.0).round() / 100.0;
    let line = format!(
        "swipe {} --from{} --distance {distance}",
        finger.name(),
        shown(&start)
    );
    Reading::Step(
        Action::Swipe {
            direction: finger,
            from: Some(start),
            distance: Some(distance),
            fast: ms < 250,
        },
        line,
    )
}

/// Gboard names the key that is Go, Search, Send, Done or Next, on the API 37 emulator. A keyboard that names no such
/// key is not told apart from one being typed on.
fn action_key(tree: &RawTree) -> Option<Rect> {
    tree.nodes
        .iter()
        .find(|n| {
            n.resource_id
                .as_deref()
                .is_some_and(|id| id.ends_with(":id/key_pos_ime_action"))
                && tree
                    .windows
                    .iter()
                    .any(|w| w.id == n.window && w.kind == "input_method")
        })
        .map(|n| n.bounds)
}

fn holds(r: &Rect, at: Point) -> bool {
    r.w > 0.0 && at.x >= r.x && at.x <= r.x + r.w && at.y >= r.y && at.y <= r.y + r.h
}

fn area(e: &Element) -> f32 {
    e.bounds.w * e.bounds.h
}

fn center(e: &Element) -> PointJson {
    PointJson {
        x: e.bounds.x + e.bounds.w / 2.0,
        y: e.bounds.y + e.bounds.h / 2.0,
    }
}

pub(super) fn keyboard_up(now: &Rendered) -> bool {
    now.header.keyboard.is_some() || now.elements.iter().any(|e| e.role == Role::Keyboard)
}

/// Whether `at` is on the keyboard: its window's frame where the device gives one. On the API 37 emulator the
/// keyboard's root node spans 54 to 923 of a 923 point screen while its window is 553 to 923.
fn on_keyboard(now: &Rendered, at: Point) -> bool {
    match &now.header.keyboard {
        Some(frame) => holds(frame, at),
        None => now
            .elements
            .iter()
            .any(|e| e.role == Role::Keyboard && holds(&e.bounds, at)),
    }
}

fn takes_touch(e: &Element) -> bool {
    e.actions
        .intersects(Actions::TAP | Actions::LONG_PRESS | Actions::EDIT)
        || matches!(
            e.role,
            Role::Button
                | Role::Link
                | Role::Switch
                | Role::Checkbox
                | Role::Radio
                | Role::Tab
                | Role::MenuItem
        )
        || e.role.is_text_entry()
}

/// The element a touch at `at` went to: the smallest that holds the point and takes a touch, else the smallest
/// labelled one, else the smallest at all.
fn receiver(now: &Rendered, at: Point) -> Option<&Element> {
    let mut under: Vec<&Element> = now
        .elements
        .iter()
        .filter(|e| holds(&e.bounds, at))
        .collect();
    under.sort_by(|a, b| area(a).total_cmp(&area(b)));
    under
        .iter()
        .find(|e| takes_touch(e))
        .or_else(|| under.iter().find(|e| e.label.is_some()))
        .or_else(|| under.first())
        .copied()
}

/// The element that scrolls `way` under `at`, the smallest of them.
fn scrolls(now: &Rendered, at: Point, way: Direction) -> Option<&Element> {
    let flag = scroll_flag(way);
    now.elements
        .iter()
        .filter(|e| e.actions.contains(flag) && holds(&e.bounds, at))
        .min_by(|a, b| area(a).total_cmp(&area(b)))
}

fn scroll_flag(way: Direction) -> Actions {
    match way {
        Direction::Up => Actions::SCROLL_UP,
        Direction::Down => Actions::SCROLL_DOWN,
        Direction::Left => Actions::SCROLL_LEFT,
        Direction::Right => Actions::SCROLL_RIGHT,
    }
}

/// Whether `list` is the largest element that scrolls, the one `scroll` takes when it is named none.
fn largest(now: &Rendered, list: &Element) -> bool {
    now.elements
        .iter()
        .filter(|e| e.actions.intersects(Actions::SCROLL))
        .max_by(|a, b| area(a).total_cmp(&area(b)))
        .is_some_and(|big| big.r#ref == list.r#ref)
}

/// How a step names `e`, as an agent would have: its label or hint with its role, else an id the app gave it, else
/// a labelled element inside it under the finger, and only when nothing there has a name, the point itself.
fn name(s: &Session, now: &Rendered, e: &Element, at: Point) -> Target {
    if let Some(t) = named(s, now, e) {
        return match t {
            Target::Id {
                id,
                text: None,
                role,
            } => Target::Id {
                id,
                text: row_label(now, e),
                role,
            },
            t => t,
        };
    }
    let mut inside: Vec<&Element> = now
        .elements
        .iter()
        .filter(|c| c.label.is_some() && holds(&c.bounds, at) && area(c) < area(e))
        .collect();
    inside.sort_by(|a, b| area(a).total_cmp(&area(b)));
    inside
        .into_iter()
        .find_map(|c| named(s, now, c))
        .unwrap_or(Target::Point {
            point: PointJson { x: at.x, y: at.y },
        })
}

/// A name that finds `e` and nothing else on `now`: its label or a hint with its role, else its app-given id.
fn named(s: &Session, now: &Rendered, e: &Element) -> Option<Target> {
    let finds = |t: &Target| {
        s.resolve(t, now)
            .is_ok_and(|found| found.element.is_some_and(|f| f.r#ref == e.r#ref))
    };
    let texts = e
        .label
        .as_deref()
        .into_iter()
        .chain(e.hint.as_deref().into_iter().flat_map(|h| h.split(" · ")))
        .map(str::trim)
        .filter(|t| !t.is_empty());
    for text in texts {
        let t = Target::Text {
            text: text.to_string(),
            role: Some(e.role),
        };
        if finds(&t) {
            return Some(t);
        }
    }
    let id = e.id.clone().filter(|id| !id.starts_with("android:id/"))?;
    finds(&Target::Id {
        id: id.clone(),
        text: None,
        role: None,
    })
    .then(|| Target::Id {
        id,
        text: e.label.clone(),
        role: Some(e.role),
    })
}

/// What a person reads beside a control that has no label of its own (Settings' Wi-Fi switch, beside "Use Wi-Fi"):
/// the smallest labelled element across the same row.
fn row_label(now: &Rendered, e: &Element) -> Option<String> {
    let middle = e.bounds.y + e.bounds.h / 2.0;
    now.elements
        .iter()
        .filter(|o| {
            o.r#ref != e.r#ref
                && o.label.is_some()
                && o.bounds.y <= middle
                && middle <= o.bounds.y + o.bounds.h
                && o.bounds.h <= e.bounds.h.max(48.0) * 3.0
        })
        .min_by(|a, b| area(a).total_cmp(&area(b)))
        .and_then(|o| o.label.clone())
}

/// A target as a step line shows it: ` switch "Wi-Fi"`, ` "Network & internet"`, ` 120,400`.
fn shown(t: &Target) -> String {
    let quoted = |text: &str, role: &Option<Role>| match role {
        Some(
            r @ (Role::Switch
            | Role::Checkbox
            | Role::Radio
            | Role::Tab
            | Role::TextField
            | Role::SearchField
            | Role::SecureField
            | Role::Slider
            | Role::Link),
        ) => format!(" {} {text:?}", r.name()),
        _ => format!(" {text:?}"),
    };
    match t {
        Target::Text { text, role } => quoted(text, role),
        Target::Id {
            text: Some(text),
            role,
            ..
        } => quoted(text, role),
        Target::Id { id, .. } => format!(" {id}"),
        Target::Point { point } => format!(" {:.0},{:.0}", point.x, point.y),
        Target::Ref { r#ref } => format!(" @e{}", r#ref.0),
    }
}

/// The name of a blank for text typed into a field with this label: `name` for "Name", `e_mail` for "E-mail",
/// `text` when the label gives nothing, and a number after a name already taken.
fn blank_name(label: &str, used: &mut BTreeSet<String>) -> String {
    let words: String = label
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { ' ' })
        .collect();
    let mut base = words.split_whitespace().collect::<Vec<_>>().join("_");
    base.truncate(BLANK_CHARS);
    let base = base.trim_end_matches('_').to_string();
    let base = if base.is_empty() || base == crate::variables::RUN {
        "text".to_string()
    } else {
        base
    };
    let mut name = base.clone();
    let mut n = 2;
    while used.contains(&name) {
        name = format!("{base}{n}");
        n += 1;
    }
    used.insert(name.clone());
    name
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_blank_is_named_after_its_label_once() {
        let mut used = BTreeSet::new();
        assert_eq!(blank_name("Name", &mut used), "name");
        assert_eq!(blank_name("Name", &mut used), "name2");
        assert_eq!(blank_name("E-mail address", &mut used), "e_mail_address");
        assert_eq!(blank_name("", &mut used), "text");
        assert_eq!(blank_name("run", &mut used), "text2");
    }
}
