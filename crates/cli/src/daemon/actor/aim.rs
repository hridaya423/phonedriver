//! A touch lands on the screen it was aimed at (decision D362): before each touch the front application window and
//! the windows over it are read from the newest tree, and a touch that would land on something else is not sent.

use phonedriver_core::device::FieldWindow;
use phonedriver_core::error::Banner;
use phonedriver_core::raw::NodeFlags;
use phonedriver_core::taken::{self, Aimed, Front, Took};

use super::act::{SIMULATOR_CRASH_LOOK_EVERY, SIMULATOR_CRASH_LOOKS};
use super::*;
use crate::daemon::verify::takes_keys_of;

const SWITCH_LOOKS: u32 = 15;
/// Android leaves a notification down over the app for 5 s.
const BANNER_WAIT: Duration = Duration::from_secs(9);
const SWITCH_LOOK_EVERY: Duration = Duration::from_millis(200);

/// The newest tree read, and how many window events had been heard when the read began: an event heard since means
/// this read may be out of date.
pub(super) struct Seen {
    tree: RawTree,
    heard: u64,
    serial: u64,
    at: Duration,
}

impl Seen {
    /// The tree this read drew, when no window event has been heard since it began: a tree read before a window
    /// changed is no tree to name a node in. Borrowed where it lies, never copied.
    pub(super) fn held(&self, heard: u64) -> Option<&RawTree> {
        (self.heard == heard).then_some(&self.tree)
    }

    pub(super) fn read_since(&self, from: Duration) -> bool {
        self.at >= from
    }
}

/// How long the Simulator's log is waited for. `log show` over the last seconds took 0.9 to 1.7 s on the Mac mini.
const EXIT_LIMIT: Duration = Duration::from_secs(8);
/// How far back the log is read for the app a touch was about to land on: it was in front moments ago.
const EXIT_BEFORE_A_TOUCH: Duration = Duration::from_secs(10);

/// What the device's log says became of `app` in the last `since`; `None` when it does not say.
pub(super) async fn exit_of(device: &dyn Device, app: &str, since: Duration) -> Option<AppExit> {
    let app = AppId(app.to_string());
    tokio::time::timeout(EXIT_LIMIT, device.app_exit(&app, since))
        .await
        .ok()?
        .ok()
}

/// A crash known only by the signal the log names.
pub(super) fn only_the_signal(signal: &str) -> String {
    format!(
        "exited on {signal} (from the Simulator's log; macOS's report with the function is not written yet)"
    )
}

impl Actor {
    /// Takes in what the device has reported since the last look. A window change is counted for `still_aimed`.
    /// True when the device is gone.
    pub(super) fn hear_events(&mut self) -> bool {
        let mut gone = false;
        let Some(l) = &mut self.live else {
            return false;
        };
        loop {
            match l.events.try_recv() {
                Ok(DeviceEvent::Locked(_)) => {
                    self.awake = None;
                    self.power_heard = true;
                }
                Ok(DeviceEvent::DisplayChanged { screen, .. }) => {
                    l.screen = screen;
                    self.awake = None;
                }
                Ok(DeviceEvent::Gone | DeviceEvent::DensityChanged) => gone = true,
                Ok(DeviceEvent::WindowChanged { .. })
                | Err(broadcast::error::TryRecvError::Lagged(_)) => self.windows_heard += 1,
                Ok(DeviceEvent::Stopped { .. }) => {}
                Err(_) => return gone,
            }
        }
    }

    /// Starts a call's aim: its first read names the app it is aimed at.
    pub(super) fn aim_afresh(&mut self) {
        if let Ok(device) = self.device() {
            device.aim(None);
        }
        if !self.hold_aim {
            self.aimed = None;
            self.aimed_panels = None;
            self.aimed_sent = 0;
        }
        self.power_heard = false;
    }

    /// An iPhone or Simulator raises no window events, so what is in front is asked for before each touch instead
    /// (decision D357).
    pub(super) fn asks_front_each_touch(&self) -> bool {
        self.live.as_ref().is_some_and(|l| {
            let id = &l.device.info().id;
            id.starts_with("sim:") || id.starts_with("ios:")
        })
    }

    /// Where a field that already has focus is typed into without a tap (decision D921).
    pub(super) fn skips_the_tap_on_a_focused_field(&self) -> bool {
        self.asks_front_each_touch()
            || self
                .live
                .as_ref()
                .is_some_and(|l| l.device.info().id.starts_with("android:"))
    }

    /// Notes a tree read for a call's target; the first of a call names the app it is aimed at. `heard` is the
    /// event count from before the read began.
    pub(super) fn aim_read(&mut self, tree: &RawTree, heard: u64) {
        if self.aimed.is_none() {
            self.aimed = Some(taken::front(tree, self.screen_size()));
            self.aimed_panels = Some(taken::panels_over_front(tree, self.screen_size()));
        }
        self.see(tree, heard);
    }

    /// Keeps the newest tree any read made, with the event count it is good for.
    pub(super) fn see(&self, tree: &RawTree, heard: u64) {
        self.note_banner(tree);
        let mut seen = self.front_seen.lock().unwrap_or_else(|e| e.into_inner());
        let serial = seen.as_ref().map_or(0, |s| s.serial) + 1;
        *seen = Some(Seen {
            tree: tree.clone(),
            heard,
            serial,
            at: self.now(),
        });
    }

    pub(super) fn seen_serial(&self) -> u64 {
        self.front_seen
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map_or(0, |s| s.serial)
    }

    /// Refuses a touch that would land on something the call was not aimed at: another app that took the screen since
    /// the call's first read, an incoming call's screen, or a window over the app at the touch's points (a call's
    /// pill, an alarm's banner). `start` is the element the touch is aimed at, when it has one; only a tap that names
    /// a control of a call screen it was aimed at touches that screen. A screen that went
    /// off or locked during the call ends it. Nothing is read unless a window or the power state changed since the
    /// last read, so a tap on a quiet screen costs a channel poll.
    pub(super) async fn still_aimed(
        &mut self,
        s: &Session,
        path: &[Point],
        start: Option<&Element>,
        tap: bool,
    ) -> Result<(), Error> {
        let began = Instant::now();
        let checked = self.check_aim(s, path, start, tap).await;
        self.lap("aim", began);
        checked
    }

    /// Keys go to whatever has the keyboard, not to a point, so where the front app is asked for (D357) it is asked
    /// for again before each run of them: text typed or erased in an app that came up meanwhile cannot be taken back
    /// (decision D566). The app's name is cheap to ask for; a tree settles it when the name differs, as an alert the
    /// system hosts over the app answers with the system's name.
    pub(super) async fn still_typing_into(&mut self, s: &Session) -> Result<(), Error> {
        let Some(want) = self.typing_app(s) else {
            return Ok(());
        };
        let began = Instant::now();
        let device = self.device()?;
        let mut front = device.foreground().await?.map(|app| app.0);
        if front.as_ref().is_some_and(|f| *f != want) {
            let heard = self.windows_heard;
            let tree = device.tree().await?;
            front = taken::front(&tree, self.screen_size()).package;
            self.see(&tree, heard);
        }
        self.lap("aim", began);
        match front {
            Some(front) if !takes_keys_of(&want, &front) => Err(self.focus_moved(&front)),
            _ => Ok(()),
        }
    }

    /// The app the call's keys are meant for, where the app in front is asked for before them.
    pub(super) fn typing_app(&self, s: &Session) -> Option<String> {
        if !self.asks_front_each_touch() {
            return None;
        }
        match &self.aimed {
            Some(front) => front.package.clone(),
            None => s
                .last
                .as_ref()
                .filter(|_| !s.unsure)
                .and_then(|last| last.header.app.as_ref())
                .map(|app| app.id.clone()),
        }
    }

    async fn check_aim(
        &mut self,
        s: &Session,
        path: &[Point],
        start: Option<&Element>,
        tap: bool,
    ) -> Result<(), Error> {
        let want = match &self.aimed {
            Some(front) => front.clone(),
            None => Front {
                package: s
                    .last
                    .as_ref()
                    .filter(|_| !s.unsure)
                    .and_then(|last| last.header.app.as_ref())
                    .map(|app| app.id.clone()),
                call: false,
            },
        };
        if self.hear_events() {
            self.live = None;
            self.awake = None;
        }
        let device = self.device()?;
        if std::mem::take(&mut self.power_heard) {
            let state = device.screen_state().await?;
            if !state.on || state.locked {
                return Err(self.refusal(if !state.on {
                    "the screen turned off".to_string()
                } else if state.assumed {
                    ASSUMED_LOCK.to_string()
                } else {
                    "the screen locked".to_string()
                }));
            }
        }
        let stale = self
            .front_seen
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .is_none_or(|seen| seen.heard != self.windows_heard);
        if stale {
            let heard = self.windows_heard;
            let tree = device.tree().await?;
            self.aim_read(&tree, heard);
        }
        let heard_at = std::mem::take(&mut self.window_heard_at);
        let screen = self.screen_size();
        let (refused, note, other_app, ids) = {
            let guard = self.front_seen.lock().unwrap_or_else(|e| e.into_inner());
            let Some(seen) = guard.as_ref() else {
                return Ok(());
            };
            let panels = self
                .aimed_panels
                .get_or_insert_with(|| taken::panels_over_front(&seen.tree, screen));
            let aimed = start.map(|e| Aimed {
                bounds: e.bounds,
                label: e.label.as_deref(),
                id: e.id.as_deref(),
            });
            let front = taken::front(&seen.tree, screen);
            let names_a_control = tap && start.is_some() && want.call;
            let other_app = match (&want.package, &front.package) {
                (Some(want), Some(front)) => !takes_keys_of(want, front),
                _ => false,
            };
            let refused = if front.call && !names_a_control {
                Some((true, front.package.clone()))
            } else if let Some(cover) =
                taken::covering(&seen.tree, screen, path, aimed.as_ref(), panels)
            {
                Some((cover.call, cover.package))
            } else {
                other_app.then(|| (false, front.package.clone()))
            };
            let note = self.touch_note(heard_at, seen, stale, &front, path, refused.is_none());
            let ids: Vec<i32> = seen.tree.windows.iter().map(|w| w.id).collect();
            (refused, note, other_app, ids)
        };
        self.settles.push(note);
        match refused {
            Some((call, package)) => {
                if !call
                    && other_app
                    && package.as_deref() == Some("com.apple.springboard")
                    && let Some(aimed) = &want.package
                    && let Some(crash) = self.crash_of(&*device, aimed).await
                {
                    return Err(self.refusal(format!(
                        "{} crashed ({crash}); the home screen took the screen",
                        self.app_called(aimed)
                    )));
                }
                let kind = if call { Took::Call } else { Took::App };
                Err(self.took(kind, package.as_deref()))
            }
            None => {
                self.aimed_sent += 1;
                device.aim(Some(ids));
                Ok(())
            }
        }
    }

    /// The window list a touch was checked against, for the trace: when it was read and whether this check read it,
    /// how many window events had been heard since, and the windows (`RawTree::window_list`).
    fn touch_note(
        &self,
        heard_at: Vec<u64>,
        seen: &Seen,
        read_now: bool,
        front: &Front,
        path: &[Point],
        sent: bool,
    ) -> Value {
        let at = |p: Option<&Point>| p.map(|p| json!([p.x.round(), p.y.round()]));
        json!({"touch": {
            "at_ms": self.now().as_millis() as u64,
            "read_ms_before": self.now().saturating_sub(seen.at).as_millis() as u64,
            "read_in_this_check": read_now,
            "events_since_read": self.windows_heard.saturating_sub(seen.heard),
            "front": front.package,
            "events_heard_at": heard_at,
            "windows": seen.tree.window_list(),
            "from": at(path.first()),
            "to": at(path.last()),
            "sent": sent,
        }})
    }

    /// The crash a Simulator app left in the last minute, which says why the home screen is in front (D356).
    async fn crash_of(&self, device: &dyn Device, app: &str) -> Option<String> {
        let asked = LogRequest {
            app: AppId(app.to_string()),
            since: Duration::from_secs(60),
            crashes: true,
        };
        for look in 0..SIMULATOR_CRASH_LOOKS {
            if look > 0 {
                tokio::time::sleep(SIMULATOR_CRASH_LOOK_EVERY).await;
            }
            if let Some(crash) = device.logs(&asked).await.ok()?.crash {
                return Some(crash);
            }
            if look == 0 {
                match exit_of(device, app, EXIT_BEFORE_A_TOUCH).await {
                    Some(AppExit::Crashed(signal)) => return Some(only_the_signal(&signal)),
                    Some(AppExit::Alive | AppExit::Stopped | AppExit::Ended) => return None,
                    None => {}
                }
            }
        }
        None
    }

    /// What lies over the app on the newest tree read, for the reply of a call that went on: an incoming call or
    /// another app drawn over the screen. Reads nothing.
    pub(super) fn over_the_screen(&mut self, serial_before: u64) -> Option<String> {
        let (words, windows) = {
            let guard = self.front_seen.lock().unwrap_or_else(|e| e.into_inner());
            let seen = guard.as_ref().filter(|s| s.serial > serial_before)?;
            let cover = taken::over_front(&seen.tree, self.screen_size())?;
            let kind = if cover.call { Took::Call } else { Took::App };
            let words = self.over_words(kind, cover.package.as_deref());
            (words, seen.tree.window_list())
        };
        let said = format!("{words} is over the screen");
        self.claimed(&words, windows);
        Some(said)
    }

    /// Keeps a claim that something lies over the app with the window list it was made on, for the trace: a window
    /// with no package can only be named from that afterwards (decision D777).
    pub(super) fn claimed(&mut self, words: &str, windows: Vec<String>) {
        self.settles
            .push(json!({"claimed": {"claim": words, "windows": windows}}));
    }

    /// The error of a call whose touch the device could not put in: when another app or a call has the screen by
    /// then, that is what the call ends as. Android rejects the rest of a drag whose app left the screen under it,
    /// before the app that took it is listed (up to 2 s later on the Honor X8).
    pub(super) async fn or_took(&mut self, failed: Error) -> Error {
        if !matches!(failed, Error::Transport { .. }) || self.aimed_sent == 0 {
            return failed;
        }
        let Some(want) = self.aimed.clone() else {
            return failed;
        };
        let Ok(device) = self.device() else {
            return failed;
        };
        for look in 0..SWITCH_LOOKS {
            if look > 0 {
                tokio::time::sleep(SWITCH_LOOK_EVERY).await;
            }
            let Ok(tree) = device.tree().await else {
                break;
            };
            let front = taken::front(&tree, self.screen_size());
            let kind = if front.call && !want.call {
                Some(Took::Call)
            } else {
                (front.package.is_some() && want.package.is_some() && front.package != want.package)
                    .then_some(Took::App)
            };
            if let Some(kind) = kind {
                let words = self.over_words(kind, front.package.as_deref());
                self.claimed(&words, tree.window_list());
                return self.took(kind, front.package.as_deref());
            }
        }
        failed
    }

    /// Whether `was`, an element the session saw, is still in the newest tree at its place and only marked as not
    /// visible to the user.
    pub(super) fn hidden_in_place(&self, was: &Element) -> bool {
        let guard = self.front_seen.lock().unwrap_or_else(|e| e.into_inner());
        let named = |said: &Option<String>| {
            said.as_deref().is_some_and(|said| {
                was.label.as_deref() == Some(said)
                    || was
                        .hint
                        .as_deref()
                        .is_some_and(|h| h.split(" · ").any(|part| part == said))
            })
        };
        guard.as_ref().is_some_and(|seen| {
            seen.tree.nodes.iter().any(|n| {
                !n.flags.contains(NodeFlags::VISIBLE_TO_USER)
                    && n.bounds == was.bounds
                    && n.resource_id == was.id
                    && (named(&n.label) || named(&n.hint))
            })
        })
    }

    /// The system window over the app on the newest tree read, for a target that was not found on it.
    pub(super) fn banner(&self) -> Option<Banner> {
        let guard = self.front_seen.lock().unwrap_or_else(|e| e.into_inner());
        let seen = guard.as_ref()?;
        let screen = self.screen_size();
        let (cover, bounds) = taken::system_over_front(&seen.tree, screen)?;
        Some(Banner {
            who: self.who(cover.package.as_deref()),
            call: cover.call,
            top: bounds.y + bounds.h / 2.0 < screen.h / 3.0,
        })
    }

    /// Whether the newest tree read has a focused field anywhere in it, on the screen or off it.
    pub(super) fn read_a_focused_field(&self) -> bool {
        let seen = self.front_seen.lock().unwrap_or_else(|e| e.into_inner());
        seen.as_ref()
            .is_some_and(|seen| super::observe::field_focused(&seen.tree))
    }

    /// Whether the newest tree read marks one text field alone as focused, over `bounds`, in the application window on
    /// top: a field behind a dialog, or one of two that read as focused, may not be the one that gets the keys.
    pub(super) fn sole_focus_on_top(&self, bounds: Rect) -> bool {
        let seen = self.front_seen.lock().unwrap_or_else(|e| e.into_inner());
        seen.as_ref().is_some_and(|seen| {
            let top = seen
                .tree
                .windows
                .iter()
                .filter(|w| w.kind == "application")
                .max_by_key(|w| w.layer)
                .map(|w| w.id);
            let mut focused = seen
                .tree
                .nodes
                .iter()
                .filter(|n| n.flags.contains(NodeFlags::FOCUSED) && n.role.is_text_entry());
            match (focused.next(), focused.next()) {
                (Some(n), None) => {
                    Some(n.window) == top && n.bounds.contains_point(bounds.center())
                }
                _ => false,
            }
        })
    }

    /// The window of `field` and the others up with it, as the newest tree read has them (decision D948). `None` for
    /// a target that is not a field, whose tap may well put the keys in another window.
    pub(super) fn field_window(&self, s: &Session, field: &Element) -> Option<FieldWindow> {
        let id = s
            .refs
            .window_of(field.r#ref)
            .filter(|_| field.role.is_text_entry())?;
        let seen = self.front_seen.lock().unwrap_or_else(|e| e.into_inner());
        let beside = seen.as_ref()?.tree.windows.iter().map(|w| w.id);
        Some(FieldWindow {
            id,
            beside: beside.filter(|&w| w != id).collect(),
        })
    }

    /// A focused text field of `app` in an application window that was not up when `aimed` was read: where the keys
    /// of a tap that opened a window go (decision D950).
    pub(super) fn opened_field(
        &self,
        s: &Session,
        now: &Rendered,
        aimed: &FieldWindow,
        app: Option<&str>,
    ) -> Option<Element> {
        let seen = self.front_seen.lock().unwrap_or_else(|e| e.into_inner());
        let windows = &seen.as_ref()?.tree.windows;
        let opened = |id: i32| {
            id != aimed.id
                && !aimed.beside.contains(&id)
                && windows
                    .iter()
                    .any(|w| w.id == id && w.kind == "application" && w.package.as_deref() == app)
        };
        now.elements
            .iter()
            .find(|e| {
                e.state.contains(ElementState::FOCUSED)
                    && e.role.is_text_entry()
                    && s.refs.window_of(e.r#ref).is_some_and(opened)
            })
            .cloned()
    }

    /// Input focus stayed in a window beside the field's, which is named by a short text in it or by its title.
    pub(super) fn window_holds_focus(&self, window: &str) -> Error {
        let (package, shows) = {
            let seen = self.front_seen.lock().unwrap_or_else(|e| e.into_inner());
            let tree = seen.as_ref().map(|s| &s.tree);
            let held = window
                .parse::<i32>()
                .ok()
                .and_then(|id| tree?.windows.iter().find(|w| w.id == id));
            // Quoted whole or not at all: the reply's mask searches for whole secrets, and a cut text could hold a part
            // of one.
            let text = held.and_then(|held| {
                tree?
                    .nodes
                    .iter()
                    .filter(|n| n.window == held.id && !n.role.is_text_entry())
                    .filter_map(|n| n.label.as_deref())
                    .chain(held.title.as_deref())
                    .find(|t| t.chars().count() <= WINDOW_NAME_CHARS)
            });
            (
                held.and_then(|w| w.package.clone()),
                text.map(str::to_string),
            )
        };
        let app = package.map_or_else(|| "the app".to_string(), |p| self.app_called(&p));
        let shows = shows.map_or_else(String::new, |t| format!(", the one showing \"{t}\""));
        self.refusal(format!(
            "input focus is in another window of {app}{shows}, so the field cannot get the keys; close that window or type into a field in it"
        ))
    }

    pub(super) fn focus_moved(&self, to: &str) -> Error {
        self.refusal(format!("focus moved to {}", self.app_called(to)))
    }

    pub(super) fn took(&self, kind: Took, package: Option<&str>) -> Error {
        self.refusal(self.took_words(kind, package))
    }

    /// The refusal of a touch because the system drew over the app: a notification that came down on its own.
    pub(super) fn under_a_banner(&self, e: &Error) -> bool {
        let over = self.took_words(Took::App, Some("com.android.systemui"));
        match e {
            Error::Refused { detail } => {
                detail.starts_with(&over)
                    || detail.starts_with(phonedriver_core::device::AIM_CHANGED)
            }
            // As it comes down its window covers the whole app for a moment, and nothing is touched under it.
            Error::OffScreen { covered_by, .. } => covered_by.is_some() && self.banner_over(),
            _ => false,
        }
    }

    /// Whether a notification lies over the app on the newest tree read.
    pub(super) fn banner_over(&self) -> bool {
        let guard = self.front_seen.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .as_ref()
            .and_then(|seen| taken::over_front(&seen.tree, self.screen_size()))
            .is_some_and(|c| !c.call && c.package.as_deref() == Some("com.android.systemui"))
    }

    /// Waits for a notification that covers the app to go up again.
    pub(super) async fn banner_gone(&mut self, s: &mut Session) -> Result<(), Error> {
        let until = Instant::now() + BANNER_WAIT;
        let mut clear = 0;
        while Instant::now() < until {
            tokio::time::sleep(Duration::from_millis(500)).await;
            let device = self.device()?;
            let heard = self.windows_heard;
            let tree = device.tree().await?;
            let over = taken::over_front(&tree, self.screen_size()).is_some();
            self.aim_read(&tree, heard);
            // Clock's comes back about 0.45 s after it went (Android 14).
            clear = if over { 0 } else { clear + 1 };
            if clear == 2 {
                break;
            }
        }
        self.fresh(s).await.map(|_| ())
    }

    pub(super) fn took_words(&self, kind: Took, package: Option<&str>) -> String {
        format!("{} took the screen ({})", kind.what(), self.who(package))
    }

    pub(super) fn over_words(&self, kind: Took, package: Option<&str>) -> String {
        format!("{} ({})", kind.what(), self.who(package))
    }

    fn who(&self, package: Option<&str>) -> String {
        package.map_or_else(|| "unknown".to_string(), |p| self.app_called(p))
    }

    pub(super) fn refusal(&self, what: String) -> Error {
        let more = if self.aimed_sent > 0 { "more " } else { "" };
        Error::Refused {
            detail: format!("{what}; nothing {more}was sent"),
        }
    }

    pub(super) fn app_called(&self, package: &str) -> String {
        if package == "com.apple.springboard" {
            return "the home screen".to_string();
        }
        match self
            .names
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(package)
        {
            Some(name) => name.clone(),
            None if package == "com.android.systemui" => "System UI".to_string(),
            None => package.to_string(),
        }
    }
}

/// The longest text a refusal names a window by.
const WINDOW_NAME_CHARS: usize = 60;

pub(super) fn path_of(g: &Gesture) -> Vec<Point> {
    const STEPS: u32 = 16;
    let mut out = Vec::new();
    for finger in &g.fingers {
        for (i, p) in finger.iter().enumerate() {
            if let Some(before) = i.checked_sub(1).map(|j| finger[j].at) {
                out.extend((1..STEPS).map(|k| {
                    let f = k as f32 / STEPS as f32;
                    Point {
                        x: before.x + (p.at.x - before.x) * f,
                        y: before.y + (p.at.y - before.y) * f,
                    }
                }));
            }
            out.push(p.at);
        }
    }
    out
}
