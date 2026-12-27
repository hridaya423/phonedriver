//! The app scope as a layer over a device (decision D102): every read comes back without the windows of apps outside
//! the scope, and everything that touches the screen, the clipboard, the shell or another app is refused while one
//! of those windows is on screen.

use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use phonedriver_core::device::{
    App, AppExit, AppId, AppOp, Button, Click, ClipboardOp, Device, DeviceApps, DeviceCore,
    DeviceEnvironment, DeviceEvent, DeviceFiles, DeviceInfo, DeviceInput, DeviceObserve,
    DeviceScreen, FieldWindow, FillField, Filled, FrameRef, Gesture, Image, Installed, Key,
    LogReply, LogRequest, PageSpot, Quality, Recorded, Result, ScreenState, ShellReply,
    ShellRequest, Shortcut, TextInput, Url, WebPage,
};
use phonedriver_core::element::Element;
use phonedriver_core::error::Error;
use phonedriver_core::files::Shelf;
use phonedriver_core::geometry::{Point, Rect, Size};
use phonedriver_core::network::{LogWait, LogWaited, NetworkView};
use phonedriver_core::notice::Notices;
use phonedriver_core::raw::{RawNode, RawTree};
use phonedriver_core::scope::{AppScope, Outside};
use phonedriver_core::settings::{SettingOp, SettingReply};
use tokio::sync::{broadcast, watch};

pub struct ScopedDevice {
    inner: Arc<dyn Device>,
    scope: Arc<AppScope>,
}

fn refused(detail: String) -> Error {
    Error::Refused { detail }
}

fn names(outside: &[Outside]) -> String {
    let mut packages: Vec<&str> = outside
        .iter()
        .map(|o| o.package.as_deref().unwrap_or("a window with no app name"))
        .collect();
    packages.dedup();
    packages.join(", ")
}

fn lift(scope: &AppScope) -> String {
    format!(
        "The scope is the person's setting: PHONEDRIVER_APP_SCOPE={}, read when the daemon starts.",
        scope.list()
    )
}

/// The refusal for something that touches the screen while windows of apps outside the scope are on it.
pub fn refusal(scope: &AppScope, outside: &[Outside], what: &str) -> Error {
    refused(format!(
        "{what} is refused: {} is on screen and outside the app scope ({}). `press back` or `press home` leaves it, and `launch` opens an app that is in scope. {}",
        names(outside),
        scope.list(),
        lift(scope)
    ))
}

/// Whether `url` is an Android `intent:` URL that names an activity (`component=`) or a selector (`SEL`): Android starts
/// that activity whatever package the call names, so the app the scope checked is not the app that opens.
fn names_a_component(url: &str) -> bool {
    url.get(..7)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("intent:"))
        && url
            .split(';')
            .any(|field| field == "SEL" || field.starts_with("component="))
}

impl ScopedDevice {
    pub fn new(inner: Arc<dyn Device>, scope: Arc<AppScope>) -> ScopedDevice {
        ScopedDevice { inner, scope }
    }

    fn lift(&self) -> String {
        lift(&self.scope)
    }

    fn screen(&self) -> Size {
        self.inner
            .current_screen()
            .unwrap_or(self.inner.info().screen)
    }

    async fn seen(&self) -> Result<RawTree> {
        Ok(self.scope.redact(self.inner.tree().await?, self.screen()))
    }

    async fn clear(&self, what: &str) -> Result<()> {
        let outside = self.seen().await?.outside;
        if outside.is_empty() {
            return Ok(());
        }
        Err(refusal(&self.scope, &outside, what))
    }

    fn in_scope(&self, app: &AppId, what: &str) -> Result<()> {
        if self.scope.allows(&app.0) {
            return Ok(());
        }
        Err(refused(format!(
            "{what} is refused: {} is outside the app scope ({}). {}",
            app.0,
            self.scope.list(),
            self.lift()
        )))
    }

    /// On iOS, `back` and `hide_keyboard` tap the front app's own back button or keyboard key, so they go through the
    /// scope like a touch. Android's are system keys.
    async fn front_is_in_scope(&self, what: &str) -> Result<()> {
        if self.windows_known() {
            return Ok(());
        }
        let outside = self.seen().await?.outside;
        if outside.is_empty() {
            return Ok(());
        }
        Err(refused(format!(
            "{what} is refused on an iPhone, iPad or Simulator while {} is in front and outside the app scope ({}): there it taps that app's own buttons. `press home` leaves it, and `launch` opens an app that is in scope. {}",
            names(&outside),
            self.scope.list(),
            self.lift()
        )))
    }

    async fn shot_allowed(&self) -> Result<()> {
        if !self.windows_known() {
            return Err(refused(format!(
                "a screenshot is refused under an app scope: on an iPhone or iPad phonedriver cannot see a notification banner or another app's window over the front app, so it cannot tell that the picture holds nothing from outside the scope. `snapshot` works. {}",
                self.lift()
            )));
        }
        self.clear("a screenshot").await
    }

    fn windows_known(&self) -> bool {
        let id = &self.inner.info().id;
        !(id.starts_with("ios:") || id.starts_with("sim:"))
    }
}

#[async_trait]
#[deny(clippy::missing_trait_methods)]
impl DeviceCore for ScopedDevice {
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
        for app in apps {
            self.in_scope(app, "this change")?;
        }
        self.inner.profile_new(apps).await
    }
    async fn profile_remove(&self) -> Result<Option<phonedriver_core::device::Profile>> {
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
    async fn resume(&self) -> Result<()> {
        self.inner.resume().await
    }
    async fn screen_state(&self) -> Result<ScreenState> {
        self.inner.screen_state().await
    }
    async fn wake(&self) -> Result<()> {
        self.inner.wake().await
    }
}

#[async_trait]
#[deny(clippy::missing_trait_methods)]
impl DeviceScreen for ScopedDevice {
    async fn tree(&self) -> Result<RawTree> {
        self.seen().await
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
    fn video(&self) -> Option<phonedriver_core::device::VideoFeed> {
        self.inner.video()
    }
    fn tree_leads(&self) -> bool {
        self.inner.tree_leads()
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
        self.shot_allowed().await?;
        let image = self.inner.screenshot(q).await?;
        self.clear("a screenshot").await?;
        Ok(image)
    }
    async fn screenshot_pixels(&self) -> Result<Image> {
        self.shot_allowed().await?;
        let image = self.inner.screenshot_pixels().await?;
        self.clear("a screenshot").await?;
        Ok(image)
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
    async fn compose_changes(&self) -> Option<String> {
        self.inner.compose_changes().await
    }
    async fn calendar_names(
        &self,
        app: Option<&AppId>,
    ) -> Result<Option<phonedriver_core::calendar::CalendarNames>> {
        self.inner.calendar_names(app).await
    }
    fn current_screen(&self) -> Option<Size> {
        self.inner.current_screen()
    }
    fn secure_content_hidden(&self, tree: &RawTree) -> bool {
        self.inner.secure_content_hidden(tree)
    }
    async fn capture_tree(&self) -> Result<Option<String>> {
        Err(refused(format!(
            "saving the device's own tree is refused under an app scope: it holds every window. {}",
            self.lift()
        )))
    }
}

#[async_trait]
#[deny(clippy::missing_trait_methods)]
impl DeviceInput for ScopedDevice {
    async fn landed(&self) -> Result<()> {
        self.inner.landed().await
    }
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
        self.clear("a caret move").await?;
        self.inner.caret_to_end(app).await
    }
    async fn gesture(&self, g: Gesture) -> Result<()> {
        self.clear("a touch").await?;
        self.inner.gesture(g).await
    }
    async fn fling_to_row(
        &self,
        g: Gesture,
        app: &str,
        list: &RawNode,
        prefix: &str,
        row: u32,
    ) -> Result<()> {
        self.in_scope(&AppId(app.to_owned()), "a scroll")?;
        self.clear("a touch").await?;
        self.inner.fling_to_row(g, app, list, prefix, row).await
    }
    async fn long_click(&self, app: &AppId, target: &RawNode) -> Result<()> {
        self.clear("a long press").await?;
        self.inner.long_click(app, target).await
    }
    async fn click(&self, app: &AppId, target: &RawNode) -> Result<bool> {
        self.clear("a touch").await?;
        self.inner.click(app, target).await
    }
    fn take_clicks(&self) -> Vec<Click> {
        self.inner.take_clicks()
    }
    async fn scroll(&self, g: Gesture) -> Result<()> {
        self.clear("a touch").await?;
        self.inner.scroll(g).await
    }
    async fn drag(&self, g: Gesture) -> Result<()> {
        self.clear("a touch").await?;
        self.inner.drag(g).await
    }
    fn key_maybe_twice(&self) -> bool {
        self.inner.key_maybe_twice()
    }
    fn long_erase_empties(&self) -> bool {
        self.inner.long_erase_empties()
    }
    async fn key(&self, k: Key) -> Result<()> {
        self.clear("a key").await?;
        self.inner.key(k).await
    }
    async fn button(&self, b: Button) -> Result<()> {
        match b {
            Button::Home | Button::Back | Button::Lock => {}
            Button::Recents | Button::Notifications | Button::QuickSettings => {
                return Err(refused(format!(
                    "this button is refused under an app scope: it opens a screen of other apps' windows or notifications. `press home` and `press back` work. {}",
                    self.lift()
                )));
            }
            _ => self.clear("this button").await?,
        }
        self.inner.button(b).await
    }
    async fn text(&self, t: TextInput) -> Result<()> {
        self.clear("typing").await?;
        self.inner.text(t).await
    }
    async fn set_field(&self, app: &AppId, field: &Element, t: TextInput) -> Result<bool> {
        self.clear("typing").await?;
        self.inner.set_field(app, field, t).await
    }
    async fn fill(&self, app: &AppId, fields: &[FillField]) -> Result<Filled> {
        self.clear("typing").await?;
        self.inner.fill(app, fields).await
    }
    async fn clipboard(&self, op: ClipboardOp) -> Result<Option<String>> {
        if matches!(op, ClipboardOp::Get) {
            return Err(refused(format!(
                "reading the clipboard is refused under an app scope: it may hold what was copied in another app. {}",
                self.lift()
            )));
        }
        self.clear("the clipboard").await?;
        self.inner.clipboard(op).await
    }
    async fn back(&self) -> Result<Option<&'static str>> {
        self.front_is_in_scope("`press back`").await?;
        self.inner.back().await
    }
    async fn hide_keyboard(&self) -> Result<Option<&'static str>> {
        self.front_is_in_scope("hiding the keyboard").await?;
        self.inner.hide_keyboard().await
    }
}

#[async_trait]
#[deny(clippy::missing_trait_methods)]
impl DeviceApps for ScopedDevice {
    async fn open_url(&self, url: &Url, app: Option<&AppId>) -> Result<Option<AppId>> {
        let Some(app) = app else {
            return Err(refused(format!(
                "`open` needs an app under an app scope, because a link can open any app: `open <url> --app <package>` with one of {}. {}",
                self.scope.list(),
                self.lift()
            )));
        };
        self.in_scope(app, "`open`")?;
        if !self.windows_known() {
            return Err(refused(format!(
                "`open` is refused under an app scope on an iPhone, iPad or Simulator: iOS opens a link in whatever app claims it, not in the app named, so phonedriver cannot keep it in the scope. `launch {}` opens the app. {}",
                app.0,
                self.lift()
            )));
        }
        if names_a_component(&url.0) {
            return Err(refused(format!(
                "`open` is refused under an app scope for an `intent:` URL that names a component or a selector: Android starts that activity whatever app is named. Leave out `component=` and `SEL`, or use `launch`. {}",
                self.lift()
            )));
        }
        self.inner.open_url(url, Some(app)).await
    }
    async fn apps(&self) -> Result<Vec<App>> {
        let mut apps = self.inner.apps().await?;
        apps.retain(|a| self.scope.allows(&a.id.0));
        Ok(apps)
    }
    async fn launch(&self, app: &AppId, fresh: bool) -> Result<()> {
        self.in_scope(app, "`launch`")?;
        self.inner.launch(app, fresh).await
    }
    async fn shortcuts(&self, app: &AppId) -> Result<Option<Vec<Shortcut>>> {
        self.in_scope(app, "`launch`")?;
        self.inner.shortcuts(app).await
    }
    async fn start_shortcut(&self, app: &AppId, id: &str) -> Result<()> {
        self.in_scope(app, "`launch`")?;
        self.inner.start_shortcut(app, id).await
    }
    async fn open_page(&self, app: &AppId, title: &str) -> Result<bool> {
        self.in_scope(app, "`do`")?;
        self.inner.open_page(app, title).await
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
        self.in_scope(app, "`launch`")?;
        self.inner.launch_watched(app).await
    }
    async fn launch_sourced(&self, app: &AppId) -> Result<()> {
        self.in_scope(app, "`launch`")?;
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
        self.in_scope(app, "this change")?;
        self.inner.grant(app, permissions).await
    }
    async fn revoke(&self, app: &AppId, permissions: &[String]) -> Result<()> {
        self.in_scope(app, "this change")?;
        self.inner.revoke(app, permissions).await
    }
    async fn push(&self, app: &AppId, payload: &str) -> Result<()> {
        self.in_scope(app, "this notification")?;
        self.inner.push(app, payload).await
    }
    async fn install(&self, path: &Path) -> Result<Installed> {
        self.inner.install(path).await
    }
    async fn installed_at(&self, app: &AppId) -> Result<Option<String>> {
        self.inner.installed_at(app).await
    }
    async fn updated_at(&self, app: &AppId) -> Result<Option<String>> {
        self.inner.updated_at(app).await
    }
    async fn app_op(&self, op: AppOp, app: &AppId) -> Result<()> {
        self.in_scope(app, "this change")?;
        self.inner.app_op(op, app).await
    }
    async fn app_build(&self, app: &AppId) -> Result<Option<String>> {
        self.inner.app_build(app).await
    }
    async fn app_data_save(&self, app: &AppId, dest: &Path) -> Result<u64> {
        self.in_scope(app, "this checkpoint")?;
        self.inner.app_data_save(app, dest).await
    }
    async fn app_data_restore(&self, app: &AppId, from: &Path) -> Result<()> {
        self.in_scope(app, "this checkpoint")?;
        self.inner.app_data_restore(app, from).await
    }
}

#[async_trait]
#[deny(clippy::missing_trait_methods)]
impl DeviceObserve for ScopedDevice {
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
        self.in_scope(&req.app, "reading this log")?;
        self.inner.logs(req).await
    }
    async fn app_exit(&self, app: &AppId, since: std::time::Duration) -> Result<AppExit> {
        self.in_scope(app, "reading this log")?;
        self.inner.app_exit(app, since).await
    }
    async fn log_wait(&self, req: &LogWait) -> Result<LogWaited> {
        let app = match &req.app {
            Some(app) => app.clone(),
            None => match self.scope.only() {
                Some(only) => AppId(only.to_string()),
                None => {
                    return Err(refused(format!(
                        "`wait log` needs an app under an app scope that names several: `--app <package>` with one of {}. {}",
                        self.scope.list(),
                        self.lift()
                    )));
                }
            },
        };
        self.in_scope(&app, "waiting on this log")?;
        self.inner
            .log_wait(&LogWait {
                app: Some(app),
                patterns: req.patterns.clone(),
                timeout: req.timeout,
            })
            .await
    }
    async fn notifications(&self) -> Result<Notices> {
        let mut seen = self.inner.notifications().await?;
        seen.notices.retain(|n| self.scope.allows(&n.package));
        seen.withheld.retain(|w| self.scope.allows(&w.package));
        for w in &mut seen.withheld {
            if !self.scope.allows(&w.other) {
                w.other = "an app outside the app scope".into();
            }
        }
        Ok(seen)
    }
    async fn network(&self) -> Result<NetworkView> {
        let mut view = self.inner.network().await?;
        let hide = |owner: &mut Option<String>| {
            if owner.as_deref().is_some_and(|o| !self.scope.allows(o)) {
                *owner = Some("an app outside the app scope".into());
            }
        };
        for link in &mut view.networks {
            hide(&mut link.owner);
        }
        hide(&mut view.always_on_vpn);
        Ok(view)
    }
    async fn page(&self, _app: Option<&AppId>) -> Result<WebPage> {
        let seen = self.seen().await?;
        if !seen.outside.is_empty() {
            return Err(refusal(&self.scope, &seen.outside, "reading the page"));
        }
        let approved = seen
            .windows
            .iter()
            .filter(|w| w.kind == "application")
            .find_map(|w| w.package.clone().filter(|p| self.scope.allows(p)))
            .ok_or_else(|| {
                refused(format!(
                    "no app in the app scope is in front. {}",
                    self.lift()
                ))
            })?;
        self.inner.page(Some(&AppId(approved))).await
    }
    async fn page_to(&self, name: &str) -> Result<Option<PageSpot>> {
        self.page(None).await?;
        self.inner.page_to(name).await
    }
    async fn sight(&self, app: &AppId) -> Result<phonedriver_core::sight::Sight> {
        if !self.scope.allows(&app.0) {
            return Err(refused(format!(
                "reading source lines is refused: {} is outside the app scope ({}). {}",
                app.0,
                self.scope.list(),
                self.lift()
            )));
        }
        self.inner.sight(app).await
    }
    async fn routes(&self, app: &AppId) -> Result<phonedriver_core::routes::Routes> {
        self.in_scope(app, "this read")?;
        self.inner.routes(app).await
    }
    async fn drain(&self, app: &AppId) -> Result<phonedriver_core::drain::Reading> {
        self.in_scope(app, "this read")?;
        self.inner.drain(app).await
    }
    async fn storage(&self, app: &AppId) -> Result<phonedriver_core::storage::Snapshot> {
        self.in_scope(app, "this read")?;
        self.inner.storage(app).await
    }
    async fn memory_kb(&self, app: &AppId) -> Result<Option<u64>> {
        self.in_scope(app, "this measurement")?;
        self.inner.memory_kb(app).await
    }
    async fn perf(&self, app: &AppId, reset: bool) -> Result<phonedriver_core::perf::Reading> {
        self.in_scope(app, "this measurement")?;
        self.inner.perf(app, reset).await
    }
}

#[async_trait]
#[deny(clippy::missing_trait_methods)]
impl DeviceEnvironment for ScopedDevice {
    /// A dressed status bar is the whole device's, as a video is (decision D317); putting one back is allowed.
    async fn demo(
        &self,
        step: &phonedriver_core::demo::DemoStep,
    ) -> Result<Vec<phonedriver_core::demo::Before>> {
        if matches!(step, phonedriver_core::demo::DemoStep::Off { .. }) {
            return self.inner.demo(step).await;
        }
        Err(refused(format!(
            "dressing the status bar is refused under an app scope: it changes what every app shows. {}",
            self.lift()
        )))
    }
    /// Putting the environment back is allowed under a scope; pinning one is refused before it gets here.
    async fn env(
        &self,
        step: &phonedriver_core::env::EnvStep,
    ) -> Result<phonedriver_core::env::Values> {
        self.inner.env(step).await
    }
    async fn setting(&self, op: SettingOp) -> Result<SettingReply> {
        self.inner.setting(op).await
    }
    async fn sensor(&self, _op: phonedriver_core::sensor::SensorOp) -> Result<()> {
        Err(refused(format!(
            "`location`, `network` and `camera` are refused under an app scope: a device's place and network are not one app's. To use it, stop the daemon (`phonedriver daemon stop`) and start it without PHONEDRIVER_APP_SCOPE. {}",
            self.lift()
        )))
    }
    async fn shell(&self, _req: &ShellRequest) -> Result<ShellReply> {
        Err(refused(format!(
            "`shell` is refused under an app scope: a command such as `am start`, `input` or `content query` goes around every other rule of it. To use it, stop the daemon (`phonedriver daemon stop`) and start it without PHONEDRIVER_APP_SCOPE. {}",
            self.lift()
        )))
    }
    async fn snapshot_save(&self, _name: &str) -> Result<Option<u64>> {
        Err(Error::Unsupported {
            op: phonedriver_core::error::Op::App,
            reason: "under an app scope a checkpoint holds one app's data, never the whole device",
        })
    }
    async fn snapshot_load(&self, _name: &str) -> Result<()> {
        Err(refused(format!(
            "putting the whole device back is refused under an app scope ({}): it replaces every app's data, not only the scope's. {}",
            self.scope.list(),
            self.lift()
        )))
    }
    async fn snapshot_delete(&self, name: &str) -> Result<()> {
        self.inner.snapshot_delete(name).await
    }
}

#[async_trait]
#[deny(clippy::missing_trait_methods)]
impl DeviceFiles for ScopedDevice {
    async fn record_start(&self, _path: &Path, _fps: Option<u32>) -> Result<()> {
        Err(refused(format!(
            "recording is refused under an app scope: a video shows every window, and phonedriver cannot cut other apps out of it. Screenshots work while only apps in the scope are on screen. {}",
            self.lift()
        )))
    }
    async fn record_stop(&self) -> Result<Option<Recorded>> {
        self.inner.record_stop().await
    }
    async fn file_push(&self, _to: Shelf, _name: &str, _bytes: &[u8]) -> Result<String> {
        Err(refused(format!(
            "files are refused under an app scope: the shared folders hold other apps' files. {}",
            self.lift()
        )))
    }
    async fn file_pull(&self, _path: &str, _limit: u64) -> Result<Vec<u8>> {
        Err(refused(format!(
            "files are refused under an app scope: the shared folders hold other apps' files. {}",
            self.lift()
        )))
    }
    async fn file_list(&self, _folder: Option<&str>) -> Result<phonedriver_core::files::Listing> {
        Err(refused(format!(
            "files are refused under an app scope: the shared folders hold other apps' files. {}",
            self.lift()
        )))
    }
}
