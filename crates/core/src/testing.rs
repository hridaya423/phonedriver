//! A scripted `Device` for daemon tests.

use std::sync::Mutex;
use std::time::Duration;

use async_trait::async_trait;
use tokio::sync::{broadcast, watch};

use crate::device::{
    App, AppExit, AppId, AppOp, Button, Capabilities, ClipboardOp, DeviceApps, DeviceCore,
    DeviceEnvironment, DeviceEvent, DeviceFiles, DeviceInfo, DeviceInput, DeviceObserve,
    DeviceScreen, FrameRef, Gesture, Image, Installed, Key, LogReply, LogRequest, Quality,
    Recorded, Result, ScreenState, ShellReply, ShellRequest, Shortcut, TextInput, Touch, Url,
    WebPage,
};
use crate::element::Element;
use crate::error::{Error, Op};
use crate::files::Shelf;
use crate::geometry::{Point, Rect, Size};
use crate::network::{LogWait, LogWaited, NetworkView};
use crate::notice::Notices;
use crate::raw::RawTree;
use crate::settings::{SettingOp, SettingReply, SettingsIndex};

/// One input the fake received, in order.
#[derive(Debug, Clone, PartialEq)]
pub enum Call {
    ProfileNew(Vec<AppId>),
    ProfileRemove,
    Gesture(Gesture),
    Key(Key),
    Button(Button),
    OpenUrl(Url, Option<AppId>),
    Text(TextInput),
    /// A value put on a named field of this app (`set_field`).
    FieldSet(AppId, TextInput),
    Launch(AppId),
    /// A launch that asked for the app's first screen.
    Relaunch(AppId),
    /// A launch made so that the app's requests are heard.
    LaunchWatched(AppId),
    LaunchSourced(AppId),
    Shortcut(AppId, String),
    Grant(AppId, Vec<String>),
    Revoke(AppId, Vec<String>),
    Push(AppId, String),
    Setting(SettingOp),
    Sensor(crate::sensor::SensorOp),
    /// A file written to this path, with its size.
    FilePush(String, usize),
    FilePull(String),
    FileList(Option<String>),
    Logs(AppId, bool),
    LogWait(Option<AppId>, Vec<String>),
    RecordStart(std::path::PathBuf),
    RecordStop,
    Install(std::path::PathBuf),
    AppOp(AppOp, AppId),
    DataSave(AppId),
    DataRestore(AppId),
    SnapshotSave(String),
    SnapshotLoad(String),
    SnapshotDelete(String),
    Wake,
    Shell(ShellRequest),
    Page(Option<AppId>),
    Sight(AppId),
    Demo(crate::demo::DemoStep),
    /// A performance read of this app, with whether it reset the frame counters first.
    Perf(AppId, bool),
    Storage(AppId),
    Drain(AppId),
    Env(crate::env::EnvStep),
}

struct FakeDemo {
    values: std::collections::BTreeMap<String, Option<String>>,
    clock_ignored: bool,
}

const DEMO_KEYS: [&str; 2] = ["global/sysui_demo_allowed", "global/sysui_tuner_demo_on"];

struct Stuck {
    drawn_us: u64,
    frames: Vec<FrameRef>,
    after: std::time::Duration,
}

/// What a fake device's `sight()` does.
#[derive(Clone)]
pub enum FakeSight {
    Answer(crate::sight::Sight),
    Refuse,
    /// Never answers, as a debug app stopped at a breakpoint does.
    Hang,
    /// Answers after a while.
    Late(crate::sight::Sight, std::time::Duration),
}

type OpenHook = Box<dyn Fn(&str) -> Option<String> + Send>;

pub struct FakeDevice {
    info: DeviceInfo,
    back_via: Option<&'static str>,
    selects_to_erase: bool,
    bars: Vec<Rect>,
    web_page_lags: bool,
    shared_model: Option<String>,
    trees: Mutex<Vec<RawTree>>,
    looking: std::sync::atomic::AtomicBool,
    reads_may_rest: Mutex<Vec<bool>>,
    remarks: Mutex<Vec<String>>,
    calls: Mutex<Vec<Call>>,
    clipboard: Mutex<Option<String>>,
    foreground: Mutex<Option<AppId>>,
    home: Mutex<Option<AppId>>,
    url_handler: Mutex<Option<AppId>>,
    running: Mutex<Vec<AppId>>,
    agent: Mutex<Option<String>>,
    files_take: Mutex<std::time::Duration>,
    quits_at_launch: std::sync::atomic::AtomicBool,
    slow_launch: Mutex<Option<(usize, AppId)>>,
    drops_after_install: Mutex<bool>,
    foreground_gone: Mutex<bool>,
    launch_reads: std::sync::atomic::AtomicUsize,
    screen: Mutex<ScreenState>,
    screen_reads: std::sync::atomic::AtomicUsize,
    network_reads: std::sync::atomic::AtomicUsize,
    tree_reads: std::sync::atomic::AtomicUsize,
    app_lists: std::sync::atomic::AtomicUsize,
    apps: Mutex<Vec<App>>,
    shortcuts: Mutex<Option<Vec<Shortcut>>>,
    shortcut_opens: Mutex<Option<AppId>>,
    display: Mutex<Option<Size>>,
    zones: Mutex<Vec<Rect>>,
    overlays: Mutex<Vec<(&'static str, Rect)>>,
    hit: Mutex<Option<Rect>>,
    zone_reads: std::sync::atomic::AtomicUsize,
    landing: Mutex<std::time::Duration>,
    holds: Mutex<std::time::Duration>,
    held_until: Mutex<Option<tokio::time::Instant>>,
    lost_inputs: Mutex<Vec<Error>>,
    landings: std::sync::atomic::AtomicUsize,
    events: broadcast::Sender<DeviceEvent>,
    video: Option<broadcast::Sender<std::sync::Arc<crate::device::VideoUnit>>>,
    video_clock: watch::Sender<Option<crate::device::ClockSample>>,
    during_tree: Mutex<Vec<DeviceEvent>>,
    aim: Mutex<Option<Vec<i32>>>,
    aims_refused: Mutex<usize>,
    aims_seen: Mutex<Vec<Option<Vec<i32>>>>,
    keys_meant: Mutex<Option<String>>,
    moves_the_caret: bool,
    carets_moved: Mutex<Vec<Option<String>>>,
    keys_go_to: Mutex<Option<String>>,
    keys_window: Mutex<Option<crate::device::FieldWindow>>,
    keys_windows_seen: Mutex<Vec<Option<crate::device::FieldWindow>>>,
    keys_stay_in: Mutex<Option<i32>>,
    no_input_focus: std::sync::atomic::AtomicBool,
    keys_meant_seen: Mutex<Vec<Option<String>>>,
    frames: Shown,
    held: Mutex<Option<Vec<FrameRef>>>,
    stuck: Mutex<Option<Stuck>>,
    unanswered: Mutex<Option<std::time::Duration>>,
    caught_up_late: Mutex<Option<(std::time::Duration, Vec<FrameRef>)>>,
    motion: Option<std::sync::Arc<crate::motion::Tracker>>,
    requests: Option<std::sync::Arc<crate::requests::Requests>>,
    perf: Option<Mutex<std::collections::VecDeque<crate::perf::Reading>>>,
    drawn: Mutex<crate::perf::Reading>,
    storage: Option<Mutex<crate::storage::Snapshot>>,
    drain: Option<Mutex<std::collections::VecDeque<crate::drain::Reading>>>,
    routes: Option<crate::routes::Routes>,
    profiles: bool,
    work_profile: bool,
    profile: Mutex<Option<crate::device::Profile>>,
    profile_takes: Mutex<std::time::Duration>,
    on_open: Mutex<Option<OpenHook>>,
    unopenable: Mutex<Option<String>>,
    log_windows: Mutex<Vec<std::time::Duration>>,
    late_reports: Mutex<Option<(std::time::Duration, std::time::Duration)>>,
    opened: Mutex<Option<tokio::time::Instant>>,
    watches: bool,
    pages_only: bool,
    within: Mutex<Vec<(AppId, AppId)>>,
    watch_restarts: bool,
    watched: Mutex<Option<AppId>>,
    shell: Mutex<ShellReply>,
    page: Mutex<Option<WebPage>>,
    sight: Mutex<FakeSight>,
    compose_changes: Mutex<std::collections::VecDeque<String>>,
    on_text: Mutex<Option<TextHook>>,
    on_field: Mutex<Option<FieldHook>>,
    late_next: std::sync::atomic::AtomicBool,
    late: std::sync::atomic::AtomicBool,
    tree_failures: Mutex<Vec<Error>>,
    text_failures: Mutex<Vec<Error>>,
    text_drops: Mutex<Vec<Error>>,
    key_failures: Mutex<Vec<Error>>,
    on_gesture: Mutex<Option<GestureHook>>,
    on_launch: Mutex<Option<LaunchHook>>,
    hidden: Option<u32>,
    shot: Mutex<Option<Image>>,
    shot_failures: Mutex<Vec<Error>>,
    gesture_failures: Mutex<Vec<Error>>,
    launch_failures: Mutex<Vec<Error>>,
    sensor_failures: Mutex<Vec<Option<Error>>>,
    page_failures: Mutex<Vec<Error>>,
    app_op_failures: Mutex<Vec<Error>>,
    after_shot: Mutex<Option<Vec<RawTree>>>,
    order: Mutex<Vec<&'static str>>,
    scrolls: std::sync::atomic::AtomicUsize,
    settings: Mutex<Option<FakeSettings>>,
    files: Mutex<std::collections::BTreeMap<String, Vec<u8>>>,
    file_times: Mutex<std::collections::BTreeMap<String, u64>>,
    logs: Mutex<Option<LogReply>>,
    faults: Option<watch::Sender<crate::fault::Faults>>,
    exit: Mutex<Option<AppExit>>,
    log_lines: Mutex<Option<Vec<String>>>,
    log_wait_takes: Mutex<Duration>,
    launch_lasts: Mutex<Duration>,
    tree_takes: Duration,
    stall: Mutex<Duration>,
    severed: watch::Sender<bool>,
    notice: Option<&'static str>,
    secure_hidden: std::sync::atomic::AtomicBool,
    networks: Mutex<Vec<NetworkView>>,
    notices: Mutex<Vec<Notices>>,
    names: Mutex<Option<crate::calendar::CalendarNames>>,
    recorder: Mutex<Option<Option<std::path::PathBuf>>>,
    recording_rate: Mutex<Option<u32>>,
    records: Mutex<Option<Vec<u8>>>,
    demo: Mutex<Option<FakeDemo>>,
    env: Mutex<Option<std::collections::BTreeMap<String, Option<String>>>>,
    env_ignores: Mutex<Vec<String>>,
    demo_clears: Mutex<Vec<String>>,
    env_refuses: Mutex<Vec<(String, String, String)>>,
    text_shows: Mutex<Option<(Duration, Duration)>>,
    follows: bool,
    frames_lost: bool,
    installs: Mutex<Vec<AppId>>,
    install_cut: Mutex<Option<Option<Vec<AppId>>>>,
    installed_at: Mutex<Option<String>>,
    replaces_front: Mutex<Option<Option<usize>>>,
    updates: Mutex<u32>,
    app_build: Mutex<Option<String>>,
    builds_asked: Mutex<Vec<AppId>>,
    hardware_serial: Mutex<Option<String>>,
    app_data: Mutex<Vec<u8>>,
    snapshots: Mutex<Option<Snapshots>>,
    after_load: Mutex<Option<RawTree>>,
    touches: Mutex<Option<tokio::sync::mpsc::UnboundedSender<(tokio::time::Instant, Touch)>>>,
    no_touches: bool,
    other_route: Mutex<Option<Vec<RawTree>>>,
}

type Snapshots = std::collections::BTreeMap<String, Vec<u8>>;
type FakeSettings = (std::sync::Arc<SettingsIndex>, Vec<(String, String)>);
type TextHook = Box<dyn Fn(&TextInput) -> Option<Vec<RawTree>> + Send + Sync>;
type FieldHook =
    Box<dyn Fn(&Element, &TextInput) -> (Result<bool>, Option<Vec<RawTree>>) + Send + Sync>;
type GestureHook = Box<dyn Fn(&Gesture) -> Option<Vec<RawTree>> + Send + Sync>;
type LaunchHook = Box<dyn Fn(&AppId) -> Option<Vec<RawTree>> + Send + Sync>;

impl FakeDevice {
    /// `tree()` returns these in order, then keeps returning the last one.
    pub fn new(trees: Vec<RawTree>) -> FakeDevice {
        FakeDevice {
            back_via: None,
            selects_to_erase: false,
            bars: Vec::new(),
            web_page_lags: false,
            shared_model: None,
            info: DeviceInfo {
                id: "fake:1".into(),
                model: "Fake".into(),
                os: "FakeOS 1".into(),
                screen: Size { w: 360.0, h: 800.0 },
                density: 3.0,
                capabilities: Capabilities::all()
                    - Capabilities::SCREENSHOT
                    - Capabilities::LIVE_TREE
                    - Capabilities::FIELD_SET,
            },
            looking: Default::default(),
            reads_may_rest: Default::default(),
            remarks: Default::default(),
            trees: Mutex::new(trees.into_iter().rev().collect()),
            calls: Mutex::new(Vec::new()),
            clipboard: Mutex::new(None),
            foreground: Mutex::new(None),
            home: Mutex::new(None),
            url_handler: Mutex::new(None),
            running: Mutex::new(Vec::new()),
            agent: Mutex::default(),
            files_take: Mutex::default(),
            quits_at_launch: Default::default(),
            slow_launch: Mutex::new(None),
            drops_after_install: Mutex::new(false),
            foreground_gone: Mutex::new(false),
            launch_reads: Default::default(),
            screen_reads: Default::default(),
            tree_reads: Default::default(),
            app_lists: Default::default(),
            network_reads: Default::default(),
            screen: Mutex::new(ScreenState {
                on: true,
                locked: false,
                secure: false,
                focused: true,
                assumed: false,
            }),
            apps: Mutex::new(Vec::new()),
            shortcuts: Mutex::new(None),
            shortcut_opens: Mutex::new(None),
            display: Mutex::new(None),
            zones: Mutex::new(Vec::new()),
            overlays: Mutex::new(Vec::new()),
            hit: Mutex::new(None),
            zone_reads: Default::default(),
            landing: Default::default(),
            holds: Default::default(),
            held_until: Default::default(),
            lost_inputs: Default::default(),
            landings: Default::default(),
            events: broadcast::channel(64).0,
            video: None,
            video_clock: watch::channel(None).0,
            during_tree: Mutex::new(Vec::new()),
            aim: Mutex::new(None),
            aims_refused: Mutex::new(0),
            aims_seen: Mutex::new(Vec::new()),
            keys_meant: Mutex::new(None),
            keys_window: Mutex::new(None),
            keys_windows_seen: Mutex::new(Vec::new()),
            keys_stay_in: Mutex::new(None),
            no_input_focus: Default::default(),
            moves_the_caret: false,
            carets_moved: Mutex::new(Vec::new()),
            keys_go_to: Mutex::new(None),
            keys_meant_seen: Mutex::new(Vec::new()),
            frames: Shown {
                tx: watch::channel(FrameRef::default()).0,
                sent: Default::default(),
            },
            held: Mutex::new(None),
            stuck: Mutex::new(None),
            unanswered: Mutex::new(None),
            caught_up_late: Mutex::new(None),
            motion: None,
            requests: None,
            perf: None,
            drawn: Mutex::default(),
            storage: None,
            drain: None,
            routes: None,
            profiles: false,
            work_profile: false,
            profile: Mutex::new(None),
            profile_takes: Mutex::default(),
            on_open: Mutex::new(None),
            unopenable: Mutex::new(None),
            log_windows: Mutex::default(),
            late_reports: Mutex::default(),
            opened: Mutex::default(),
            watches: false,
            pages_only: false,
            within: Default::default(),
            watch_restarts: true,
            watched: Mutex::new(None),
            shell: Mutex::new(ShellReply::default()),
            page: Mutex::new(None),
            sight: Mutex::new(FakeSight::Refuse),
            compose_changes: Mutex::new(std::collections::VecDeque::new()),
            on_text: Mutex::new(None),
            on_field: Mutex::new(None),
            late_next: std::sync::atomic::AtomicBool::new(false),
            late: std::sync::atomic::AtomicBool::new(false),
            tree_failures: Mutex::new(Vec::new()),
            text_failures: Mutex::new(Vec::new()),
            text_drops: Mutex::new(Vec::new()),
            key_failures: Mutex::new(Vec::new()),
            on_gesture: Mutex::new(None),
            on_launch: Mutex::new(None),
            hidden: None,
            shot: Mutex::new(None),
            shot_failures: Mutex::new(Vec::new()),
            gesture_failures: Mutex::new(Vec::new()),
            launch_failures: Mutex::new(Vec::new()),
            sensor_failures: Mutex::new(Vec::new()),
            page_failures: Mutex::new(Vec::new()),
            app_op_failures: Mutex::new(Vec::new()),
            after_shot: Mutex::new(None),
            order: Mutex::new(Vec::new()),
            scrolls: Default::default(),
            settings: Mutex::new(None),
            files: Mutex::default(),
            file_times: Mutex::default(),
            logs: Mutex::new(None),
            faults: None,
            exit: Mutex::new(None),
            log_lines: Mutex::new(None),
            log_wait_takes: Mutex::new(Duration::ZERO),
            launch_lasts: Mutex::new(Duration::ZERO),
            tree_takes: Duration::ZERO,
            stall: Mutex::new(Duration::ZERO),
            severed: watch::Sender::new(false),
            notice: None,
            secure_hidden: Default::default(),
            networks: Mutex::new(Vec::new()),
            notices: Mutex::new(Vec::new()),
            names: Mutex::new(Some(english_names())),
            recorder: Mutex::new(None),
            recording_rate: Mutex::new(None),
            records: Mutex::new(None),
            demo: Mutex::new(None),
            env: Mutex::new(None),
            env_ignores: Mutex::new(Vec::new()),
            demo_clears: Mutex::new(Vec::new()),
            env_refuses: Mutex::new(Vec::new()),
            text_shows: Mutex::new(None),
            follows: false,
            frames_lost: false,
            installs: Mutex::new(vec![AppId("com.example.installed".into())]),
            install_cut: Mutex::default(),
            installed_at: Mutex::new(None),
            replaces_front: Mutex::new(None),
            updates: Mutex::new(0),
            app_build: Mutex::new(None),
            builds_asked: Mutex::new(Vec::new()),
            hardware_serial: Mutex::new(None),
            app_data: Mutex::new(Vec::new()),
            snapshots: Mutex::new(None),
            after_load: Mutex::new(None),
            touches: Mutex::new(None),
            no_touches: false,
            other_route: Mutex::new(None),
        }
    }

    /// A person's touch on the device, for whoever reads `touches()`. False when no one does.
    pub fn touch(&self, t: Touch) -> bool {
        lock(&self.touches)
            .as_ref()
            .is_some_and(|tx| tx.send((tokio::time::Instant::now(), t)).is_ok())
    }

    /// The same device with a screen it can capture: `screenshot()` returns `image`.
    pub fn with_screenshot(mut self, image: Image) -> FakeDevice {
        self.info.capabilities |= Capabilities::SCREENSHOT;
        *lock(&self.shot) = Some(image);
        self
    }

    /// What the system draws over the app for a moment from now on, each with its kind.
    /// What a hit test answers from now on.
    pub fn set_hit(&self, frame: Rect) {
        *lock(&self.hit) = Some(frame);
    }

    pub fn set_overlays(&self, overlays: Vec<(&'static str, Rect)>) {
        *lock(&self.overlays) = overlays;
    }

    /// The picture `screenshot()` returns from now on.
    pub fn set_screenshot(&self, image: Image) {
        *lock(&self.shot) = Some(image);
    }

    /// The next `screenshot()` calls fail with these errors, in order, before one succeeds.
    pub fn fail_screenshots(&self, errors: Vec<Error>) {
        *lock(&self.shot_failures) = errors.into_iter().rev().collect();
    }

    /// After the next `screenshot()`, `tree()` returns these in order, then keeps the last: a window that appears
    /// while the picture is taken.
    pub fn after_screenshot(&self, trees: Vec<RawTree>) {
        *lock(&self.after_shot) = Some(trees);
    }

    /// The next `gesture()` and `scroll()` calls fail with these errors, in order, after the screen has changed.
    pub fn fail_gestures(&self, errors: Vec<Error>) {
        *lock(&self.gesture_failures) = errors.into_iter().rev().collect();
    }

    /// The next `app_op()` calls fail with these errors, in order, before one succeeds.
    pub fn fail_app_ops(&self, errors: Vec<Error>) {
        *lock(&self.app_op_failures) = errors.into_iter().rev().collect();
    }

    /// The next `launch()` calls fail with these errors, in order, before one succeeds.
    pub fn fail_launches(&self, errors: Vec<Error>) {
        *lock(&self.launch_failures) = errors.into_iter().rev().collect();
    }

    /// The next `sensor()` calls fail with these errors, in order, where `None` lets that call succeed; a failed call is
    /// still logged.
    pub fn fail_sensors(&self, errors: Vec<Option<Error>>) {
        *lock(&self.sensor_failures) = errors.into_iter().rev().collect();
    }

    /// The next `tree()` calls fail with these errors, in order, before one succeeds.
    pub fn fail_trees(&self, errors: Vec<Error>) {
        *lock(&self.tree_failures) = errors.into_iter().rev().collect();
    }

    /// The next `page()` calls fail with these errors, in order, before one succeeds.
    pub fn fail_pages(&self, errors: Vec<Error>) {
        *lock(&self.page_failures) = errors.into_iter().rev().collect();
    }

    /// The next `text()` calls fail with these errors, in order, before one succeeds.
    pub fn fail_text(&self, errors: Vec<Error>) {
        *lock(&self.text_failures) = errors.into_iter().rev().collect();
    }

    /// The next `text()` calls take effect and then fail with these errors: the reply was lost, not the text.
    pub fn drop_after_text(&self, errors: Vec<Error>) {
        *lock(&self.text_drops) = errors.into_iter().rev().collect();
    }

    /// The next `key()` calls fail with these errors, in order, before one succeeds.
    pub fn fail_keys(&self, errors: Vec<Error>) {
        *lock(&self.key_failures) = errors.into_iter().rev().collect();
    }

    /// `"tree"` and `"screenshot"` in the order the device was asked, to tell what a screenshot was taken after.
    pub fn order(&self) -> Vec<&'static str> {
        lock(&self.order).clone()
    }

    /// After a `text` call for which `f` returns trees, `tree()` returns those in order, then keeps the last: a field
    /// that ignores one kind of input, or shows the text a few reads late.
    pub fn on_text(&self, f: impl Fn(&TextInput) -> Option<Vec<RawTree>> + Send + Sync + 'static) {
        *lock(&self.on_text) = Some(Box::new(f));
    }

    /// A device that can set a field of a named app where it is, as simio does on the iOS Simulator.
    pub fn setting_fields(mut self) -> FakeDevice {
        self.info.capabilities |= Capabilities::FIELD_SET;
        self
    }

    /// What a `set_field` call does: whether the field took the value, and the trees `tree()` returns after it.
    /// Without this every field takes it and the screen stays as it was.
    pub fn on_field(
        &self,
        f: impl Fn(&Element, &TextInput) -> (Result<bool>, Option<Vec<RawTree>>) + Send + Sync + 'static,
    ) {
        *lock(&self.on_field) = Some(Box::new(f));
    }

    /// After a `gesture` call for which `f` returns trees, `tree()` returns those in order, then keeps the last.
    /// Frames that follow the screen without the `FRAMES` capability, as simio's on the iOS Simulator.
    pub fn following_frames(mut self) -> FakeDevice {
        self.info.capabilities -= Capabilities::FRAMES;
        self.follows = true;
        self
    }

    /// Declares `FRAMES` but no longer follows the screen, as a Simulator whose simio follower ended.
    pub fn frames_lost(mut self) -> FakeDevice {
        self.frames_lost = true;
        self
    }

    /// `text()` draws a frame `shown` after it starts and returns at `confirmed`, as the iOS runner confirms text
    /// after the app has drawn it.
    pub fn text_shows_before_it_returns(&self, shown: Duration, confirmed: Duration) {
        *lock(&self.text_shows) = Some((shown, confirmed));
    }

    /// `read_what_scrolls` moves the reads to these, once, as a Simulator's reads move from simio to the runner.
    pub fn reads_what_scrolls_by_another_route(&self, trees: Vec<RawTree>) {
        *lock(&self.other_route) = Some(trees);
    }

    pub fn on_gesture(&self, f: impl Fn(&Gesture) -> Option<Vec<RawTree>> + Send + Sync + 'static) {
        *lock(&self.on_gesture) = Some(Box::new(f));
    }

    /// The screens a launch of an app shows, as an app started again opens on its first screen.
    pub fn on_launch(&self, f: impl Fn(&AppId) -> Option<Vec<RawTree>> + Send + Sync + 'static) {
        *lock(&self.on_launch) = Some(Box::new(f));
    }

    /// `tree()` returns this from now on, as a screen that changes while the daemon waits.
    /// `tree()` returns these in order, then keeps the last.
    /// The next `key`, `button` or `text` waits past the keyboard's turn, as `Device::key_maybe_twice` reports.
    pub fn keyboard_late(&self) {
        self.late_next
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    fn sent_keys(&self) {
        if self
            .late_next
            .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            self.late.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }

    pub fn set_trees(&self, trees: Vec<RawTree>) {
        *lock(&self.trees) = trees.into_iter().rev().collect();
    }

    pub fn set_tree(&self, tree: RawTree) {
        *lock(&self.trees) = vec![tree];
    }

    /// The same device working on virtual display `id`.
    pub fn on_hidden_display(mut self, id: u32) -> FakeDevice {
        self.hidden = Some(id);
        self
    }

    /// The same device able to make a user profile, as an Android emulator is.
    pub fn with_profiles(mut self) -> FakeDevice {
        self.profiles = true;
        self
    }

    /// The profile it makes is a managed one, as a device gives a second lane.
    pub fn with_work_profiles(mut self) -> FakeDevice {
        self.work_profile = true;
        self.with_profiles()
    }

    /// How long making a profile takes, as on an emulator that is busy.
    pub fn set_profile_new_takes(&self, takes: std::time::Duration) {
        *lock(&self.profile_takes) = takes;
    }

    /// The same device with an H.264 stream a test feeds with `send_video`.
    pub fn streaming(mut self) -> FakeDevice {
        self.video = Some(broadcast::channel(64).0);
        self
    }

    /// The device's clock as a request that read it would report it.
    pub fn set_video_clock(&self, sample: crate::device::ClockSample) {
        self.video_clock.send_replace(Some(sample));
    }

    pub fn send_video(&self, unit: crate::device::VideoUnit) {
        if let Some(v) = &self.video {
            let _ = v.send(std::sync::Arc::new(unit));
        }
    }

    /// The same device under another id, as an Android device is `android:<serial>`.
    /// Launched apps quit at once, as Photos does on a broken Simulator: the app in front stays in front.
    pub fn set_quits_at_launch(&self, quits: bool) {
        self.quits_at_launch
            .store(quits, std::sync::atomic::Ordering::Relaxed);
    }

    /// A launched app comes to the front only at the `reads`th `foreground()` call after its launch, as a slow cold
    /// start does.
    pub fn set_launch_takes(&self, reads: usize) {
        self.launch_reads
            .store(reads, std::sync::atomic::Ordering::Relaxed);
    }

    /// The app in front, as `foreground` reports it until a launch changes it.
    pub fn set_foreground(&self, app: Option<AppId>) {
        *lock(&self.foreground) = app;
    }

    /// A screen of `front` that `app` opened in its own task.
    pub fn set_shows_within(&self, app: AppId, front: AppId) {
        lock(&self.within).push((app, front));
    }

    /// The app `home_app` reports as the system's home.
    pub fn set_home(&self, app: Option<AppId>) {
        *lock(&self.home) = app;
    }

    /// The app `open_url` reports as handling a link that names no app.
    pub fn set_url_handler(&self, app: Option<AppId>) {
        *lock(&self.url_handler) = app;
    }

    /// The apps that `running` says have a process; every other app starts cold.
    /// Each push and pull from now on takes this long, whatever becomes of the connection.
    pub fn stall_files(&self, takes: std::time::Duration) {
        *lock(&self.files_take) = takes;
    }

    pub fn set_agent(&self, name: &str) {
        *lock(&self.agent) = Some(name.to_string());
    }

    pub fn set_running(&self, apps: &[&str]) {
        *lock(&self.running) = apps.iter().map(|a| AppId(a.to_string())).collect();
    }

    /// `back` answers that it went back this way, as an iPhone's `edge-swipe`.
    /// A device that empties a field with one select-all when sent a long run of backspaces, as the iOS runner does.
    pub fn erasing_by_selecting(mut self) -> FakeDevice {
        self.selects_to_erase = true;
        self
    }

    pub fn with_back_via(mut self, via: &'static str) -> FakeDevice {
        self.back_via = Some(via);
        self
    }

    /// What `system_bars` answers: the status bar and the home indicator of a phone.
    pub fn with_system_bars(mut self, bars: Vec<Rect>) -> FakeDevice {
        self.bars = bars;
        self
    }

    /// A device whose web pages reach the tree after their web views, as an iOS Simulator read through the runner.
    pub fn with_web_page_lag(mut self) -> FakeDevice {
        self.web_page_lags = true;
        self
    }

    pub fn with_id(mut self, id: &str) -> FakeDevice {
        self.info.id = id.into();
        self
    }

    /// A device its owner named `given`, which a shared report calls `shared`.
    pub fn given_name(mut self, given: &str, shared: &str) -> FakeDevice {
        self.info.model = given.into();
        self.shared_model = Some(shared.into());
        self
    }

    /// The same device without some capabilities, as the polled iOS tier lacks `FRAMES`.
    pub fn lacking(mut self, caps: Capabilities) -> FakeDevice {
        self.info.capabilities -= caps;
        self
    }

    /// How long `landed()` takes from now on, as a device that confirms its inputs late does.
    pub fn take_to_land(&self, wait: std::time::Duration) {
        *lock(&self.landing) = wait;
    }

    /// The next `landed()` calls fail with these errors, in order: inputs answered before the device lost them.
    pub fn lose_inputs(&self, errors: Vec<Error>) {
        *lock(&self.lost_inputs) = errors.into_iter().rev().collect();
    }

    /// Each gesture from now on is held back this long before it is made, as a touch under a notification banner is.
    pub fn hold_gestures(&self, wait: std::time::Duration) {
        *lock(&self.holds) = wait;
    }

    /// How many times `landed()` was asked.
    pub fn landings(&self) -> usize {
        self.landings.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// The system gesture areas `gesture_zones()` reports from now on, as a phone on gesture navigation does.
    pub fn set_gesture_zones(&self, zones: &[Rect]) {
        *lock(&self.zones) = zones.to_vec();
    }

    /// How many times `gesture_zones()` was read.
    pub fn gesture_zone_reads(&self) -> usize {
        self.zone_reads.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// The screen size `current_screen()` reports from now on, as a device that follows its own rotation does.
    pub fn rotate_to(&self, screen: Size) {
        *lock(&self.display) = Some(screen);
    }

    /// The apps an `install` adds to the device, none for a file that replaces an app.
    /// The connection drops right after an install: the first read of the app in front answers that the device is
    /// gone.
    pub fn set_drops_after_install(&self) {
        *lock(&self.drops_after_install) = true;
    }

    /// Installs from now on lose the connection: `found` is what is installed or replaced once it is back, and
    /// `None` that nothing shows the install landed.
    pub fn set_install_cut(&self, found: Option<&[&str]>) {
        *lock(&self.install_cut) =
            Some(found.map(|f| f.iter().map(|id| AppId((*id).into())).collect()));
    }

    pub fn set_installs(&self, ids: &[&str]) {
        *lock(&self.installs) = ids.iter().map(|id| AppId((*id).into())).collect();
    }

    /// What `installed_at` answers for every app from now on.
    pub fn set_installed_at(&self, stamp: &str) {
        *lock(&self.installed_at) = Some(stamp.into());
    }

    /// Each install from now on replaces the app in front: it comes back only at the `returns`th `foreground()` call
    /// after the install, with `com.android.systemui` in front until then, or with `None` the home app takes its place.
    pub fn set_replaces_front(&self, returns: Option<usize>) {
        *lock(&self.replaces_front) = Some(returns);
    }

    /// The apps whose build was asked for, in order.
    pub fn builds_asked(&self) -> Vec<AppId> {
        lock(&self.builds_asked).clone()
    }

    /// What `app_build` answers for every app from now on.
    pub fn set_app_build(&self, build: &str) {
        *lock(&self.app_build) = Some(build.into());
    }

    /// What `hardware_serial` answers from now on.
    pub fn set_hardware_serial(&self, serial: &str) {
        *lock(&self.hardware_serial) = Some(serial.into());
    }

    /// What `shortcuts()` answers for every app; unset, the device is one that cannot list them.
    pub fn set_shortcuts(&self, shortcuts: Vec<Shortcut>) {
        *lock(&self.shortcuts) = Some(shortcuts);
    }

    /// A started shortcut brings `app` to the front, as Phone's "New contact" brings Contacts.
    pub fn set_shortcut_opens(&self, app: AppId) {
        *lock(&self.shortcut_opens) = Some(app);
    }

    /// The launchable apps `apps()` reports, as `(id, name)`.
    pub fn install(&self, apps: &[(&str, &str)]) {
        *lock(&self.apps) = apps
            .iter()
            .map(|(id, name)| App {
                id: AppId((*id).into()),
                name: (*name).into(),
                system: false,
            })
            .collect();
    }

    /// The device has these settings, with these values by key. A write is kept; a write of `"refuse"` fails.
    pub fn with_settings(&self, index: SettingsIndex, values: &[(&str, &str)]) {
        let values = values
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect();
        *lock(&self.settings) = Some((std::sync::Arc::new(index), values));
    }

    /// Puts a file on the device's shared storage, as an app or a person would.
    pub fn with_file(&self, path: &str, bytes: &[u8]) {
        lock(&self.files).insert(path.to_string(), bytes.to_vec());
    }

    /// Puts a file on the device's shared storage that was last written `age` seconds before the fake's clock,
    /// which stands at `FakeDevice::FILES_NOW`.
    pub fn with_file_aged(&self, path: &str, bytes: &[u8], age: u64) {
        self.with_file(path, bytes);
        lock(&self.file_times).insert(path.to_string(), Self::FILES_NOW - age);
    }

    pub const FILES_NOW: u64 = 1_800_000_000;

    /// The bytes of a file on the device's shared storage.
    pub fn file(&self, path: &str) -> Option<Vec<u8>> {
        lock(&self.files).get(path).cloned()
    }

    /// The device has a status bar `demo` can dress, holding these values (`None`: the device has none for the key).
    /// `demo on` sets `global/sysui_demo_allowed` and `global/sysui_tuner_demo_on` to 1.
    pub fn with_demo(&self, values: &[(&str, Option<&str>)]) {
        *lock(&self.demo) = Some(FakeDemo {
            values: values
                .iter()
                .map(|(k, v)| ((*k).to_string(), v.map(str::to_string)))
                .collect(),
            clock_ignored: false,
        });
    }

    /// The status bar has no receiver for the demo clock, as the Honor X8's MagicOS: `demo on` answers that part.
    pub fn with_demo_clock_ignored(&self) {
        if let Some(d) = lock(&self.demo).as_mut() {
            d.clock_ignored = true;
        }
    }

    /// The status bar's values now; `None` without `with_demo`.
    /// The device pins an environment, holding these values (`None`: it holds none for the key).
    pub fn with_env(&self, values: &[(&str, Option<&str>)]) {
        *lock(&self.env) = Some(
            values
                .iter()
                .map(|(k, v)| ((*k).to_string(), v.map(str::to_string)))
                .collect(),
        );
    }

    /// A write of `key` leaves the value as it was.
    pub fn env_ignores(&self, key: &str) {
        lock(&self.env_ignores).push(key.to_string());
    }

    /// The device does not have `value` for `key`, and says `why` when asked.
    pub fn env_refuses(&self, key: &str, value: &str, why: &str) {
        lock(&self.env_refuses).push((key.into(), value.into(), why.into()));
    }

    /// Taking the demo dressing away also takes these keys away, as `simctl status_bar clear` does.
    pub fn demo_off_clears(&self, keys: &[&str]) {
        *lock(&self.demo_clears) = keys.iter().map(|k| (*k).to_string()).collect();
    }

    /// What the device holds for each key of its environment.
    pub fn env_values(&self) -> Option<std::collections::BTreeMap<String, Option<String>>> {
        lock(&self.env).clone()
    }

    pub fn demo_values(&self) -> Option<std::collections::BTreeMap<String, Option<String>>> {
        lock(&self.demo).as_ref().map(|d| d.values.clone())
    }

    /// The device can record its screen: a start writes a small file, a stop answers 2 frames over 1500 ms.
    pub fn with_recorder(&self) {
        *lock(&self.recorder) = Some(None);
    }

    /// What a recording's file holds from now on.
    pub fn records_as(&self, bytes: Vec<u8>) {
        *lock(&self.records) = Some(bytes);
    }

    /// The frames a second the last recording was started with.
    pub fn recording_rate(&self) -> Option<u32> {
        *lock(&self.recording_rate)
    }

    /// Ends a running recording the way a lost connection does: the next stop finds none.
    pub fn lose_recording(&self) {
        if let Some(running) = lock(&self.recorder).as_mut() {
            *running = None;
        }
    }

    /// The same device, which tells of crashes and unanswering apps from the start, as an Android device whose
    /// crash watch registered.
    pub fn telling_faults(mut self) -> FakeDevice {
        let mut faults = crate::fault::Faults::default();
        faults.watch(true);
        self.faults = Some(watch::channel(faults).0);
        self
    }

    /// The device stops or starts telling of faults.
    pub fn watch_faults(&self, on: bool) {
        if let Some(f) = &self.faults {
            f.send_modify(|f| f.watch(on));
        }
    }

    pub fn fault(&self, app: &str, kind: crate::fault::Kind, what: &str) {
        if let Some(f) = &self.faults {
            f.send_modify(|f| f.hear(AppId(app.into()), kind, what.into()));
        }
    }

    /// What `logs()` answers from now on; without it the device has no logs.
    pub fn answer_logs(&self, reply: LogReply) {
        *lock(&self.logs) = Some(reply);
    }

    /// What `app_exit()` answers from now on; without it the device's log does not say.
    pub fn answer_exit(&self, exit: AppExit) {
        *lock(&self.exit) = Some(exit);
    }

    /// The lines a `log_wait` finds arriving; without them the device cannot follow its log.
    pub fn answer_log_lines(&self, lines: &[&str]) {
        *lock(&self.log_lines) = Some(lines.iter().map(|l| l.to_string()).collect());
    }

    /// How long a `log_wait` takes before it answers.
    /// Reads its tree as the iOS accessibility service does: the screen as it is when the read begins, `takes`
    /// later.
    pub fn with_live_tree(mut self, takes: Duration) -> FakeDevice {
        self.info.capabilities |= Capabilities::LIVE_TREE;
        self.tree_takes = takes;
        self
    }

    /// Every tree read from now on takes this long, as on a device that has stopped answering promptly.
    pub fn stall_trees(&self, takes: Duration) {
        *lock(&self.stall) = takes;
    }

    /// Whether `secure_content_hidden` answers yes from now on.
    pub fn set_secure_hidden(&self, hidden: bool) {
        self.secure_hidden
            .store(hidden, std::sync::atomic::Ordering::SeqCst);
    }

    pub fn with_notice(mut self, notice: &'static str) -> FakeDevice {
        self.notice = Some(notice);
        self
    }

    /// `launch` returns this long after it is called, as `simctl launch` returns after the app's first frames.
    pub fn launch_lasts(&self, took: Duration) {
        *lock(&self.launch_lasts) = took;
    }

    pub fn log_wait_takes(&self, took: Duration) {
        *lock(&self.log_wait_takes) = took;
    }

    /// What `network()` answers: each call takes the next view, and the last one repeats. Without any the device
    /// cannot read its networks.
    pub fn answer_networks(&self, views: Vec<NetworkView>) {
        *lock(&self.networks) = views;
    }

    /// What `notifications()` answers: each call takes the next list, and the last one repeats. Without any the
    /// device cannot list its notifications.
    pub fn answer_notifications(&self, lists: Vec<Notices>) {
        *lock(&self.notices) = lists;
    }

    /// What `calendar_names()` answers: English until this is called, `None` for a device that cannot tell.
    pub fn answer_calendar_names(&self, names: Option<crate::calendar::CalendarNames>) {
        *lock(&self.names) = names;
    }

    /// How many times `network()` was read.
    pub fn network_reads(&self) -> usize {
        self.network_reads
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// What `shell()` answers from now on.
    pub fn answer_shell(&self, reply: ShellReply) {
        *lock(&self.shell) = reply;
    }

    /// What `sight()` answers from now on; by default it refuses, as a native app's does.
    pub fn show_sight(&self, answer: FakeSight) {
        *lock(&self.sight) = answer;
    }

    /// What the next calls of `compose_changes()` answer, one each; after them it answers `None`.
    pub fn count_compose_changes(&self, counts: &[&str]) {
        *lock(&self.compose_changes) = counts.iter().map(|c| c.to_string()).collect();
    }

    /// The web page `page()` reads from now on; without one it refuses, as an app with no web page does.
    pub fn show_page(&self, page: WebPage) {
        *lock(&self.page) = Some(page);
    }

    pub fn set_screen(&self, state: ScreenState) {
        *lock(&self.screen) = state;
    }

    pub fn screen_reads(&self) -> usize {
        self.screen_reads.load(std::sync::atomic::Ordering::SeqCst)
    }

    pub fn app_lists(&self) -> usize {
        self.app_lists.load(std::sync::atomic::Ordering::SeqCst)
    }

    pub fn tree_reads(&self) -> usize {
        self.tree_reads.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// For each tree read since this was last asked, whether it was allowed to rest on an earlier walk.
    pub fn reads_that_may_rest(&self) -> Vec<bool> {
        std::mem::take(&mut *lock(&self.reads_may_rest))
    }

    /// Something the device learned, for the next call to take with `take_remarks`.
    pub fn remark(&self, line: &str) {
        lock(&self.remarks).push(line.into());
    }

    pub fn calls(&self) -> Vec<Call> {
        lock(&self.calls).clone()
    }

    /// How many of the gestures were played as scrolls (`Device::scroll`); each is also in `calls`.
    pub fn scrolls(&self) -> usize {
        self.scrolls.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn emit(&self, event: DeviceEvent) {
        let _ = self.events.send(event);
    }

    /// Sends `event` while the next tree is read, inside the call that reads it.
    /// The next `n` touches that follow an `aim` are refused with `AIM_CHANGED`, as a device does when a window has
    /// appeared since the check.
    pub fn refuse_aimed_touches(&self, n: usize) {
        *lock(&self.aims_refused) = n;
    }

    /// Every `aim` the device was told, in order.
    pub fn aims(&self) -> Vec<Option<Vec<i32>>> {
        lock(&self.aims_seen).clone()
    }

    /// A device whose focused field takes the caret to its end without a touch (`Device::caret_to_end`).
    pub fn moving_the_caret(mut self) -> FakeDevice {
        self.moves_the_caret = true;
        self
    }

    /// The app of each `caret_to_end` asked for.
    pub fn carets_moved(&self) -> Vec<Option<String>> {
        lock(&self.carets_moved).clone()
    }

    /// Makes `app` the one that gets the keys from now on, whatever the trees say.
    pub fn keys_go_to(&self, app: &str) {
        *lock(&self.keys_go_to) = Some(app.to_string());
    }

    /// Keeps input focus in the window `id` from now on: keys meant for a field in a window it was beside are refused.
    pub fn keys_stay_in_window(&self, id: i32) {
        *lock(&self.keys_stay_in) = Some(id);
    }

    /// Leaves no field with input focus from now on.
    pub fn lose_input_focus(&self) {
        self.no_input_focus
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// The field window of each `text` and Enter key, in the order they were asked for.
    pub fn keys_windows(&self) -> Vec<Option<crate::device::FieldWindow>> {
        lock(&self.keys_windows_seen).clone()
    }

    /// The app each `text` and Enter key was meant for (`Device::keys_for`), in the order they were asked for.
    pub fn keys_meant(&self) -> Vec<Option<String>> {
        lock(&self.keys_meant_seen).clone()
    }

    fn keys_refusal(&self) -> Result<()> {
        let meant = lock(&self.keys_meant).take();
        lock(&self.keys_meant_seen).push(meant.clone());
        let window = lock(&self.keys_window).take();
        lock(&self.keys_windows_seen).push(window.clone());
        if let Some(held) = *lock(&self.keys_stay_in)
            && window.is_some_and(|w| w.beside.contains(&held))
        {
            return Err(Error::Refused {
                detail: format!("{}{held}", crate::device::KEYS_IN_WINDOW),
            });
        }
        if self
            .no_input_focus
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            return Err(Error::Refused {
                detail: crate::device::NO_INPUT_FOCUS.into(),
            });
        }
        match (meant, lock(&self.keys_go_to).clone()) {
            (Some(meant), Some(to)) if meant != to => Err(Error::Refused {
                detail: format!("{}{to}", crate::device::KEYS_ELSEWHERE),
            }),
            _ => Ok(()),
        }
    }

    fn aimed_refusal(&self) -> Result<()> {
        let aimed = lock(&self.aim).take().is_some();
        let mut left = lock(&self.aims_refused);
        if aimed && *left > 0 {
            *left -= 1;
            return Err(Error::Refused {
                detail: crate::device::AIM_CHANGED.into(),
            });
        }
        Ok(())
    }

    pub fn emit_during_next_tree(&self, event: DeviceEvent) {
        lock(&self.during_tree).push(event);
    }

    pub fn push_frame(&self, frame: FrameRef) {
        self.frames.send(frame);
    }

    /// Frames the stream has not delivered yet, as from an encoder that is behind the screen. The device can then
    /// say whether its stream is current, and saying so delivers them.
    pub fn hold_frames(&self, frames: Vec<FrameRef>) {
        *lock(&self.held) = Some(frames);
    }

    /// Frames still inside the encoder when the stream says it is current, as on a stalled emulator (decision D284):
    /// the device says it last presented a frame at `drawn_us`, and the frames arrive `after` that answer.
    pub fn stuck_frames(&self, drawn_us: u64, frames: Vec<FrameRef>, after: std::time::Duration) {
        *lock(&self.stuck) = Some(Stuck {
            drawn_us,
            frames,
            after,
        });
    }

    /// The next request for the stream to catch up goes unanswered for `waited` and fails, as when an emulator's
    /// agent stalls (decision D284).
    pub fn catch_up_unanswered(&self, waited: std::time::Duration) {
        *lock(&self.unanswered) = Some(waited);
    }

    /// The next request for the stream to catch up is answered only `after`, with `frames` delivered then, as on an
    /// emulator whose encoder ran seconds behind its screen (decision D321).
    pub fn catch_up_late(&self, after: std::time::Duration, frames: Vec<FrameRef>) {
        *lock(&self.caught_up_late) = Some((after, frames));
    }

    /// The fake can save and put back its whole state, as an emulator can.
    pub fn with_snapshots(self) -> FakeDevice {
        *lock(&self.snapshots) = Some(Default::default());
        self
    }

    /// The screen the fake shows once a saved state is put back.
    pub fn show_after_load(&self, tree: RawTree) {
        *lock(&self.after_load) = Some(tree);
    }

    /// What the fake app's data holds: what `app_data_save` writes and `app_data_restore` puts back.
    pub fn set_app_data(&self, data: &[u8]) {
        *lock(&self.app_data) = data.to_vec();
    }

    pub fn app_data(&self) -> Vec<u8> {
        lock(&self.app_data).clone()
    }

    /// A device whose frames come through a motion tracker, which the test feeds before it pushes each frame.
    pub fn with_motion(mut self) -> FakeDevice {
        self.motion = Some(std::sync::Arc::new(crate::motion::Tracker::new()));
        self
    }

    /// The same device with no touches of its own to give, as a Simulator.
    pub fn without_touches(mut self) -> FakeDevice {
        self.no_touches = true;
        self
    }

    /// The same device with a page whose requests it sees: tests add them to `request_log()`.
    pub fn with_requests(mut self) -> FakeDevice {
        self.requests = Some(std::sync::Arc::default());
        self
    }

    /// The same device that reads performance: each read answers with the next reading `queue_perf` gave, then with
    /// what was `drawn` since the last read that reset the counts.
    pub fn with_perf(mut self) -> FakeDevice {
        self.perf = Some(Mutex::default());
        self
    }

    /// The same device that reads an app's data: each `storage` read answers with what `set_storage` last gave.
    pub fn with_storage(mut self) -> FakeDevice {
        self.storage = Some(Mutex::default());
        self
    }

    /// The same device that reads battery counters: each read answers with the next reading `queue_drain` gave.
    pub fn with_drain(mut self) -> FakeDevice {
        self.drain = Some(Mutex::default());
        self
    }

    /// The same device whose `routes` answer with these.
    pub fn with_routes(mut self, routes: crate::routes::Routes) -> FakeDevice {
        self.routes = Some(routes);
        self
    }

    /// Each address opened is given to `f`; when it answers a crash, the app is gone from the running apps and its
    /// log says so, until it is launched again.
    pub fn on_open(&self, f: impl Fn(&str) -> Option<String> + Send + 'static) {
        *lock(&self.on_open) = Some(Box::new(f));
    }

    /// A crash `on_open` answers is named by the log only `after` the address was opened, and
    /// `crash_report_delay` answers `delay`.
    pub fn write_crash_reports_late(&self, after: std::time::Duration, delay: std::time::Duration) {
        *lock(&self.late_reports) = Some((after, delay));
    }

    /// How far back each `logs` read asked, in order.
    pub fn log_windows(&self) -> Vec<std::time::Duration> {
        lock(&self.log_windows).clone()
    }

    /// An address that holds `part` is refused, as a device that cannot parse it refuses it.
    pub fn refuse_opening(&self, part: &str) {
        *lock(&self.unopenable) = Some(part.to_string());
    }

    pub fn queue_drain(&self, reading: crate::drain::Reading) {
        lock(self.drain.as_ref().expect("a device made `with_drain`")).push_back(reading);
    }

    pub fn set_storage(&self, snapshot: crate::storage::Snapshot) {
        *lock(self.storage.as_ref().expect("a device made `with_storage`")) = snapshot;
    }

    pub fn queue_perf(&self, reading: crate::perf::Reading) {
        lock(self.perf.as_ref().expect("a device made `with_perf`")).push_back(reading);
    }

    /// The same device, which sees the requests of web pages and of nothing else, as an Android device does.
    pub fn with_requests_from_pages_only(mut self) -> FakeDevice {
        self.pages_only = true;
        self.with_requests()
    }

    /// The same device, whose requests are heard only from an app started for them (`launch_watched`).
    pub fn with_watched_launches(mut self) -> FakeDevice {
        self.watches = true;
        self.with_requests()
    }

    /// A device that hears an app's requests from outside it, so an app that runs is watched without a restart.
    pub fn with_watch_from_outside(mut self) -> FakeDevice {
        self.watch_restarts = false;
        self.with_watched_launches()
    }

    /// Frames the app drew now: every read counts them until one resets the counts.
    pub fn draw(&self, frames: crate::perf::Reading) {
        let mut drawn = lock(&self.drawn);
        drawn.frames += frames.frames;
        drawn.janky += frames.janky;
        drawn.slow_ui += frames.slow_ui;
        drawn.worst_ms = drawn.worst_ms.max(frames.worst_ms);
        drawn.emulator = frames.emulator;
    }

    pub fn request_log(&self) -> std::sync::Arc<crate::requests::Requests> {
        self.requests
            .clone()
            .expect("a device made `with_requests`")
    }

    pub fn tracker(&self) -> Option<std::sync::Arc<crate::motion::Tracker>> {
        self.motion.clone()
    }

    fn record(&self, call: Call) -> Result<()> {
        lock(&self.calls).push(call);
        Ok(())
    }
}

/// The fake's frame stream, which keeps every frame it sent for `frames_after`.
#[derive(Clone)]
struct Shown {
    tx: watch::Sender<FrameRef>,
    sent: std::sync::Arc<Mutex<Vec<FrameRef>>>,
}

impl Shown {
    fn send(&self, frame: FrameRef) {
        lock(&self.sent).push(frame);
        self.tx.send_replace(frame);
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[async_trait]
impl DeviceCore for FakeDevice {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }
    fn agent(&self) -> Option<String> {
        lock(&self.agent).clone()
    }
    fn hidden_display(&self) -> Option<u32> {
        self.hidden
    }
    fn profile(&self) -> Option<crate::device::Profile> {
        lock(&self.profile).clone()
    }
    async fn profile_new(&self, apps: &[AppId]) -> Result<(crate::device::Profile, bool)> {
        if !self.profiles {
            return Err(Error::Unsupported {
                op: Op::App,
                reason: "only an Android device has user profiles",
            });
        }
        self.record(Call::ProfileNew(apps.to_vec()))?;
        let takes = *lock(&self.profile_takes);
        tokio::time::sleep(takes).await;
        let mut held = lock(&self.profile);
        let made = held.is_none();
        let profile = held
            .get_or_insert_with(|| crate::device::Profile {
                user: 10,
                name: "phonedriver-fake".into(),
                managed: self.work_profile,
            })
            .clone();
        Ok((profile, made))
    }
    async fn profile_remove(&self) -> Result<Option<crate::device::Profile>> {
        let had = lock(&self.profile).take();
        if had.is_some() {
            self.record(Call::ProfileRemove)?;
        }
        Ok(had)
    }
    fn notice(&self) -> Option<&'static str> {
        self.notice
    }
    fn call_begins(&self, only_looks: bool) {
        self.looking
            .store(only_looks, std::sync::atomic::Ordering::SeqCst);
    }
    fn take_remarks(&self) -> Vec<String> {
        std::mem::take(&mut *lock(&self.remarks))
    }
    fn sever(&self) {
        self.severed.send_replace(true);
    }
    fn events(&self) -> broadcast::Receiver<DeviceEvent> {
        self.events.subscribe()
    }
    fn shared_model(&self) -> Option<String> {
        self.shared_model.clone()
    }
    async fn hardware_serial(&self) -> Result<Option<String>> {
        Ok(lock(&self.hardware_serial).clone())
    }
    async fn screen_state(&self) -> Result<ScreenState> {
        self.screen_reads
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(*lock(&self.screen))
    }
    async fn wake(&self) -> Result<()> {
        lock(&self.screen).on = true;
        self.record(Call::Wake)
    }
}

#[async_trait]
impl DeviceScreen for FakeDevice {
    async fn overlays(&self) -> Vec<(&'static str, Rect)> {
        lock(&self.overlays).clone()
    }
    async fn hit(&self, _at: Point) -> Result<Option<Rect>> {
        Ok(*lock(&self.hit))
    }
    async fn gesture_zones(&self) -> Vec<Rect> {
        self.zone_reads
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        lock(&self.zones).clone()
    }
    fn current_screen(&self) -> Option<Size> {
        *lock(&self.display)
    }
    fn secure_content_hidden(&self, _tree: &RawTree) -> bool {
        self.secure_hidden.load(std::sync::atomic::Ordering::SeqCst)
    }
    async fn tree(&self) -> Result<RawTree> {
        lock(&self.order).push("tree");
        lock(&self.reads_may_rest).push(self.looking.load(std::sync::atomic::Ordering::SeqCst));
        if let Some(e) = lock(&self.tree_failures).pop() {
            return Err(e);
        }
        self.tree_reads
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        for event in lock(&self.during_tree).drain(..) {
            let _ = self.events.send(event);
        }

        let read = {
            let mut trees = lock(&self.trees);
            match trees.len() {
                0 => Err(Error::Transport {
                    detail: "FakeDevice has no tree scripted".into(),
                }),
                1 => Ok(trees[0].clone()),
                _ => Ok(trees.pop().unwrap_or_default()),
            }
        };
        if !self.tree_takes.is_zero() {
            tokio::time::sleep(self.tree_takes).await;
        }
        let stall = *lock(&self.stall);
        if !stall.is_zero() {
            let mut severed = self.severed.subscribe();
            tokio::select! {
                () = tokio::time::sleep(stall) => {}
                _ = severed.wait_for(|severed| *severed) => {
                    return Err(Error::DeviceGone { id: self.info.id.clone() });
                }
            }
        }
        read
    }
    fn frames(&self) -> Option<watch::Receiver<FrameRef>> {
        Some(self.frames.tx.subscribe())
    }
    fn frames_after(&self, seq: u64) -> Vec<FrameRef> {
        let sent = lock(&self.frames.sent);
        match sent.iter().rposition(|f| f.seq == seq) {
            Some(i) => sent[i + 1..].to_vec(),
            None => sent.iter().filter(|f| f.seq > seq).copied().collect(),
        }
    }
    fn motion(&self) -> Option<std::sync::Arc<crate::motion::Tracker>> {
        self.motion.clone()
    }
    async fn stream_current(&self) -> Option<Result<Option<u64>>> {
        let late = lock(&self.caught_up_late).take();
        if let Some((after, frames)) = late {
            tokio::time::sleep(after).await;
            for f in frames {
                self.frames.send(f);
            }
            return Some(Ok(None));
        }
        let unanswered = lock(&self.unanswered).take();
        if let Some(waited) = unanswered {
            tokio::time::sleep(waited).await;
            return Some(Err(Error::DeviceGone {
                id: self.info.id.clone(),
            }));
        }
        if let Some(stuck) = lock(&self.stuck).take() {
            let frames = self.frames.clone();
            std::thread::spawn(move || {
                std::thread::sleep(stuck.after);
                for f in stuck.frames {
                    frames.send(f);
                }
            });
            return Some(Ok(Some(stuck.drawn_us)));
        }
        let held = lock(&self.held).as_mut().map(std::mem::take)?;
        for f in held {
            self.frames.send(f);
        }
        Some(Ok(None))
    }
    fn video(&self) -> Option<crate::device::VideoFeed> {
        self.video.as_ref().map(|v| crate::device::VideoFeed {
            start: Vec::new(),
            next: v.subscribe(),
            clock: self.video_clock.subscribe(),
        })
    }
    async fn screenshot(&self, _q: Quality) -> Result<Image> {
        lock(&self.order).push("screenshot");
        if let Some(e) = lock(&self.shot_failures).pop() {
            return Err(e);
        }
        let image = lock(&self.shot).clone().ok_or(Error::Unsupported {
            op: Op::Screenshot,
            reason: "FakeDevice has no pixels",
        })?;
        if let Some(trees) = lock(&self.after_shot).take() {
            *lock(&self.trees) = trees.into_iter().rev().collect();
        }
        Ok(image)
    }
    fn gesture_held_until(&self) -> Option<tokio::time::Instant> {
        *lock(&self.held_until)
    }
    fn frames_follow(&self) -> bool {
        !self.frames_lost && (self.follows || self.info.capabilities.contains(Capabilities::FRAMES))
    }
    fn system_bars(&self) -> Vec<Rect> {
        self.bars.clone()
    }
    fn web_page_lags(&self) -> bool {
        self.web_page_lags
    }
    async fn read_what_scrolls(&self) -> bool {
        let Some(trees) = lock(&self.other_route).take() else {
            return false;
        };
        self.set_trees(trees);
        true
    }
    async fn calendar_names(
        &self,
        _app: Option<&AppId>,
    ) -> Result<Option<crate::calendar::CalendarNames>> {
        Ok(lock(&self.names).clone())
    }
    async fn compose_changes(&self) -> Option<String> {
        lock(&self.compose_changes).pop_front()
    }
}

#[async_trait]
impl DeviceInput for FakeDevice {
    async fn touches(
        &self,
    ) -> Result<tokio::sync::mpsc::UnboundedReceiver<(tokio::time::Instant, Touch)>> {
        if self.no_touches {
            return Err(Error::Unsupported {
                op: Op::Teach,
                reason: "this fake gives no touches",
            });
        }
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        *lock(&self.touches) = Some(tx);
        Ok(rx)
    }
    async fn landed(&self) -> Result<()> {
        self.landings
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let wait = *lock(&self.landing);
        tokio::time::sleep(wait).await;
        lock(&self.lost_inputs).pop().map_or(Ok(()), Err)
    }
    fn keys_for(&self, app: Option<String>, window: Option<crate::device::FieldWindow>) {
        *lock(&self.keys_window) = window;
        *lock(&self.keys_meant) = app;
    }
    async fn caret_to_end(&self, app: Option<&str>) -> Result<bool> {
        lock(&self.carets_moved).push(app.map(str::to_string));
        Ok(self.moves_the_caret)
    }
    fn aim(&self, windows: Option<Vec<i32>>) {
        *lock(&self.aim) = windows.clone();
        lock(&self.aims_seen).push(windows);
    }
    async fn gesture(&self, g: Gesture) -> Result<()> {
        self.aimed_refusal()?;
        let held = *lock(&self.holds);
        if !held.is_zero() {
            tokio::time::sleep(held).await;
            *lock(&self.held_until) = Some(tokio::time::Instant::now());
        }
        {
            let mut screen = lock(&self.screen);
            if screen.locked && !screen.secure {
                screen.locked = false;
            }
        }
        if let Some(trees) = lock(&self.on_gesture).as_ref().and_then(|f| f(&g)) {
            *lock(&self.trees) = trees.into_iter().rev().collect();
        }
        self.record(Call::Gesture(g))?;
        match lock(&self.gesture_failures).pop() {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }
    async fn scroll(&self, g: Gesture) -> Result<()> {
        self.aimed_refusal()?;
        self.scrolls
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.gesture(g).await
    }
    async fn key(&self, k: Key) -> Result<()> {
        if k == Key::Enter {
            self.keys_refusal()?;
        }
        if let Some(e) = lock(&self.key_failures).pop() {
            return Err(e);
        }
        self.sent_keys();
        self.record(Call::Key(k))
    }
    async fn button(&self, b: Button) -> Result<()> {
        self.sent_keys();
        self.record(Call::Button(b))
    }
    fn key_maybe_twice(&self) -> bool {
        self.late.swap(false, std::sync::atomic::Ordering::SeqCst)
    }
    fn long_erase_empties(&self) -> bool {
        self.selects_to_erase
    }
    async fn back(&self) -> Result<Option<&'static str>> {
        self.record(Call::Button(Button::Back))?;
        Ok(self.back_via)
    }
    async fn text(&self, t: TextInput) -> Result<()> {
        self.keys_refusal()?;
        if let Some(e) = lock(&self.text_failures).pop() {
            return Err(e);
        }
        self.sent_keys();
        if let Some(trees) = lock(&self.on_text).as_ref().and_then(|f| f(&t)) {
            *lock(&self.trees) = trees.into_iter().rev().collect();
        }
        let shows = *lock(&self.text_shows);
        if let Some((shown, confirmed)) = shows {
            tokio::time::sleep(shown).await;
            self.push_frame(FrameRef {
                seq: u64::MAX,
                shown_by: None,
                device_us: None,
                changed_area_pt2: 10_000.0,
                changed_box: Some(Rect {
                    x: 0.0,
                    y: 0.0,
                    w: 100.0,
                    h: 100.0,
                }),
            });
            tokio::time::sleep(confirmed.saturating_sub(shown)).await;
        }
        self.record(Call::Text(t))?;
        lock(&self.text_drops).pop().map_or(Ok(()), Err)
    }
    async fn set_field(&self, app: &AppId, field: &Element, t: TextInput) -> Result<bool> {
        let answer = lock(&self.on_field).as_ref().map(|f| f(field, &t));
        let (took, trees) = answer.unwrap_or((Ok(true), None));
        if let Some(trees) = trees {
            *lock(&self.trees) = trees.into_iter().rev().collect();
        }
        self.record(Call::FieldSet(app.clone(), t))?;
        took
    }
    async fn clipboard(&self, op: ClipboardOp) -> Result<Option<String>> {
        let mut clip = lock(&self.clipboard);
        match op {
            ClipboardOp::Get => Ok(clip.clone()),
            ClipboardOp::Set(t) => {
                *clip = Some(t);
                Ok(None)
            }
        }
    }
}

#[async_trait]
impl DeviceApps for FakeDevice {
    async fn open_url(&self, url: &Url, app: Option<&AppId>) -> Result<Option<AppId>> {
        lock(&self.order).push("open");
        self.record(Call::OpenUrl(url.clone(), app.cloned()))?;
        if lock(&self.unopenable)
            .as_ref()
            .is_some_and(|part| url.0.contains(part))
        {
            return Err(Error::Refused {
                detail: format!("{} is not a valid URL", url.0),
            });
        }
        *lock(&self.opened) = Some(tokio::time::Instant::now());
        if let Some(hook) = lock(&self.on_open).as_ref() {
            let crash = hook(&url.0);
            if let Some(app) = app
                && crash.is_some()
            {
                lock(&self.running).retain(|a| a != app);
            }
            *lock(&self.logs) = Some(LogReply {
                text: String::new(),
                crash,
                pid: None,
            });
        }
        Ok(app.cloned().or_else(|| lock(&self.url_handler).clone()))
    }
    async fn apps(&self) -> Result<Vec<App>> {
        self.app_lists
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(lock(&self.apps).clone())
    }
    async fn shortcuts(&self, _app: &AppId) -> Result<Option<Vec<Shortcut>>> {
        Ok(lock(&self.shortcuts).clone())
    }
    /// As Android 14 does, a start is dropped without an error while the shortcut's app is not in front.
    async fn start_shortcut(&self, app: &AppId, id: &str) -> Result<()> {
        if lock(&self.foreground).as_ref() != Some(app) {
            return Ok(());
        }
        if let Some(opened) = lock(&self.shortcut_opens).clone() {
            *lock(&self.foreground) = Some(opened);
        }
        self.record(Call::Shortcut(app.clone(), id.into()))
    }
    async fn launch(&self, app: &AppId, fresh: bool) -> Result<()> {
        lock(&self.order).push("launch");
        let lasts = *lock(&self.launch_lasts);
        if !lasts.is_zero() {
            tokio::time::sleep(lasts).await;
        }
        let reads = self.launch_reads.load(std::sync::atomic::Ordering::Relaxed);
        if reads > 0 {
            *lock(&self.slow_launch) = Some((reads, app.clone()));
        } else if !self
            .quits_at_launch
            .load(std::sync::atomic::Ordering::Relaxed)
        {
            *lock(&self.foreground) = Some(app.clone());
        }
        if let Some(trees) = lock(&self.on_launch).as_ref().and_then(|f| f(app)) {
            *lock(&self.trees) = trees.into_iter().rev().collect();
        }
        if lock(&self.on_open).is_some() {
            let mut running = lock(&self.running);
            if !running.contains(app) {
                running.push(app.clone());
            }
        }
        self.record(if fresh {
            Call::Relaunch(app.clone())
        } else {
            Call::Launch(app.clone())
        })?;
        match lock(&self.launch_failures).pop() {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }
    fn watches_launches(&self) -> bool {
        self.watches
    }
    async fn shows_within(&self, app: &AppId, front: &AppId) -> Result<bool> {
        Ok(lock(&self.within)
            .iter()
            .any(|(a, f)| a == app && f == front))
    }
    fn watch_needs_restart(&self) -> bool {
        self.watch_restarts
    }
    async fn watching(&self, app: &AppId) -> Result<bool> {
        Ok(lock(&self.watched).as_ref() == Some(app) && lock(&self.running).contains(app))
    }
    async fn launch_watched(&self, app: &AppId) -> Result<()> {
        *lock(&self.watched) = Some(app.clone());
        let mut running = lock(&self.running);
        if !running.contains(app) {
            running.push(app.clone());
        }
        drop(running);
        *lock(&self.foreground) = Some(app.clone());
        self.record(Call::LaunchWatched(app.clone()))
    }
    async fn launch_sourced(&self, app: &AppId) -> Result<()> {
        lock(&self.running).retain(|a| a != app);
        lock(&self.running).push(app.clone());
        *lock(&self.foreground) = Some(app.clone());
        self.record(Call::LaunchSourced(app.clone()))
    }
    async fn running(&self, app: &AppId) -> Result<Option<bool>> {
        Ok(Some(lock(&self.running).contains(app)))
    }
    async fn grant(&self, app: &AppId, permissions: &[String]) -> Result<()> {
        self.record(Call::Grant(app.clone(), permissions.to_vec()))
    }
    async fn revoke(&self, app: &AppId, permissions: &[String]) -> Result<()> {
        self.record(Call::Revoke(app.clone(), permissions.to_vec()))
    }
    async fn push(&self, app: &AppId, payload: &str) -> Result<()> {
        self.record(Call::Push(app.clone(), payload.to_string()))
    }
    async fn foreground(&self) -> Result<Option<AppId>> {
        if std::mem::take(&mut *lock(&self.foreground_gone)) {
            return Err(Error::DeviceGone {
                id: self.info().id.clone(),
            });
        }
        let mut slow = lock(&self.slow_launch);
        if let Some((left, app)) = slow.as_mut() {
            *left -= 1;
            if *left == 0 {
                *lock(&self.foreground) = Some(app.clone());
                *slow = None;
            }
        }
        Ok(lock(&self.foreground).clone())
    }
    async fn home_app(&self) -> Result<Option<AppId>> {
        Ok(lock(&self.home).clone())
    }
    async fn updated_at(&self, _app: &AppId) -> Result<Option<String>> {
        Ok(Some(lock(&self.updates).to_string()))
    }
    async fn install(&self, path: &std::path::Path) -> Result<Installed> {
        self.record(Call::Install(path.to_path_buf()))?;
        let front = lock(&self.foreground).clone();
        *lock(&self.foreground_gone) = *lock(&self.drops_after_install);
        if let (Some(returns), Some(app)) = (*lock(&self.replaces_front), front) {
            *lock(&self.updates) += 1;
            match returns {
                Some(reads) => {
                    *lock(&self.foreground) = Some(AppId("com.android.systemui".into()));
                    *lock(&self.slow_launch) = Some((reads, app));
                }
                None => *lock(&self.foreground) = lock(&self.home).clone(),
            }
        }
        let new = lock(&self.installs).clone();
        let cut = match lock(&self.install_cut).clone() {
            Some(None) => {
                return Err(Error::Refused {
                    detail: crate::error::INSTALL_DROPPED.into(),
                });
            }
            cut => cut.flatten(),
        };
        Ok(Installed { new, cut })
    }
    async fn installed_at(&self, _app: &AppId) -> Result<Option<String>> {
        Ok(lock(&self.installed_at).clone())
    }
    async fn app_build(&self, app: &AppId) -> Result<Option<String>> {
        lock(&self.builds_asked).push(app.clone());
        Ok(lock(&self.app_build).clone())
    }
    async fn app_op(&self, op: AppOp, app: &AppId) -> Result<()> {
        if let Some(e) = lock(&self.app_op_failures).pop() {
            return Err(e);
        }
        self.record(Call::AppOp(op, app.clone()))
    }
    async fn app_data_save(&self, app: &AppId, dest: &std::path::Path) -> Result<u64> {
        self.record(Call::DataSave(app.clone()))?;
        let data = lock(&self.app_data).clone();
        std::fs::write(dest.join("data"), &data).map_err(|e| Error::Transport {
            detail: e.to_string(),
        })?;
        Ok(data.len() as u64)
    }
    async fn app_data_restore(&self, app: &AppId, from: &std::path::Path) -> Result<()> {
        self.record(Call::DataRestore(app.clone()))?;
        *lock(&self.app_data) = std::fs::read(from.join("data")).map_err(|e| Error::Transport {
            detail: e.to_string(),
        })?;
        Ok(())
    }
}

#[async_trait]
impl DeviceObserve for FakeDevice {
    fn requests(&self) -> Option<std::sync::Arc<crate::requests::Requests>> {
        self.requests.clone()
    }
    async fn routes(&self, _app: &AppId) -> Result<crate::routes::Routes> {
        self.routes.clone().ok_or(Error::Unsupported {
            op: Op::Routes,
            reason: "this device lists no routes",
        })
    }
    async fn drain(&self, app: &AppId) -> Result<crate::drain::Reading> {
        let Some(queue) = &self.drain else {
            return Err(Error::Unsupported {
                op: Op::Drain,
                reason: "this device reads no battery counters",
            });
        };
        self.record(Call::Drain(app.clone()))?;
        Ok(lock(queue).pop_front().unwrap_or_default())
    }
    async fn storage(&self, app: &AppId) -> Result<crate::storage::Snapshot> {
        let Some(data) = &self.storage else {
            return Err(Error::Unsupported {
                op: Op::Storage,
                reason: "this device cannot read an app's data",
            });
        };
        self.record(Call::Storage(app.clone()))?;
        Ok(lock(data).clone())
    }
    async fn perf(&self, app: &AppId, reset: bool) -> Result<crate::perf::Reading> {
        let Some(queue) = &self.perf else {
            return Err(Error::Unsupported {
                op: Op::Perf,
                reason: "this device has no performance counters",
            });
        };
        self.record(Call::Perf(app.clone(), reset))?;
        if let Some(queued) = lock(queue).pop_front() {
            return Ok(queued);
        }
        let mut drawn = lock(&self.drawn);
        Ok(if reset {
            std::mem::take(&mut *drawn)
        } else {
            *drawn
        })
    }
    fn requests_from_pages_only(&self) -> bool {
        self.pages_only
    }
    fn faults(&self) -> Option<watch::Receiver<crate::fault::Faults>> {
        self.faults.as_ref().map(watch::Sender::subscribe)
    }
    fn crash_report_delay(&self) -> std::time::Duration {
        lock(&self.late_reports).map_or(std::time::Duration::ZERO, |(_, delay)| delay)
    }
    async fn logs(&self, req: &LogRequest) -> Result<LogReply> {
        let Some(mut reply) = lock(&self.logs).clone() else {
            return Err(Error::Unsupported {
                op: Op::Logs,
                reason: "this fake has no logs",
            });
        };
        self.record(Call::Logs(req.app.clone(), req.crashes))?;
        lock(&self.log_windows).push(req.since);
        if let (Some((after, _)), Some(opened)) = (*lock(&self.late_reports), *lock(&self.opened))
            && opened.elapsed() < after
        {
            reply.crash = None;
        }
        Ok(reply)
    }
    async fn app_exit(&self, _app: &AppId, _since: Duration) -> Result<AppExit> {
        lock(&self.exit).clone().ok_or(Error::Unsupported {
            op: Op::Logs,
            reason: "this fake's log does not say how an app ended",
        })
    }
    async fn log_wait(&self, req: &LogWait) -> Result<LogWaited> {
        let Some(lines) = lock(&self.log_lines).clone() else {
            return Err(Error::Unsupported {
                op: Op::Logs,
                reason: "this fake has no log to follow",
            });
        };
        self.record(Call::LogWait(req.app.clone(), req.patterns.clone()))?;
        let took = *lock(&self.log_wait_takes);
        tokio::time::sleep(took).await;
        let at = lines.iter().position(|l| req.matches(l));
        Ok(LogWaited {
            line: at.map(|i| lines[i].clone()),
            seen: at.map_or(lines.len(), |i| i + 1),
        })
    }
    async fn notifications(&self) -> Result<Notices> {
        let mut lists = lock(&self.notices);
        match lists.len() {
            0 => Err(Error::Unsupported {
                op: Op::Notifications,
                reason: "this fake has no notifications",
            }),
            1 => Ok(lists[0].clone()),
            _ => Ok(lists.remove(0)),
        }
    }
    async fn network(&self) -> Result<NetworkView> {
        self.network_reads
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut views = lock(&self.networks);
        match views.len() {
            0 => Err(Error::Unsupported {
                op: Op::Network,
                reason: "this fake has no networks",
            }),
            1 => Ok(views[0].clone()),
            _ => Ok(views.remove(0)),
        }
    }
    async fn page(&self, app: Option<&AppId>) -> Result<WebPage> {
        self.record(Call::Page(app.cloned()))?;
        if let Some(e) = lock(&self.page_failures).pop() {
            return Err(e);
        }
        lock(&self.page).clone().ok_or(Error::Refused {
            detail: "com.example has no web page that can be read".into(),
        })
    }
    async fn sight(&self, app: &AppId) -> Result<crate::sight::Sight> {
        self.record(Call::Sight(app.clone()))?;
        let answer = lock(&self.sight).clone();
        match answer {
            FakeSight::Answer(sight) => Ok(sight),
            FakeSight::Refuse => Err(Error::Refused {
                detail: format!(
                    "{} gives no source lines: its log has no Dart VM service",
                    app.0
                ),
            }),
            FakeSight::Hang => std::future::pending().await,
            FakeSight::Late(sight, after) => {
                tokio::time::sleep(after).await;
                Ok(sight)
            }
        }
    }
}

#[async_trait]
impl DeviceEnvironment for FakeDevice {
    async fn demo(&self, step: &crate::demo::DemoStep) -> Result<Vec<crate::demo::Before>> {
        use crate::demo::{Before, DemoStep};
        let mut demo = lock(&self.demo);
        let Some(demo) = demo.as_mut() else {
            return Err(Error::Unsupported {
                op: Op::Demo,
                reason: "this fake has no status bar",
            });
        };
        lock(&self.calls).push(Call::Demo(step.clone()));
        match step {
            DemoStep::Read => {
                if demo
                    .values
                    .get("global/sysui_tuner_demo_on")
                    .cloned()
                    .flatten()
                    .as_deref()
                    == Some("1")
                {
                    return Err(Error::Refused {
                        detail: "the status bar is in demo mode already, set by something other than phonedriver"
                            .into(),
                    });
                }
                Ok(DEMO_KEYS
                    .iter()
                    .map(|k| Before {
                        key: (*k).to_string(),
                        was: demo.values.get(*k).cloned().flatten(),
                    })
                    .collect())
            }
            DemoStep::On => {
                for key in &DEMO_KEYS {
                    demo.values.insert((*key).to_string(), Some("1".into()));
                }
                Ok(if demo.clock_ignored {
                    vec![Before {
                        key: crate::demo::PART_CLOCK.into(),
                        was: None,
                    }]
                } else {
                    Vec::new()
                })
            }
            DemoStep::Off { was } => {
                for b in was {
                    demo.values.insert(b.key.clone(), b.was.clone());
                }
                if let Some(env) = lock(&self.env).as_mut() {
                    for key in lock(&self.demo_clears).iter() {
                        env.insert(key.clone(), None);
                    }
                }
                Ok(Vec::new())
            }
        }
    }
    async fn env(&self, step: &crate::env::EnvStep) -> Result<crate::env::Values> {
        use crate::env::EnvStep;
        let mut env = lock(&self.env);
        let Some(env) = env.as_mut() else {
            return Err(Error::Unsupported {
                op: Op::Env,
                reason: "this fake has no environment",
            });
        };
        if let EnvStep::Check(values) = step {
            let refused = lock(&self.env_refuses);
            return match values.iter().find_map(|(k, v)| {
                refused
                    .iter()
                    .find(|(key, value, _)| key == k && v.as_deref() == Some(value))
            }) {
                Some((_, _, why)) => Err(Error::Refused {
                    detail: why.clone(),
                }),
                None => Ok(Vec::new()),
            };
        }
        lock(&self.calls).push(Call::Env(step.clone()));
        if let EnvStep::Put(values) = step {
            let ignored = lock(&self.env_ignores);
            for (key, value) in values {
                if !ignored.contains(key) {
                    env.insert(key.clone(), value.clone());
                }
            }
        }
        let keys: Vec<String> = match step {
            EnvStep::Read(keys) => keys.clone(),
            EnvStep::Put(values) | EnvStep::Check(values) => {
                values.iter().map(|(k, _)| k.clone()).collect()
            }
        };
        Ok(keys
            .into_iter()
            .map(|k| {
                let v = env.get(&k).cloned().flatten();
                (k, v)
            })
            .collect())
    }
    async fn sensor(&self, op: crate::sensor::SensorOp) -> Result<()> {
        self.record(Call::Sensor(op))?;
        match lock(&self.sensor_failures).pop().flatten() {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }
    async fn setting(&self, op: SettingOp) -> Result<SettingReply> {
        let mut settings = lock(&self.settings);
        let Some((index, values)) = settings.as_mut() else {
            return Err(Error::Unsupported {
                op: Op::Setting,
                reason: "this fake has no settings",
            });
        };
        lock(&self.calls).push(Call::Setting(op.clone()));
        let read = |values: &[(String, String)], key: &str| {
            values
                .iter()
                .find(|(k, _)| k == key)
                .map(|(_, v)| SettingReply::Value {
                    value: v.clone(),
                    hint: None,
                })
                .ok_or(Error::Refused {
                    detail: format!("the device reported no value for {key}"),
                })
        };
        match op {
            SettingOp::Index => Ok(SettingReply::Index(index.clone())),
            SettingOp::Get(key) => read(values, &key),
            SettingOp::Set { key, value } if value == "refuse" => Err(Error::Refused {
                detail: format!("{key} was not set: Preference not enabled"),
            }),
            SettingOp::Set { key, value } => {
                values.retain(|(k, _)| *k != key);
                values.push((key.clone(), value));
                read(values, &key)
            }
        }
    }
    async fn snapshot_save(&self, name: &str) -> Result<Option<u64>> {
        let data = lock(&self.app_data).clone();
        match lock(&self.snapshots).as_mut() {
            Some(snapshots) => snapshots.insert(name.to_string(), data.clone()),
            None => {
                return Err(Error::Unsupported {
                    op: Op::App,
                    reason: "this fake cannot save its whole state",
                });
            }
        };
        self.record(Call::SnapshotSave(name.to_string()))?;
        Ok(Some(data.len() as u64))
    }
    async fn snapshot_load(&self, name: &str) -> Result<()> {
        let saved = lock(&self.snapshots)
            .as_ref()
            .and_then(|s| s.get(name).cloned())
            .ok_or_else(|| Error::Transport {
                detail: format!("no snapshot {name}"),
            })?;
        *lock(&self.app_data) = saved;
        if let Some(tree) = lock(&self.after_load).clone() {
            *lock(&self.trees) = vec![tree];
        }
        self.record(Call::SnapshotLoad(name.to_string()))
    }
    async fn snapshot_delete(&self, name: &str) -> Result<()> {
        if let Some(snapshots) = lock(&self.snapshots).as_mut() {
            snapshots.remove(name);
        }
        self.record(Call::SnapshotDelete(name.to_string()))
    }
    async fn shell(&self, req: &ShellRequest) -> Result<ShellReply> {
        self.record(Call::Shell(req.clone()))?;
        Ok(lock(&self.shell).clone())
    }
}

#[async_trait]
impl DeviceFiles for FakeDevice {
    async fn record_start(&self, path: &std::path::Path, fps: Option<u32>) -> Result<()> {
        let mut recorder = lock(&self.recorder);
        let Some(running) = recorder.as_mut() else {
            return Err(Error::Unsupported {
                op: Op::Record,
                reason: "this fake has no video stream",
            });
        };
        if running.is_some() {
            return Err(Error::Refused {
                detail: "a recording is already running".into(),
            });
        }
        let bytes = lock(&self.records)
            .clone()
            .unwrap_or_else(|| b"video".to_vec());
        std::fs::write(path, bytes).map_err(|e| Error::Transport {
            detail: e.to_string(),
        })?;
        *lock(&self.recording_rate) = fps;
        *running = Some(path.to_path_buf());
        self.record(Call::RecordStart(path.to_path_buf()))
    }
    async fn record_stop(&self) -> Result<Option<Recorded>> {
        let mut recorder = lock(&self.recorder);
        let Some(running) = recorder.as_mut() else {
            return Err(Error::Unsupported {
                op: Op::Record,
                reason: "this fake has no video stream",
            });
        };
        self.record(Call::RecordStop)?;
        Ok(running.take().map(|path| Recorded {
            path,
            width: 360,
            height: 800,
            frames: 2,
            ms: 1500,
            early: None,
        }))
    }
    async fn file_push(&self, to: Shelf, name: &str, bytes: &[u8]) -> Result<String> {
        let takes = *lock(&self.files_take);
        if !takes.is_zero() {
            tokio::time::sleep(takes).await;
        }
        let path = format!("/sdcard/{}/{name}", to.folder());
        let mut files = lock(&self.files);
        if files.contains_key(&path) {
            return Err(Error::Refused {
                detail: format!("{path} is already on the device and was not replaced"),
            });
        }
        lock(&self.calls).push(Call::FilePush(path.clone(), bytes.len()));
        files.insert(path.clone(), bytes.to_vec());
        Ok(path)
    }
    async fn file_pull(&self, path: &str, limit: u64) -> Result<Vec<u8>> {
        let takes = *lock(&self.files_take);
        if !takes.is_zero() {
            tokio::time::sleep(takes).await;
        }
        lock(&self.calls).push(Call::FilePull(path.to_string()));
        match lock(&self.files).get(path) {
            Some(bytes) if bytes.len() as u64 > limit => Err(Error::Refused {
                detail: format!("{path} is over the limit of {limit} bytes"),
            }),
            Some(bytes) => Ok(bytes.clone()),
            None => Err(Error::Refused {
                detail: format!("{path} is not on the device"),
            }),
        }
    }
    async fn file_list(&self, folder: Option<&str>) -> Result<crate::files::Listing> {
        lock(&self.calls).push(Call::FileList(folder.map(str::to_string)));
        let times = lock(&self.file_times);
        let mut unnamed = 0;
        let files = lock(&self.files)
            .iter()
            .filter_map(|(path, bytes)| {
                let path = path.strip_prefix("/sdcard/")?;
                let inside = match folder {
                    Some(f) => path
                        .strip_prefix(f)
                        .is_some_and(|rest| rest.starts_with('/')),
                    None => crate::files::PULL_FROM.iter().any(|f| {
                        path.strip_prefix(f)
                            .is_some_and(|rest| rest.starts_with('/'))
                    }),
                };
                if inside && crate::files::shared(path).is_err() {
                    unnamed += 1;
                    return None;
                }
                inside.then(|| crate::files::Entry {
                    path: path.to_string(),
                    bytes: bytes.len() as u64,
                    modified: times
                        .get(&format!("/sdcard/{path}"))
                        .copied()
                        .unwrap_or(Self::FILES_NOW),
                })
            })
            .collect();
        Ok(crate::files::Listing {
            now: Self::FILES_NOW,
            files,
            unnamed,
        })
    }
}

/// The names an English device gives, as the fake phone does until told otherwise.
pub fn english_names() -> crate::calendar::CalendarNames {
    let months = [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ];
    crate::calendar::CalendarNames {
        locale: "en-US".into(),
        months: months
            .iter()
            .map(|m| {
                vec![
                    m.to_string(),
                    m.to_string(),
                    m[..3].to_string(),
                    m[..3].to_string(),
                ]
            })
            .collect(),
        am: vec!["AM".into()],
        pm: vec!["PM".into()],
        digits: String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::{
        Button, Capabilities, ClipboardOp, DeviceEvent, FrameRef, Gesture, TextInput, TimedPoint,
    };
    use crate::geometry::Scale;
    use crate::raw::RawTree;

    fn tree(label: &str) -> RawTree {
        let json = format!(
            r#"{{"windows":[],"nodes":[{{"p":-1,"w":1,"cls":"android.widget.TextView","text":"{label}","b":[0,0,10,10],"f":"vVe"}}]}}"#
        );
        RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
    }

    #[tokio::test]
    async fn trees_come_back_in_order_then_the_last_repeats() {
        let fake = FakeDevice::new(vec![tree("one"), tree("two")]);
        assert_eq!(
            fake.tree().await.unwrap().nodes[0].label.as_deref(),
            Some("one")
        );
        assert_eq!(
            fake.tree().await.unwrap().nodes[0].label.as_deref(),
            Some("two")
        );
        assert_eq!(
            fake.tree().await.unwrap().nodes[0].label.as_deref(),
            Some("two")
        );
    }

    #[tokio::test]
    async fn inputs_are_recorded() {
        let fake = FakeDevice::new(vec![]);
        let tap = Gesture {
            fingers: vec![vec![
                TimedPoint {
                    at: Point { x: 5.0, y: 6.0 },
                    t_ms: 0,
                },
                TimedPoint {
                    at: Point { x: 5.0, y: 6.0 },
                    t_ms: 50,
                },
            ]],
        };
        fake.gesture(tap.clone()).await.unwrap();
        fake.button(Button::Back).await.unwrap();
        fake.text(TextInput::Paste("hello".into())).await.unwrap();
        assert_eq!(
            fake.calls(),
            [
                Call::Gesture(tap),
                Call::Button(Button::Back),
                Call::Text(TextInput::Paste("hello".into()))
            ]
        );
    }

    #[tokio::test]
    async fn scripted_events_and_frames_are_delivered() {
        let fake = FakeDevice::new(vec![]);
        let mut events = fake.events();
        fake.emit(DeviceEvent::WindowChanged {
            package: Some("com.android.settings".into()),
        });
        assert_eq!(
            events.recv().await.unwrap(),
            DeviceEvent::WindowChanged {
                package: Some("com.android.settings".into())
            }
        );

        let mut frames = fake.frames().unwrap();
        fake.push_frame(FrameRef {
            seq: 7,
            shown_by: None,
            device_us: None,
            changed_area_pt2: 9000.0,
            changed_box: None,
        });
        frames.changed().await.unwrap();
        assert_eq!(frames.borrow().seq, 7);
    }

    #[tokio::test]
    async fn clipboard_round_trips_and_capabilities_are_declared() {
        let fake = FakeDevice::new(vec![]);
        assert!(
            fake.info()
                .capabilities
                .contains(Capabilities::TREE | Capabilities::GESTURE | Capabilities::CLIPBOARD)
        );
        assert!(!fake.info().capabilities.contains(Capabilities::SCREENSHOT));
        fake.clipboard(ClipboardOp::Set("x".into())).await.unwrap();
        assert_eq!(
            fake.clipboard(ClipboardOp::Get).await.unwrap().as_deref(),
            Some("x")
        );
    }

    #[test]
    fn text_debug_output_never_contains_the_text() {
        let shown = format!("{:?}", TextInput::Keystrokes("correct horse".into()));
        assert!(!shown.contains("correct horse"), "{shown}");
    }
}
