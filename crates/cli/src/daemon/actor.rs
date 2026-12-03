//! One task per device. It owns the device connection, the lease and the sessions, so no lock guards device state.

use std::collections::{HashMap, HashSet};
use std::future::pending;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine;
use phonedriver_core::device::{
    App, AppExit, AppId, AppOp, Button, Capabilities, ClipboardOp, Device, DeviceEvent,
    DisplayMode, FrameRef, Gesture, Key, LogReply, LogRequest, Quality, ScreenState, ShellRequest,
    TextInput, TimedPoint, Url, lane_of,
};
use phonedriver_core::diff::{Change, DiffOrFull, Field, diff, drop_echo, drop_set};
use phonedriver_core::element::{Actions, Element, ElementState, Ref, Role, Source};
use phonedriver_core::error::{Category, Direction, Error, Op, ScrollEnd, UserAction};
use phonedriver_core::fault::Fault;
use phonedriver_core::geometry::{Point, Rect, Size};
use phonedriver_core::gesture;
use phonedriver_core::network::LogWait;
use phonedriver_core::nochange;
use phonedriver_core::ocr::{merge, tree_is_hollow};
use phonedriver_core::prune::prune;
use phonedriver_core::raw::{NodeFlags, RawTree};
use phonedriver_core::render::{
    AppLine, DeviceLine, Filters, Header, Orientation, Rendered, SettleLine, one_line, plural,
    quote, reads_as_package,
};
use phonedriver_core::requests;
use phonedriver_core::scope::AppScope;
use phonedriver_core::settings::{SettingOp, SettingReply};
use phonedriver_core::settle::{Config, Detector, Input, State};
use phonedriver_core::similar::{SUGGEST_WITHIN, normalized_distance};
use serde_json::{Value, json};
use tokio::sync::{broadcast, mpsc, oneshot, watch};
use tokio::time::Instant;

use self::orders::Standing;
use self::press::Press;
use super::DeviceSource;
use super::checkbox;
use super::journal::{self, Kept};
use super::ledger::{Entry, Ledger};
use super::originals::{self, Original};
use super::scope::ScopedDevice;
use super::secrets::Secrets;
use super::session::{Resolved, Session};
use super::shell;
use super::verify::{Expect, Verdict, Verify};
use super::{collect, guard, secret_field};
use crate::ghost::{HIDDEN, PATH_LEFT_OUT, PATHS_NOTE};
use crate::wire::{
    ActParams, Action, ActionResult, Animating, AppParams, Approval, Approved, BatchParams,
    BatchResult, BuildParams, CheckParams, ClipboardParams, Crashed, FindParams, JournalParams,
    Kind, LogsParams, NotificationsParams, Observation, OnScreen, PageParams, PinchDirection,
    RecordAction, RecordParams, ScreenshotParams, ScreenshotResult, SettingParams, ShellParams,
    ShellResult, SnapshotParams, Step, StepFailure, StepResult, Target, Transient, TypeMode,
    VpnState, WaitCondition, WaitParams,
};

pub const LEASE_TTL: Duration = Duration::from_secs(600);
/// A session of command lines gives the device to another session once it has been idle this long. A person tries
/// `phonedriver snapshot` in a terminal and then starts an agent: with the 10 minute lease the agent was refused
/// ("leased by session default") until the person ran `phonedriver release` (seen in an agent run, 2026-11-12).
/// The device stays connected, so the terminal's next command is not a cold start.
pub const TERMINAL_HOLD: Duration = Duration::from_secs(30);
/// Around a tap, frames are read whole even inside what moves by itself (D153): a control drawn over a video can
/// change its look and nothing the tree shows. A 48 dp target is about this far across from its middle.
const TOUCH_RADIUS: f32 = 32.0;
const SETTING_LINES: usize = 12;
const AUDIT_LINES: usize = 20;
const LOGS_SINCE_S: u64 = 60;
const VPN_POLL: Duration = Duration::from_secs(1);
const CRASH_WATCH_WAIT: Duration = Duration::from_secs(5);
const NOTICE_POLL: Duration = Duration::from_secs(1);
const NOTICES_LISTED: u32 = 20;
/// How far before a wait began a notification may have been posted and still be the answer to the session's last
/// action.
const NOTICE_LOOK_BACK: Duration = Duration::from_secs(120);
const LOG_LINE_CHARS: usize = 400;
/// Added to an action's own time when its crash log is read, for the action's preparation before the clock started.
pub(super) const CRASH_MARGIN: Duration = Duration::from_secs(2);
/// The taps in a row after which nothing was drawn, on different elements, that make a Simulator suspect (D246).
const UNTOUCHED_TAPS: usize = 3;
const SETTING_LINES_OF_MANY: usize = 4;
const SETTING_SCREENS_NEAR: usize = 4;
const SCREEN_WAIT: Duration = Duration::from_secs(3);
/// How long a launch waits for the app to draw something to read or tap. A Flutter debug build logged its first screen
/// 3.7 to 6.2 s after a cold start on the API 37 emulator (guest load about 6), past `SCREEN_WAIT` (D281).
const LAUNCH_DRAW_WAIT: Duration = Duration::from_secs(10);
/// How long `hide-keyboard` waits for the keyboard's window to leave the tree. On the API 37 emulator at load 6 the
/// screen went quiet 330 ms after `back` and the app saw the keyboard go about 700 ms after it (Flutter testbed).
const KEYBOARD_GONE_WAIT: Duration = Duration::from_secs(2);

/// How long a focused text field with no keyboard window in the tree is given to show one: the test iPhone's runner
/// listed none for up to a second after a `type` into a field with the keyboard up.
const KEYBOARD_APPEARS_WAIT: Duration = Duration::from_millis(1500);

/// How long after a read first lists the keyboard its screen is still moving: a tap sent 260 ms after such a read
/// reached the tab bar, which the keyboard was still lifting, and the tab did not change (2 of 60 runs).
const KEYBOARD_SETTLE: Duration = Duration::from_millis(450);
/// About 2,000 tokens: a mobile Wikipedia article with its sections closed is 6,086 characters.
const PAGE_CHARS: usize = 8000;
/// A page puts a label and its value on separate lines: Wikipedia's "Born" is followed by the birth name, then the date.
const GREP_LINES_AFTER: usize = 2;
const KEYGUARD_WAIT: Duration = Duration::from_millis(1000);
/// System UI was back in 2 s on a quiet emulator; one restarted for an ANR under load took longer.
const ASSUMED_LOCK_WAIT: Duration = Duration::from_secs(20);
const ASSUMED_LOCK: &str =
    "System UI restarted, and Android reports a lock screen until it is back";
const WAIT_DEBOUNCE: Duration = Duration::from_millis(100);
/// Typed text is already in the field when the call returns (the paste waits for it), so unlike after a tap there is
/// no effect still to come: the first-change wait and the quiet period after it are short.
const TYPED_QUIET: Duration = Duration::from_millis(150);
/// A tree read that starts this long after the last significant frame can already show where the screen ended up.
const READ_LAG: Duration = Duration::from_millis(120);
/// With no frame yet, the tree is read this long after the action to see whether the screen changed without one.
/// A shorter first-change window (typed text) is already over before a read says more than the text just typed.
const FIRST_READ_MIN_WINDOW: Duration = Duration::from_millis(400);
const FIRST_READ: Duration = Duration::from_millis(100);
const TOGGLE_WAIT: Duration = Duration::from_secs(3);
/// How long a tap on a control with a state of its own waits for the state to show, when the screen after it does not.
const CONFIRM_WAIT: Duration = Duration::from_secs(1);
const MAX_CHECKBOXES: usize = 16;
const TREE_STEP: Duration = Duration::from_millis(100);
/// How long a target the agent saw is waited for while the tree still holds it in its place but marks it as not
/// visible to the user. An API 37 emulator under load did so to the fields at the bottom while a keyboard slid in,
/// for about a second, before it listed the keyboard.
const HIDDEN_WAIT: Duration = Duration::from_secs(3);
/// How long a settle about to say `no change` waits for frames the device says it presented and the video has not
/// delivered (decision D284). On the API 37 emulator under load, such frames arrived up to 5 s late; this many
/// seconds covered tap 33 of the second pass's trace, and past it the reply says the video is behind.
const PRESENTED_WAIT: Duration = Duration::from_secs(2);
const FOCUS_FOLLOW_WAIT: Duration = Duration::from_secs(5);
const FOCUS_KEYBOARD_WAIT: Duration = Duration::from_millis(1200);

/// A web field this many times wider after its focus tap means the page zoomed in on it. Safari on iOS does that for
/// an input whose font is under 16 px, and WebKit then reports frames that taps miss.
const PAGE_ZOOMED: f32 = 1.3;

/// How many text fields a `not_focused` error names.
const NOT_FOCUSED_FIELDS: usize = 5;

/// A `no_app` error lists every installed app when there are at most this many, so the agent need not call `apps`
/// next.
const NO_APP_LIST: usize = 40;

/// How many of them it names, the apps the person installed before the system's: a Simulator has about 40, and the
/// system posters in it are no use to an agent that asked for a missing app.
const NO_APP_SHOWN: usize = 12;

/// How many drags `type` makes to bring back a field the keyboard pushed out of its list.
const BRING_BACK_DRAGS: u32 = 4;

/// How long a replayed step waits for the kind of screen it was saved on before it is refused. Android goes on
/// reporting a page that slides in as a window short of one edge after the settle is over, and that reads as a
/// dialog: 16 of 40 replays of plain Settings steps stopped on it, and none of 64 that waited (issue #53).
const SCREEN_KIND_WAIT: Duration = Duration::from_secs(1);
const TREE_STABLE_WAIT: Duration = Duration::from_secs(1);
const LOADING_WAIT: Duration = Duration::from_secs(4);
/// How long the look between two fields of a `set` stays open after a switch it toggled. Android's permission prompt
/// is displayed 0.93 to 1.19 s after the tap that asks for it (5 of 5, API 37 emulator), after that tap's settle ended
/// at about 0.5 s, so the look that followed the settle saw the form and the prompt took the next field's tap (D196).
const LATE_PROMPT_WAIT: Duration = Duration::from_secs(1);
/// How long a reply waits for a tree that lists elements. A read right after an app starts can list none (observed
/// on the first launch after a daemon restart: a header and no lines), and the reply must carry the screen.
const CONTENT_WAIT: Duration = Duration::from_secs(2);
/// How long the tree must hold still before a reply lists content that arrived late, and how long the reply waits for
/// that: the app's first frames of a sheet can come, then none for longer than the settle's quiet while it builds the
/// rest, and the title is in the tree before the button (D361).
const CONTENT_HELD: Duration = Duration::from_millis(400);
const CONTENT_HELD_CAP: Duration = Duration::from_millis(1500);
/// How long a reply waits for a web view's page to reach the tree, on a device whose pages lag their web views
/// (`Device::web_page_lags`). The runner's first read after the testbed's web tab opened held the web view with
/// nothing readable in it, and the page 675 ms later (iOS 26.5 Simulator, D277).
const WEB_PAGE_WAIT: Duration = Duration::from_secs(3);
/// The line a reply ends with when its web view had no readable text after `WEB_PAGE_WAIT`: true of a page still
/// loading and of a page that is one picture, which never gets text (decision D283).
const WEB_VIEW_UNREADABLE: &str = "\nthe web view has no readable text: its page may be loading or a picture; snapshot again or take a screenshot";
/// Chrome exposes a web field's new text to accessibility up to a second after the page shows it (Domino's checkout,
/// keys typed in a batch, API 37 emulator).
/// How long an opened link may take to put its page in the tree before the reply goes out with what is there.
const PAGE_WAIT: Duration = Duration::from_secs(5);
const WEB_TEXT_WAIT: Duration = Duration::from_millis(1500);
/// Observed in Photos on the API 37 tablet emulator, 3 of 3 opens of the editor: the reply listed "Cancel edits" and
/// "Save copy" only, and the tabs reached the tree 0.2 to 0.5 s later. On the first open after a boot the screen
/// was one progress indicator for longer than `LOADING_WAIT`, so such a screen gets `SPINNER_WAIT` more. In three benchmark runs the agent then spent two to
/// four calls (screenshot, snapshot, wait) to see the editor.
const BARE_WAIT: Duration = Duration::from_millis(1200);
const SPINNER_WAIT: Duration = Duration::from_secs(4);
const FOCUS_WAIT: Duration = Duration::from_secs(1);
const FOCUS_STEP: Duration = Duration::from_millis(30);
/// An app a tap opens takes the screen over about a second, and until then the accessibility service can still name
/// the old one with its field focused: the testbed went inactive 11 ms after a tap that opened Settings on an iOS
/// 26.5 Simulator, and to the background 800 ms after one on an iPhone 13 Pro Max (decision D891).
const LEFT_SHOWS: Duration = Duration::from_secs(1);
/// Observed in Clock's city search on the API 37 emulators: the suggestions reached the tree 300 to 600 ms after the
/// text did, the reply showed the field and "Clear text" only, and the agent took a snapshot after every city.
const SEARCH_WAIT: Duration = Duration::from_millis(1500);
const WEB_VIEW_WAIT: Duration = Duration::from_secs(10);
const LEAVE_WAIT: Duration = Duration::from_millis(2500);
const SPRINGBOARD: &str = "com.apple.springboard";
/// The view id of the `Updating...` text on the screen System UI puts over an app it has just updated (API 37).
const UPDATE_SCREEN: &str = "com.android.systemui:id/package_update_text";
/// That screen stayed about 2 s after `adb install -r` returned on the API 37 emulator.
const UPDATE_WAIT: Duration = Duration::from_secs(5);
/// Observed on the API 37 emulator, bench task files-new-folder: Files was launched twice, the launcher was still in
/// front 2.8 s and 3.0 s later, and Files came to the front about 7 s after the second launch. Each reply said "it may
/// have quit at start", and the agent spent four more calls on `am start` and `dumpsys` to find it.
const LATE_START_WAIT: Duration = Duration::from_secs(6);
const LATE_START_STEP: Duration = Duration::from_millis(250);
const KEYBOARD_STAYED: &str = ", and enter left the keyboard up (`press hide-keyboard` closes it)";
/// Decision D319: an app gives the keyboard 2.5 s to answer each key, then handles the key itself and handles it again
/// when the keyboard answers.
const KEY_TWICE: &str = " · the keyboard was slow to answer: this key may have arrived twice";
const TEXT_TWICE: &str = " · the keyboard was slow to answer: the text may have arrived twice";
/// Observed on the API 37 tablet emulator: the first "Add alarm" tap after a cold Clock launch opened its time picker
/// after more than 500 ms, so the reply said "no change" while the dialog was on its way, and the agent tapped again.
const COLD_APP_WINDOW: Duration = Duration::from_secs(30);
const COLD_CHANGE_WAIT: Duration = Duration::from_millis(2000);
/// How long a tap whose frames changed but whose elements did not waits for a page that starts late.
const LATE_PAGE_WAIT: Duration = Duration::from_millis(600);
/// How long a Simulator tap that drew only its press waits for what the app shows late. The testbed's sheet that
/// rises 1000 ms after its button's tap was answered `no change` at 260 to 282 ms, 10 of 10 (iPhone 17 Pro, iOS 26.5;
/// issue #74: a React Native sheet that opened after the reply).
const PRESSED_LATE_WAIT: Duration = Duration::from_millis(1000);
/// How long a Simulator launch of the app already in front waits for a change: as long as a tap on a control that
/// drew nothing (decisions D258, D293).
const IN_FRONT_LAUNCH_WAIT: Duration = Duration::from_millis(1250);
/// All the reads a reply makes after its settle, together: each wait below has its own limit, and a spinner that
/// became a web view that never filled ran three of them end to end for 16 s.
const REPORT_WAIT: Duration = WEB_VIEW_WAIT;

#[derive(Clone)]
pub enum Call {
    Snapshot(SnapshotParams),
    Screenshot(ScreenshotParams),
    Act(ActParams),
    Wait(WaitParams),
    Check(CheckParams),
    Assert(crate::wire::AssertParams),
    Heal(crate::wire::HealParams),
    Notifications(NotificationsParams),
    Files(crate::wire::FilesParams),
    Checkpoint(crate::wire::CheckpointParams),
    Batch(BatchParams),
    Find(FindParams),
    Where(crate::wire::WhereParams),
    Apps,
    App(AppParams),
    Profile(crate::wire::ProfileParams),
    /// Removes the lane's profile whoever holds the lane: the daemon stops, or the replay that made it is gone.
    ProfileEnd,
    Clipboard(ClipboardParams),
    Shell(ShellParams),
    Setting(SettingParams),
    Logs(LogsParams),
    Network(crate::wire::NetworkParams),
    Posture(crate::wire::PostureParams),
    Listen(crate::wire::ListenParams),
    Camera(crate::wire::CameraParams),
    Location(crate::wire::LocationParams),
    Perf,
    Memory(BuildParams),
    Storage(crate::wire::StorageParams),
    Drain(crate::wire::DrainParams),
    Routes(crate::wire::RoutesParams),
    Page(PageParams),
    Record(RecordParams),
    Demo(crate::wire::DemoParams),
    Env(crate::wire::EnvParams),
    Mark(crate::wire::MarkParams),
    Journal(JournalParams),
    Build(BuildParams),
    Jumps(BuildParams),
    /// What `doctor` needs: the device answers a tree read, and a frame arrives.
    Health,
    /// A watcher asks to see the device: when nobody holds it, a lease that yields to anyone and the connection.
    Attach,
    /// A person takes the device over from the live page (decision D172): the lease is theirs at once.
    Take,
    /// The person hands the device back: the lease is free, and each session's next call that acts does nothing.
    HandBack,
    /// A touch, text or key from the person who took the device over. The guard does not ask: it is their own hand.
    Person(crate::wire::PersonInput),
    Release,
    /// `Release`, and the session's state on this device is dropped: its last screen, journal and approvals.
    Forget,
    /// A person shows a flow on the device (decision D229); its reply waits until the teaching ends.
    Teach(crate::wire::TeachParams),
    /// A person lifted the stop (decision D238): the device is told it may take input again.
    Resume,
    BeamRead(crate::wire::BeamReadParams),
    /// One look of `watch-phone` (decision D730).
    Sense(crate::watchphone::SenseParams),
}

impl Call {
    fn name(&self) -> &'static str {
        match self {
            Call::Wait(_) => "wait",
            Call::Act(_) => "action",
            Call::Batch(_) => "batch",
            Call::Snapshot(_) => "snapshot",
            _ => "call",
        }
    }

    /// A call that only watches: nothing of it has reached the device, so it ends when its client goes away (D354).
    fn only_watches(&self) -> bool {
        matches!(self, Call::Wait(_))
    }

    /// Nothing of the call reaches the app: what a session may still ask of a device a ghost watches. A call to
    /// `teach` goes on to say itself why it is refused.
    fn only_reads(&self) -> bool {
        self.only_looks()
            || matches!(
                self,
                Call::Check(_)
                    | Call::Heal(_)
                    | Call::Apps
                    | Call::Logs(_)
                    | Call::Journal(_)
                    | Call::Jumps(_)
                    | Call::Build(_)
                    | Call::Routes(_)
                    | Call::Memory(_)
                    | Call::Storage(_)
                    | Call::Perf
                    | Call::Health
                    | Call::Mark(_)
                    | Call::Teach(_)
            )
            || matches!(self, Call::Network(p) if p.profile.is_none() && !p.clear)
    }

    /// What shows whether a call of this kind that was cut took effect.
    fn shows_what_landed(&self) -> &'static str {
        match self {
            Call::Files(_) => "`files list`",
            Call::App(_) => "`apps`",
            Call::Clipboard(_) => "`clipboard`",
            Call::Setting(_) => "`setting get <key>`",
            Call::Env(_) => "`env`",
            Call::Checkpoint(_) => "`checkpoint list`",
            Call::Record(_) => "`record stop`, which names the file if one is running,",
            _ => "`snapshot`",
        }
    }

    /// Whether the person answered a question for this call.
    fn carries_an_answer(&self) -> bool {
        let approval = match self {
            Call::Act(p) => p.approval,
            Call::Batch(p) => p.approval,
            Call::Files(p) => p.approval,
            _ => None,
        };
        matches!(approval, Some(Approval::Once | Approval::Session))
    }

    /// Running it twice ends the same, whatever of it reached the device the first time (D697).
    fn same_twice(&self) -> bool {
        self.only_looks()
            || matches!(self, Call::Check(_))
            || matches!(self, Call::Act(p) if matches!(p.action, Action::Launch { restart: true, .. }))
    }

    /// Nothing is done to the device, so a tree read may rest on an earlier walk (decision D640).
    fn only_looks(&self) -> bool {
        matches!(
            self,
            Call::Snapshot(_)
                | Call::Screenshot(_)
                | Call::Wait(_)
                | Call::Assert(_)
                | Call::Find(_)
                | Call::Where(_)
                | Call::Sense(_)
        )
    }
}

/// A call that waited this long behind another says so (D354).
const QUEUE_NOTICE: Duration = Duration::from_secs(2);

/// Where an action's time went, in call order: `(phase, ms)`. In microseconds; written into the trace line as milliseconds.
pub type Phases = Vec<(&'static str, u32)>;

/// What each settle of a call was fed, for `--trace-full` (`Actor::settle_probing`).
pub type Settles = Vec<Value>;

/// What a job answers: the result, its timings and its settles.
pub type Answer = (Result<Value, Error>, Phases, Settles);

pub struct Job {
    pub session: String,
    /// The session is command lines, not an MCP server: its hold on the device yields after `TERMINAL_HOLD`.
    pub terminal: bool,
    pub share: bool,
    pub display: DisplayMode,
    pub call: Call,
    /// Where the progress lines of this call go: the connection that sent it.
    pub tell: Option<crate::daemon::progress::Sink>,
    pub hangup: Option<Arc<std::sync::atomic::AtomicBool>>,
    pub reply: oneshot::Sender<Answer>,
    pub queued: Instant,
}

/// Who holds the device, read without waiting for the call the actor is in. Seen 2026-11-20 on an iPhone on
/// Wi-Fi: a reconnect never returned, and `devices`, which asked the actor itself, waited behind it.
#[derive(Clone, Default)]
pub struct Held {
    pub session: Option<String>,
    pub last_call: Option<Instant>,
    /// A call that holds the device is running.
    pub busy: bool,
    pub terminal: bool,
    pub hidden_display: Option<u32>,
    pub device: Option<Arc<dyn Device>>,
    /// The device has a profile of this lane, or one is being made: a daemon that stops has it to remove.
    pub profile: bool,
    /// The screen the last call left its session with, and the screen's size in points, for a page's inspector
    /// (decision D173) and for `why` (D218).
    pub seen: Option<(Arc<Rendered>, Size)>,
}

impl Held {
    /// How long the holder has gone without a call: not at all while one runs (D693).
    pub fn idle(&self) -> Option<Duration> {
        self.last_call.map(|t| match self.busy {
            true => Duration::ZERO,
            false => t.elapsed(),
        })
    }

    /// Whether the holder's lease still keeps other sessions out.
    pub fn live(&self) -> bool {
        !self.terminal || self.idle().is_some_and(|idle| idle < TERMINAL_HOLD)
    }
}

#[derive(Clone)]
pub struct Handle {
    pub jobs: mpsc::Sender<Job>,
    pub held: watch::Receiver<Held>,
    pub why: Arc<super::why::Ring>,
}

#[allow(clippy::too_many_arguments)]
pub fn spawn(
    id: String,
    source: Arc<dyn DeviceSource>,
    home: PathBuf,
    secrets: Arc<Secrets>,
    ledger: Arc<Ledger>,
    scope: Option<Arc<AppScope>>,
    notices: Arc<super::notify::Desk>,
    stops: Arc<super::stop::Stops>,
) -> Handle {
    let (tx, rx) = mpsc::channel(32);
    let (held, seen) = watch::channel(Held::default());
    let why = Arc::<super::why::Ring>::default();
    tokio::spawn(super::why::keep_video(why.clone(), seen.clone()));
    let actor = Actor {
        previous: "call",
        id,
        held,
        source,
        home,
        lease: None,
        busy: false,
        live: None,
        inputs: Arc::default(),
        opened_on: None,
        moved: None,
        kept: None,
        making_profile: false,
        sessions: HashMap::new(),
        base: Instant::now(),
        recent: None,
        during: Vec::new(),
        ready: None,
        typing: None,
        frame_seq: None,
        seen: None,
        frames_missed: false,
        shown_to: None,
        behind_us: None,
        animating: Vec::new(),
        change_seen: false,
        drawn_idle: false,
        drawn_before: false,
        moved_idle_at: None,
        bars_touched: false,
        web_pages_waited: HashSet::new(),
        moving_before: false,
        action_began: None,
        drew: false,
        drawn_ms: None,
        untouched: Vec::new(),
        late_content: false,
        unobserved: None,
        cold_until: None,
        keyboard_seen: false,
        keyboard_since: None,
        aimed_on: None,
        warm: None,
        opened: None,
        started_cold: false,
        awake: None,
        zones: None,
        phases: Vec::new(),
        settles: Vec::new(),
        shown: Mutex::new(None),
        secret_seen: Mutex::new(None),
        claims: Mutex::new(Vec::new()),
        guard_view: None,
        front_seen: Mutex::new(None),
        aimed: None,
        aimed_sent: 0,
        hold_aim: false,
        windows_heard: 0,
        window_heard_at: Vec::new(),
        power_heard: false,
        working_on: None,
        faults_said: Vec::new(),
        asked: Vec::new(),
        owed: None,
        stuck: None,
        once_spent: false,
        guarded_out: false,
        obeying: false,
        crashes_said: Default::default(),
        apps: Arc::default(),
        reshaped: None,
        leaving: None,
        names: Arc::default(),
        recording: None,
        ended_by_release: None,
        secrets,
        ledger,
        settings_store: None,
        dressed_here: false,
        env_checked: false,
        scope,
        notices,
        teaching: None,
        stops,

        why: why.clone(),
    };
    tokio::spawn(actor.run(rx));
    Handle {
        jobs: tx,
        held: seen,
        why,
    }
}

/// A recording in progress: its file, when it began, and how many actions are in its steps file.
struct Taping {
    path: PathBuf,
    began: Instant,
    steps: u32,
}

impl Taping {
    fn steps_path(&self) -> PathBuf {
        let mut name = self.path.clone().into_os_string();
        name.push(".steps.jsonl");
        PathBuf::from(name)
    }

    /// Adds an action that began at `at` to the steps file.
    fn step(&mut self, at: Instant, summary: &str, landed: Option<Point>) {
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

struct Lease {
    session: String,
    last_call: Instant,
    terminal: bool,
    /// Held for a watcher: any other session takes the device at once, and it stays connected.
    viewer: bool,
    /// Held by a person on the live page: no other session takes it, and it does not lapse (decision D172).
    person: bool,
}

/// What a device was last opened over, and what was opened.
struct Opened {
    over: String,
    display: DisplayMode,
    hidden: Option<u32>,
    agent: Option<String>,
}

/// How long a call whose connection was given up on is waited for to fail by itself.
const SEVERED: Duration = Duration::from_secs(2);

struct Live {
    device: Arc<dyn Device>,
    display: DisplayMode,
    frames: Frames,
    events: broadcast::Receiver<DeviceEvent>,
    motion: Option<Arc<phonedriver_core::motion::Tracker>>,
    screen: Size,
    ledger_key: tokio::sync::OnceCell<String>,
}

impl Live {
    fn screen(&self) -> Size {
        self.device.current_screen().unwrap_or(self.screen)
    }
}

/// The device's frames in order. Its channel holds only the newest, so the frames it skipped while the actor awaited
/// something else are taken from `Device::frames_after`, as far as the device still holds them.
struct Frames {
    rx: watch::Receiver<FrameRef>,
    unread: std::collections::VecDeque<FrameRef>,
    newest: u64,
}

impl Frames {
    fn new(rx: watch::Receiver<FrameRef>) -> Frames {
        let newest = rx.borrow().seq;
        Frames {
            rx,
            unread: Default::default(),
            newest,
        }
    }

    /// Takes the newest frame and leaves every frame before it unread, as at the start of an action.
    fn skip(&mut self) -> FrameRef {
        let latest = *self.rx.borrow_and_update();
        self.unread.clear();
        self.newest = self.newest.max(latest.seq);
        latest
    }

    async fn next(&mut self, device: &dyn Device) -> Option<FrameRef> {
        if let Some(f) = self.unread.pop_front() {
            return Some(f);
        }
        self.rx.changed().await.ok()?;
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

struct Read {
    at: Duration,
    heard: u64,
    tree: RawTree,
}

type Inflight = (
    Duration,
    u64,
    std::pin::Pin<Box<dyn std::future::Future<Output = Result<RawTree, Error>> + Send>>,
);

/// A tree read during the settle: the newest one that started after the last significant frame, and whether the one
/// before it (also after that frame) agrees with it.
struct Probe {
    tree: RawTree,
    at: Duration,
    /// How many window events had been heard when the read began (see `aim.rs`).
    heard: u64,
    stable: bool,
    /// The settle ended on the next step's target (`Actor::ready`), so this tree is one of two that agree on it.
    ready: bool,
}

/// A read that found the next step's target: where, when the read began, and how long the tree was.
#[derive(Clone, Copy)]
struct Found {
    bounds: Rect,
    at: Duration,
    nodes: usize,
}

fn probe_of(mut reads: Vec<Read>, last: Duration) -> Option<Probe> {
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

async fn finished(inflight: &mut Option<Inflight>) -> (Duration, u64, Result<RawTree, Error>) {
    let Some((at, heard, read)) = inflight.as_mut() else {
        return pending().await;
    };
    let (at, heard) = (*at, *heard);
    let result = read.as_mut().await;
    *inflight = None;
    (at, heard, result)
}

enum Signal {
    Frame(FrameRef),
    Window,
    Display(Size),
    Power,
    Gone,
    Stopped,
}

/// On a device that does not push its power state, a screen found on and unlocked stays that way for this long
/// unless a window or display event says otherwise: reading the power state costs a round trip on every action.
const AWAKE_REUSE: Duration = Duration::from_secs(1);
/// How long the screen read for a point tap's guard check may serve the next point tap, while no window change or
/// repaint of a quarter of the screen has arrived since.
const GUARD_VIEW_REUSE: Duration = Duration::from_secs(1);

struct Actor {
    id: String,
    previous: &'static str,
    held: watch::Sender<Held>,
    source: Arc<dyn DeviceSource>,
    home: PathBuf,
    lease: Option<Lease>,
    busy: bool,
    live: Option<Live>,
    /// The calls that may change the device and were let through to it, over every connection of this actor.
    inputs: Arc<AtomicU64>,
    /// The connection the device was last opened on, the display it worked on and the hidden display's number.
    opened_on: Option<Opened>,
    /// What the next reply says of a move to another connection (decision D822).
    moved: Option<String>,
    /// The Android user of this lane as last seen: it outlives the lease and the connection, so that the user can
    /// still be removed after either is gone (decision D616).
    kept: Option<profile::Kept>,
    making_profile: bool,
    sessions: HashMap<String, Session>,
    base: Instant,
    /// The latest input that would have delayed a settle, or the moment the device connected: quiet counts from there, so a snapshot of an already quiet screen does not wait.
    recent: Option<(Duration, Input)>,
    /// What the screen did while the last action's input was being delivered (see `watching`), for the settle that
    /// observes that action.
    during: Vec<(Duration, Input)>,
    /// What the step after the one in hand will touch (`ActParams::next`), and whether it was missing from the
    /// screen before this one, so that its showing up is this step's doing.
    ready: Option<(crate::wire::Next, bool)>,
    /// What the `type` in hand has set out to send, until it ends (decision D740).
    typing: Option<typing::Typing>,
    /// The number of the last frame this actor was told of. The frame channel keeps only the newest frame, so a
    /// jump in the numbers means frames went by unseen, and where they drew is not known.
    frame_seq: Option<u64>,
    seen: Option<(Arc<Rendered>, Size)>,
    frames_missed: bool,
    /// The device's clock reading of the newest frame received (`FrameRef::device_us`).
    shown_to: Option<u64>,
    /// How far, by the device's clock, the frames fell short of what the device had presented when the settle's
    /// wait for them ran out (decision D284).
    behind_us: Option<u64>,
    /// Regions that moved by themselves before the action and still did when its settle ended (D153), for the reply.
    animating: Vec<Rect>,
    change_seen: bool,
    /// Whether the screen drew a change while no call was running, since the last action began.
    drawn_idle: bool,
    /// Whether the screen drew a significant change between the last call's end and this action's start.
    drawn_before: bool,
    /// Whether the action that is running touched the system's bars, so what they draw may be its answer (D277).
    bars_touched: bool,
    /// The apps in which a snapshot waited `WEB_PAGE_WAIT` for a web view's text that never came. A page that is one
    /// picture never gets text, so coming back to it would cost the wait each time: it costs it once per app (D283).
    web_pages_waited: HashSet<String>,
    /// When the screen last drew a large change while no call was running.
    moved_idle_at: Option<Duration>,
    /// Whether that came within a quiet window of this action's start (decision D260).
    moving_before: bool,
    /// When the last action began. A frame the device showed before then is not news to anything that reads frames
    /// after it (decision D269).
    action_began: Option<std::time::Instant>,
    /// Whether the last settle saw the screen draw a significant change after its action began.
    drew: bool,
    /// How long after its action began the screen last drew, in the first settle of the call in hand.
    drawn_ms: Option<u32>,
    /// The summaries of the taps in a row, on a Simulator, after which nothing was drawn (D246).
    untouched: Vec<String>,
    /// The next reply is of content that arrived after the first window, and is read once the tree has held still.
    late_content: bool,
    /// When an action was last delivered without waiting for its effects.
    unobserved: Option<Duration>,
    /// Until when the app a launch started may still be too busy to react within the usual first-change window.
    cold_until: Option<Duration>,
    /// A read of this device has listed a software keyboard.
    keyboard_seen: bool,
    /// When the reads began to list the keyboard that is listed now.
    keyboard_since: Option<Instant>,
    /// The screen the last tap was aimed on, for what a tap on a control with a state is checked against (D379).
    aimed_on: Option<Rendered>,
    /// `Some` while a call with standing orders runs; a `launch` or `open` then sets it to whether the app it brought
    /// to the front already had a process, so its first screen is the page it was left on (D176).
    warm: Option<bool>,
    /// The app the last `open` named or the device says took its link.
    opened: Option<AppId>,
    /// The last `launch` or `open` started its app with standing orders in force: its first-run pages may still be
    /// coming, so a `batch` keeps the page rule for its next target (D177).
    started_cold: bool,
    /// When `prepare` last found the screen on and unlocked; cleared by any window or display event.
    awake: Option<Duration>,
    /// The system's gesture areas as the call's first drag or tap read them; each call reads them once (D264).
    zones: Option<Vec<Rect>>,
    /// The screen the guard judges a touch on: the newest fresh read, and when it was made.
    guard_view: Option<(Duration, Rendered)>,
    /// The front window and call banner of the newest tree read, and how many window events had arrived when it began.
    front_seen: Mutex<Option<aim::Seen>>,
    /// The front application window the call in hand was aimed at, from its first read (decision D362).
    aimed: Option<phonedriver_core::taken::Front>,
    /// The touches the call in hand has been cleared to send.
    aimed_sent: u32,
    /// A batch keeps one aim for all its steps, so a step cannot be aimed at an app another took the screen for (D357).
    hold_aim: bool,
    /// Window events heard since the daemon connected to this device.
    windows_heard: u64,
    /// When each window event was heard, in milliseconds since 1970, for the trace of the next touch.
    window_heard_at: Vec<u64>,
    /// The screen's power or lock state changed since the call in hand began.
    power_heard: bool,
    /// The app the action in hand is on, whose ANR ends the wait for its reply.
    working_on: Option<String>,
    /// The pushed faults a reply has held (decision D835).
    faults_said: Vec<Fault>,
    /// The apps the last action asked about: the one in front before it, the one it launched, the one in front after.
    asked: Vec<String>,
    /// What the failed action just run has to say of a crash, for the reply that prints the failure.
    owed: Option<Crashed>,
    /// The app of this call that was declared unanswering: nothing more of its screen is read (decision D834).
    stuck: Option<Crashed>,
    /// The call's `once` has let a held input through, and covers no other (decision D825).
    once_spent: bool,
    /// The guard or an order under `autonomous` let a held input of this call through: the call is not run again.
    guarded_out: bool,
    /// The tap being sent is a standing order's own (decision D952).
    obeying: bool,
    /// The crashes read from the log that a reply has named, by app and process.
    crashes_said: HashSet<(String, u32)>,
    /// The apps this connection's device listed, kept for names it holds exactly (`app_named`). The list read at
    /// connect for the header's app names fills it.
    apps: Arc<std::sync::Mutex<Option<Vec<App>>>>,
    /// When a window changed or a quarter of the screen repainted last: a button's ripple (about 100 by 100 pt) is a
    /// repaint that leaves the tree as it was.
    reshaped: Option<Duration>,
    /// The app a home press on a Simulator leaves, and when the press began: the reply waits for the tree to name
    /// another app (decision D295).
    leaving: Option<(String, Duration)>,
    phases: Phases,
    settles: Settles,
    /// The tree the agent was last shown, to tell whether an action changed anything before a frame says so.
    shown: Mutex<Option<RawTree>>,
    /// When a password, code or card-code field was last on a screen that was read.
    secret_seen: Mutex<Option<Instant>>,
    /// Claims made while a screen was rendered, for the call's trace line (decision D779).
    claims: Mutex<Vec<Value>>,
    names: Arc<Mutex<HashMap<String, String>>>,
    recording: Option<Taping>,
    ended_by_release: Option<Value>,
    secrets: Arc<Secrets>,
    ledger: Arc<Ledger>,
    /// The name of this device's record of changed settings, once a call has needed it; a release reads the
    /// record after the connection is gone.
    settings_store: Option<String>,
    /// Whether this daemon dressed the screen with `demo on`; a dressing it did not make was left by an earlier one.
    dressed_here: bool,
    /// Whether this daemon has looked for a pin that a replay of an earlier daemon left on the device.
    env_checked: bool,
    scope: Option<Arc<AppScope>>,
    notices: Arc<super::notify::Desk>,
    teaching: Option<teach::Teaching>,
    stops: Arc<super::stop::Stops>,

    why: Arc<super::why::Ring>,
}

macro_rules! own_app_hint {
    () => {
        ". For your own app under test, list its package in PHONEDRIVER_APPS_UNDER_TEST in the environment the daemon starts with (run `phonedriver daemon stop` first if it is running)"
    };
}

mod act;
mod aim;
mod approval;
mod appsight;
mod assert;
mod beam;
mod checkpoint;
pub mod demo;
pub mod env;
mod faults;
mod ghost;
mod jumps;
mod layout;
mod linked;
mod look;
mod observe;
mod ops;
mod orders;
mod perf;
mod person;
pub mod pick;
mod press;
mod profile;
mod report;
mod sense;
mod sensor;
pub mod set;
mod sight;
mod teach;
mod typing;
mod wait;
pub(crate) use wait::waited_before;

async fn next_signal(live: &mut Option<Live>) -> Signal {
    let Some(l) = live else {
        return pending().await;
    };
    tokio::select! {
        f = l.frames.next(&*l.device) => match f {
            Some(f) => Signal::Frame(f),
            None => pending().await,
        },
        e = l.events.recv() => match e {
            Ok(DeviceEvent::WindowChanged { .. }) | Err(broadcast::error::RecvError::Lagged(_)) => Signal::Window,
            Ok(DeviceEvent::DisplayChanged { screen, .. }) => Signal::Display(screen),
            Ok(DeviceEvent::Gone | DeviceEvent::DensityChanged) => Signal::Gone,
            Ok(DeviceEvent::Locked(_)) => Signal::Power,
            Ok(DeviceEvent::Stopped { .. }) => Signal::Stopped,
            Err(broadcast::error::RecvError::Closed) => pending().await,
        },
    }
}

/// True when the screen the session now holds gives an agent nothing to act on: a hollow tree, and no text read
/// from its pixels either (a game, a canvas, or a host with no text recognition).
/// A snapshot of a screen that is off has no picture to fall back on (decision D580).
const DARK_SCREEN: &str = "hint: the screen is off, so there is nothing to list; any action wakes it first, such as `press home`";
/// Android 8 goes on listing the app's elements once the screen is off (decision D888).
const LISTED_IN_THE_DARK: &str =
    "hint: the screen is off; any action wakes it first, such as `press home`";

fn nothing_to_act_on(s: &Session) -> bool {
    s.last.as_ref().is_some_and(|last| {
        let outside = last
            .header
            .app
            .as_ref()
            .is_some_and(|a| a.name.as_deref() == Some(phonedriver_core::scope::OUTSIDE_NAME));
        !outside && tree_is_hollow(last) && !last.elements.iter().any(|e| e.source == Source::Ocr)
    })
}

fn zero() -> Rect {
    Rect {
        x: 0.0,
        y: 0.0,
        w: 0.0,
        h: 0.0,
    }
}

impl Actor {
    async fn run(mut self, mut rx: mpsc::Receiver<Job>) {
        let mut stops = self.stops.changes();
        let mut tending = None;
        loop {
            match (self.lease.is_some(), &tending) {
                (true, None) => {
                    let (source, id) = (self.source.clone(), self.id.clone());
                    let mut task = tokio::task::JoinSet::new();
                    task.spawn(async move { source.tend(&id).await });
                    tending = Some(task);
                }
                (false, Some(_)) => tending = None,
                _ => {}
            }
            let expiry = self
                .lease
                .as_ref()
                .filter(|l| !l.person && self.teaching.is_none())
                .map(|l| l.last_call + LEASE_TTL);
            tokio::select! {
                job = rx.recv() => {
                    let Some(job) = job else { break };
                    let teaches = matches!(&job.call, Call::Teach(p) if !p.stop);
                    let tell = job.tell.clone();
                    let name = job.call.name();
                    let watches = job.call.only_watches();
                    let waited = job.queued.elapsed();
                    let behind = self.previous;
                    let mut reply = job.reply;
                    let work = crate::daemon::progress::hung_up_by(job.hangup, crate::daemon::progress::told(job.tell, async {
                        if waited >= QUEUE_NOTICE {
                            crate::daemon::progress::say(format!(
                                "this {name} waited {:.1} s for the {behind} before it on this device to end",
                                waited.as_secs_f32()
                            ));
                        }
                        self.handle(job.session, job.terminal, job.share, job.display, job.call).await
                    }));
                    let result = if watches {
                        tokio::select! {
                            result = work => result,
                            () = reply.closed() => Err(Error::Refused {
                                detail: "the client went away, so the wait ended".into(),
                            }),
                        }
                    } else {
                        work.await
                    };
                    self.previous = name;
                    let result = match result {
                        Ok(mut done) if waited >= QUEUE_NOTICE => {
                            if let Value::Object(fields) = &mut done {
                                fields.insert("waited_ms".into(), Value::from(waited.as_millis() as u64));
                                fields.insert("waited_for".into(), Value::from(behind));
                            }
                            if let Some(Value::String(summary)) = done.get_mut("summary") {
                                summary.push_str(&format!(
                                    " · waited {:.1} s for the {behind} before it on this device",
                                    waited.as_secs_f32()
                                ));
                            }
                            Ok(done)
                        }
                        other => other,
                    };
                    let phases = std::mem::take(&mut self.phases);
                    let claims = std::mem::take(&mut *self.claims.lock().unwrap_or_else(|e| e.into_inner()));
                    self.settles.extend(claims);
                    if let Ok(device) = self.device() {
                        let remarks = device.take_remarks();
                        self.settles.extend(remarks.into_iter().map(|r| json!({"remark": r})));
                    }
                    let settles = std::mem::take(&mut self.settles);
                    match self.teaching.as_mut().filter(|t| teaches && result.is_ok() && t.reply.is_none()) {
                        Some(t) => {
                            t.reply = Some(reply);
                            t.tell = tell;
                        }
                        None => {
                            let _ = reply.send((result, phases, settles));
                        }
                    }
                }
                () = async {
                    match expiry {
                        Some(t) => tokio::time::sleep_until(t).await,
                        None => pending().await,
                    }
                } => self.drop_lease(),
                sig = next_signal(&mut self.live) => {
                    let at = self.now();
                    let input = self.absorb(sig, at);
                    let (significant, large) = match input {
                        Some(Input::WindowChanged) => (true, true),
                        Some(Input::Frame { changed_area_pt2, .. }) => (
                            changed_area_pt2 > Config::action().first_change_area,
                            changed_area_pt2 > Config::action().significant_area,
                        ),
                        None => (false, false),
                    };
                    if large {
                        self.moved_idle_at = Some(at);
                    }
                    if significant {
                        self.drawn_idle = true;
                        self.teach_saw_change().await;
                    }
                    self.follow().await;
                }
                event = teach::next(&mut self.teaching) => self.teach_event(event).await,
                Ok(()) = stops.changed() => {}
            }
            self.note_who_holds_the_profile();
            if self.stops.get(&self.id).is_some() {
                self.lease = None;
            }
            self.publish();
        }
    }

    fn motion(&self) -> Option<&Arc<phonedriver_core::motion::Tracker>> {
        self.live.as_ref()?.motion.as_ref()
    }

    /// Reads frames whole again: a window changed, the screen turned or the call ended (D153).
    fn release_motion(&self) {
        if let Some(m) = self.motion() {
            m.release();
        }
    }

    fn publish(&self) {
        self.held.send_replace(Held {
            session: self.lease.as_ref().map(|l| l.session.clone()),
            last_call: self.lease.as_ref().map(|l| l.last_call),
            busy: self.busy,
            terminal: self.lease.as_ref().is_some_and(|l| l.terminal),
            hidden_display: self.live.as_ref().and_then(|l| l.device.hidden_display()),
            device: self.live.as_ref().map(|l| l.device.clone()),
            profile: self.kept.is_some() || self.making_profile,
            seen: self.seen.clone(),
        });
    }

    fn shown(&self) -> Option<RawTree> {
        self.shown.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn now(&self) -> Duration {
        self.base.elapsed()
    }

    fn lap(&mut self, phase: &'static str, since: Instant) {
        self.phases
            .push((phase, since.elapsed().as_micros() as u32));
    }

    fn drop_lease(&mut self) {
        self.forget_the_agent();
        self.lease = None;
        self.live = None;
        self.unobserved = None;
        self.cold_until = None;
        self.awake = None;
        self.guard_view = None;
        self.forget_apps();
    }

    /// The settle parameters for a call that only observes. Right after an action that was sent without settling, the
    /// effect may not have shown yet (a frame takes 100 to 300 ms to arrive), so quiet right now proves nothing:
    /// wait for the first change from the action's own start.
    fn observe(&mut self, mut cfg: Config, expect_change_ms: Option<u64>) -> (Config, Duration) {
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

    fn absorb(&mut self, sig: Signal, at: Duration) -> Option<Input> {
        let input = match sig {
            Signal::Frame(f) => {
                if self
                    .frame_seq
                    .is_none_or(|seen| f.seq > seen.saturating_add(1))
                {
                    self.frames_missed = true;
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
            Signal::Window => {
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

    fn acquire(&mut self, session: &str, terminal: bool, share: bool) -> Result<(), Error> {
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

    async fn ensure_live(&mut self, display: DisplayMode) -> Result<(), Error> {
        self.open_live(display, false).await
    }

    /// `again`: the device was open and its connection went, so only the same running device is taken.
    async fn open_live(&mut self, display: DisplayMode, again: bool) -> Result<(), Error> {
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
        let device: Arc<dyn Device> = Arc::new(super::stop::Stoppable::new(
            device,
            self.stops.clone(),
            &self.id,
            self.inputs.clone(),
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
    fn note_the_connection(&mut self, now: Opened) {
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
        }
        self.opened_on = Some(now);
    }

    /// A call is about to close or restart the agent, so another one afterwards is no news.
    fn forget_the_agent(&mut self) {
        if let Some(opened) = &mut self.opened_on {
            (opened.agent, opened.hidden) = (None, None);
        }
    }

    fn agent(&self) -> Option<String> {
        self.live.as_ref().and_then(|l| l.device.agent())
    }

    /// Opens a held device again over another of its connections as soon as one is lost, inside the time its agent
    /// keeps its screens (decisions D820, D821).
    async fn follow(&mut self) {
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

    async fn reopen(&mut self, display: DisplayMode) -> Result<(), Error> {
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
    async fn lost_its_connection(&self, e: &Error) -> bool {
        super::dropped(e)
            || (matches!(e, Error::Transport { .. }) && self.source.is_gone(&self.id).await)
    }

    /// `dispatch`, giving up the connection if it stops answering while the call waits on it (decision D823).
    async fn watched(&mut self, s: &mut Session, call: Call) -> Result<Value, Error> {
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

    /// One more run of a call whose connection went, over whichever of the device's connections answers: when
    /// nothing of it can have reached the device, or running it twice ends the same (decision D821).
    async fn carry(
        &mut self,
        s: &mut Session,
        call: Call,
        display: DisplayMode,
    ) -> Result<Value, Error> {
        let look = call.shows_what_landed();
        let pushes = matches!(&call, Call::Files(p) if p.push.is_some());
        let spare = self.source.can_move(&self.id).await.then(|| call.clone());
        let began = tokio::time::Instant::now();
        let sent = self.inputs.load(Ordering::SeqCst);
        let result = self.watched(s, call).await;
        let (Err(e), Some(again)) = (&result, spare) else {
            let copying = pushes && self.inputs.load(Ordering::SeqCst) != sent;
            return match result {
                Err(e @ (Error::Transport { .. } | Error::DeviceGone { .. })) if copying => {
                    if super::dropped(&e) {
                        self.live = None;
                    }
                    Err(Error::Interrupted {
                        detail: format!(
                            "the connection was lost while this file was being copied ({e}). It may or may not be on the device: {look} before repeating it"
                        ),
                    })
                }
                other => other,
            };
        };
        // An `interrupted` call left no connection, or one opened since the drop, which dropping would end.
        let interrupted = matches!(e, Error::Interrupted { .. });
        if !interrupted && !self.lost_its_connection(e).await {
            return result;
        }
        let unsent = self.inputs.load(Ordering::SeqCst) == sent;
        if !interrupted {
            self.live = None;
        }
        if unsent || (again.same_twice() && !self.guarded_out) {
            if unsent {
                (self.once_spent, self.guarded_out) = (false, false);
            }
            self.reopen(display).await?;
            let mut again = again;
            let earlier = again.resume_wait(began.elapsed());
            let result = self.watched(s, again).await;
            return result.map_err(|e| waited_before(earlier, e));
        }
        self.follow().await;
        if self.live.is_none() {
            return result;
        }
        let since = self
            .moved
            .take()
            .unwrap_or_else(|| "the connection was lost and opened again".into());
        Err(Error::Interrupted {
            detail: match e {
                Error::Interrupted { detail } => format!("{detail}; {since}"),
                _ => format!(
                    "{since} while this call was being carried out ({e}). What it sent may or may not have landed: {look} before repeating it"
                ),
            },
        })
    }

    async fn handle(
        &mut self,
        session: String,
        terminal: bool,
        share: bool,
        display: DisplayMode,
        call: Call,
    ) -> Result<Value, Error> {
        self.stuck = None;
        (self.once_spent, self.guarded_out) = (false, false);
        if matches!(call, Call::ProfileEnd) {
            let mut reply = json!({});
            self.end_profile(&mut reply).await;
            return Ok(reply);
        }
        if let Ok(device) = self.device() {
            device.call_begins(call.only_looks());
        }
        if matches!(call, Call::Release | Call::Forget) {
            let mut left = self.settings_left().await;
            let holds = self.lease.as_ref().is_some_and(|l| l.session == session);
            if holds {
                if let Some(ended) = self.end_recording_for_release().await
                    && matches!(call, Call::Release)
                {
                    left["recording_ended"] = ended;
                }
                self.end_profile(&mut left).await;
                self.drop_lease();
            } else if self.lease.is_none() && self.kept_for(&session) {
                self.end_profile(&mut left).await;
            }
            if matches!(call, Call::Forget) {
                self.sessions.remove(&session);
                return Ok(json!({}));
            }
            return Ok(left);
        }
        if let Call::Teach(p) = &call
            && p.stop
        {
            return self.teach_stop(p).await;
        }
        if matches!(call, Call::Resume) {
            if let Some(device) = self.live.as_ref().map(|l| l.device.clone()) {
                device.resume().await?;
            }
            return Ok(json!({}));
        }
        if let Call::Sense(p) = &call {
            return self.sense(p.clone()).await;
        }
        if matches!(call, Call::Attach) {
            if self.lease.is_none() {
                self.lease = Some(Lease {
                    session: session.clone(),
                    last_call: Instant::now(),
                    terminal: true,
                    viewer: true,
                    person: false,
                });
            } else if let Some(l) = self.lease.as_mut().filter(|l| l.session == session) {
                l.last_call = Instant::now();
            }
            if self.lease.as_ref().is_some_and(|l| l.session == session) {
                self.ensure_live(display).await?;
            }
            self.publish();
            return Ok(json!({"connected": self.live.is_some()}));
        }
        match call {
            Call::Take => {
                self.lease = Some(Lease {
                    session,
                    last_call: Instant::now(),
                    terminal: false,
                    viewer: false,
                    person: true,
                });
                self.publish();
                self.ensure_live(DisplayMode::Main).await?;
                self.publish();
                return Ok(json!({"taken": true}));
            }
            Call::HandBack => {
                let held = self
                    .lease
                    .as_ref()
                    .is_some_and(|l| l.person && l.session == session);
                if held {
                    self.lease = None;
                }
                for (name, s) in &mut self.sessions {
                    if *name != session {
                        s.set_last(None);
                        s.handed_back = true;
                    }
                }
                self.publish();
                if held {
                    self.remember_what_the_person_typed().await?;
                }
                return Ok(json!({}));
            }
            Call::Person(input) => {
                if !self
                    .lease
                    .as_ref()
                    .is_some_and(|l| l.person && l.session == session)
                {
                    return Err(Error::Refused {
                        detail: "this page has not taken the phone over".into(),
                    });
                }
                self.ensure_live(DisplayMode::Main).await?;
                if self.teaching.is_some() {
                    self.teach_person(&input).await;
                }
                let sent = self.person(input).await.map(|()| json!({}));
                self.watch_read_out().await;
                return sent;
            }
            _ => {}
        }
        if let Some(watching) = self.teaching.as_ref().filter(|t| t.ghost.is_some())
            && !call.only_reads()
        {
            return Err(Error::Refused {
                detail: format!(
                    "a ghost is watching this device (session {}), so nothing but reading is done to it: `phonedriver ghost --stop` ends the watching",
                    watching.session
                ),
            });
        }
        let taken_for_a_profile = self.lease.is_none()
            && self.live.is_none()
            && matches!(&call, Call::Profile(p) if matches!(p.action, crate::wire::ProfileAction::New));
        self.acquire(&session, terminal, share)?;
        self.busy = true;
        self.publish();
        let t = Instant::now();
        let live = self.ensure_live(display).await;
        self.lap("connect", t);
        if let Err(e) = live {
            self.busy = false;
            if self.lease.as_ref().is_some_and(|l| l.session == session) {
                self.lease = None;
            }
            self.publish();
            return Err(e);
        }
        let look = call.shows_what_landed();
        let mut s = self.sessions.remove(&session).unwrap_or_default();
        let result = if let Call::Teach(p) = &call {
            self.teach_start(&mut s, &session, p).await
        } else if std::mem::take(&mut s.handed_back) && acts(&call) {
            self.after_hand_back(&mut s).await
        } else {
            self.carry(&mut s, call, display).await
        };
        if matches!(result, Err(Error::NeedsApproval { .. })) {
            s.asked_of = Some(self.agent());
        }
        let result = result.map(|mut done| {
            if let (Some(moved), Value::Object(fields)) = (self.moved.take(), &mut done) {
                if let Some(Value::String(summary)) = fields.get_mut("summary") {
                    summary.push_str(&format!(" · {moved}"));
                }
                fields.insert("moved".into(), Value::from(moved));
            }
            done
        });
        self.release_motion();
        for step in s.journal.fresh() {
            self.why.step(step);
        }
        if let Some(last) = &s.last {
            let fresh = !self
                .seen
                .as_ref()
                .is_some_and(|(seen, _)| seen.elements == last.elements);
            if fresh {
                self.seen = Some((Arc::new(last.clone()), self.screen_size()));
            }
        }
        // A session is idle from when its call ends: a 35 s `wait` had left the device to be taken at once (D693).
        self.busy = false;
        if taken_for_a_profile && result.is_err() {
            self.drop_lease();
        }
        if let Some(l) = self
            .lease
            .as_mut()
            .filter(|l| l.session == session || share)
        {
            l.last_call = Instant::now();
        }
        self.publish();
        self.sessions.insert(session, s);
        if result.as_ref().is_err_and(super::dropped) {
            self.live = None;
            self.follow().await;
        }
        match result {
            Err(e) if self.guarded_out && super::dropped(&e) => Err(Error::Interrupted {
                detail: format!(
                    "the connection to {} dropped after the guard let an input of this call through ({e}): it may or may not have landed, and nothing of the call is run again; {look} to see",
                    self.id
                ),
            }),
            other => other,
        }
    }

    /// Whether the device tells when its screen or lock changes (Android's agent does), so a screen once found
    /// awake stays so until it says otherwise.
    fn power_is_pushed(&self) -> bool {
        self.live.as_ref().is_some_and(|l| {
            l.device
                .info()
                .capabilities
                .contains(Capabilities::POWER_EVENTS)
        })
    }

    fn device(&self) -> Result<Arc<dyn Device>, Error> {
        self.live
            .as_ref()
            .map(|l| l.device.clone())
            .ok_or_else(|| Error::DeviceGone {
                id: self.id.clone(),
            })
    }

    /// The app `query` names. Every launch listed every installed app (`pm` and each app's label on Android) to find
    /// one it had found before, so the list is kept for the connection; a query the kept list does not hold by exact
    /// id or name is listed again, so an app installed since is found and never mistaken for a kept one.
    async fn app_named(&mut self, device: &dyn Device, query: &str) -> Result<App, Error> {
        let known = self
            .apps
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_deref()
            .and_then(|kept| find_app(kept, query).ok().cloned())
            .filter(|found| found.id.0 == query || found.name.eq_ignore_ascii_case(query));
        if let Some(found) = known {
            return Ok(found);
        }
        let listed = device.apps().await?;
        let found = self.find_app(&listed, query)?.clone();
        *self.apps.lock().unwrap_or_else(|e| e.into_inner()) = Some(listed);
        Ok(found)
    }

    fn forget_apps(&self) {
        *self.apps.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    fn find_app<'a>(&self, installed: &'a [App], query: &str) -> Result<&'a App, Error> {
        find_app(installed, query).map_err(|e| match (&self.scope, e) {
            (Some(scope), Error::NoApp { query, .. }) => Error::Refused {
                detail: format!(
                    "no app named \"{query}\" is in the app scope ({}): phonedriver lists, launches and changes only those apps. Name one of them; the scope is the person's setting (PHONEDRIVER_APP_SCOPE)",
                    scope.list()
                ),
            },
            (_, e) => e,
        })
    }

    fn live_tree(&self) -> bool {
        self.device()
            .is_ok_and(|d| d.info().capabilities.contains(Capabilities::LIVE_TREE))
    }

    fn need(&self, cap: Capabilities, op: Op, reason: &'static str) -> Result<(), Error> {
        let device = self.device()?;
        if device.info().capabilities.contains(cap) {
            Ok(())
        } else {
            Err(Error::Unsupported { op, reason })
        }
    }

    /// The build of the app a launch names. A launch takes a name as readily as an id, and a device reads a build
    /// by id. Observed on the API 37 emulator: asked for `Settings`, `dumpsys package Settings` printed the version
    /// lines of three other packages, and `phonedriver testbed` was no package name at all, so its saved run kept
    /// no build and its replay checked none.
    async fn build_of(&mut self, app: &str) -> Result<Option<String>, Error> {
        Ok(self.built(app).await?.1)
    }

    /// The app a launch names, and its build.
    async fn built(&mut self, app: &str) -> Result<(App, Option<String>), Error> {
        let device = self.device()?;
        let found = self.app_named(&*device, app).await?;
        let build = device.app_build(&found.id).await?;
        Ok((found, build))
    }

    /// Steps about to be saved, each launch with the build of the app it launches, read once per app. A replay
    /// refuses another build: the steps were saved on that one's screens.
    async fn with_builds(&mut self, mut journal: Value) -> Value {
        let mut builds: HashMap<String, Option<String>> = HashMap::new();
        let Some(steps) = journal["steps"].as_array_mut() else {
            return journal;
        };
        for step in steps {
            let action = &step["params"]["action"];
            let Some(app) = action["app"]
                .as_str()
                .filter(|_| action["kind"] == "launch")
            else {
                continue;
            };
            let app = app.to_string();
            if !builds.contains_key(&app) {
                let build = self.build_of(&app).await.ok().flatten();
                builds.insert(app.clone(), build);
            }
            if let Some(build) = &builds[&app] {
                step["build"] = json!(build);
            }
        }
        journal
    }

    /// `reply` with a `net` line for each request since `began` that explains the outcome, or for each one with
    /// `all` (decision D214).
    async fn with_requests(
        &self,
        s: &Session,
        mut reply: Value,
        began: Instant,
        all: bool,
    ) -> Value {
        let Some(log) = self.device().ok().and_then(|d| d.requests()) else {
            return reply;
        };
        log.settled(began).await;
        let instead = self.paths_hidden(s).then_some(PATH_LEFT_OUT);
        let mut lines = requests::lines(&log.since(began), all, instead, Instant::now());
        if !lines.is_empty() {
            lines.extend(instead.map(|_| PATHS_NOTE.to_string()));
            reply["net"] = json!(lines);
        }
        reply
    }

    /// Whether a password, code or card-code field was on screen in this session: what a person types there is never
    /// read, so it cannot be masked in a request's path (decisions D651, D775).
    fn paths_hidden(&self, s: &Session) -> bool {
        let seen = *self.secret_seen.lock().unwrap_or_else(|e| e.into_inner());
        seen.is_some_and(|at| s.opened.is_none_or(|opened| at >= opened))
    }

    fn shown_screen_off(&self) -> bool {
        let shown = self.shown.lock().unwrap_or_else(|e| e.into_inner());
        shown.as_ref().is_some_and(|tree| tree.screen_off)
    }

    async fn dispatch(&mut self, s: &mut Session, call: Call) -> Result<Value, Error> {
        s.opened.get_or_insert_with(Instant::now);
        if !self.env_checked && !matches!(call, Call::Env(_)) && self.device().is_ok() {
            self.env_checked = self.env_recover().await.is_ok();
        }
        let value = match call {
            Call::Snapshot(p) => {
                let mut seen = self.snapshot(s, p).await?;
                seen.empty = nothing_to_act_on(s);
                if seen.empty && self.device()?.screen_state().await.is_ok_and(|s| !s.on) {
                    seen.empty = false;
                    seen.text.push('\n');
                    seen.text.push_str(DARK_SCREEN);
                } else if self.shown_screen_off() {
                    seen.text.push('\n');
                    seen.text.push_str(LISTED_IN_THE_DARK);
                }
                to_value(seen)
            }
            Call::Screenshot(p) => to_value(self.screenshot(s, p).await?),
            Call::Act(p) => {
                let (began, all) = (Instant::now(), every_request(&p.expect));
                let asks_drawn = p.drawn;
                self.drawn_ms = None;
                let perf = self
                    .perf_begin(asks_perf(&p.expect), Some(&p.action))
                    .await?;
                let mut done = match self.act(s, p).await {
                    Ok(done) => {
                        if let Some(c) = &done.crashed {
                            self.said(c, began);
                        }
                        done
                    }
                    Err(e) => {
                        if let Some(c) = self.owed.take() {
                            self.said(&c, began);
                            self.settles.push(json!({"fault": c}));
                        }
                        return Err(self.with_screen(s, e).await);
                    }
                };
                done.observation.empty = nothing_to_act_on(s);
                let mut reply = self.with_requests(s, to_value(done), began, all).await;
                if let Some(ms) = self.drawn_ms.filter(|_| asks_drawn) {
                    reply["drawn_ms"] = json!(ms);
                }
                self.perf_end(s, perf, reply).await
            }
            Call::Wait(p) => {
                let began = Instant::now();
                self.owed = None;
                let mut done = match self.wait(s, p).await {
                    Ok(done) => {
                        if let Some(c) = &done.crashed {
                            self.said(c, began);
                        }
                        done
                    }
                    Err(e) => {
                        if let Some(c) = self.owed.take() {
                            self.said(&c, began);
                            self.settles.push(json!({"fault": c}));
                        }
                        return Err(e);
                    }
                };
                done.observation.empty = nothing_to_act_on(s);
                to_value(done)
            }
            Call::Check(p) => {
                let (mut done, read) = match self.check(s, p).await {
                    Ok(done) => done,
                    Err(e) => return Err(self.with_screen(s, e).await),
                };
                done.observation.empty = nothing_to_act_on(s);
                let mut reply = to_value(done);
                reply["reading"] = read;
                reply
            }
            Call::Assert(p) => {
                let (done, extra) = self.assert_result(s, p).await?;
                let mut reply = to_value(done);
                if let (Some(reply), Some(extra)) = (reply.as_object_mut(), extra.as_object()) {
                    reply.extend(extra.clone());
                }
                reply
            }
            Call::Heal(p) => {
                let id = self.device()?.info().id.to_string();
                if id.starts_with("ios:") {
                    return Err(Error::Refused {
                        detail: "`replay --heal` is proven on an Android emulator and the iOS Simulator and not yet on an iPhone or iPad, so it does not run there; replay without --heal".into(),
                    });
                }
                let now = self.fresh(s).await?;
                match super::heal::judge(s, &now, &p.target, &p.near) {
                    super::heal::Verdict::Same => json!({"status": "same"}),
                    super::heal::Verdict::Refused(detail) => {
                        return Err(Error::Refused { detail });
                    }
                    super::heal::Verdict::Healed { index, why } => {
                        let (r, near) = (
                            now.elements[index].r#ref,
                            super::heal::evidence(&now, index),
                        );
                        s.set_last(Some(now));
                        json!({"status": "healed", "ref": r, "target": journal::kept_ref(r, s), "near": near, "why": why})
                    }
                }
            }
            Call::Batch(p) => {
                let (began, all) = (Instant::now(), every_request(&p.expect));
                let perf = self.perf_begin(asks_perf(&p.expect), None).await?;
                let mut done = self.batch(s, p).await?;
                done.observation.empty = nothing_to_act_on(s);
                let reply = self.with_requests(s, to_value(done), began, all).await;
                self.perf_end(s, perf, reply).await
            }
            Call::Find(p) => {
                let now = self.fresh(s).await?;
                to_value(s.find(&now, &p.text, p.role))
            }
            Call::Where(p) => Box::pin(self.made_where(s, p)).await?,
            Call::Checkpoint(p) => self.checkpoint(s, p).await?,
            Call::Apps => {
                self.need(Capabilities::APPS, Op::Apps, "this device cannot list apps")?;
                to_value(self.device()?.apps().await?)
            }
            Call::Profile(p) => self.profile(p).await?,
            Call::App(p) => {
                let step = journal::call(
                    "app",
                    json!({"action": p.action, "app": p.app, "path": p.given.as_ref().or(p.path.as_ref()), "permissions": p.permissions}),
                );
                let done = self.app(s, p).await?;
                s.journal.push(step);
                done
            }
            Call::Clipboard(p) => {
                self.need(
                    Capabilities::CLIPBOARD,
                    Op::Clipboard,
                    "this device has no clipboard access",
                )?;
                let device = self.device()?;
                match p.set {
                    Some(text) => {
                        device.clipboard(ClipboardOp::Set(text)).await?;
                        json!({})
                    }
                    None => json!({"text": device.clipboard(ClipboardOp::Get).await?}),
                }
            }
            Call::Shell(p) => {
                let (command, secret) = (p.command.clone(), p.secret);
                let done = self.shell(s, p).await?;
                let step = if secret {
                    journal::manual("a shell command was run here with `--secret`; run it again")
                } else {
                    let mut step = journal::call("shell", json!({"command": command}));
                    if done.exit != 0 {
                        step["expect_exit"] = json!(done.exit);
                    }
                    step
                };
                s.journal.push(step);
                to_value(done)
            }
            Call::Setting(p) => {
                let mut params = json!({});
                for (name, value) in [
                    ("key", json!(p.key)),
                    ("value", json!(p.value)),
                    ("values", json!(p.values)),
                ] {
                    if !value.is_null() {
                        params[name] = value;
                    }
                }
                if p.force {
                    params["force"] = json!(true);
                }
                if let Some(keys) = &p.restore {
                    params["restore"] = json!(keys);
                }
                let writes = p.value.is_some() || p.values.is_some();
                let done = self.setting(s, p).await?;
                let restored = done["restored"]
                    .as_array()
                    .is_some_and(|all| all.iter().any(|l| l["state"] == "restored"));
                if writes || restored {
                    s.journal.push(journal::call("setting", params));
                }
                done
            }
            Call::Journal(p) => match p.drop {
                Some(n) => {
                    s.journal.drop_first(n);
                    json!({})
                }
                None if p.keep => self.with_builds(s.journal.peek()).await,
                None => self.with_builds(s.journal.take()).await,
            },
            Call::Jumps(p) => {
                let device = self.device()?;
                let app = self.app_named(&*device, &p.app).await?;
                let line = match device.shortcuts(&app.id).await {
                    Ok(all) => all.and_then(jumps::line),
                    Err(e) => {
                        eprintln!("the shortcuts of {} were not read: {e}", app.id.0);
                        None
                    }
                };
                json!({"line": line})
            }
            Call::Build(p) => {
                let (app, build) = self.built(&p.app).await?;
                json!({"build": build, "app": app.id, "name": app.name})
            }
            Call::Logs(p) => self.logs(s, p).await?,
            Call::Network(p) => self.network_call(s, p).await?,
            Call::Posture(p) => self.posture(s, p).await?,
            Call::Listen(p) => self.listen(p).await?,
            Call::Camera(p) => self.camera(s, p).await?,
            Call::BeamRead(p) => Box::pin(self.beam_read(s, p)).await?,
            Call::Location(p) => self.location(s, p).await?,
            Call::Perf => self.perf_summary(s).await?,
            Call::Memory(p) => {
                let (app, _) = self.built(&p.app).await?;
                json!({"kb": self.device()?.memory_kb(&app.id).await?, "app": app.id})
            }
            Call::Storage(p) => self.storage(s, p).await?,
            Call::Drain(p) => self.drain(s, p).await?,
            Call::Routes(p) => self.routes(s, p).await?,
            Call::Notifications(p) => self.notifications(p).await?,
            Call::Files(p) => {
                let unsaved = p.unsaved;
                let done = self.files(s, p).await?;
                if let Some(name) = done["pushed"].as_str().filter(|_| !unsaved) {
                    s.journal.push(journal::call(
                        "files",
                        json!({"push": name, "to": done["to"]}),
                    ));
                }
                done
            }
            Call::Page(p) => self.page(p).await?,
            Call::Record(p) => self.record(p).await?,
            Call::Demo(p) => Box::pin(self.demo(p)).await?,
            Call::Env(p) => Box::pin(self.env(p)).await?,
            Call::Mark(p) => {
                crate::storeshots::shot_name(&p.name)
                    .map_err(|detail| Error::Refused { detail })?;
                s.journal
                    .push(journal::call("shot", json!({"name": p.name})));
                json!({"name": p.name})
            }
            Call::Health => self.health().await?,
            Call::Release
            | Call::Forget
            | Call::ProfileEnd
            | Call::Attach
            | Call::Take
            | Call::Resume
            | Call::HandBack
            | Call::Person(_)
            | Call::Teach(_)
            | Call::Sense(_) => json!({}),
        };
        Ok(value)
    }
}

/// The calls that do something to the device, which after a hand-back must not run against a screen that is gone.
fn acts(call: &Call) -> bool {
    matches!(
        call,
        Call::Act(_)
            | Call::Batch(_)
            | Call::App(_)
            | Call::Profile(_)
            | Call::Clipboard(_)
            | Call::Shell(_)
            | Call::Setting(_)
            | Call::Page(_)
            | Call::Files(_)
            | Call::Checkpoint(_)
            | Call::Camera(_)
            | Call::BeamRead(_)
            | Call::Location(_)
            | Call::Posture(_)
            | Call::Listen(_)
    )
}

/// A reply that only takes lines away is a window caught while it opens: the old screen is gone and the new one is
/// not in the tree yet.
fn only_lost_lines(s: &Session, now: &Rendered) -> bool {
    matches!(
        s.last.as_ref().map(|prev| diff(prev, now)),
        Some(DiffOrFull::Diff(changes))
            if !changes.is_empty() && changes.iter().all(|c| matches!(c, Change::Removed(_)))
    )
}

/// What a reply says about `now`: the changes since the screen the session last saw, or the whole screen when it saw
/// none or this one is another screen.
fn answer(s: &mut Session, now: &Rendered) -> (Kind, String) {
    match s.diff_for_reply(now) {
        Some(DiffOrFull::Diff(changes)) => (Kind::Diff, DiffOrFull::Diff(changes).text(now)),
        _ => (
            Kind::Full,
            now.text(&Filters::default()).unwrap_or_default(),
        ),
    }
}

/// A screen with at most two elements besides the keyboard: it is rarely the whole of a screen an app opens. A web
/// page can be that short (one line of text), so a screen with a web view is never called bare.
fn bare(now: &Rendered) -> bool {
    let web = now.elements.iter().any(|e| e.role == Role::WebView);
    let shown = now
        .elements
        .iter()
        .filter(|e| e.role != Role::Keyboard)
        .count();
    !web && shown <= 2
}

/// `field` is a search field and fewer other elements have changed since `prev` than its results bring: they are not
/// in yet. A field that held no text gains its clear button with the text, so one change is not the answer there; one
/// that held a search had the button already (decision D946).
fn search_unanswered(prev: Option<&Rendered>, now: &Rendered, field: Ref) -> bool {
    let Some(e) = now.index_of(field).map(|i| &now.elements[i]) else {
        return false;
    };
    let named = |s: &Option<String>| {
        s.as_deref()
            .is_some_and(|s| s.to_ascii_lowercase().contains("search"))
    };
    if e.role != Role::SearchField && !named(&e.hint) && !named(&e.id) && !named(&e.label) {
        return false;
    }
    let Some(DiffOrFull::Diff(changes)) = prev.map(|p| diff(p, now)) else {
        return false;
    };
    let answers = changes
        .iter()
        .filter(|c| {
            let r = match c {
                Change::Added(r) => *r,
                Change::Changed { r#ref, .. } => *r#ref,
                _ => return false,
            };
            r != field
                && now
                    .index_of(r)
                    .is_some_and(|i| now.elements[i].role != Role::Keyboard)
        })
        .count();
    let held = prev.is_some_and(|p| {
        p.index_of(field)
            .is_some_and(|i| p.elements[i].value_read().is_some_and(|v| !v.is_empty()))
    });
    answers < if held { 1 } else { 2 }
}

/// The screen changed somewhere other than `field` and the keyboard.
fn moved_beyond(s: &Session, now: &Rendered, field: Option<Ref>) -> bool {
    let Some(prev) = s.last.as_ref() else {
        return false;
    };
    let DiffOrFull::Diff(changes) = diff(prev, now) else {
        return true;
    };
    changes.iter().any(|c| {
        let r = match c {
            Change::Uncovered | Change::Back { .. } => return true,
            Change::Keyboard(_) => return false,
            Change::Added(r) | Change::Removed(r) => *r,
            Change::Changed {
                field: Field::Covered,
                ..
            } => return false,
            Change::Changed { r#ref, .. } => *r#ref,
        };
        let element = now
            .index_of(r)
            .map(|i| &now.elements[i])
            .or_else(|| prev.index_of(r).map(|i| &prev.elements[i]));
        Some(r) != field && element.is_none_or(|e| e.role != Role::Keyboard)
    })
}

/// For a target like "Row 500" among rows labelled "Row 12", "Row 13": whether the target lies against `direction`,
/// how many rows away it is, and how many rows are visible. Lets the search fling across a long list and come back
/// instead of dragging a screen at a time.
fn numbered_distance(
    until: &Target,
    now: &Rendered,
    direction: Direction,
) -> Option<(bool, i64, i64)> {
    let Target::Text { text, .. } = until else {
        return None;
    };
    let split = |label: &str| -> Option<(String, i64)> {
        let digits = label.len() - label.trim_end_matches(|c: char| c.is_ascii_digit()).len();
        let (head, tail) = label.split_at(label.len() - digits);
        Some((head.to_string(), tail.parse().ok()?))
    };
    let (prefix, want) = split(text)?;
    let seen: Vec<i64> = now
        .elements
        .iter()
        .filter_map(|e| split(e.label.as_deref()?))
        .filter(|(p, _)| *p == prefix)
        .map(|(_, n)| n)
        .collect();
    let (min, max) = (*seen.iter().min()?, *seen.iter().max()?);
    let forward = matches!(direction, Direction::Down | Direction::Right);
    let (behind, rows) = if want > max {
        (!forward, want - max)
    } else if want < min {
        (forward, min - want)
    } else {
        return None;
    };
    Some((behind, rows, max - min + 1))
}

/// The part of a scroll area above the keyboard: a drag that starts on the keys moves nothing (iOS Contacts' new
/// contact form, "no element changed"). The whole area when too little of it is left.
fn above_keyboard(area: Rect, keyboard: Option<Rect>) -> Rect {
    match keyboard {
        Some(k) if k.y > area.y && k.y < area.y + area.h && k.y - area.y >= MIN_SCROLL_SPAN => {
            Rect {
                h: k.y - area.y,
                ..area
            }
        }
        _ => area,
    }
}

const MIN_SCROLL_SPAN: f32 = 120.0;

/// Where a name is against a list whose rows are in alphabetical order (Settings' list of apps): `(behind, far)`,
/// far when its first letter is at least `FAR_LETTERS` past the nearest row's. `None` when the rows are not sorted
/// or the name falls between them.
fn sorted_distance(
    until: &Target,
    now: &Rendered,
    direction: Direction,
    holder: Option<Ref>,
) -> Option<(bool, bool)> {
    const FAR_LETTERS: u32 = 3;
    let Target::Text { text, .. } = until else {
        return None;
    };
    if text.contains('|') {
        return None;
    }
    let list = now.index_of(holder?)?;
    let rows: Vec<String> = now
        .elements
        .iter()
        .enumerate()
        .filter(|(i, _)| now.parents[*i] == Some(list))
        .filter_map(|(_, e)| e.label.as_deref().map(str::to_lowercase))
        .collect();
    if rows.len() < 4 || rows.windows(2).any(|w| w[0] > w[1]) {
        return None;
    }
    let want = text.to_lowercase();
    let (first, last) = (rows.first()?, rows.last()?);
    let letter = |s: &str| {
        s.chars()
            .next()
            .filter(char::is_ascii_lowercase)
            .map(u32::from)
    };
    let forward = matches!(direction, Direction::Down | Direction::Right);
    let (behind, gap) = if want > *last {
        (!forward, letter(&want)?.checked_sub(letter(last)?)?)
    } else if want < *first {
        (forward, letter(first)?.checked_sub(letter(&want)?)?)
    } else {
        return None;
    };
    Some((behind, gap >= FAR_LETTERS))
}

/// Without `max`, 30 scrolls, or enough one-screen drags to cross the rows a numbered target is away.
const DEFAULT_SCROLLS: u32 = 30;

fn default_scroll_limit(until: &Target, now: &Rendered, direction: Direction) -> u32 {
    let drags = numbered_distance(until, now, direction)
        .map_or(0, |(_, rows, span)| (rows / span.max(1) * 2 + 10).min(300));
    30.max(u32::try_from(drags).unwrap_or(30))
}

/// The label of the last element in `direction` inside `area`.
fn last_label(now: &Rendered, area: Rect, direction: Direction) -> Option<String> {
    let along = |e: &&Element| match direction {
        Direction::Down => e.bounds.center().y,
        Direction::Up => -e.bounds.center().y,
        Direction::Right => e.bounds.center().x,
        Direction::Left => -e.bounds.center().x,
    };
    let in_toolbar = |i: usize| {
        std::iter::successors(now.parents[i], |&p| now.parents[p])
            .any(|p| now.elements[p].label.as_deref() == Some("Toolbar"))
    };
    now.elements
        .iter()
        .enumerate()
        .filter(|(i, e)| {
            !matches!(e.role, Role::List | Role::Other)
                && area.contains(e.bounds)
                && e.label.is_some()
                && !in_toolbar(*i)
        })
        .map(|(_, e)| e)
        .max_by(|a, b| along(a).total_cmp(&along(b)))
        .and_then(|e| e.label.clone())
}

/// The largest element that scrolls along the axis of `direction`.
fn scroll_container(now: &Rendered, direction: Direction) -> Option<&Element> {
    let axis = match direction {
        Direction::Up | Direction::Down => Actions::SCROLL_UP | Actions::SCROLL_DOWN,
        Direction::Left | Direction::Right => Actions::SCROLL_LEFT | Actions::SCROLL_RIGHT,
    };
    now.elements
        .iter()
        .filter(|e| e.actions.intersects(axis))
        .max_by(|a, b| a.bounds.area().total_cmp(&b.bounds.area()))
}

/// The largest element with one of `actions` that has no element with one inside it: a group around a list scrolls
/// as well and is the larger, but the rows are the list's.
fn innermost_scroller(now: &Rendered, actions: Actions) -> Option<&Element> {
    let mut around = vec![false; now.elements.len()];
    for i in (0..now.elements.len()).filter(|&i| now.elements[i].actions.intersects(actions)) {
        let mut up = now.parents[i];
        while let Some(p) = up {
            around[p] = true;
            up = now.parents[p];
        }
    }
    now.elements
        .iter()
        .enumerate()
        .filter(|(i, e)| e.actions.intersects(actions) && !around[*i])
        .map(|(_, e)| e)
        .max_by(|a, b| a.bounds.area().total_cmp(&b.bounds.area()))
}

/// The reply to an input sent with `settle: false`: delivered, nothing observed.
fn delivered(s: &Session, summary: String, via: Option<&'static str>) -> ActionResult {
    ActionResult {
        rows: Vec::new(),
        fields: Vec::new(),
        stopped: None,
        at: None,
        path: Vec::new(),
        typed_into: None,
        set_refs: Vec::new(),
        nochange: None,
        unchanged_repeats: None,
        untouched: None,
        moving: false,
        crashed: None,
        animating: Vec::new(),
        ok: true,
        summary,
        via: via.map(str::to_string),
        verified: None,
        unverified: None,
        settled: false,
        settle_ms: 0,
        changed: false,
        woke: false,
        unlocked: false,
        dismissed: Vec::new(),
        observation: Observation {
            header: s
                .last
                .as_ref()
                .map(|l| l.header.clone())
                .unwrap_or_default(),
            text: String::new(),
            kind: Kind::Diff,
            changed: false,
            settled: false,
            settle_ms: 0,
            still_changing: None,
            loading: false,
            elements: None,
            capture: None,
            empty: false,
            layout: None,
        },
    }
}

/// The first text field inside a group, when the agent named the group (a search bar's container).
fn text_entry_within(now: &Rendered, group: Ref) -> Option<Element> {
    let mut stack = vec![now.index_of(group)?];
    while let Some(i) = stack.pop() {
        for &c in now.elements[i].children.iter().rev() {
            if now.elements[c].role.is_text_entry() {
                return Some(now.elements[c].clone());
            }
            stack.push(c);
        }
    }
    None
}

fn is_secure(e: &Element) -> bool {
    e.role == Role::SecureField || e.state.contains(ElementState::PASSWORD)
}

/// The device handed over only the start of its value.
/// Through XCTest an empty field reads its placeholder as its value.
fn shows_its_hint(e: &Element) -> bool {
    e.hint.is_some() && e.value == e.hint
}

/// The text a field holds, as far as its value says.
fn held_by(e: &Element) -> Option<String> {
    e.value_read()
        .filter(|v| !v.is_empty() && !shows_its_hint(e))
        .map(str::to_string)
}

fn is_cut(e: &Element) -> bool {
    e.state.contains(ElementState::CUT)
}

fn withhold(e: Error, secure: bool) -> Error {
    match e {
        // adb's own refusal of a dropped transport holds no text, and the type is answered by what it says.
        Error::Transport { .. } if secure && !super::dropped(&e) => Error::Transport {
            detail: "typing failed; the device's message is withheld because the text is secret"
                .into(),
        },
        e => e,
    }
}

fn mode_name(m: TypeMode) -> &'static str {
    match m {
        TypeMode::Paste => "paste",
        TypeMode::Set => "set",
        TypeMode::Keys => "keys",
    }
}

/// `snapshot --audit`'s lines: how many problems the screen has and the first `AUDIT_LINES` of them (decision D90).
fn audited(
    r: &Rendered,
    sight: Option<&phonedriver_core::sight::Sight>,
    folder: Option<&std::path::Path>,
) -> String {
    use phonedriver_core::audit::Finding;
    let found = phonedriver_core::audit::audit(r);
    if found.is_empty() {
        return "\naudit: no unnamed controls or small tap targets".into();
    }
    let mut out = format!("\naudit: {}", plural(found.len() as u64, "finding"));
    for f in found.iter().take(AUDIT_LINES) {
        out.push('\n');
        out.push_str(f.line());
        if let Some(fix) = sight
            .and_then(|s| phonedriver_core::fix::fix(s, f, r.elements.get(f.element())?, folder))
        {
            out.push_str("\n  ");
            out.push_str(&fix);
        }
    }
    if found.len() > AUDIT_LINES {
        out.push_str(&format!("\nand {} more", found.len() - AUDIT_LINES));
    }
    if found.iter().any(|f| matches!(f, Finding::SmallTarget(..))) {
        out.push('\n');
        out.push_str(phonedriver_core::audit::MEASURED_FROM);
    }
    out
}

fn settle_line(st: State) -> SettleLine {
    match st {
        State::Done {
            settled, elapsed, ..
        } => SettleLine {
            settled,
            ms: elapsed.as_millis() as u32,
        },
        State::Waiting => SettleLine {
            settled: false,
            ms: 0,
        },
    }
}

/// Packages of one maker share most of their text, so a typo in a package is a few letters, not a third of it.
const PACKAGE_WITHIN: f32 = 0.1;

/// An app by package, then by name in any case, then by a name that contains the text; a close misspelling is `NotFound`
/// with the names it might have meant.
fn find_app<'a>(installed: &'a [App], query: &str) -> Result<&'a App, Error> {
    let q = query.to_lowercase();
    let steps: [fn(&App, &str, &str) -> bool; 3] = [
        |a, query, _| a.id.0 == query,
        |a, _, q| a.name.to_lowercase() == q,
        |a, _, q| a.name.to_lowercase().contains(q),
    ];
    // Any app can take a package's name as its own, so such a query finds that package or nothing (decision D993).
    let by_name = !reads_as_package(query);
    for step in steps.into_iter().take(if by_name { 3 } else { 1 }) {
        let hits: Vec<&App> = installed.iter().filter(|a| step(a, query, &q)).collect();
        match hits.as_slice() {
            [] => {}
            [one] => return Ok(one),
            many => {
                return Err(Error::Ambiguous {
                    query: query.to_string(),
                    matches: many
                        .iter()
                        .map(|a| format!("{} ({})", a.name, a.id.0))
                        .collect(),
                });
            }
        }
    }
    if by_name && let Some(app) = named_inside(installed, query) {
        return Ok(app);
    }
    let words = |s: &str| -> Vec<String> {
        s.to_lowercase()
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| w.chars().count() >= 3)
            .map(str::to_string)
            .collect()
    };
    let wanted = words(query);
    let package_shaped = query.contains('.') && !query.contains(char::is_whitespace);
    let mut close: Vec<(f32, &App)> = installed
        .iter()
        .map(|a| {
            if package_shaped {
                let d = normalized_distance(query, &a.id.0);
                return (if d <= PACKAGE_WITHIN { d } else { 1.0 }, a);
            }
            let shares = words(&a.name).iter().any(|w| wanted.contains(w));
            let d = normalized_distance(query, &a.name);
            (if shares { d.min(SUGGEST_WITHIN) } else { d }, a)
        })
        .filter(|(d, _)| *d <= SUGGEST_WITHIN)
        .collect();
    close.sort_by(|a, b| a.0.total_cmp(&b.0));
    let installed: Vec<String> =
        if close.is_empty() && !package_shaped && installed.len() <= NO_APP_LIST {
            let mut all: Vec<&App> = installed.iter().collect();
            all.sort_by_key(|a| (a.system, a.name.to_lowercase()));
            let more = all.len().saturating_sub(NO_APP_SHOWN);
            let mut names: Vec<String> = all
                .into_iter()
                .take(NO_APP_SHOWN)
                .map(|a| a.name.clone())
                .collect();
            if more > 0 {
                names.push(format!("and {more} more (`phonedriver apps` lists them)"));
            }
            names
        } else {
            Vec::new()
        };
    Err(Error::NoApp {
        query: query.to_string(),
        similar: close
            .into_iter()
            .take(5)
            .map(|(_, a)| format!("{} ({})", a.name, a.id.0))
            .collect(),
        installed,
    })
}

/// Agents name an app with its maker in front ("Google Play Store" for Play Store, "Google Chrome" for Chrome). An
/// installed name that ends the query in whole words wins, the longest first; "Google Maps" does not open Google.
fn named_inside<'a>(installed: &'a [App], query: &str) -> Option<&'a App> {
    let words = |s: &str| -> Vec<String> {
        s.to_lowercase()
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .map(str::to_string)
            .collect()
    };
    let q = words(query);
    let mut best: Vec<(usize, &App)> = Vec::new();
    for a in installed {
        let name = words(&a.name);
        if name.is_empty() || name.len() >= q.len() || !q.ends_with(&name) {
            continue;
        }
        match best.first() {
            Some((n, _)) if *n > name.len() => {}
            Some((n, _)) if *n == name.len() => best.push((name.len(), a)),
            _ => best = vec![(name.len(), a)],
        }
    }
    match best.as_slice() {
        [(_, one)] => Some(one),
        _ => None,
    }
}

fn describe(target: &Target) -> String {
    match target {
        Target::Text { text, .. }
        | Target::Id {
            text: Some(text), ..
        } => format!("\"{text}\""),
        Target::Id { id, .. } => id.clone(),
        Target::Ref { r#ref } => format!("@{}", r#ref),
        Target::Point { point } => format!("{},{}", point.x, point.y),
    }
}

/// `@e6 button "Display & touch" "Dark theme, font size"` becomes `@e6 "Display & touch"`.
fn short(line: &str) -> String {
    let mut parts = line.splitn(3, ' ');
    let r = parts.next().unwrap_or_default();
    parts.next();
    match parts.next() {
        Some(rest) => match first_quoted(rest) {
            Some(q) => format!("{r} {q}"),
            None => r.to_string(),
        },
        None => r.to_string(),
    }
}

fn first_quoted(s: &str) -> Option<String> {
    let rest = s.strip_prefix('"')?;
    let mut out = String::from("\"");
    let mut chars = rest.chars();
    while let Some(c) = chars.next() {
        out.push(c);
        match c {
            '\\' => out.extend(chars.next()),
            '"' => return Some(out),
            _ => {}
        }
    }
    None
}

/// Presses a button or key; returns how, for `back` on platforms with more than one way.
async fn press(device: &dyn Device, key: &str) -> Result<Option<&'static str>, Error> {
    let name = Value::String(key.replace('-', "_"));
    if let Ok(b) = serde_json::from_value::<Button>(name.clone()) {
        if b == Button::Back {
            return device.back().await;
        }
        return device.button(b).await.map(|()| None);
    }
    if let Ok(k) = serde_json::from_value::<Key>(name) {
        return device.key(k).await.map(|()| None);
    }
    Err(Error::UnknownKey {
        key: key.to_string(),
        valid: vec![
            "home".into(),
            "back".into(),
            "recents".into(),
            "notifications".into(),
            "lock".into(),
            "volume-up".into(),
            "volume-down".into(),
            "enter".into(),
            "hide-keyboard".into(),
            "fingerprint".into(),
            "wrong-fingerprint".into(),
            "landscape".into(),
            "portrait".into(),
        ],
    })
}

/// What the human has said about held actions, for one action: their approval, the opt-in categories to ask about,
/// and what they were shown when they approved.
struct Consent {
    approval: Option<Approval>,
    ask: Vec<Category>,
    approved: Option<Box<Approved>>,
}

fn stale(r: Ref, s: &Session) -> Error {
    Error::StaleRef {
        r#ref: r,
        closest: None,
        unseen: s.unseen(r),
        screen: None,
    }
}

fn unreachable_state() -> Error {
    Error::Transport {
        detail: "the session lost its last screen".into(),
    }
}

fn to_value<T: serde::Serialize>(v: T) -> Value {
    serde_json::to_value(v).unwrap_or(Value::Null)
}

fn approved_summary(summary: String, note: Option<&str>) -> String {
    match note {
        Some(note) => format!("{summary}; {note}"),
        None => summary,
    }
}

/// The field shows `text` and nothing else, or is gone.
fn field_shows(now: Option<&Rendered>, field: Option<Ref>, text: &str) -> bool {
    now.zip(field)
        .and_then(|(n, r)| n.index_of(r).map(|i| &n.elements[i]))
        .is_none_or(|e| e.value_read().unwrap_or_default() == text)
}

/// The field offers to have its text set and is not in a web page, whose fields keep paste and keys.
fn takes_text(now: Option<&Rendered>, field: Option<Ref>) -> bool {
    now.zip(field).is_some_and(|(n, r)| {
        n.index_of(r)
            .is_some_and(|i| n.elements[i].actions.contains(Actions::EDIT) && !n.in_web_view(r))
    })
}

/// The call's orders ask for every request in the reply, not only the ones that explain it (decision D215).
fn every_request(expect: &[String]) -> bool {
    phonedriver_core::orders::Order::parse_all(expect)
        .is_ok_and(|orders| orders.contains(&phonedriver_core::orders::Order::Net))
}

/// The call's orders ask for what the action cost the app (decision D445).
fn asks_perf(expect: &[String]) -> bool {
    phonedriver_core::orders::Order::parse_all(expect)
        .is_ok_and(|orders| orders.contains(&phonedriver_core::orders::Order::Perf))
}

fn unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use phonedriver_core::device::{App, AppId};

    fn apps(names: &[(&str, &str)]) -> Vec<App> {
        names
            .iter()
            .map(|(name, id)| App {
                id: AppId(id.to_string()),
                name: name.to_string(),
                system: false,
            })
            .collect()
    }

    #[test]
    fn a_search_for_either_of_two_names_does_not_fling_through_a_sorted_list() {
        use phonedriver_core::geometry::Scale;
        use phonedriver_core::raw::RawTree;
        use phonedriver_core::refs::RefTable;
        use phonedriver_core::render::Header;
        let rows: Vec<String> = ["Alpha", "Bravo", "Charlie", "Delta", "Echo"]
            .iter()
            .enumerate()
            .map(|(i, l)| {
                format!(
                    r#"{{"p":0,"w":1,"cls":"android.widget.TextView","text":"{l}","b":[0,{},400,{}],"f":"vVe","a":["tap"]}}"#,
                    i * 50,
                    i * 50 + 40
                )
            })
            .collect();
        let json = format!(
            r#"{{"windows":[{{"id":1,"type":"application","bounds":[0,0,400,800]}}],"nodes":[
            {{"p":-1,"w":1,"cls":"androidx.recyclerview.widget.RecyclerView","b":[0,0,400,800],"f":"vVeS","a":["scroll_fwd"]}},{}]}}"#,
            rows.join(",")
        );
        let tree = RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap();
        let nodes = phonedriver_core::prune::prune(&tree);
        let refs = RefTable::default().assign(&tree, &nodes);
        let now = Rendered::build(nodes, &refs, Header::default());
        let list = Some(now.elements[0].r#ref);
        let text = |t: &str| Target::Text {
            text: t.into(),
            role: None,
        };
        assert_eq!(
            sorted_distance(&text("Zulu"), &now, Direction::Down, list),
            Some((false, true))
        );
        assert_eq!(
            sorted_distance(&text("Zulu|Alpha"), &now, Direction::Down, list),
            None
        );
    }

    #[test]
    fn a_search_field_waits_for_its_results_and_a_form_field_does_not() {
        use phonedriver_core::geometry::Scale;
        use phonedriver_core::refs::RefTable;
        use phonedriver_core::render::Header;
        let mut table = RefTable::default();
        let mut screen = |hint: &str, text: &str, rows: &[&str]| {
            let mut nodes = vec![
                r#"{"p":-1,"w":1,"cls":"android.widget.ImageButton","desc":"Back","b":[0,0,50,50],"n":"back","f":"vVe","a":["tap"]}"#.to_string(),
                format!(
                    r#"{{"p":-1,"w":1,"cls":"android.widget.EditText","text":"{text}","hint":"{hint}","b":[50,0,350,50],"n":"field","f":"vVeE","a":["tap","set_text"]}}"#
                ),
            ];
            for (i, row) in rows.iter().enumerate() {
                let y = 60 + i * 60;
                nodes.push(format!(
                    r#"{{"p":-1,"w":1,"cls":"android.widget.Button","text":"{row}","b":[0,{y},400,{}],"n":"{row}","f":"vVe","a":["tap"]}}"#,
                    y + 50
                ));
            }
            let json = format!(
                r#"{{"windows":[{{"id":1,"type":"application","bounds":[0,0,400,800]}}],"nodes":[{}]}}"#,
                nodes.join(",")
            );
            let tree = RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap();
            let pruned = phonedriver_core::prune::prune(&tree);
            let refs = table.assign(&tree, &pruned);
            Rendered::build(pruned, &refs, Header::default())
        };
        let field = |r: &Rendered| {
            r.elements
                .iter()
                .find(|e| e.role.is_text_entry())
                .unwrap()
                .r#ref
        };
        let empty = screen("Search for a city", "", &[]);
        let typed = screen("Search for a city", "Tokyo", &["Clear text"]);
        let answered = screen(
            "Search for a city",
            "Tokyo",
            &["Clear text", "Tokyo, Japan", "Yokohama, Japan"],
        );
        assert!(search_unanswered(Some(&empty), &typed, field(&typed)));
        assert!(!search_unanswered(
            Some(&empty),
            &answered,
            field(&answered)
        ));
        let other = screen(
            "Search for a city",
            "Osaka",
            &["Clear text", "Tokyo, Japan", "Yokohama, Japan"],
        );
        assert!(search_unanswered(Some(&answered), &other, field(&other)));
        let one = screen(
            "Search for a city",
            "Tokyo",
            &["Clear text", "Results for Tokyo"],
        );
        let next = screen(
            "Search for a city",
            "Osaka",
            &["Clear text", "Results for Osaka"],
        );
        assert!(
            !search_unanswered(Some(&one), &next, field(&next)),
            "a field that held a search already had its clear button, so one new row is the answer"
        );
        let form = screen("Email", "", &[]);
        let filled = screen("Email", "a@b.c", &[]);
        assert!(!search_unanswered(Some(&form), &filled, field(&filled)));
    }

    #[test]
    fn a_missing_app_is_answered_with_the_persons_apps_first_and_not_the_whole_system() {
        let mut installed = apps(&[("Testbed", "dev.example.testbed")]);
        for i in 0..30 {
            installed.push(App {
                id: AppId(format!("com.apple.poster{i}")),
                name: format!("Poster {i:02}"),
                system: true,
            });
        }
        let Err(Error::NoApp {
            installed: shown, ..
        }) = find_app(&installed, "Nonexistent")
        else {
            panic!("found");
        };
        assert_eq!(shown[0], "Testbed", "{shown:?}");
        assert_eq!(shown.len(), NO_APP_SHOWN + 1, "{shown:?}");
        assert!(
            shown.last().unwrap().starts_with("and 19 more"),
            "{shown:?}"
        );
    }

    #[test]
    fn an_app_asked_for_with_its_maker_in_front_is_found() {
        let installed = apps(&[
            ("Play Store", "com.android.vending"),
            ("Google", "com.google.android.googlequicksearchbox"),
            ("Chrome", "com.android.chrome"),
            ("Google TV", "com.google.android.videos"),
        ]);
        let id = |q: &str| find_app(&installed, q).map(|a| a.id.0.clone());
        assert_eq!(id("Google Play Store").unwrap(), "com.android.vending");
        assert_eq!(id("Google Chrome").unwrap(), "com.android.chrome");
        assert!(matches!(id("Store"), Ok(i) if i == "com.android.vending"));
        assert!(id("Google Maps").is_err());
    }
}
