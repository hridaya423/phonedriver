//! A touch lands on the screen it was aimed at (decision D362): before each touch the front application window and
//! the windows over it are read from the newest tree, and a touch that would land on something else is not sent.

use phonedriver_core::taken::{self, Aimed, Front, Took};

use super::act::{SIMULATOR_CRASH_LOOK_EVERY, SIMULATOR_CRASH_LOOKS};
use super::*;

/// The newest tree read, and how many window events had been heard when the read began: an event heard since means
/// this read may be out of date.
pub(super) struct Seen {
    tree: RawTree,
    heard: u64,
    serial: u64,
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
        if !self.hold_aim {
            self.aimed = None;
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

    /// Notes a tree read for a call's target; the first of a call names the app it is aimed at. `heard` is the
    /// event count from before the read began.
    pub(super) fn aim_read(&mut self, tree: &RawTree, heard: u64) {
        if self.aimed.is_none() {
            self.aimed = Some(taken::front(tree, self.screen_size()));
        }
        self.see(tree, heard);
    }

    /// Keeps the newest tree any read made, with the event count it is good for.
    pub(super) fn see(&self, tree: &RawTree, heard: u64) {
        let mut seen = self.front_seen.lock().unwrap_or_else(|e| e.into_inner());
        let serial = seen.as_ref().map_or(0, |s| s.serial) + 1;
        *seen = Some(Seen {
            tree: tree.clone(),
            heard,
            serial,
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
            return Ok(());
        }
        let device = self.device()?;
        if std::mem::take(&mut self.power_heard) {
            let state = device.screen_state().await?;
            if !state.on || state.locked {
                return Err(self.refusal(if state.on {
                    "the screen locked".to_string()
                } else {
                    "the screen turned off".to_string()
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
        let screen = self.screen_size();
        let (cover, front) = {
            let guard = self.front_seen.lock().unwrap_or_else(|e| e.into_inner());
            let Some(seen) = guard.as_ref() else {
                return Ok(());
            };
            let aimed = start.map(|e| Aimed {
                bounds: e.bounds,
                label: e.label.as_deref(),
                id: e.id.as_deref(),
            });
            (
                taken::covering(&seen.tree, screen, path, aimed.as_ref()),
                taken::front(&seen.tree, screen),
            )
        };
        if let Some(cover) = cover {
            let kind = if cover.call { Took::Call } else { Took::App };
            return Err(self.took(kind, cover.package.as_deref()));
        }
        let other_app =
            front.package.is_some() && want.package.is_some() && front.package != want.package;
        let names_a_control = tap && start.is_some() && want.call;
        if other_app || (front.call && !names_a_control) {
            let kind = if front.call { Took::Call } else { Took::App };
            if other_app
                && front.package.as_deref() == Some("com.apple.springboard")
                && let Some(aimed) = &want.package
                && let Some(crash) = self.crash_of(&*device, aimed).await
            {
                return Err(self.refusal(format!(
                    "{} crashed ({crash}); the home screen took the screen",
                    self.app_called(aimed)
                )));
            }
            return Err(self.took(kind, front.package.as_deref()));
        }
        self.aimed_sent += 1;
        Ok(())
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
        }
        None
    }

    /// What lies over the app on the newest tree read, for the reply of a call that went on: an incoming call or
    /// another app drawn over the screen. Reads nothing.
    pub(super) fn over_the_screen(&self, serial_before: u64) -> Option<String> {
        let guard = self.front_seen.lock().unwrap_or_else(|e| e.into_inner());
        let seen = guard.as_ref().filter(|s| s.serial > serial_before)?;
        let cover = taken::over_front(&seen.tree, self.screen_size())?;
        let kind = if cover.call { Took::Call } else { Took::App };
        let app = cover
            .package
            .as_deref()
            .map_or_else(|| "unknown".to_string(), |p| self.app_called(p));
        Some(format!("{} is over the screen ({app})", kind.what()))
    }

    fn took(&self, kind: Took, package: Option<&str>) -> Error {
        let app = package.map_or_else(|| "unknown".to_string(), |p| self.app_called(p));
        self.refusal(format!("{} took the screen ({app})", kind.what()))
    }

    fn refusal(&self, what: String) -> Error {
        let more = if self.aimed_sent > 0 { "more " } else { "" };
        Error::Refused {
            detail: format!("{what}; nothing {more}was sent"),
        }
    }

    fn app_called(&self, package: &str) -> String {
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
