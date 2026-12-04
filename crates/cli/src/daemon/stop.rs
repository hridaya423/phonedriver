//! The stop a person always has in reach (decisions D238 to D240): Volume Down twice on the phone, or Stop on the live
//! page. From then on nothing phonedriver sends reaches that device, and every call on it fails with `user_stopped`,
//! until the person lets it go on (decision D255): through the agent's client, by their word to the agent, in a
//! terminal or on the live page. A stop is kept in the home, so it outlives the daemon and the cable.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use phonedriver_core::calendar::CalendarNames;
use phonedriver_core::device::{
    App, AppExit, AppId, AppOp, Button, ClipboardOp, Device, DeviceApps, DeviceCore,
    DeviceEnvironment, DeviceEvent, DeviceFiles, DeviceInfo, DeviceInput, DeviceObserve,
    DeviceScreen, FieldWindow, FrameRef, Gesture, Image, Installed, Key, LogReply, LogRequest,
    Quality, Recorded, Result, ScreenState, ShellReply, ShellRequest, Shortcut, TextInput, Url,
    VideoFeed, WebPage, lane_of,
};
use phonedriver_core::element::Element;
use phonedriver_core::error::{Error, StoppedOn};
use phonedriver_core::files::{Listing, Shelf};
use phonedriver_core::geometry::{Point, Rect, Size};
use phonedriver_core::network::{LogWait, LogWaited, NetworkView};
use phonedriver_core::notice::Notices;
use phonedriver_core::raw::RawTree;
use phonedriver_core::render::app_label;
use phonedriver_core::settings::{SettingOp, SettingReply};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::sync::{broadcast, watch};

use super::notify::Desk;
use super::watch::Watchers;

const FILE: &str = "stopped.json";

/// What `devices` and `doctor` say once when a phone whose keys can stop the agent is connected.
pub const ON_THE_PHONE: &str = "Volume Down twice on a phone stops the agent; tell the agent to go on, or run `phonedriver resume`";

/// A physical Android device: its agent reads the volume keys (decision D239). An emulator has no keys in a person's
/// hand, and an iPhone's keys cannot be read (decision D240).
pub fn by_hand(id: &str) -> bool {
    id.strip_prefix("android:")
        .is_some_and(|serial| !serial.starts_with("emulator-"))
}
const NEED: &str = "stopped";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stop {
    pub on: StoppedOn,
    pub at: String,
}

impl Stop {
    pub fn error(&self) -> Error {
        Error::UserStopped {
            on: self.on,
            at: self.at.clone(),
        }
    }

    /// How and when, as the person who is asked to let the agent go on reads it.
    pub fn detail(&self) -> String {
        match self.on {
            StoppedOn::Phone => format!("stopped on the phone, Volume Down twice, {}", self.at),
            StoppedOn::Page => format!("stopped on the live page, {}", self.at),
        }
    }
}

pub struct Stops {
    path: PathBuf,
    held: Mutex<HashMap<String, Stop>>,
    /// A receiver of each connected device's events, read before every check: a stop the device has sent counts
    /// from the moment it was sent, not from when a task got round to it.
    heard: Mutex<HashMap<String, Vec<broadcast::Receiver<DeviceEvent>>>>,
    changed: watch::Sender<u64>,
    notices: Arc<Desk>,
    watchers: Arc<Watchers>,
}

fn device(id: &str) -> &str {
    lane_of(id).0
}

impl Stops {
    pub fn load(home: &Path, notices: Arc<Desk>, watchers: Arc<Watchers>) -> Stops {
        let path = home.join(FILE);
        let held = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        Stops {
            path,
            held: Mutex::new(held),
            heard: Mutex::default(),
            changed: watch::channel(0).0,
            notices,
            watchers,
        }
    }

    /// Changes each time a device is stopped or resumed.
    pub fn changes(&self) -> watch::Receiver<u64> {
        self.changed.subscribe()
    }

    /// The stop in force on `id`'s device, counting one the device has sent and nobody has read yet.
    pub fn get(&self, id: &str) -> Option<Stop> {
        let id = device(id);
        self.drain(id);
        self.held
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .cloned()
    }

    pub fn check(&self, id: &str) -> std::result::Result<(), Error> {
        match self.get(id) {
            Some(stop) => Err(stop.error()),
            None => Ok(()),
        }
    }

    /// Every device stopped now, by id.
    pub fn all(&self) -> HashMap<String, Stop> {
        let ids: Vec<String> = self
            .heard
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .cloned()
            .collect();
        for id in ids {
            self.drain(&id);
        }
        self.held.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Stops `id`'s device; a device already stopped keeps its first stop. True when this stopped it.
    pub fn stop(&self, id: &str, stop: Stop) -> bool {
        let id = device(id);
        {
            let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
            if held.contains_key(id) {
                return false;
            }
            held.insert(id.to_string(), stop.clone());
            self.save(&held);
        }
        self.changed.send_modify(|n| *n += 1);
        eprintln!("stopped {id}: {}", stop.error());
        let what = match stop.on {
            StoppedOn::Phone => {
                "you pressed Volume Down twice, so the agent is stopped. Tell your agent to go on, or run phonedriver resume."
            }
            StoppedOn::Page => {
                "the agent is stopped from the live page. Tell your agent to go on, or run phonedriver resume."
            }
        };
        self.notices.tell(id, NEED.into(), what.into());
        self.watchers.tell(
            json!({"kind": "stopped", "device": id, "stopped": true, "on": stop.on, "at": stop.at}),
        );
        true
    }

    /// Lifts the stop on `id`'s device, and returns it; `None` when it was not stopped.
    pub fn resume(&self, id: &str) -> Option<Stop> {
        let id = device(id);
        self.drain(id);
        let was = {
            let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
            let was = held.remove(id)?;
            self.save(&held);
            was
        };
        self.changed.send_modify(|n| *n += 1);
        eprintln!("resumed {id}");
        self.notices.notifier.done(id, NEED);
        self.watchers
            .tell(json!({"kind": "stopped", "device": id, "stopped": false}));
        Some(was)
    }

    /// Listens to a device that has just connected: a stop it sends is kept at once, even while nothing is asked of it.
    pub fn hear(self: &Arc<Self>, id: &str, connected: &dyn Device) {
        let id = device(id).to_string();
        self.heard
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(id.clone())
            .or_default()
            .push(connected.events());
        let mut events = connected.events();
        let stops = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                match events.recv().await {
                    Ok(DeviceEvent::Stopped { at }) => {
                        let Some(stops) = stops.upgrade() else { return };
                        stops.stop(
                            &id,
                            Stop {
                                on: StoppedOn::Phone,
                                at,
                            },
                        );
                    }
                    Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => return,
                }
            }
        });
    }

    fn drain(&self, id: &str) {
        let mut seen = Vec::new();
        if let Some(receivers) = self
            .heard
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(id)
        {
            receivers.retain_mut(|rx| {
                loop {
                    match rx.try_recv() {
                        Ok(DeviceEvent::Stopped { at }) => seen.push(at),
                        Ok(_) | Err(broadcast::error::TryRecvError::Lagged(_)) => {}
                        Err(broadcast::error::TryRecvError::Empty) => return true,
                        Err(broadcast::error::TryRecvError::Closed) => return false,
                    }
                }
            });
        }
        for at in seen {
            self.stop(
                id,
                Stop {
                    on: StoppedOn::Phone,
                    at,
                },
            );
        }
    }

    fn save(&self, held: &HashMap<String, Stop>) {
        let written = if held.is_empty() {
            match std::fs::remove_file(&self.path) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                other => other,
            }
        } else {
            let bytes = serde_json::to_vec(held).unwrap_or_default();
            crate::private::write(&self.path, &bytes)
        };
        if let Err(e) = written {
            eprintln!("could not keep the stop in {}: {e}", self.path.display());
        }
    }
}

/// While a recording draws the touches it saw, each gesture sent to the device with when it was sent.
pub type Tape = Mutex<Option<Vec<(tokio::time::Instant, Gesture)>>>;

/// A device that refuses every input once its device is stopped. Reads go on, so a call that was running can still
/// say what the screen shows. Every device of the daemon's is one, so an app's name is made safe to print here, where it
/// comes in (decision D991).
pub struct Stoppable {
    inner: Arc<dyn Device>,
    stops: Arc<Stops>,
    id: String,
    inputs: Arc<AtomicU64>,
    tape: Arc<Tape>,
}

impl Stoppable {
    /// `inputs` counts the calls that may change the device and were let through, so that a call that failed with the
    /// count unmoved is known to have sent nothing (decision D821).
    pub fn new(
        inner: Arc<dyn Device>,
        stops: Arc<Stops>,
        id: &str,
        inputs: Arc<AtomicU64>,
        tape: Arc<Tape>,
    ) -> Stoppable {
        Stoppable {
            inner,
            stops,
            id: id.to_string(),
            inputs,
            tape,
        }
    }

    fn sent(&self) {
        self.inputs.fetch_add(1, Ordering::SeqCst);
    }

    fn gate(&self) -> Result<()> {
        self.stops.check(&self.id)?;
        self.sent();
        Ok(())
    }
}

#[async_trait]
impl DeviceCore for Stoppable {
    fn info(&self) -> &DeviceInfo {
        self.inner.info()
    }
    fn sever(&self) {
        self.inner.sever()
    }
    fn agent(&self) -> Option<String> {
        self.inner.agent()
    }
    fn hidden_display(&self) -> Option<u32> {
        self.inner.hidden_display()
    }
    fn profile(&self) -> Option<phonedriver_core::device::Profile> {
        self.inner.profile()
    }
    async fn profile_new(
        &self,
        apps: &[AppId],
    ) -> Result<(phonedriver_core::device::Profile, bool)> {
        self.gate()?;
        self.inner.profile_new(apps).await
    }
    async fn profile_remove(&self) -> Result<Option<phonedriver_core::device::Profile>> {
        self.sent();
        self.inner.profile_remove().await
    }
    fn notice(&self) -> Option<&'static str> {
        self.inner.notice()
    }
    fn call_begins(&self, only_looks: bool) {
        self.inner.call_begins(only_looks)
    }
    fn take_remarks(&self) -> Vec<String> {
        self.inner.take_remarks()
    }
    fn shared_model(&self) -> Option<String> {
        self.inner.shared_model()
    }
    fn events(&self) -> broadcast::Receiver<DeviceEvent> {
        self.inner.events()
    }
    async fn hardware_serial(&self) -> Result<Option<String>> {
        self.inner.hardware_serial().await
    }
    async fn screen_state(&self) -> Result<ScreenState> {
        self.inner.screen_state().await
    }
    async fn wake(&self) -> Result<()> {
        self.gate()?;
        self.inner.wake().await
    }
    async fn resume(&self) -> Result<()> {
        self.inner.resume().await
    }
}

#[async_trait]
impl DeviceScreen for Stoppable {
    async fn tree(&self) -> Result<RawTree> {
        self.inner.tree().await
    }
    fn frames(&self) -> Option<watch::Receiver<FrameRef>> {
        self.inner.frames()
    }
    fn frames_after(&self, seq: u64) -> Vec<FrameRef> {
        self.inner.frames_after(seq)
    }
    fn motion(&self) -> Option<Arc<phonedriver_core::motion::Tracker>> {
        self.inner.motion()
    }
    async fn stream_current(&self) -> Option<Result<Option<u64>>> {
        self.inner.stream_current().await
    }
    fn frames_follow(&self) -> bool {
        self.inner.frames_follow()
    }
    fn gesture_held_until(&self) -> Option<tokio::time::Instant> {
        self.inner.gesture_held_until()
    }
    fn system_bars(&self) -> Vec<phonedriver_core::geometry::Rect> {
        self.inner.system_bars()
    }
    fn web_page_lags(&self) -> bool {
        self.inner.web_page_lags()
    }
    async fn read_what_scrolls(&self) -> bool {
        self.inner.read_what_scrolls().await
    }
    async fn screenshot(&self, q: Quality) -> Result<Image> {
        self.inner.screenshot(q).await
    }
    async fn screenshot_pixels(&self) -> Result<Image> {
        self.inner.screenshot_pixels().await
    }
    fn video(&self) -> Option<VideoFeed> {
        self.inner.video()
    }
    async fn gesture_zones(&self) -> Vec<Rect> {
        self.inner.gesture_zones().await
    }
    async fn overlays(&self) -> Vec<(&'static str, Rect)> {
        self.inner.overlays().await
    }
    async fn hit(&self, at: Point) -> Result<Option<Rect>> {
        self.inner.hit(at).await
    }
    async fn calendar_names(&self, app: Option<&AppId>) -> Result<Option<CalendarNames>> {
        self.inner.calendar_names(app).await
    }
    async fn compose_changes(&self) -> Option<String> {
        self.inner.compose_changes().await
    }
    fn current_screen(&self) -> Option<Size> {
        self.inner.current_screen()
    }
    fn secure_content_hidden(&self, tree: &RawTree) -> bool {
        self.inner.secure_content_hidden(tree)
    }
    async fn capture_tree(&self) -> Result<Option<String>> {
        self.inner.capture_tree().await
    }
}

#[async_trait]
impl DeviceInput for Stoppable {
    async fn touches(
        &self,
    ) -> Result<
        tokio::sync::mpsc::UnboundedReceiver<(
            tokio::time::Instant,
            phonedriver_core::device::Touch,
        )>,
    > {
        self.inner.touches().await
    }
    async fn landed(&self) -> Result<()> {
        self.inner.landed().await
    }
    fn aim(&self, windows: Option<Vec<i32>>) {
        self.inner.aim(windows);
    }
    fn keys_for(&self, app: Option<String>, window: Option<FieldWindow>) {
        self.inner.keys_for(app, window);
    }
    fn text_runs_for(&self, whole: Option<&TextInput>) {
        self.inner.text_runs_for(whole);
    }
    async fn caret_to_end(&self, app: Option<&str>) -> Result<bool> {
        self.gate()?;
        self.inner.caret_to_end(app).await
    }
    async fn gesture(&self, g: Gesture) -> Result<()> {
        self.gate()?;
        let held = || self.tape.lock().unwrap_or_else(|e| e.into_inner());
        let taped = held()
            .is_some()
            .then(|| (tokio::time::Instant::now(), g.clone()));
        self.inner.gesture(g).await?;
        if let (Some(taped), Some(tape)) = (taped, held().as_mut()) {
            tape.push(taped);
        }
        Ok(())
    }
    async fn scroll(&self, g: Gesture) -> Result<()> {
        self.gate()?;
        self.inner.scroll(g).await
    }
    async fn drag(&self, g: Gesture) -> Result<()> {
        self.gate()?;
        self.inner.drag(g).await
    }
    fn key_maybe_twice(&self) -> bool {
        self.inner.key_maybe_twice()
    }
    fn long_erase_empties(&self) -> bool {
        self.inner.long_erase_empties()
    }
    async fn key(&self, k: Key) -> Result<()> {
        self.gate()?;
        self.inner.key(k).await
    }
    async fn button(&self, b: Button) -> Result<()> {
        self.gate()?;
        self.inner.button(b).await
    }
    async fn text(&self, t: TextInput) -> Result<()> {
        self.gate()?;
        self.inner.text(t).await
    }
    async fn set_field(&self, app: &AppId, field: &Element, t: TextInput) -> Result<bool> {
        self.gate()?;
        self.inner.set_field(app, field, t).await
    }
    async fn clipboard(&self, op: ClipboardOp) -> Result<Option<String>> {
        if matches!(op, ClipboardOp::Set(_)) {
            self.gate()?;
        }
        self.inner.clipboard(op).await
    }
    async fn back(&self) -> Result<Option<&'static str>> {
        self.gate()?;
        self.inner.back().await
    }
    async fn hide_keyboard(&self) -> Result<Option<&'static str>> {
        self.gate()?;
        self.inner.hide_keyboard().await
    }
}

#[async_trait]
impl DeviceApps for Stoppable {
    async fn open_url(&self, url: &Url, app: Option<&AppId>) -> Result<Option<AppId>> {
        self.gate()?;
        self.inner.open_url(url, app).await
    }
    async fn apps(&self) -> Result<Vec<App>> {
        let mut apps = self.inner.apps().await?;
        for app in &mut apps {
            app.name = app_label(&app.name, &app.id.0);
        }
        Ok(apps)
    }
    async fn launch(&self, app: &AppId, fresh: bool) -> Result<()> {
        self.gate()?;
        self.inner.launch(app, fresh).await
    }
    async fn shortcuts(&self, app: &AppId) -> Result<Option<Vec<Shortcut>>> {
        self.inner.shortcuts(app).await
    }
    async fn start_shortcut(&self, app: &AppId, id: &str) -> Result<()> {
        self.gate()?;
        self.inner.start_shortcut(app, id).await
    }
    fn watches_launches(&self) -> bool {
        self.inner.watches_launches()
    }
    fn watch_needs_restart(&self) -> bool {
        self.inner.watch_needs_restart()
    }
    async fn watching(&self, app: &AppId) -> Result<bool> {
        self.inner.watching(app).await
    }
    async fn launch_watched(&self, app: &AppId) -> Result<()> {
        self.gate()?;
        self.inner.launch_watched(app).await
    }
    async fn launch_sourced(&self, app: &AppId) -> Result<()> {
        self.gate()?;
        self.inner.launch_sourced(app).await
    }
    async fn foreground(&self) -> Result<Option<AppId>> {
        self.inner.foreground().await
    }
    async fn shows_within(&self, app: &AppId, front: &AppId) -> Result<bool> {
        self.inner.shows_within(app, front).await
    }
    async fn home_app(&self) -> Result<Option<AppId>> {
        self.inner.home_app().await
    }
    async fn running(&self, app: &AppId) -> Result<Option<bool>> {
        self.inner.running(app).await
    }
    async fn grant(&self, app: &AppId, permissions: &[String]) -> Result<()> {
        self.gate()?;
        self.inner.grant(app, permissions).await
    }
    async fn revoke(&self, app: &AppId, permissions: &[String]) -> Result<()> {
        self.gate()?;
        self.inner.revoke(app, permissions).await
    }
    async fn push(&self, app: &AppId, payload: &str) -> Result<()> {
        self.gate()?;
        self.inner.push(app, payload).await
    }
    async fn install(&self, path: &Path) -> Result<Installed> {
        self.gate()?;
        self.inner.install(path).await
    }
    async fn installed_at(&self, app: &AppId) -> Result<Option<String>> {
        self.inner.installed_at(app).await
    }
    async fn updated_at(&self, app: &AppId) -> Result<Option<String>> {
        self.inner.updated_at(app).await
    }
    async fn app_build(&self, app: &AppId) -> Result<Option<String>> {
        self.inner.app_build(app).await
    }
    async fn app_op(&self, op: AppOp, app: &AppId) -> Result<()> {
        self.gate()?;
        self.inner.app_op(op, app).await
    }
    async fn app_data_save(&self, app: &AppId, dest: &Path) -> Result<u64> {
        self.sent();
        self.inner.app_data_save(app, dest).await
    }
    async fn app_data_restore(&self, app: &AppId, from: &Path) -> Result<()> {
        self.gate()?;
        self.inner.app_data_restore(app, from).await
    }
}

#[async_trait]
impl DeviceObserve for Stoppable {
    fn faults(&self) -> Option<tokio::sync::watch::Receiver<phonedriver_core::fault::Faults>> {
        self.inner.faults()
    }
    fn requests(&self) -> Option<Arc<phonedriver_core::requests::Requests>> {
        self.inner.requests()
    }
    fn requests_from_pages_only(&self) -> bool {
        self.inner.requests_from_pages_only()
    }
    fn crash_report_delay(&self) -> std::time::Duration {
        self.inner.crash_report_delay()
    }
    async fn logs(&self, req: &LogRequest) -> Result<LogReply> {
        self.inner.logs(req).await
    }
    async fn app_exit(&self, app: &AppId, since: std::time::Duration) -> Result<AppExit> {
        self.inner.app_exit(app, since).await
    }
    async fn log_wait(&self, req: &LogWait) -> Result<LogWaited> {
        self.inner.log_wait(req).await
    }
    async fn network(&self) -> Result<NetworkView> {
        self.inner.network().await
    }
    async fn notifications(&self) -> Result<Notices> {
        self.gate()?;
        self.inner.notifications().await
    }
    async fn page(&self, app: Option<&AppId>) -> Result<WebPage> {
        self.inner.page(app).await
    }
    async fn sight(&self, app: &AppId) -> Result<phonedriver_core::sight::Sight> {
        self.inner.sight(app).await
    }
    async fn routes(&self, app: &AppId) -> Result<phonedriver_core::routes::Routes> {
        self.inner.routes(app).await
    }
    async fn drain(&self, app: &AppId) -> Result<phonedriver_core::drain::Reading> {
        self.inner.drain(app).await
    }
    async fn storage(&self, app: &AppId) -> Result<phonedriver_core::storage::Snapshot> {
        self.inner.storage(app).await
    }
    async fn memory_kb(&self, app: &AppId) -> Result<Option<u64>> {
        self.inner.memory_kb(app).await
    }
    async fn perf(&self, app: &AppId, reset: bool) -> Result<phonedriver_core::perf::Reading> {
        if reset {
            self.sent();
        }
        self.inner.perf(app, reset).await
    }
}

#[async_trait]
impl DeviceEnvironment for Stoppable {
    async fn demo(
        &self,
        step: &phonedriver_core::demo::DemoStep,
    ) -> Result<Vec<phonedriver_core::demo::Before>> {
        self.sent();
        self.inner.demo(step).await
    }
    async fn env(
        &self,
        step: &phonedriver_core::env::EnvStep,
    ) -> Result<phonedriver_core::env::Values> {
        self.sent();
        self.inner.env(step).await
    }
    async fn setting(&self, op: SettingOp) -> Result<SettingReply> {
        self.gate()?;
        self.inner.setting(op).await
    }
    async fn snapshot_save(&self, name: &str) -> Result<Option<u64>> {
        self.sent();
        self.inner.snapshot_save(name).await
    }
    async fn snapshot_load(&self, name: &str) -> Result<()> {
        self.gate()?;
        self.inner.snapshot_load(name).await
    }
    async fn snapshot_delete(&self, name: &str) -> Result<()> {
        self.sent();
        self.inner.snapshot_delete(name).await
    }
    async fn sensor(&self, op: phonedriver_core::sensor::SensorOp) -> Result<()> {
        self.gate()?;
        self.inner.sensor(op).await
    }
    async fn shell(&self, req: &ShellRequest) -> Result<ShellReply> {
        self.gate()?;
        self.inner.shell(req).await
    }
}

#[async_trait]
impl DeviceFiles for Stoppable {
    async fn record_start(&self, path: &Path, fps: Option<u32>) -> Result<()> {
        self.sent();
        self.inner.record_start(path, fps).await
    }
    async fn record_stop(&self) -> Result<Option<Recorded>> {
        self.sent();
        self.inner.record_stop().await
    }
    async fn file_push(&self, to: Shelf, name: &str, bytes: &[u8]) -> Result<String> {
        self.gate()?;
        self.inner.file_push(to, name, bytes).await
    }
    async fn file_pull(&self, path: &str, limit: u64) -> Result<Vec<u8>> {
        self.inner.file_pull(path, limit).await
    }
    async fn file_list(&self, folder: Option<&str>) -> Result<Listing> {
        self.inner.file_list(folder).await
    }
}

#[cfg(test)]
mod tests {
    /// The bodies of every block of `source` whose first line holds `of`, as one text.
    fn blocks(source: &str, of: &str) -> String {
        let mut all = String::new();
        let mut rest = source;
        while let Some(at) = rest.find(of) {
            let body = &rest[at..];
            let end = body.find("\n}\n").unwrap_or(body.len());
            all.push_str(&body[..end]);
            all.push('\n');
            rest = &body[end..];
        }
        assert!(!all.is_empty(), "no `{of}`");
        all
    }

    fn methods(source: &str, of: &str) -> Vec<String> {
        blocks(source, of)
            .lines()
            .filter_map(|l| {
                let l = l.strip_prefix("    ")?;
                let l = l.strip_prefix("async ").unwrap_or(l);
                let name = l.strip_prefix("fn ")?;
                Some(name[..name.find(['(', '<'])?].to_string())
            })
            .collect()
    }

    const TRAIT: [&str; 7] = [
        include_str!("../../../core/src/device/identity.rs"),
        include_str!("../../../core/src/device/screen.rs"),
        include_str!("../../../core/src/device/input.rs"),
        include_str!("../../../core/src/device/apps.rs"),
        include_str!("../../../core/src/device/observe.rs"),
        include_str!("../../../core/src/device/environment.rs"),
        include_str!("../../../core/src/device/files.rs"),
    ];

    /// Calls that change nothing on the device, or change the same thing again when sent twice.
    const MAY_BE_SENT_AGAIN: &[&str] = &[
        "tree",
        "stream_current",
        "touches",
        "landed",
        "read_what_scrolls",
        "screenshot",
        "screenshot_pixels",
        "gesture_zones",
        "overlays",
        "hit",
        "apps",
        "shortcuts",
        "watching",
        "foreground",
        "home_app",
        "running",
        "logs",
        "app_exit",
        "log_wait",
        "network",
        "file_pull",
        "file_list",
        "calendar_names",
        "page",
        "sight",
        "compose_changes",
        "installed_at",
        "updated_at",
        "app_build",
        "routes",
        "drain",
        "storage",
        "memory_kb",
        "hardware_serial",
        "screen_state",
        "shows_within",
        "capture_tree",
        "resume",
    ];

    #[test]
    fn every_call_that_may_change_the_device_is_counted_so_that_a_cut_one_is_not_sent_again() {
        let body = blocks(include_str!("stop.rs"), " for Stoppable {");
        let mut seen = 0;
        let uncounted: Vec<&str> = body
            .split("\n    async fn ")
            .skip(1)
            .filter_map(|f| {
                seen += 1;
                let name = &f[..f.find(['(', '<']).unwrap()];
                let own = &f[..f.find("\n    }").unwrap()];
                let counted = own.contains("self.gate()") || own.contains("self.sent()");
                (!counted && !MAY_BE_SENT_AGAIN.contains(&name)).then_some(name)
            })
            .collect();
        assert!(seen > 50, "{seen}");
        assert!(uncounted.is_empty(), "{uncounted:?}");
    }

    #[test]
    fn a_device_that_wraps_another_passes_on_every_method_of_the_trait() {
        let all: Vec<String> = TRAIT
            .iter()
            .flat_map(|source| methods(source, "pub trait Device"))
            .collect();
        assert_eq!(all.len(), 108, "{all:?}");
        for (file, wrapper) in [
            (include_str!("stop.rs"), " for Stoppable {"),
            (include_str!("scope.rs"), " for ScopedDevice {"),
        ] {
            let passed_on = methods(file, wrapper);
            let dropped: Vec<&String> = all.iter().filter(|m| !passed_on.contains(m)).collect();
            assert!(
                dropped.is_empty(),
                "{wrapper} falls back to the trait's default for {dropped:?}"
            );
        }
    }
}
