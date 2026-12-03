use std::collections::BTreeSet;

use phonedriver_core::motion::Picture;
use phonedriver_core::perf::{Reading, Sample};

use super::teach::keyboard_up;
use super::*;
use crate::ghost::{self, Window};

const OPEN: Duration = Duration::from_millis(1500);
/// Longer than the gap between two frames of an app that is late in every one.
const STILL: Duration = Duration::from_millis(1200);
const LONGEST: Duration = Duration::from_secs(10);
const LOOK_AGAIN: Duration = Duration::from_millis(250);
/// Longer than one late frame: a run of them on a loaded emulator drew one every 800 ms and less.
const SECOND_LOOK: Duration = Duration::from_secs(1);
/// The status bar's clock and icons change by themselves; pixels above this are not the app's answer to a tap.
const STATUS_BAR: f32 = 52.0;

pub(super) struct Watch {
    began: Instant,
    windows: Vec<Window>,
    open: Option<Open>,
    sealed: Option<Sealed>,
    touched: Option<Instant>,
    changed_at: Instant,
    held_until: Option<Instant>,
    /// The `changed_at` and the late frames the last look at a still screen found.
    looked: Option<(Instant, u32)>,
    counting: Option<AppId>,
    /// The device gives no frame times, so no window asks it for them.
    frameless: bool,
    base: Option<Arc<Picture>>,
    hide: bool,
    stuck: Option<String>,
    last_crash: Option<String>,
    signals: Vec<&'static str>,
    missing: BTreeSet<String>,
}

struct Sealed {
    open: Open,
    after: Option<Rendered>,
    rested: bool,
    until: Instant,
}

struct Open {
    window: Window,
    /// Requests that began from here on are this window's.
    from: Instant,
    up: Instant,
    app: Option<AppId>,
    before: Rendered,
    base: Option<Arc<Picture>>,
    /// The step tapped a text field with no keyboard up.
    opens_keyboard: bool,
}

impl Watch {
    pub(super) fn close_at(&self) -> Option<Instant> {
        let open = self.open.as_ref()?;
        let due = (open.up + OPEN)
            .max(self.changed_at + STILL)
            .min(open.up + LONGEST);
        Some(self.held_until.map_or(due, |held| held.max(due)))
    }

    /// Whether the screen that was just read is at rest. The video can go quiet while a late app is still drawing,
    /// and a read waits for the app's UI thread, with its changes waiting behind it: the window closes only when a
    /// second look finds no change new and no frame more that was late there.
    fn still_at_rest(&mut self, late: u32) -> bool {
        let long = self
            .open
            .as_ref()
            .is_some_and(|o| o.up.elapsed() >= LONGEST);
        let look = (self.changed_at, late);
        if long || self.looked == Some(look) {
            return true;
        }
        self.looked = Some(look);
        self.held_until = Some(Instant::now() + SECOND_LOOK);
        false
    }

    pub(super) fn saw_change(&mut self) {
        self.changed_at = Instant::now();
    }

    pub(super) fn touch_down(&mut self, at: Instant) {
        self.touched = Some(at);
    }

    /// Ends the open window with the screen as it is now; `watch_read_out` reads the rest of it from the device,
    /// which on the live page waits until the person's own gesture has been sent.
    pub(super) fn seal(&mut self, after: Option<Rendered>, rested: bool, until: Instant) {
        if let Some(open) = self.open.take() {
            let rested = rested && self.changed_at.elapsed() >= STILL;
            self.sealed = Some(Sealed {
                open,
                after,
                rested,
                until,
            });
        }
    }

    /// A touch landed on a keyboard that does not name the key that sends a form.
    pub(super) fn keys_unnamed(&mut self) {
        self.missing.insert(
            "a key of this keyboard that sends a form (Go, Search, Send): it is saved as no step"
                .into(),
        );
    }

    pub(super) fn read(&mut self, tree: &RawTree, now: &Rendered) {
        self.hide |= now.elements.iter().any(|e| secret_field::kind(e).is_some());
        if let Some(said) = nochange::not_responding(tree) {
            self.stuck = Some(said);
        }
    }

    pub(super) fn step(
        &mut self,
        step: usize,
        did: String,
        tap: Option<Point>,
        before: &Rendered,
        opens_keyboard: bool,
    ) {
        let down = self.touched.take().unwrap_or_else(Instant::now);
        let now = Instant::now();
        self.stuck = None;
        self.open = Some(Open {
            window: Window {
                step,
                did,
                at_ms: down.saturating_duration_since(self.began).as_millis() as u64,
                tap: tap.map(|p| (p.x, p.y)),
                ..Window::default()
            },
            from: down,
            up: now,
            app: before.header.app.as_ref().map(|a| AppId(a.id.clone())),
            before: before.clone(),
            base: self.base.take(),
            opens_keyboard,
        });
        self.changed_at = now;
        self.held_until = None;
        self.looked = None;
    }

    fn done(mut self) -> Value {
        let now = Instant::now();
        let findings: Vec<Value> = ghost::findings(&self.windows, self.hide, now)
            .iter()
            .map(ghost::Finding::to_value)
            .collect();
        if self.hide {
            self.missing.insert(
                "the paths of requests and the messages of crashes: a password or code field was on screen".into(),
            );
        }
        json!({
            "findings": findings,
            "signals": self.signals,
            "missing": self.missing,
            "watched_ms": now.saturating_duration_since(self.began).as_millis() as u64,
        })
    }
}

fn texts(screen: &Rendered) -> BTreeSet<(&str, &str)> {
    screen
        .elements
        .iter()
        .filter(|e| e.label.is_some() || e.value.is_some())
        .map(|e| {
            (
                e.label.as_deref().unwrap_or_default(),
                e.value.as_deref().unwrap_or_default(),
            )
        })
        .collect()
}

impl Actor {
    pub(super) async fn watch_start(&mut self, app: Option<AppId>) -> Result<Watch, Error> {
        let device = self.device()?;
        let now = Instant::now();
        let mut watch = Watch {
            began: now,
            windows: Vec::new(),
            open: None,
            sealed: None,
            touched: None,
            changed_at: now,
            held_until: None,
            looked: None,
            counting: None,
            frameless: false,
            base: None,
            hide: false,
            stuck: None,
            last_crash: None,
            signals: vec!["touches", "screen"],
            missing: BTreeSet::new(),
        };
        if device.requests().is_some() {
            watch.saw("requests");
            watch.missing.insert(
                if device.watches_launches() {
                    "requests of an app that was not launched with `launch <app> --net`"
                } else {
                    "requests of native code: only a page in Chrome or in a debug build's web view shows them"
                }
                .into(),
            );
        } else {
            watch
                .missing
                .insert("requests: this device cannot see any".into());
        }
        match &app {
            Some(app) => match device.perf(app, true).await {
                Ok(reading) => {
                    if watch.keeps_frames(&reading) {
                        watch.counting = Some(app.clone());
                        watch.frames_judged(&reading);
                    }
                }
                Err(Error::Unsupported { reason, .. }) => {
                    watch.missing.insert(format!("frame times: {reason}"));
                }
                Err(e) => return Err(e),
            },
            None => {
                watch
                    .missing
                    .insert("frame times until an app is in front".into());
            }
        }
        watch.base = self.rest_picture().await;
        Ok(watch)
    }

    /// The picture of the screen at rest; none where the video has not caught up with what the device shows.
    async fn rest_picture(&mut self) -> Option<Arc<Picture>> {
        if let Some(Err(_)) = self.device().ok()?.stream_current().await {
            return None;
        }
        self.motion().and_then(|m| m.picture())
    }

    pub(super) fn watch_waits(&mut self) -> bool {
        let requests = self.device().ok().and_then(|d| d.requests());
        let Some(watch) = self.teaching.as_mut().and_then(|t| t.ghost.as_mut()) else {
            return false;
        };
        let (Some(open), Some(log)) = (watch.open.as_ref(), requests) else {
            return false;
        };
        let unanswered = log.since(open.from).iter().any(|r| !r.finished());
        if unanswered && open.up.elapsed() < LONGEST {
            watch.held_until = Some(Instant::now() + LOOK_AGAIN);
            return true;
        }
        false
    }

    pub(super) async fn watch_at_rest(&mut self) -> bool {
        let app = self
            .watch()
            .filter(|w| !w.frameless)
            .and_then(|w| w.open.as_ref()?.app.clone());
        let late = match (app, self.device()) {
            (Some(app), Ok(device)) => device.perf(&app, false).await.map_or(0, |r| r.slow_ui),
            _ => 0,
        };
        self.teaching
            .as_mut()
            .and_then(|t| t.ghost.as_mut())
            .is_some_and(|w| w.still_at_rest(late))
    }

    pub(super) fn watch_seal(&mut self, rested: bool, until: Instant) {
        let Some(t) = self.teaching.as_mut() else {
            return;
        };
        let after = t.screen().cloned();
        if let Some(watch) = t.ghost.as_mut() {
            watch.seal(after, rested, until);
        }
    }

    /// The reset of the frame counts a touch that finds no window open sends: what the app drew since the last one
    /// closed is no step's. It gives whether the counts start again, and holds nothing of the actor, so that the
    /// screen under the finger is read beside it.
    pub(super) fn watch_idle_frames(&self) -> impl Future<Output = bool> + use<> {
        let asked = self
            .watch()
            .filter(|w| w.open.is_none())
            .and_then(|w| w.counting.clone())
            .zip(self.device().ok());
        async move {
            match asked {
                Some((app, device)) => device.perf(&app, true).await.is_ok(),
                None => true,
            }
        }
    }

    /// The counts hold frames drawn before the step: its window's are not judged.
    pub(super) fn watch_distrust_frames(&mut self) {
        if let Some(watch) = self.teaching.as_mut().and_then(|t| t.ghost.as_mut()) {
            watch.counting = None;
        }
    }

    /// Reads from the device what a sealed window drew, asked for and crashed on. The frame counters are read first,
    /// so that as little as can be of what follows is counted in them.
    pub(super) async fn watch_read_out(&mut self) {
        let Some(Sealed {
            open,
            after,
            rested,
            until,
        }) = self
            .teaching
            .as_mut()
            .and_then(|t| t.ghost.as_mut()?.sealed.take())
        else {
            return;
        };
        let Ok(device) = self.device() else { return };
        let keyboard_moved = open.opens_keyboard
            || after
                .as_ref()
                .is_some_and(|after| keyboard_up(after) != keyboard_up(&open.before));
        let mut window = open.window;
        window.rested = rested;
        let mut frames: Option<(Sample, Reading)> = None;
        let mut counting = None;
        let asks = self.watch().is_some_and(|w| !w.frameless);
        if let Some(app) = &open.app
            && asks
            && let Ok(reading) = device.perf(app, true).await
        {
            let keeps = self
                .teaching
                .as_mut()
                .and_then(|t| t.ghost.as_mut())
                .is_some_and(|w| w.keeps_frames(&reading));
            let counted = keeps
                && self
                    .watch()
                    .is_some_and(|w| w.counting.as_ref() == Some(app));
            if counted && reading.frames > 0 {
                frames = Some((
                    Sample::new(&app.0, false, &Reading::default(), &reading),
                    reading,
                ));
            }
            counting = Some(app.clone());
        }
        if let Some(after) = &after {
            window.listed_change = match diff(&open.before, after) {
                DiffOrFull::Full => true,
                DiffOrFull::Diff(changes) => !changes.is_empty(),
            };
            let had = texts(&open.before);
            window.new_text = texts(after).iter().any(|t| !had.contains(t));
        } else {
            window.listed_change = true;
            window.new_text = true;
        }
        let base = if rested {
            self.rest_picture().await
        } else {
            None
        };
        if let (Some(before), Some(now)) = (&open.base, &base) {
            let all = self.screen_rect();
            let below = Rect {
                y: all.y + STATUS_BAR,
                h: (all.h - STATUS_BAR).max(0.0),
                ..all
            };
            window.drew = now
                .differs_from(before, below)
                .map(|area| area > Config::action().first_change_area);
        }
        if let Some(log) = device.requests() {
            log.settled(open.from).await;
            window.requests = log.since(open.from);
            window.requests.retain(|r| r.began < until);
        }
        if let Some(app) = after
            .as_ref()
            .and_then(|s| s.header.app.as_ref())
            .map(|a| AppId(a.id.clone()))
            .filter(|front| open.app.as_ref() != Some(front))
            && self.watch().is_some_and(|w| !w.frameless)
            && device.perf(&app, true).await.is_ok()
        {
            counting = Some(app);
        }
        let mut crash = None;
        let mut logs = false;
        if let Some(app) = &open.app {
            let asked = LogRequest {
                app: app.clone(),
                since: open.from.elapsed(),
                crashes: true,
            };
            if let Ok(reply) = device.logs(&asked).await {
                logs = true;
                crash = reply.crash;
            }
        }
        let mut lines = Vec::new();
        if let Some(watch) = self.teaching.as_mut().and_then(|t| t.ghost.as_mut()) {
            watch.counting = counting;
            watch.base = base;
            if let Some((sample, reading)) = frames {
                watch.frames_judged(&reading);
                if !keyboard_moved {
                    window.frames = Some(sample);
                } else if reading.emulator {
                    // The keyboard's animation alone makes an app's UI thread late: 8 to 17 of 21 to 28 frames in
                    // the testbed on the API 37 emulator, with nothing else reading the screen (D813).
                    watch.missing.insert(format!(
                        "jank on step {}: the keyboard opened or closed in it",
                        window.step
                    ));
                }
            }
            if logs {
                watch.saw("the crash log");
            }
            if crash.is_some() && crash != watch.last_crash {
                window.crash = crash.clone();
            }
            watch.last_crash = crash;
            window.stuck = watch.stuck.take();
            lines = ghost::in_window(&window, watch.hide, Instant::now())
                .iter()
                .map(|f| format!("  ! {}", f.line()))
                .collect();
            watch.windows.push(window);
        }
        for line in lines {
            self.tell(line);
        }
    }

    fn watch(&self) -> Option<&Watch> {
        self.teaching.as_ref().and_then(|t| t.ghost.as_ref())
    }
}

impl Watch {
    pub(super) fn lost_a_touch(&mut self) {
        self.missing
            .insert("what a touch that was not saved led to, a crash included".into());
    }

    fn saw(&mut self, signal: &'static str) {
        if !self.signals.contains(&signal) {
            self.signals.push(signal);
        }
    }

    fn keeps_frames(&mut self, reading: &Reading) -> bool {
        if let Some(why) = reading.frames_unread {
            self.missing.insert(format!("frame times: {why}"));
            self.frameless = true;
        }
        !self.frameless
    }

    fn frames_judged(&mut self, reading: &Reading) {
        if reading.emulator {
            self.saw("frame times");
        } else {
            // The window rule was counted on emulators only; a phone's frames are judged per action (D604), not
            // over a window.
            self.missing
                .insert("jank: frame times are not judged on this device yet".to_string());
        }
    }
}

pub(super) fn finish(watch: Watch, done: &mut Value) {
    let Value::Object(found) = watch.done() else {
        return;
    };
    for (key, value) in found {
        done[key] = value;
    }
}
