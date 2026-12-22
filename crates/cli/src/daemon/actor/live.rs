use phonedriver_video::compose;

use super::*;

/// A recording in progress: its file, when it began, how many actions are in its steps file, and the copy it is
/// handed back as when more than the device's own file was asked for.
pub(super) struct Taping {
    pub(super) path: PathBuf,
    pub(super) began: Instant,
    pub(super) steps: u32,
    pub(super) copy: Option<Copied>,
}

/// A copy at a constant frame rate (decision D1126), with the screen its taps are measured on.
pub(super) struct Copied {
    pub(super) fps: u32,
    pub(super) ripples: bool,
    pub(super) screen: Size,
}

/// The paths whose copy is being made; a `record start` to one of them is refused, so the copy cannot overwrite the
/// new recording.
pub(super) type Copies = Arc<Mutex<HashSet<PathBuf>>>;

/// A copy being made off the actor (decision D1174): the `record stop` reply waits for it, the device does not. The
/// copy runs to its end whether or not anyone waits for it.
pub(super) struct Copying {
    fps: u32,
    ripples: bool,
    path: PathBuf,
    work: tokio::task::JoinHandle<Result<compose::Composed, String>>,
}

/// Holds a path in [`Copies`] while its copy is made.
struct Making {
    copies: Copies,
    path: PathBuf,
}

impl Drop for Making {
    fn drop(&mut self) {
        self.copies
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.path);
    }
}

/// The key a recording's path has in [`Copies`].
pub(super) fn copy_key(path: &std::path::Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

impl Copying {
    pub(super) fn begin(
        copies: &Copies,
        path: PathBuf,
        copy: &Copied,
        taps: Vec<compose::Tap>,
    ) -> Copying {
        let spec = compose::Composition {
            fps: copy.fps,
            screen: (copy.screen.w, copy.screen.h),
            taps,
        };
        let key = copy_key(&path);
        copies
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key.clone());
        let making = Making {
            copies: copies.clone(),
            path: key,
        };
        let source = path.clone();
        let work = tokio::task::spawn_blocking(move || {
            let _making = making;
            compose::compose(&source, &source, &spec).map_err(|e| e.to_string())
        });
        Copying {
            fps: copy.fps,
            ripples: copy.ripples,
            path,
            work,
        }
    }

    /// `reply` with what the copy made, once it is made.
    pub(super) async fn fill(self, mut reply: Value) -> Value {
        let fps = self.fps;
        let made = crate::daemon::progress::after_a_second(
            || format!("making the {fps} fps copy"),
            self.work,
        )
        .await
        .map_err(|e| e.to_string())
        .and_then(|made| made);
        match made {
            Ok(made) => {
                reply["ms"] = json!(made.recorded.ms);
                reply["frames"] = json!(made.recorded.frames);
                reply["width"] = json!(made.recorded.width);
                reply["height"] = json!(made.recorded.height);
                reply["fps"] = json!(fps);
                reply["pictures"] = json!(made.pictures);
                if self.ripples {
                    reply["ripples"] = json!(made.ripples);
                }
            }
            Err(why) => reply["uncomposed"] = json!(why),
        }
        reply["bytes"] = json!(std::fs::metadata(&self.path).map(|m| m.len()).unwrap_or(0));
        reply
    }
}

impl Taping {
    pub(super) fn steps_path(&self) -> PathBuf {
        let mut name = self.path.clone().into_os_string();
        name.push(".steps.jsonl");
        PathBuf::from(name)
    }

    /// Adds an action that began at `at` to the steps file.
    pub(super) fn step(&mut self, at: Instant, summary: &str, landed: Option<Point>) {
        use std::io::Write;
        let mut line =
            json!({"t_ms": at.duration_since(self.began).as_millis() as u64, "summary": summary});
        if let Some(p) = landed {
            line["at"] = json!(p);
        }
        let written = crate::private::options()
            .create(true)
            .append(true)
            .open(self.steps_path())
            .and_then(|mut file| writeln!(file, "{line}"));
        if written.is_ok() {
            self.steps += 1;
        }
    }
}

pub(super) struct Lease {
    pub(super) session: String,
    pub(super) last_call: Instant,
    pub(super) terminal: bool,
    /// Held for a watcher: any other session takes the device at once, and it stays connected.
    pub(super) viewer: bool,
    /// Held by a person on the live page: no other session takes it, and it does not lapse (decision D172).
    pub(super) person: bool,
}

/// What a device was last opened over, and what was opened.
pub(super) struct Opened {
    pub(super) over: String,
    pub(super) display: DisplayMode,
    pub(super) hidden: Option<u32>,
    pub(super) agent: Option<String>,
}

/// How long a call whose connection was given up on is waited for to fail by itself.
pub(super) const SEVERED: Duration = Duration::from_secs(2);

pub(super) struct Live {
    pub(super) device: Arc<dyn Device>,
    pub(super) display: DisplayMode,
    pub(super) frames: Frames,
    pub(super) events: broadcast::Receiver<DeviceEvent>,
    pub(super) motion: Option<Arc<phonedriver_core::motion::Tracker>>,
    pub(super) screen: Size,
    pub(super) ledger_key: tokio::sync::OnceCell<String>,
}

impl Live {
    pub(super) fn screen(&self) -> Size {
        self.device.current_screen().unwrap_or(self.screen)
    }
}

/// The device's frames in order. Its channel holds only the newest, so the frames it skipped while the actor awaited
/// something else are taken from `Device::frames_after`, as far as the device still holds them.
pub(super) struct Frames {
    pub(super) rx: watch::Receiver<FrameRef>,
    pub(super) unread: std::collections::VecDeque<FrameRef>,
    pub(super) newest: u64,
}

impl Frames {
    pub(super) fn new(rx: watch::Receiver<FrameRef>) -> Frames {
        let newest = rx.borrow().seq;
        Frames {
            rx,
            unread: Default::default(),
            newest,
        }
    }

    /// Takes the newest frame and leaves every frame before it unread, as at the start of an action.
    pub(super) fn skip(&mut self) -> FrameRef {
        let latest = *self.rx.borrow_and_update();
        self.unread.clear();
        self.newest = self.newest.max(latest.seq);
        latest
    }

    pub(super) async fn next(&mut self, device: &dyn Device) -> Option<FrameRef> {
        if let Some(f) = self.unread.pop_front() {
            return Some(f);
        }
        self.rx.changed().await.ok()?;
        self.take_newest(device)
    }

    /// The newest frame, with the ones the watch skipped over, when one has come since the last one taken: `next`
    /// without the wait, for a reader that must never hold up what it is doing (`checked.rs`). No frame is waited
    /// for, so a device that keeps sending them cannot keep this from returning.
    pub(super) fn try_next(&mut self, device: &dyn Device) -> Option<FrameRef> {
        if let Some(f) = self.unread.pop_front() {
            return Some(f);
        }
        self.rx.has_changed().ok().filter(|new| *new)?;
        self.take_newest(device)
    }

    fn take_newest(&mut self, device: &dyn Device) -> Option<FrameRef> {
        let newest = *self.rx.borrow_and_update();
        if newest.seq > self.newest.saturating_add(1) {
            let (after, upto) = (self.newest, newest.seq);
            self.unread.extend(
                device
                    .frames_after(after)
                    .into_iter()
                    .filter(|f| f.seq > after && f.seq < upto),
            );
        }
        self.newest = newest.seq;
        self.unread.push_back(newest);
        self.unread.pop_front()
    }
}

pub(super) struct Read {
    pub(super) at: Duration,
    pub(super) heard: u64,
    pub(super) tree: RawTree,
}

pub(super) type Inflight = (
    Duration,
    u64,
    std::pin::Pin<Box<dyn std::future::Future<Output = Result<RawTree, Error>> + Send>>,
);

/// A tree read during the settle: the newest one that started after the last significant frame, and whether the one
/// before it (also after that frame) agrees with it.
pub(super) struct Probe {
    pub(super) tree: RawTree,
    pub(super) at: Duration,
    /// How many window events had been heard when the read began (see `aim.rs`).
    pub(super) heard: u64,
    pub(super) stable: bool,
    /// The settle ended on the next step's target (`Actor::ready`), so this tree is one of two that agree on it.
    pub(super) ready: bool,
}

/// A read that found the next step's target: where, when the read began, and how long the tree was.
#[derive(Clone, Copy)]
pub(super) struct Found {
    pub(super) bounds: Rect,
    pub(super) at: Duration,
    pub(super) nodes: usize,
}

pub(super) fn probe_of(mut reads: Vec<Read>, last: Duration) -> Option<Probe> {
    reads.retain(|r| r.at >= last + READ_LAG);
    let newest = reads.pop()?;
    let stable = reads.last().is_some_and(|r| r.tree == newest.tree);
    Some(Probe {
        tree: newest.tree,
        at: newest.at,
        heard: newest.heard,
        stable,
        ready: false,
    })
}

pub(super) async fn finished(
    inflight: &mut Option<Inflight>,
) -> (Duration, u64, Result<RawTree, Error>) {
    let Some((at, heard, read)) = inflight.as_mut() else {
        return pending().await;
    };
    let (at, heard) = (*at, *heard);
    let result = read.as_mut().await;
    *inflight = None;
    (at, heard, result)
}

pub(super) enum Signal {
    Frame(FrameRef),
    Window,
    /// The event channel dropped what it could not keep: a change nobody here saw.
    Lost,
    Display(Size),
    Power,
    Gone,
    Stopped,
}

/// On a device that does not push its power state, a screen found on and unlocked stays that way for this long
/// unless a window or display event says otherwise: reading the power state costs a round trip on every action.
pub(super) const AWAKE_REUSE: Duration = Duration::from_secs(1);
/// How long the screen read for a point tap's guard check may serve the next point tap, while no window change or
/// repaint of a quarter of the screen has arrived since.
pub(super) const GUARD_VIEW_REUSE: Duration = Duration::from_secs(1);

impl Actor {
    /// The settle parameters for a call that only observes. Right after an action that was sent without settling, the
    /// effect may not have shown yet (a frame takes 100 to 300 ms to arrive), so quiet right now proves nothing:
    /// wait for the first change from the action's own start.
    pub(super) fn observe(
        &mut self,
        mut cfg: Config,
        expect_change_ms: Option<u64>,
    ) -> (Config, Duration) {
        let now = self.now();
        let window = expect_change_ms
            .map(Duration::from_millis)
            .or(Config::action().expect_change);
        match self.unobserved.take() {
            Some(t) if window.is_some_and(|w| now.saturating_sub(t) < w) => {
                cfg.expect_change = window;
                (cfg, t)
            }
            _ => {
                self.during.clear();
                (cfg, now)
            }
        }
    }

    pub(super) fn absorb(&mut self, sig: Signal, at: Duration) -> Option<Input> {
        if matches!(sig, Signal::Lost) {
            self.shadow.lost();
        }
        let input = match sig {
            Signal::Frame(f) => {
                let gap = self
                    .frame_seq
                    .is_some_and(|seen| f.seq > seen.saturating_add(1));
                if gap || self.frame_seq.is_none() {
                    self.frames_missed = true;
                }
                if gap {
                    self.shadow.lost();
                }
                self.frame_seq = Some(f.seq);
                self.shown_to = f.device_us.map(|t| self.shown_to.map_or(t, |s| s.max(t)));
                self.why.frame(f.changed_area_pt2);
                // Observed on the API 37 emulator under load: frames reached the daemon 0.8 to 10.5 s after the
                // screen showed them, and a tap that changed nothing replied `still animating` on the earlier steps'
                // frames.
                if f.shown_by
                    .zip(self.action_began)
                    .is_some_and(|(shown_by, began)| shown_by < began)
                {
                    return None;
                }
                let (changed_area_pt2, changed_box) =
                    match self.motion().and_then(|m| m.take_outside()) {
                        Some(outside) => (outside.area, outside.bounds.unwrap_or_else(zero)),
                        None => (f.changed_area_pt2, f.changed_box.unwrap_or_else(zero)),
                    };
                let in_a_bar = changed_area_pt2 > 0.0
                    && !self.bars_touched
                    && self
                        .device()
                        .is_ok_and(|d| d.system_bars().iter().any(|bar| bar.contains(changed_box)));
                if in_a_bar {
                    Input::Frame {
                        changed_area_pt2: 0.0,
                        changed_box: zero(),
                    }
                } else {
                    Input::Frame {
                        changed_area_pt2,
                        changed_box,
                    }
                }
            }
            Signal::Window | Signal::Lost => {
                self.windows_heard += 1;
                if self.window_heard_at.len() < 16 {
                    self.window_heard_at.push(unix_ms());
                }
                self.release_motion();
                if !self.power_is_pushed() {
                    self.awake = None;
                }
                Input::WindowChanged
            }
            Signal::Display(screen) => {
                self.release_motion();
                self.awake = None;
                if let Some(l) = &mut self.live {
                    l.screen = screen;
                }
                Input::WindowChanged
            }
            Signal::Gone => {
                self.live = None;
                self.awake = None;
                return None;
            }
            Signal::Power => {
                self.awake = None;
                self.power_heard = true;
                return None;
            }
            Signal::Stopped => {
                self.lease = None;
                return None;
            }
        };
        let significant = match input {
            Input::WindowChanged => true,
            Input::Frame {
                changed_area_pt2, ..
            } => changed_area_pt2 > Config::action().significant_area,
        };
        if significant {
            self.recent = Some((at, input));
        }
        let rect = self.screen_rect();
        let reshaped = match input {
            Input::WindowChanged => true,
            Input::Frame {
                changed_area_pt2, ..
            } => changed_area_pt2 > rect.w * rect.h / 4.0,
        };
        if reshaped {
            self.reshaped = Some(at);
        }
        Some(input)
    }

    pub(super) fn acquire(
        &mut self,
        session: &str,
        terminal: bool,
        share: bool,
    ) -> Result<(), Error> {
        let now = Instant::now();
        if let Some(t) = self.teaching.as_ref().filter(|t| t.session != session) {
            return Err(Error::DeviceBusy {
                id: self.id.clone(),
                held_by: t.session.clone(),
                idle_s: 0,
                expires_s: 0,
            });
        }
        let fresh = Lease {
            session: session.to_string(),
            last_call: now,
            terminal,
            viewer: false,
            person: false,
        };
        match &mut self.lease {
            Some(l) if l.session == session => l.last_call = now,
            Some(l) if l.viewer => self.lease = Some(fresh),
            Some(l) if l.person => {
                return Err(Error::DeviceBusy {
                    id: self.id.clone(),
                    held_by: l.session.clone(),
                    idle_s: 0,
                    expires_s: 0,
                });
            }
            Some(l) if share => l.last_call = now,
            Some(l) => {
                let idle = now.saturating_duration_since(l.last_call);
                let hold = if l.terminal { TERMINAL_HOLD } else { LEASE_TTL };
                if l.terminal && idle >= hold {
                    self.lease = Some(fresh);
                    return Ok(());
                }
                return Err(Error::DeviceBusy {
                    id: self.id.clone(),
                    held_by: l.session.clone(),
                    idle_s: idle.as_secs(),
                    expires_s: hold.saturating_sub(idle).as_secs(),
                });
            }
            None => self.lease = Some(fresh),
        }
        Ok(())
    }

    pub(super) async fn ensure_live(&mut self, display: DisplayMode) -> Result<(), Error> {
        self.open_live(display, false).await
    }

    /// `again`: the device was open and its connection went, so only the same running device is taken.
    pub(super) async fn open_live(
        &mut self,
        display: DisplayMode,
        again: bool,
    ) -> Result<(), Error> {
        if self.live.as_ref().is_some_and(|l| l.display == display) {
            return Ok(());
        }
        if self.live.take().is_some() {
            self.forget_the_agent();
        }
        self.awake = None;
        self.guard_view = None;
        self.forget_apps();
        let mut device = match again {
            true => self.source.connect_again(&self.id, display).await?,
            false => self.source.connect_on(&self.id, display).await?,
        };
        if let Some(scope) = &self.scope {
            device = Arc::new(ScopedDevice::new(device, scope.clone()));
        }
        self.stops.hear(&self.id, &*device);
        let device: Arc<dyn Device> = Arc::new(crate::daemon::stop::Stoppable::new(
            device,
            self.stops.clone(),
            &self.id,
            self.inputs.clone(),
            self.tape.clone(),
        ));
        if let Some(over) = self.source.over(&self.id) {
            self.note_the_connection(Opened {
                over,
                display,
                hidden: device.hidden_display(),
                agent: device.agent(),
            });
        }
        let frames = device
            .frames()
            .unwrap_or_else(|| watch::channel(FrameRef::default()).1);
        let events = device.events();
        let motion = device.motion();
        let screen = device.info().screen;
        let names = self.names.clone();
        let kept = self.apps.clone();
        let for_names = device.clone();
        tokio::spawn(async move {
            let (apps, home) = tokio::join!(for_names.apps(), for_names.home_app());
            if let Ok(apps) = apps {
                let mut map = names.lock().unwrap_or_else(|e| e.into_inner());
                for a in &apps {
                    map.insert(a.id.0.clone(), a.name.clone());
                }
                kept.lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get_or_insert(apps);
            }
            if let Ok(Some(home)) = home {
                let mut map = names.lock().unwrap_or_else(|e| e.into_inner());
                map.insert(home.0, "the home screen".into());
            }
        });
        self.keep_the_profile_of(&*device);
        self.recent = Some((self.now(), Input::WindowChanged));
        self.why.named(&*device);
        self.live = Some(Live {
            device,
            display,
            frames: Frames::new(frames),
            events,
            motion,
            screen,
            ledger_key: tokio::sync::OnceCell::new(),
        });
        Ok(())
    }

    /// Remembers what was just opened, and has the next reply say so when it is over another connection, or on
    /// another agent where the last one was not closed by a call.
    pub(super) fn note_the_connection(&mut self, now: Opened) {
        if let Some(was) = &self.opened_on {
            let moved = was.over != now.over;
            let replaced = was.agent.is_some() && was.agent != now.agent;
            let emptied = was.hidden.is_some() && (replaced || (moved && was.hidden != now.hidden));
            let line = match (moved, replaced || emptied) {
                (true, true) if emptied => Some(format!(
                    "moved from {} to {}; the agent did not outlive the move, so the hidden screen is new and empty",
                    was.over, now.over
                )),
                (true, true) => Some(format!(
                    "moved from {} to {}; the agent did not outlive the move",
                    was.over, now.over
                )),
                (true, false) => Some(format!("moved from {} to {}", was.over, now.over)),
                (false, true) if emptied => Some(format!(
                    "the agent on {} was replaced, so the hidden screen is new and empty",
                    now.over
                )),
                (false, true) => Some(format!("the agent on {} was replaced", now.over)),
                (false, false) => None,
            };
            self.moved = line.or(self.moved.take());
            if moved && !self.source.encrypted(&self.id) {
                self.downgraded = Some(format!("moved from {} to {}", was.over, now.over));
            }
        }
        if self.source.encrypted(&self.id) {
            self.downgraded = None;
        }
        self.opened_on = Some(now);
    }

    /// A call is about to close or restart the agent, so another one afterwards is no news.
    pub(super) fn forget_the_agent(&mut self) {
        if let Some(opened) = &mut self.opened_on {
            (opened.agent, opened.hidden) = (None, None);
        }
    }

    pub(super) fn agent(&self) -> Option<String> {
        self.live.as_ref().and_then(|l| l.device.agent())
    }

    /// Opens a held device again over another of its connections as soon as one is lost, inside the time its agent
    /// keeps its screens (decisions D820, D821).
    pub(super) async fn follow(&mut self) {
        let Some(display) = self.opened_on.as_ref().map(|o| o.display) else {
            return;
        };
        if self.live.is_some() || self.lease.is_none() || !self.source.can_move(&self.id).await {
            return;
        }
        if let Err(e) = self.reopen(display).await {
            eprintln!(
                "{} was not opened again over another connection: {e}",
                self.id
            );
        }
    }

    pub(super) async fn reopen(&mut self, display: DisplayMode) -> Result<(), Error> {
        let began = Instant::now();
        self.source.list_for(Some(lane_of(&self.id).0)).await?;
        self.open_live(display, true).await?;
        eprintln!(
            "{} opened again in {} ms, {}",
            self.id,
            began.elapsed().as_millis(),
            self.moved.as_deref().unwrap_or("over the same connection")
        );
        Ok(())
    }

    /// Whether `e` is what a call gets whose connection went: a dropped one, or any broken one while the connection in
    /// use is no longer listed.
    pub(super) async fn lost_its_connection(&self, e: &Error) -> bool {
        crate::daemon::dropped(e)
            || (matches!(e, Error::Transport { .. }) && self.source.is_gone(&self.id).await)
    }

    /// `dispatch`, giving up the connection if it stops answering while the call waits on it (decision D823).
    pub(super) async fn watched(&mut self, s: &mut Session, call: Call) -> Result<Value, Error> {
        if call.carries_an_answer()
            && let Some(asked) = &s.asked_of
            && *asked != self.agent()
        {
            return Err(Error::Refused {
                detail: format!(
                    "the connection to {} was lost and its agent replaced since the person was asked, so their answer is not acted on and nothing was sent: look again and ask again",
                    self.id
                ),
            });
        }
        let held = self.live.as_ref().map(|l| Arc::downgrade(&l.device));
        let source = self.source.clone();
        let id = self.id.clone();
        let Some(device) = held else {
            return self.dispatch(s, call).await;
        };
        let ended = {
            let mut running = std::pin::pin!(self.dispatch(s, call));
            tokio::select! {
                result = &mut running => Some(result),
                () = source.stalled(&id) => {
                    if let Some(device) = device.upgrade() {
                        device.sever();
                    }
                    // A command of its own over adb is not ended by that, and waits out adb's 60 s of silence.
                    tokio::time::timeout(SEVERED, &mut running).await.ok()
                }
            }
        };
        ended.unwrap_or_else(|| {
            s.unsure = true;
            Err(Error::DeviceGone { id: id.to_string() })
        })
    }
}
