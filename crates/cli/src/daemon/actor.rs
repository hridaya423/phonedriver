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
use phonedriver_core::similar::{SUGGEST_WITHIN, distance_within};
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
use crate::wire::{
    ActParams, Action, ActionResult, Animating, AppParams, Approval, Approved, BatchParams,
    BatchResult, BuildParams, CheckParams, CheckSameParams, ClipboardParams, Crashed, FindParams,
    JournalParams, Kind, LogsParams, NotificationsParams, Observation, OnScreen, PageParams,
    PinchDirection, RecordAction, RecordParams, ScreenshotParams, ScreenshotResult, SettingParams,
    ShellParams, ShellResult, SnapshotParams, Step, StepFailure, StepResult, Target, Transient,
    TypeMode, VpnState, WaitCondition, WaitParams,
};
use crate::wire::{HIDDEN, PATH_LEFT_OUT, PATHS_NOTE};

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

    /// A call that ends when its client goes away or cancels it (D354): a `wait` has sent nothing to the device, and a
    /// `shell` has sent all it will, so only the waiting for its output stops (D1223). An `assert` that polls for its
    /// condition touches nothing either (D1319).
    fn ends_when_its_client_goes(&self) -> bool {
        match self {
            Call::Wait(_) | Call::Shell(_) => true,
            Call::Assert(p) => assert::waits(&p.that),
            _ => false,
        }
    }

    /// Whether the actor takes the lease for this call's session before running it (`Actor::handle`); the others
    /// run whoever holds the device.
    pub fn takes_the_lease(&self) -> bool {
        !matches!(
            self,
            Call::Release
                | Call::Forget
                | Call::ProfileEnd
                | Call::Resume
                | Call::Attach
                | Call::Take
                | Call::HandBack
                | Call::Person(_)
                | Call::Teach(crate::wire::TeachParams { stop: true, .. })
        )
    }

    /// Calls that tidy up after a client, which run even when that client has gone.
    fn tidies_up(&self) -> bool {
        matches!(
            self,
            Call::Release | Call::Forget | Call::ProfileEnd | Call::HandBack
        )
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

    /// Whether the call carries text given as a secret (decisions D826, D1161).
    fn holds_secret(&self) -> bool {
        let (method, params) = match self {
            Call::Act(p) => ("act", json!({"action": p.action})),
            Call::Batch(p) => ("batch", json!({"steps": p.steps})),
            Call::Shell(p) => ("shell", json!({"secret": p.secret})),
            _ => return false,
        };
        super::secrets::inspect(method, &params).holds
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
    /// The lease is a watcher's, which any session takes, or a person's, which a call waits for (D172).
    pub yields: bool,
    pub hidden_display: Option<u32>,
    pub device: Option<Arc<dyn Device>>,
    /// The device has a profile of this lane, or one is being made: a daemon that stops has it to remove.
    pub profile: bool,
    pub recording: bool,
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

    /// The refusal `acquire` gives `session` after the call running now, when it surely will: another session's
    /// lease that does not yield and has a second or more left. A call refused here waits for nothing (D1225).
    pub fn refuses(&self, id: &str, session: &str) -> Option<Error> {
        let holder = self
            .session
            .as_ref()
            .filter(|s| *s != session && !self.yields)?;
        let idle = self.idle()?;
        let hold = if self.terminal {
            TERMINAL_HOLD
        } else {
            LEASE_TTL
        };
        let left = hold
            .checked_sub(idle)
            .filter(|left| *left >= Duration::from_secs(1))?;
        Some(Error::DeviceBusy {
            id: id.to_string(),
            held_by: holder.clone(),
            idle_s: idle.as_secs(),
            expires_s: left.as_secs(),
        })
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
        downgraded: None,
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
        replied_early: None,
        answered: None,
        dragged: false,
        bars_touched: false,
        web_pages_waited: HashSet::new(),
        drawn_apps: HashSet::new(),
        moving_before: false,
        before: None,
        launched_on: None,
        action_began: None,
        drew: false,
        drawn_ms: None,
        untouched: Vec::new(),
        late_content: false,
        unobserved: None,
        cold_until: None,
        keyboard_seen: false,
        keyboard_hidden: false,
        keyboard_since: None,
        aimed_on: None,
        made_way: None,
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
        banner_at: Mutex::new(None),
        tapped_before: None,
        aimed: None,
        aimed_panels: None,
        pictures: Vec::new(),
        whole: None,
        aimed_sent: 0,
        hold_aim: false,
        windows_heard: 0,
        window_heard_at: Vec::new(),
        power_heard: false,
        working_on: None,
        faults_said: Vec::new(),
        asked: Vec::new(),
        owed: None,
        passed: Vec::new(),
        cleared: None,
        setting_boxes: false,
        hunted: Vec::new(),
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
        tape: Arc::default(),
        ended_by_release: None,
        copying: None,
        copies: Arc::default(),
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
    /// Set when the device moved onto an unencrypted connection; cleared once it is back on an encrypted one (D826).
    downgraded: Option<String>,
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
    /// The apps whose screen listed nothing for all of `CONTENT_WAIT`: they draw it by themselves, and are given
    /// `DRAWN_WAIT` from then on.
    drawn_apps: HashSet<String>,
    /// When the screen last drew a large change while no call was running.
    moved_idle_at: Option<Duration>,
    /// Whether that came within a quiet window of this action's start (decision D260).
    moving_before: bool,
    /// When `content` last answered, until the next touch has read the screen: its page may still be moving.
    replied_early: Option<Duration>,
    /// When the reply to the last action went out.
    answered: Option<Duration>,
    /// The input being answered was a drag along a list.
    dragged: bool,
    /// The screen before the action's input, when its reply may be made from the content alone (`content.rs`).
    before: Option<RawTree>,
    /// The read that found a launched app's first screen, which the reply's reads go on from.
    launched_on: Option<(RawTree, Duration, u64)>,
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
    /// The keyboard was hidden by the daemon and nothing has been sent since that could bring one.
    keyboard_hidden: bool,
    /// When the reads began to list the keyboard that is listed now.
    keyboard_since: Option<Instant>,
    /// The screen the last tap was aimed on, for what a tap on a control with a state is checked against (D379).
    aimed_on: Option<Rendered>,
    /// The screen the agent has, while a tap it made way for is judged against the one it was aimed on.
    made_way: Option<Rendered>,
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
    /// When a system window was last seen over the app (decision D1830).
    banner_at: Mutex<Option<Duration>>,
    /// The identities of the last tapped control and all in it: a click on it may be told of after the next tap.
    tapped_before: Option<(i32, HashSet<String>)>,
    /// The front application window the call in hand was aimed at, from its first read (decision D362).
    aimed: Option<phonedriver_core::taken::Front>,
    /// The System UI panels over the app at the aimed call's first read, which a touch with no element may go into
    /// (decision D1307).
    aimed_panels: Option<Vec<i32>>,
    /// What the `Picture` steps of the last call took, until its reply asks for them.
    pictures: Vec<(String, String)>,
    /// What the last `look around` laid together, for taps on it.
    whole: Option<phonedriver_video::pan::Whole>,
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
    /// The screens the last look for a text passed without finding it.
    passed: Vec<Rendered>,
    /// What was dismissed on the way to the control of this step, until its reply says it.
    cleared: Option<String>,
    /// The tap is for a box of a row that may still be unfolding: Clock's weekdays took no finger for 0.4 s after the
    /// tap on Repeat in 6 of 9 runs (Android 14).
    setting_boxes: bool,
    /// The controls a `do` opened, and left again, looking for a step's own.
    hunted: Vec<String>,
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
    /// Shared with every connection of this actor, which adds the gestures it sends while a recording draws them.
    tape: Arc<super::stop::Tape>,
    ended_by_release: Option<Value>,
    /// The copy a `record stop` began, which its reply waits for off the actor.
    copying: Option<live::Copying>,
    copies: live::Copies,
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
mod around;
mod assert;
pub(crate) use assert::WAIT as ASSERT_WAIT;
mod calls;
mod checkpoint;
mod content;
pub mod demo;
pub mod env;
mod faults;
mod finding;
mod jumps;
mod landed;
mod layout;
mod linked;
mod live;
mod look;
mod observe;
mod ops;
mod orders;
mod perf;
mod person;
pub mod pick;
mod press;
mod profile;
mod reach;
mod reads;
mod report;
mod rows;
mod sensor;
pub mod set;
mod sight;
mod teach;
mod timing;
mod typing;
mod wait;

use self::finding::*;
use self::live::*;

/// Whether `device` declares `FRAMES` and its frames still follow the screen: a Simulator's simio follower can end
/// while the session goes on, and then nothing waits on its frames (decision D1171).
fn frames_flow(device: &dyn Device) -> bool {
    device.info().capabilities.contains(Capabilities::FRAMES) && device.frames_follow()
}
use self::reads::*;
pub use self::timing::*;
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
            Ok(DeviceEvent::WindowChanged { .. }) => Signal::Window,
            Err(broadcast::error::RecvError::Lagged(_)) => Signal::Lost,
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
                .filter(|l| {
                    !l.person
                        && self.teaching.is_none()
                        && !(self.recording.is_some() && !l.terminal)
                })
                .map(|l| l.last_call + LEASE_TTL);
            tokio::select! {
                job = rx.recv() => {
                    let Some(job) = job else { break };
                    let teaches = matches!(&job.call, Call::Teach(p) if !p.stop);
                    let tell = job.tell.clone();
                    let name = job.call.name();
                    let waited = job.queued.elapsed();
                    let behind = self.previous;
                    let reply = job.reply;
                    let began = self.action_began;
                    let work = crate::daemon::progress::hung_up_by(job.hangup, crate::daemon::progress::told(job.tell, async {
                        if waited >= QUEUE_NOTICE {
                            crate::daemon::progress::say(format!(
                                "this {name} waited {:.1} s for the {behind} before it on this device to end",
                                waited.as_secs_f32()
                            ));
                        }
                        if crate::daemon::progress::client_gone() && !job.call.tidies_up() {
                            return Err(Error::Refused {
                                detail: format!("the client went away before this {name} began; nothing was sent"),
                            });
                        }
                        self.handle(job.session, job.terminal, job.share, job.display, job.call).await
                    }));
                    let result = work.await;
                    if self.action_began != began {
                        self.answered = Some(self.now());
                    }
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
                    let copying = self.copying.take();
                    match self.teaching.as_mut().filter(|t| teaches && result.is_ok() && t.reply.is_none()) {
                        Some(t) => {
                            t.reply = Some(reply);
                            t.tell = tell;
                        }
                        None => match (copying, result) {
                            (Some(copying), Ok(done)) => {
                                tokio::spawn(crate::daemon::progress::told(tell, async move {
                                    let done = copying.fill(done).await;
                                    let _ = reply.send((Ok(done), phases, settles));
                                }));
                            }
                            (_, result) => {
                                let _ = reply.send((result, phases, settles));
                            }
                        },
                    }
                }
                () = async {
                    match expiry {
                        Some(t) => tokio::time::sleep_until(t).await,
                        None => pending().await,
                    }
                } => {
                    self.end_recording_for_release().await;
                    self.drop_lease();
                }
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
            yields: self.lease.as_ref().is_some_and(|l| l.viewer || l.person),
            hidden_display: self.live.as_ref().and_then(|l| l.device.hidden_display()),
            device: self.live.as_ref().map(|l| l.device.clone()),
            profile: self.kept.is_some() || self.making_profile,
            recording: self.recording.is_some(),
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
