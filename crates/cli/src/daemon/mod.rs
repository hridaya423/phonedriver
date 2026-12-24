//! The daemon: owns every device connection and the sessions that use them (architecture 5).
//!
//! Adding a verb: add its params and result to `wire.rs`, a `Call` variant and an actor method in
//! `actor.rs`, and a route in `Daemon::route`. The CLI side is a clap variant in `commands.rs`.

pub mod actor;
#[cfg(feature = "android")]
pub mod android;
pub mod check;
pub mod checkbox;
mod checkpoints;
pub mod collect;
pub mod dressing;
pub mod envlock;
pub mod farm;
pub mod files;
mod forks;
pub mod guard;
pub mod heal;
pub mod human;
pub mod ios;
pub mod journal;
pub mod ledger;
pub mod notify;
pub mod originals;
pub mod policy;
pub mod progress;
pub mod rpc;
pub mod scope;
pub mod secret_field;
pub(crate) mod secrets;
pub mod session;
pub mod shell;
pub mod socket;
pub mod sources;
pub mod stop;
pub mod trace;
#[cfg(feature = "android")]
mod transports;
pub mod verify;
pub mod video;
pub mod watch;
mod why;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use phonedriver_core::device::{Capabilities, Device, DisplayMode, lane_of};
use phonedriver_core::error::{DeviceSummary, Error, Op, can_be_started};
use phonedriver_core::scope::AppScope;
use serde_json::{Value, json};
use tokio::io::split;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{Notify, mpsc, oneshot};
use tokio::time::Instant;

use self::actor::{Call, Job, Phases, Settles};
use self::rpc::RpcError;

tokio::task_local! {
    static PHASES: std::cell::RefCell<Phases>;
    static SETTLES: std::cell::RefCell<Settles>;
    static SEEN: std::cell::RefCell<Option<watch::Seen>>;
}
use self::trace::{TraceOptions, Traces};
use crate::wire::{
    ActParams, Action, BatchParams, Common, DeviceEntry, EnvAction, EnvParams, MAX_TIME_LIMIT_S,
    RecordParams, SettingParams, ShellParams, Step, VERSION,
};

/// The methods a device's actor runs: each is also sent to a host when the device is a host's (D536).
pub const ACTOR_METHODS: &[&str] = &[
    "release",
    "snapshot",
    "screenshot",
    "act",
    "wait",
    "check",
    "assert",
    "heal",
    "batch",
    "find",
    "where",
    "apps",
    "app",
    "clipboard",
    "health",
    "shell",
    "setting",
    "logs",
    "network",
    "notifications",
    "page",
    "record",
    "journal",
    "build",
    "jumps",
    "files",
    "checkpoint",
    "teach",
    "demo",
    "env",
    "mark",
    "perf",
    "memory",
    "storage",
    "drain",
    "routes",
    "profile",
    "camera",
    "location",
];

pub use farm::routed_to_a_host;

/// What a command line is told when another process uses the session `default` at the same time (decision D1285).
const SHARED_DEFAULT: &str = "another process is using the session `default` too, so the two share one device lease, one set of refs and one baseline; give each agent its own with PHONEDRIVER_SESSION=<name>";
const IDLE_EXIT: Duration = Duration::from_secs(15 * 60);
const NEEDS_USER: i32 = -32005;
const SHUTDOWN_GRACE: Duration = Duration::from_millis(500);
// Observed: `profile new` took 267 s on a loaded Windows host, and a `daemon stop` during one gave up after 60 s
// and left its Android user on the emulator without a word.
const PROFILE_END_LIMIT: Duration = Duration::from_secs(420);
const TMP_MAX_AGE: Duration = Duration::from_secs(24 * 3600);
const TRACE_MAX_AGE: Duration = Duration::from_secs(7 * 24 * 3600);
const PRUNE_EVERY: Duration = Duration::from_secs(6 * 3600);

// A sweep can remove an empty device directory between mkdir and the first file open.
static TMP: tokio::sync::RwLock<()> = tokio::sync::RwLock::const_new(());

fn prune(home: PathBuf) {
    {
        let _exclusive = TMP.blocking_write();
        trace::clean_older_than(&home.join("tmp"), TMP_MAX_AGE);
    }
    trace::clean_older_than(&home.join("traces"), TRACE_MAX_AGE);
}

pub struct Config {
    pub home: PathBuf,
}

/// A device that can be connected, as discovery sees it before any connection is made.
#[derive(Debug, Clone, PartialEq)]
pub struct Listed {
    pub id: String,
    pub model: String,
    pub os: Option<String>,
    pub tier: String,
    pub capabilities: Capabilities,
}

/// Which of the devices a listing names are asked about themselves, which costs a round trip to each; the others are
/// listed from what is already known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Asked<'a> {
    All,
    /// Only the devices this name means (see [`named`]).
    Named(&'a str),
    /// Every device of the kind this id prefix names, and no source of another kind.
    Kind(&'static str),
    Nothing,
}

impl Asked<'_> {
    pub fn covers(&self, id: &str, model: &str) -> bool {
        match self {
            Asked::All => true,
            Asked::Named(name) => named(name, id, model),
            Asked::Kind(prefix) => id.starts_with(prefix),
            Asked::Nothing => false,
        }
    }
}

/// Where devices come from: adb for Android, a fake in tests.
#[async_trait]
pub trait DeviceSource: Send + Sync {
    async fn list(&self) -> Result<Vec<Listed>, Error>;
    async fn connect(&self, id: &str) -> Result<Arc<dyn Device>, Error>;

    /// Connects working on `display`. Only sources that can host a virtual display say yes to `Hidden`.
    async fn connect_on(&self, id: &str, display: DisplayMode) -> Result<Arc<dyn Device>, Error> {
        match display {
            DisplayMode::Main => self.connect(id).await,
            DisplayMode::Hidden => Err(Error::Unsupported {
                op: Op::Display,
                reason: "a hidden display exists only on Android 13 and later",
            }),
        }
    }

    /// `connect_on` for a device that was open and whose connection went: it is the same running device, or the
    /// connect fails (decision D935).
    async fn connect_again(
        &self,
        id: &str,
        display: DisplayMode,
    ) -> Result<Arc<dyn Device>, Error> {
        self.connect_on(id, display).await
    }

    /// `list` without the devices `refused` says yes to, which are asked nothing, and with only the devices `asked`
    /// covers asked about themselves.
    async fn list_asking(
        &self,
        refused: &(dyn for<'x> Fn(&'x str) -> bool + Sync),
        asked: Asked<'_>,
    ) -> Result<Vec<Listed>, Error> {
        let _ = asked;
        let mut list = self.list().await?;
        list.retain(|l| !refused(&l.id));
        Ok(list)
    }

    /// Why the device `id` is listed with less than is known of others: it was asked and answered nothing.
    fn unanswered(&self, id: &str) -> Option<String> {
        let _ = id;
        None
    }

    /// The devices to look through when a request names `requested` (`None`: no device named). A source that
    /// owns several backends asks only the ones that can hold that device.
    async fn list_for(&self, requested: Option<&str>) -> Result<Vec<Listed>, Error> {
        let _ = requested;
        self.list().await
    }

    /// The devices that are off and that this source can start (simulators that are shut down), the ones to
    /// prefer first. A source that cannot say has none.
    async fn off(&self) -> Vec<DeviceSummary> {
        Vec::new()
    }

    /// The devices of `off` that `name` means (see [`named`]), found without asking more of any device than that
    /// takes.
    async fn off_named(&self, name: &str) -> Vec<DeviceSummary> {
        let mut off = self.off().await;
        off.retain(|d| named(name, &d.id, &d.model));
        off
    }

    /// Starts the device called `name` (see [`named`]) and returns it once it is listed, under the id it is listed
    /// with. `None` when this source has no device by that name that it can start.
    async fn boot(&self, name: &str) -> Result<Option<Booted>, Error> {
        let _ = name;
        Ok(None)
    }

    /// The devices besides `id` that `fork(id, _, true)` would stop, so a lease on one refuses the fork first.
    async fn fork_stops(&self, id: &str) -> Result<Vec<String>, Error> {
        let _ = id;
        Ok(Vec::new())
    }

    /// Makes one copy of the device `id` for each of `names`, each a device of its own that this source lists, and
    /// returns them once they are on. `stop` lets the source shut `id` down for the copy and start it again after.
    async fn fork(&self, id: &str, names: &[String], stop: bool) -> Result<Forked, Error> {
        let _ = (names, stop);
        Err(Error::Refused {
            detail: format!(
                "{id} cannot be forked: a fork is a copy of an Android emulator or an iOS Simulator; `phonedriver boot` starts one, and `phonedriver fork` copies it"
            ),
        })
    }

    /// Deletes a device `fork` made, with its data.
    async fn unfork(&self, id: &str) -> Result<(), Error> {
        Err(Error::Refused {
            detail: format!("{id} cannot be removed: it is not a fork"),
        })
    }

    /// What tells this boot of the device `id` from a device that takes its id later (an emulator started on the port
    /// of one that stopped): Android's boot id. `None` when `id` is not listed, and from a source whose ids are never
    /// given to another device.
    async fn boot_id(&self, id: &str) -> Result<Option<String>, Error> {
        let _ = id;
        Ok(None)
    }

    /// Why this device cannot be driven yet, when that is known without connecting (an iPhone with no signing
    /// team). With several devices and none named, only devices without a blocker are candidates for the default.
    fn blocker(&self, _id: &str) -> Option<&'static str> {
        None
    }

    /// The id of the device that `requested` names by another of its connections: a phone over a cable and over
    /// Wi-Fi is one device under one id (decision D818). `None` when `requested` is that id or names no such device.
    fn same_as(&self, requested: &str) -> Option<String> {
        let _ = requested;
        None
    }

    /// `list_for` without the devices `refused` says yes to, which are asked nothing.
    async fn list_for_asking(
        &self,
        requested: Option<&str>,
        refused: &(dyn for<'x> Fn(&'x str) -> bool + Sync),
    ) -> Result<Vec<Listed>, Error> {
        let mut list = self.list_for(requested).await?;
        list.retain(|l| !refused(&l.id));
        Ok(list)
    }

    /// Keeps the held device `id`'s connections shown while nothing calls it. Does not return; it ends when dropped.
    async fn tend(&self, id: &str) {
        let _ = id;
        std::future::pending().await
    }

    /// The connection the device `id` was last opened on, for a device that has been seen with several.
    fn over(&self, id: &str) -> Option<String> {
        let _ = id;
        None
    }

    /// Whether the device `id` is known to have several connections and one is listed besides the one it was last
    /// opened on, or that one is gone and another is there.
    async fn can_move(&self, id: &str) -> bool {
        let _ = id;
        false
    }

    /// Returns when the connection the device `id` was last opened on has stopped answering while another of its
    /// connections answers; never for a device with one connection (decision D823).
    async fn stalled(&self, id: &str) {
        let _ = id;
        std::future::pending().await
    }

    /// Whether the connection the device `id` was last opened on is no longer listed.
    async fn is_gone(&self, id: &str) -> bool {
        let _ = id;
        false
    }

    /// The connections the device `id` is listed with besides the one its id names.
    fn also(&self, id: &str) -> Vec<String> {
        let _ = id;
        Vec::new()
    }

    /// Whether what the device `id` was last opened over is encrypted end to end, so that a call carrying a secret is
    /// not carried from such a connection onto one that is not (decision D826). Every source of this crate says it;
    /// one that does not is taken as unencrypted (decision D1162).
    fn encrypted(&self, id: &str) -> bool {
        let _ = id;
        false
    }

    /// Whether a connection preferred to the one the device `id` was last opened over is listed again, so it is
    /// opened over that one before the next call, never during one (decision D1153).
    async fn better(&self, id: &str) -> bool {
        let _ = id;
        false
    }

    /// The phone's own serial number (Android's `ro.serialno`), the same over USB and Wi-Fi, which the device list
    /// matches. `None` for a device that has no such serial.
    async fn hardware_serial(&self, id: &str) -> Result<Option<String>, Error> {
        let _ = id;
        Ok(None)
    }
}

/// What `fork` made.
pub struct Forked {
    pub devices: Vec<DeviceSummary>,
    /// The boot id of each device, in the same order, from a source whose ids can be taken by another device later.
    pub boot_ids: Vec<Option<String>>,
    /// The devices stopped for the copy and left off (decision D1163).
    pub stopped: Vec<String>,
}

/// What `boot` started, or found on.
pub struct Booted {
    pub device: DeviceSummary,
    /// It was on before the call.
    pub already: bool,
}

/// How long the only device connected is taken to be the only one without asking the Simulator and iPhone sources again:
/// a listing of those took 70 ms on a Mac and 2 s on Windows. Another Android device is seen at once.
const ALONE_KEPT: Duration = Duration::from_secs(30);

/// How long a call waits for adb to take up again a connection it dropped. A replay on GitHub's runner stopped on
/// `adb refused `host:transport:emulator-5554`: device offline`; `adb reconnect` took 0.3 s on a quiet machine.
pub(crate) const BACK_WAIT: Duration = Duration::from_secs(10);
pub(crate) const BACK_ASK: Duration = Duration::from_millis(300);

/// Whether the connection to the device was dropped: a stream that ended, or a transport adb refuses while it takes
/// the connection up again (offline, or not listed yet). Its other refusals, such as `unauthorized`, need a person.
pub(crate) fn dropped(e: &Error) -> bool {
    match e {
        Error::DeviceGone { .. } => true,
        Error::Transport { detail } => {
            detail.starts_with("adb refused `host:transport:")
                && (detail.ends_with(": device offline") || detail.ends_with("' not found"))
        }
        _ => false,
    }
}

/// The call again, for a method that only looks and for a launch that restarts the app: each ends the same when run
/// twice. A tap or typed text may have landed before the connection dropped, so no other action is repeated.
fn repeatable(method: &str, params: &Value) -> Option<Call> {
    Some(match method {
        "snapshot" => Call::Snapshot(rpc::params(params).ok()?),
        "screenshot" => Call::Screenshot(rpc::params(params).ok()?),
        "find" => Call::Find(rpc::params(params).ok()?),
        "where" => Call::Where(rpc::params(params).ok()?),
        "wait" => Call::Wait(rpc::params(params).ok()?),
        "check" => Call::Check(rpc::params(params).ok()?),
        "assert" => Call::Assert(rpc::params(params).ok()?),
        "act" => {
            let act: ActParams = rpc::known(params).ok()?;
            if !repeats_after_a_drop(&act.action) {
                return None;
            }
            Call::Act(act)
        }
        _ => return None,
    })
}

/// Whether the daemon runs `action` once more after a drop (see `repeatable`).
pub(crate) fn repeats_after_a_drop(action: &Action) -> bool {
    matches!(action, Action::Launch { restart: true, .. })
}

/// Whether `name` is this device's id (with or without its prefix) or its model in any case.
pub fn named(name: &str, id: &str, model: &str) -> bool {
    names(id, name) || model.eq_ignore_ascii_case(name)
}

/// Whether `name` is the name `devices` prints for a Simulator, in any case. `boot` and `fork` take it too.
pub(crate) fn called(l: &Listed, name: &str) -> bool {
    l.id.starts_with("sim:") && l.model.eq_ignore_ascii_case(name)
}

pub(crate) fn names(id: &str, requested: &str) -> bool {
    id == requested || id.strip_suffix(requested).is_some_and(|p| p.ends_with(':'))
}

/// Why the screen of an iPhone with nothing installed has no elements, and what brings them back (decision D265).
fn unread_line(unread: phonedriver_core::raw::Unread, device: &str, app: &str) -> String {
    match unread {
        phonedriver_core::raw::Unread::Stalled => format!(
            "hint: {app} stopped answering the iPhone's accessibility service, which since answers for no app, so the screen is read from its picture; reads come back when the app answers or closes, and `phonedriver launch {app} --restart` closes it"
        ),
        phonedriver_core::raw::Unread::App => "hint: this app gave no elements with nothing installed, so the screen is read from its picture; `phonedriver ios setup` installs the runner, which reads them".into(),
        phonedriver_core::raw::Unread::Service => {
            let udid = device.strip_prefix("ios:").unwrap_or(device);
            format!(
                "hint: the iPhone's accessibility service answers for no app, so the screen is read from its picture; ending it with the person's yes brings it back: `xcrun devicectl device process terminate --device {udid} --kill --pid $(xcrun devicectl device info processes --device {udid} | awk '/axauditd/{{print $1}}')`"
            )
        }
    }
}

pub struct Daemon {
    source: Arc<policy::Gated>,
    home: PathBuf,
    actors: Mutex<HashMap<String, actor::Handle>>,
    /// The connections open now of command lines on the session `default`, by process, and whether one was told it
    /// shares that session with another process (decision D1285).
    default_lines: Mutex<HashMap<u64, usize>>,
    told_shared: AtomicBool,
    /// The Android devices calls have gone to, each until it has stayed away for `BACK_WAIT`.
    in_use: Mutex<std::collections::HashSet<String>>,
    /// The Android device that was the only device of any kind when every source was last asked, and when that was.
    alone: Mutex<Option<(String, Instant)>>,
    traces: Traces,
    told: Mutex<HashMap<String, String>>,
    /// The sessions told that an app, or the whole accessibility service, gave an iPhone no elements (decision D265).
    told_unread: Mutex<std::collections::HashSet<(String, String)>>,
    orders: Mutex<HashMap<String, Vec<String>>>,
    secrets: Arc<secrets::Secrets>,
    notices: Arc<notify::Desk>,
    ledger: Arc<ledger::Ledger>,
    scope: Option<Arc<AppScope>>,
    watchers: Arc<watch::Watchers>,
    stops: Arc<stop::Stops>,
    /// The devices a person took over on the live page, and the session that took each (decision D172).
    taken: Mutex<HashMap<String, String>>,
    handed: Notify,
    agents: Mutex<std::collections::HashSet<String>>,
    connections: AtomicUsize,
    greeted: AtomicUsize,
    farm: farm::Farm,
    last_activity: Mutex<Instant>,
    sweep: tokio::sync::Mutex<Option<tokio::task::JoinHandle<()>>>,
    prune_every_ms: AtomicU64,
    stop: Notify,
    human: String,
    /// The connections that watch with the human token: a question is shown only while one is open (decision D1160).
    pages: AtomicUsize,
    /// One `fork` at a time: a copy still booting is not yet in `forks.json`, and another `fork --stop` would take it
    /// for the AVD's own emulator and stop it (decision D1163).
    forking: tokio::sync::Mutex<()>,
}

impl Daemon {
    pub fn new(source: Arc<dyn DeviceSource>, config: Config) -> Arc<Daemon> {
        Self::with_trace(source, config, TraceOptions::default())
    }

    pub fn with_trace(
        source: Arc<dyn DeviceSource>,
        config: Config,
        trace: TraceOptions,
    ) -> Arc<Daemon> {
        Self::start(
            source,
            config,
            trace,
            Vec::new(),
            policy::Policy::default(),
            None,
        )
    }

    /// `apps_under_test` are packages the person named outside the tools; on a physical device they count as theirs
    /// for `apps clear`, `uninstall`, `grant`, `revoke` and `launch --grant`, like an app phonedriver installed.
    /// `app_scope` limits every device to those apps (decision D102).
    pub fn start(
        source: Arc<dyn DeviceSource>,
        config: Config,
        trace: TraceOptions,
        apps_under_test: Vec<String>,
        policy: policy::Policy,
        app_scope: Option<AppScope>,
    ) -> Arc<Daemon> {
        let home = config.home.clone();
        let startup_sweep = match tokio::runtime::Handle::try_current() {
            Ok(runtime) => Some(runtime.spawn_blocking(move || prune(home))),
            Err(_) => {
                prune(home);
                None
            }
        };
        let source = Arc::new(policy::Gated::new(source, policy));
        let secrets = Arc::<secrets::Secrets>::default();
        let notices = notify::Desk::new(source.clone(), secrets.clone(), config.home.clone());
        let watchers = Arc::new(watch::Watchers::default());
        let human = human::mint();
        Arc::new(Daemon {
            stops: Arc::new(stop::Stops::load(
                &config.home,
                notices.clone(),
                watchers.clone(),
            )),
            notices,
            source,
            traces: Traces::new(config.home.join("traces"), trace),
            ledger: Arc::new(
                ledger::Ledger::new(&config.home).with_apps_under_test(apps_under_test),
            ),
            home: config.home,
            scope: app_scope.map(Arc::new),
            watchers,
            taken: Mutex::default(),
            handed: Notify::new(),
            actors: Mutex::default(),
            default_lines: Mutex::default(),
            told_shared: AtomicBool::new(false),
            in_use: Mutex::default(),
            alone: Mutex::default(),
            told: Mutex::default(),
            told_unread: Mutex::default(),
            orders: Mutex::default(),
            secrets,
            agents: Mutex::default(),
            connections: AtomicUsize::new(0),
            greeted: AtomicUsize::new(0),
            farm: farm::Farm::default(),
            last_activity: Mutex::new(Instant::now()),
            sweep: tokio::sync::Mutex::new(startup_sweep),
            prune_every_ms: AtomicU64::new(PRUNE_EVERY.as_millis() as u64),
            stop: Notify::new(),
            human,
            pages: AtomicUsize::new(0),
            forking: tokio::sync::Mutex::new(()),
        })
    }

    /// Raises a notification through `sink` instead of nothing: for a test.
    pub fn notify_with(&self, sink: impl Fn(&notify::Notice) + Send + Sync + 'static) {
        self.notices.notifier.to(sink);
    }

    /// Raises them through the system's own tool: what `phonedriver daemon` does.
    pub fn notify_on_the_desktop(&self) {
        self.notices.notifier.to_the_desktop();
    }

    /// How often a daemon that keeps running prunes old traces and temporary files again: every six hours.
    pub fn prune_every(&self, every: Duration) {
        self.prune_every_ms
            .store(every.as_millis() as u64, Ordering::SeqCst);
    }

    async fn finish_sweep(&self) {
        let mut sweep = self.sweep.lock().await;
        if let Some(task) = sweep.as_mut() {
            if let Err(e) = task.await {
                eprintln!("cannot finish cleaning temporary files and traces: {e}");
            }
            *sweep = None;
        }
    }

    pub fn shutdown(&self) {
        self.stop.notify_one();
    }

    /// What a connection presents as `human` to act as the person on the live page (decision D1160), kept in
    /// `human::file` for `phonedriver live`.
    pub fn human_token(&self) -> &str {
        &self.human
    }

    /// What a watcher is told, from now on.
    pub fn events(&self) -> tokio::sync::broadcast::Receiver<Arc<Value>> {
        self.watchers.subscribe()
    }

    /// Whether a connection is watching: nothing is made for a watcher when none is.
    pub fn watched(&self) -> bool {
        self.watchers.watching()
    }

    fn touch(&self) {
        *self.last_activity.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now();
    }

    /// One request, in process. The socket server is a transport around this.
    pub async fn call(
        &self,
        session: &str,
        method: &str,
        params: Value,
    ) -> Result<Value, RpcError> {
        self.touch();
        let started = Instant::now();
        let carried = secrets::carried(method, &params);
        self.secrets.with(carried.clone());
        let seen =
            watch::on_a_device(method).then(|| watch::Seen::new(self.watchers.next_action()));
        let (mut result, phases, mut settles, mut seen) = SEEN
            .scope(
                std::cell::RefCell::new(seen),
                PHASES.scope(
                    Default::default(),
                    SETTLES.scope(Default::default(), async {
                        let result = self.route(session, method, &params).await;
                        (
                            result,
                            PHASES.with(|p| p.take()),
                            SETTLES.with(|s| s.take()),
                            SEEN.with(|s| s.borrow_mut().take()),
                        )
                    }),
                ),
            )
            .await;
        if let Ok(reply) = &mut result {
            self.tell_unread_once(session, reply);
        }
        if let Some(at) = settles.iter().position(|v| v.get("fault").is_some()) {
            let mut note = settles.remove(at);
            if let Err(e) = &mut result
                && let Some(data) = e.data.as_object_mut()
            {
                data.insert("fault".into(), note["fault"].take());
            }
        }
        let secrets = self.secrets.with(carried.clone());
        if matches!(method, "journal" | "teach")
            && let Ok(reply) = &mut result
            && let Some(steps) = reply.get_mut("steps")
        {
            secrets::left_to_a_person(steps, &secrets);
        }
        secrets::hide(&mut result, &secrets);
        secrets::hide_own(&mut result, &carried);
        if let Some(seen) = &mut seen {
            seen.remarks = settles
                .iter()
                .filter_map(|v| v["remark"].as_str().map(str::to_string))
                .collect();
        }
        let device = seen.as_ref().and_then(|s| s.device.clone());
        if let Some(seen) = seen {
            self.finish(session, method, &params, &result, seen, &secrets);
        }
        self.traces.record(
            session,
            method,
            &params,
            device.as_deref(),
            &result,
            started.elapsed(),
            &phases,
            &settles,
            &secrets,
        );
        self.touch();
        result
    }

    /// Adds to a reply whose screen an iPhone gave no elements for the line that says why, the first time this
    /// session meets it for that app (decision D265).
    fn tell_unread_once(&self, session: &str, reply: &mut Value) {
        let observation = match reply.get("header") {
            Some(_) => reply,
            None => match reply.get_mut("observation") {
                Some(o) => o,
                None => return,
            },
        };
        let header = &observation["header"];
        let Ok(unread) =
            serde_json::from_value::<phonedriver_core::raw::Unread>(header["unread"].clone())
        else {
            return;
        };
        let device = header["device"]["id"].as_str().unwrap_or_default();
        let app = header["app"]["id"].as_str();
        let about = match unread {
            phonedriver_core::raw::Unread::App => app.unwrap_or("?").to_string(),
            phonedriver_core::raw::Unread::Stalled => format!("stalled {}", app.unwrap_or("?")),
            phonedriver_core::raw::Unread::Service => String::new(),
        };
        let first = self
            .told_unread
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert((session.to_string(), about));
        if first && let Some(text) = observation["text"].as_str() {
            let line = unread_line(unread, device, app.unwrap_or("the app"));
            observation["text"] = match text.is_empty() {
                true => line.into(),
                false => format!("{text}\n{line}").into(),
            };
        }
    }

    async fn route(&self, session: &str, method: &str, params: &Value) -> Result<Value, RpcError> {
        match method {
            "hello" => {
                let version = params["version"].as_str().unwrap_or_default();
                if version != VERSION {
                    let others = self.greeted.load(Ordering::SeqCst);
                    let hint = if others == 0 {
                        "The CLI restarts the daemon on a version mismatch.".to_string()
                    } else {
                        format!(
                            "Another client of phonedriver {VERSION} is using this daemon (an MCP server in an editor, or another terminal). Run the same version in both, or run `phonedriver daemon stop` to end that daemon and the sessions it holds."
                        )
                    };
                    return Err(RpcError::new(
                        rpc::VERSION_MISMATCH,
                        format!("daemon is version {VERSION}, client is {version}"),
                        json!({"code_name": "version_mismatch", "daemon_version": VERSION,
                               "others": others, "hint": hint}),
                    ));
                }
                let wanted = params["app_scope"].as_str().unwrap_or_default();
                let held = self.scope.as_ref().map(|s| s.list());
                if !wanted.is_empty() && held.as_deref() != Some(wanted) {
                    return Err(RpcError::new(
                        rpc::SCOPE_MISMATCH,
                        match held {
                            Some(held) => format!(
                                "the daemon running was started with the app scope {held}, and this client asks for {wanted}"
                            ),
                            None => format!(
                                "the daemon running was started without an app scope, and this client asks for {wanted}"
                            ),
                        },
                        json!({"code_name": "scope_mismatch",
                               "hint": "Run `phonedriver daemon stop`, then try again: the next command starts a daemon with the scope this client has."}),
                    ));
                }
                if matches!(params["client"].as_str(), Some("mcp" | "sdk")) {
                    self.agents
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(session.to_string());
                }
                Ok(
                    json!({"version": VERSION, "pid": std::process::id(), "check_same": true,
                          "inline_shot": true}),
                )
            }
            "mask" => Ok(json!({"text": params["text"]})),
            "expect" => {
                let p: crate::wire::ExpectParams = rpc::params(params)?;
                let mut all = self.orders.lock().unwrap_or_else(|e| e.into_inner());
                if p.clear {
                    all.remove(session);
                } else if let Some(set) = p.set {
                    let parsed = phonedriver_core::orders::Order::parse_all(&set)
                        .map_err(RpcError::invalid_params)?;
                    let kept: Vec<String> = parsed.iter().map(ToString::to_string).collect();
                    if kept.is_empty() {
                        all.remove(session);
                    } else {
                        all.insert(session.to_string(), kept);
                    }
                }
                Ok(json!({"orders": all.get(session).cloned().unwrap_or_default()}))
            }
            "video" => {
                let id = self.resolve(params["device"].as_str()).await?;
                let connected = self.view(&id, session, params["attach"] == true).await?;
                Ok(json!({"device": id, "connected": connected}))
            }
            "why" => self.why(params).await,
            "watch" => {
                let secrets = self.secrets.with(Vec::new());
                let mut recent = self.watchers.recent();
                secrets::hide_value(&mut recent, &secrets);
                let ids: Vec<String> = self
                    .actors
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .keys()
                    .cloned()
                    .collect();
                let inspect: Vec<Value> = ids
                    .iter()
                    .filter_map(|id| self.inspected(id, &secrets).map(|(e, _)| e))
                    .collect();
                let stopped: Vec<Value> = self
                    .stops
                    .all()
                    .into_iter()
                    .map(|(device, s)| json!({"kind": "stopped", "device": device, "stopped": true, "on": s.on, "at": s.at}))
                    .collect();
                Ok(json!({
                    "devices": watch::shown(&self.devices_of_the_farm(false, Asked::All).await?),
                    "stopped": stopped,
                    "approvals": self.watchers.open(),
                    "recent": recent,
                    "inspect": inspect,
                }))
            }
            "approval_ask" => {
                let id = self.resolve(params["device"].as_str()).await?;
                let mut question = params.clone();
                if let Some(o) = question.as_object_mut() {
                    o.remove("session");
                    o.remove("device");
                }
                let answer = match self.watchers.ask(&id, question, &self.pages).await {
                    watch::Answer::Allow => "allow",
                    watch::Answer::Decline => "decline",
                    watch::Answer::Nobody => "nobody",
                };
                Ok(json!({"answer": answer}))
            }
            "stop" => {
                let id = self.resolve(params["device"].as_str()).await?;
                let at: String = params["at"]
                    .as_str()
                    .unwrap_or_default()
                    .chars()
                    .filter(|c| c.is_ascii_digit() || *c == ':')
                    .take(8)
                    .collect();
                let stopped = self.stops.stop(
                    &id,
                    stop::Stop {
                        on: phonedriver_core::error::StoppedOn::Page,
                        at,
                    },
                );
                Ok(json!({"device": id, "stopped": true, "already": !stopped}))
            }
            "resume" => {
                let id = self.resolve(params["device"].as_str()).await?;
                let Some(stopped) = self.stops.get(&id) else {
                    return Ok(json!({"device": id, "resumed": false}));
                };
                let by = resumed_by(&id, &stopped, params)?;
                self.began(session, method, params, &id);
                let Some(was) = self.stops.resume(&id) else {
                    return Ok(json!({"device": id, "resumed": false}));
                };
                let lanes: Vec<String> = self
                    .actors
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .keys()
                    .filter(|a| lane_of(a).0 == lane_of(&id).0)
                    .cloned()
                    .collect();
                for lane in lanes {
                    if let Err(e) = self
                        .send(&lane, session, false, DisplayMode::Main, Call::Resume)
                        .await
                    {
                        eprintln!("resumed {lane}, and the device was not told: {e}");
                    }
                }
                Ok(
                    json!({"device": id, "resumed": true, "on": was.on, "at": was.at, "by": by,
                    "summary": format!("resumed: allowed by {by}")}),
                )
            }
            "takeover" => {
                let id = self.resolve(params["device"].as_str()).await?;
                if params["on"] == false {
                    self.hand_back(&id, session).await;
                    return Ok(json!({"device": id, "taken": false}));
                }
                self.send(&id, session, false, DisplayMode::Main, Call::Take)
                    .await?;
                self.taken
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(id.clone(), session.to_string());
                self.watchers.tell(
                    json!({"kind": "takeover", "device": id, "on": true, "session": session}),
                );
                Ok(json!({"device": id, "taken": true}))
            }
            "person" => {
                let id = self.resolve(params["device"].as_str()).await?;
                let input: crate::wire::PersonInput =
                    serde_json::from_value(params["input"].clone())
                        .map_err(|e| RpcError::invalid_params(e.to_string()))?;
                let ours = self
                    .taken
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&id)
                    .is_some_and(|s| s == session);
                if !ours {
                    return Err(Error::Refused {
                        detail: "this page has not taken the phone over".into(),
                    }
                    .into());
                }
                self.send(&id, session, false, DisplayMode::Main, Call::Person(input))
                    .await?;
                Ok(json!({}))
            }
            "approval_answer" => Ok(json!({
                "answered": self.watchers.answer(
                    params["id"].as_str().unwrap_or_default(),
                    params["allow"] == true,
                )
            })),
            "shutdown" => {
                let mut reply = self.end_profiles().await;
                reply["pid"] = json!(std::process::id());
                self.finish_sweep().await;
                self.shutdown();
                Ok(reply)
            }
            "devices" => {
                let named = params["device"]
                    .as_str()
                    .map(|d| lane_of(d).0)
                    .filter(|d| !d.is_empty());
                let asked = named.map_or(Asked::All, Asked::Named);
                Ok(self.devices_of_the_farm(true, asked).await?)
            }
            "farm_up" => self.farm_up(params).await,
            "farm_down" => Ok(self.farm_down()),
            "farm_status" => Ok(self.farm_status()),
            "device" => Ok(json!({"device": self.resolve(params["device"].as_str()).await?})),
            "hidden" => {
                let extra: Vec<String> = params["ids"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(|v| v.as_str().map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_default();
                let hidden = self.source.hidden(&extra).await?;
                Ok(
                    json!({"count": hidden.count, "ids": hidden.ids, "unanswered": hidden.unanswered}),
                )
            }
            "boot" => Ok(self.boot(params["name"].as_str()).await?),
            "fork" => Ok(self.fork(session, rpc::params(params)?).await?),
            "fork_list" => Ok(self.fork_list().await?),
            "fork_rm" => Ok(self.fork_rm(rpc::params(params)?).await?),
            "told" => {
                let line = params["line"].as_str().unwrap_or_default().to_string();
                let last = self
                    .told
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(session.to_string(), line.clone());
                Ok(json!({"same": last.as_deref() == Some(line.as_str())}))
            }
            // An agent's client has no argument to start a jump with, so it is not told of any (decision D572).
            "jumps"
                if self
                    .agents
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .contains(session) =>
            {
                Ok(json!({"line": null}))
            }
            m if ACTOR_METHODS.contains(&m) => {
                let common: Common = serde_json::from_value(if params.is_null() {
                    json!({})
                } else {
                    params.clone()
                })
                .map_err(|e| RpcError::invalid_params(e.to_string()))?;
                if method == "release" && common.device.is_none() {
                    if self.farm.is_up() {
                        self.release_on_hosts(session).await;
                    }
                    return Ok(self.release_everywhere(session).await);
                }
                let merged;
                let params = if matches!(method, "act" | "batch") {
                    merged = self.with_orders(session, params)?;
                    &merged
                } else {
                    params
                };
                let call = match method {
                    "release" => Call::Release,
                    "snapshot" => Call::Snapshot(rpc::params(params)?),
                    "screenshot" => Call::Screenshot(rpc::params(params)?),
                    "find" => Call::Find(rpc::params(params)?),
                    "where" => Call::Where(rpc::params(params)?),
                    "apps" => Call::Apps,
                    "app" => Call::App(rpc::params(params)?),
                    "profile" => Call::Profile(rpc::params(params)?),
                    "health" => Call::Health,
                    "journal" => Call::Journal(rpc::params(params)?),
                    "teach" => Call::Teach(rpc::params(params)?),
                    "build" => Call::Build(rpc::params(params)?),
                    "jumps" => Call::Jumps(rpc::params(params)?),
                    "clipboard" => Call::Clipboard(rpc::params(params)?),
                    "shell" => {
                        let p: ShellParams = rpc::params(params)?;
                        if p.time_limit_s.is_some_and(|s| s > MAX_TIME_LIMIT_S) {
                            return Err(RpcError::invalid_params(format!(
                                "a shell command can run for at most {MAX_TIME_LIMIT_S} seconds; lower `time_limit_s`"
                            )));
                        }
                        Call::Shell(p)
                    }
                    "logs" => Call::Logs(rpc::params(params)?),
                    "network" => Call::Network(rpc::params(params)?),
                    "camera" => Call::Camera(rpc::params(params)?),
                    "location" => Call::Location(rpc::params(params)?),
                    "perf" => Call::Perf,
                    "memory" => Call::Memory(rpc::params(params)?),
                    "storage" => Call::Storage(rpc::params(params)?),
                    "drain" => Call::Drain(rpc::params(params)?),
                    "routes" => Call::Routes(rpc::params(params)?),
                    "notifications" => Call::Notifications(rpc::params(params)?),
                    "files" => {
                        let p: crate::wire::FilesParams = rpc::params(params)?;
                        let named = [&p.push, &p.pull, &p.list];
                        if named.iter().filter(|n| n.is_some()).count() > 1 {
                            return Err(RpcError::invalid_params(
                                "files takes one of `push` (a file in the allowed folder), `pull` (a path under the device's Download, Pictures or DCIM) or `list` (one of those folders); with none it lists all three",
                            ));
                        }
                        Call::Files(p)
                    }
                    "checkpoint" => {
                        let p: crate::wire::CheckpointParams = rpc::params(params)?;
                        if matches!(p.action.as_str(), "list" | "rm") {
                            let id = self.resolve(common.device.as_deref()).await?;
                            if !self.keeps_device_state(&id, &p) {
                                return Ok(self.checkpoints_of(&id, &p)?);
                            }
                        }
                        Call::Checkpoint(p)
                    }
                    "page" => Call::Page(rpc::params(params)?),
                    "demo" => Call::Demo(rpc::params(params)?),
                    "env" => Call::Env(rpc::params(params)?),
                    "mark" => Call::Mark(rpc::params(params)?),
                    "record" => {
                        let p: RecordParams = rpc::params(params)?;
                        if p.path.as_ref().is_some_and(|path| !path.is_absolute()) {
                            return Err(RpcError::invalid_params(
                                "record needs an absolute `path`",
                            ));
                        }
                        Call::Record(p)
                    }
                    "setting" => {
                        let p: SettingParams = rpc::params(params)?;
                        let asked = [
                            p.find.is_some(),
                            p.key.is_some(),
                            p.values.as_ref().is_some_and(|v| !v.is_empty()),
                            p.open.is_some(),
                            p.restore.is_some(),
                        ];
                        if asked.iter().filter(|a| **a).count() != 1 {
                            return Err(RpcError::invalid_params(
                                "setting needs one of `find` (words), `key` (with `value` to write), `values` ({key: value}) or `open` (a screen's key)",
                            ));
                        }
                        Call::Setting(p)
                    }
                    "act" => {
                        let act: ActParams = rpc::known(params).map_err(|e| match e {
                            rpc::Unknown::Parse(e) => act_error(&e, params),
                            rpc::Unknown::Keys(why) => RpcError::invalid_params(why),
                        })?;
                        if let Action::Gesture { fingers } = &act.action
                            && (fingers.is_empty() || fingers.iter().any(|f| f.len() < 2))
                        {
                            return Err(RpcError::invalid_params(
                                "each finger needs at least two points: where it lands and where it lifts",
                            ));
                        }
                        if let Some(why) = act.action.refusal() {
                            return Err(RpcError::invalid_params(why));
                        }
                        Call::Act(act)
                    }
                    "batch" => {
                        let batch: BatchParams = rpc::params(params)?;
                        if batch.steps.is_empty() {
                            return Err(RpcError::invalid_params(
                                "a batch needs at least one step",
                            ));
                        }
                        for (i, raw) in batch.steps.iter().enumerate() {
                            let refused = |why: &str| {
                                RpcError::invalid_params(crate::wire::refused_step(i + 1, why))
                            };
                            let step = Step::parse(raw).map_err(|why| refused(&why))?;
                            if let Step::Act(action) = &step
                                && let Some(why) = action.refusal()
                            {
                                return Err(refused(&why));
                            }
                            if let Step::Act(Action::Gesture { fingers }) = &step
                                && (fingers.is_empty() || fingers.iter().any(|f| f.len() < 2))
                            {
                                return Err(refused(
                                    "each finger needs at least two points: where it lands and where it lifts",
                                ));
                            }
                        }
                        if let Err(why) = crate::wire::check_same_plan(&batch.steps) {
                            return Err(RpcError::invalid_params(why));
                        }
                        Call::Batch(batch)
                    }
                    "check" => Call::Check(rpc::params(params)?),
                    "assert" => Call::Assert(rpc::params(params)?),
                    "heal" => Call::Heal(rpc::params(params)?),
                    _ => Call::Wait(rpc::params(params)?),
                };
                let looked = Instant::now();
                let id = self.resolve(common.device.as_deref()).await;
                let _ = PHASES.try_with(|p| {
                    p.borrow_mut()
                        .push(("device", looked.elapsed().as_micros() as u32))
                });
                let id = id?;
                if id.starts_with("android:") {
                    self.in_use
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(lane_of(&id).0.to_string());
                }
                self.began(session, method, params, &id);
                let sending = Instant::now();
                let sent = self
                    .send(&id, session, common.share, common.display, call)
                    .await;
                let reply = match sent {
                    // The replay that stopped on `device offline` had typed; its next screenshot was what failed.
                    Err(e) if id.starts_with("android:") && dropped(&e) => {
                        let Some(mut call) = repeatable(method, params) else {
                            return Err(e.into());
                        };
                        progress::say(format!(
                            "the connection to {id} dropped ({e}); running `{method}` once more"
                        ));
                        let id = self.resolve(Some(&id)).await?;
                        let earlier = call.resume_wait(sending.elapsed());
                        self.send(&id, session, common.share, common.display, call)
                            .await
                            .map_err(|e| actor::waited_before(earlier, e))?
                    }
                    sent => sent?,
                };
                match (method, reply.get("stopped")) {
                    ("act", Some(stop)) => Err(set_stopped(stop, &reply, id.starts_with("sim:"))),
                    _ => Ok(reply),
                }
            }
            _ => Err(RpcError::new(
                rpc::METHOD_NOT_FOUND,
                format!("unknown method {method}"),
                Value::Null,
            )),
        }
    }

    /// The call's own orders after the session's (decision D150), checked: a bad order fails before anything is touched.
    fn with_orders(&self, session: &str, params: &Value) -> Result<Value, RpcError> {
        use phonedriver_core::orders::{Order, merged};
        let list = |v: &Value| -> Vec<String> {
            v.as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|t| t.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default()
        };
        let own = Order::parse_all(&list(&params["expect"])).map_err(RpcError::invalid_params)?;
        let session_orders = self
            .orders
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(session)
            .cloned()
            .unwrap_or_default();
        let held = Order::parse_all(&session_orders).map_err(RpcError::invalid_params)?;
        let mut params = params.clone();
        let all = merged(&held, &own);
        if !all.is_empty() {
            params["expect"] = json!(all.iter().map(ToString::to_string).collect::<Vec<_>>());
        }
        Ok(params)
    }

    fn began(&self, session: &str, method: &str, params: &Value, device: &str) {
        let _ = SEEN.try_with(|s| {
            let mut s = s.borrow_mut();
            if let Some(seen) = s.as_mut() {
                seen.device = Some(device.to_string());
                if self.watchers.watching() {
                    seen.told = true;
                    self.watchers
                        .tell(self.start_event(seen, session, method, params));
                }
            }
        });
    }

    fn start_event(
        &self,
        seen: &watch::Seen,
        session: &str,
        method: &str,
        params: &Value,
    ) -> Value {
        let secrets = self.secrets.with(secrets::carried(method, params));
        let mut what = json!(watch::what(method, &trace::sanitize(method, params, true)));
        secrets::hide_value(&mut what, &secrets);
        json!({"kind": "action", "phase": "start", "n": seen.n, "session": session,
               "device": seen.device, "method": method, "what": what})
    }

    fn finish(
        &self,
        session: &str,
        method: &str,
        params: &Value,
        result: &Result<Value, RpcError>,
        seen: watch::Seen,
        secrets: &[String],
    ) {
        let watching = self.watchers.watching();
        if watching && !seen.told {
            self.watchers
                .tell(self.start_event(&seen, session, method, params));
        }
        let mut lines = json!(watch::lines_of(method, result));
        secrets::hide_value(&mut lines, secrets);
        let mut end = json!({"kind": "action", "phase": "end", "n": seen.n, "session": session,
            "device": seen.device, "method": method, "ok": result.is_ok(), "lines": lines,
            "ms": seen.started.elapsed().as_millis() as u64});
        if let Err(e) = result {
            end["code"] = e.data["code_name"].clone();
        }
        if let Ok(v) = result {
            for key in ["at", "path"] {
                if !v[key].is_null() {
                    end[key] = v[key].clone();
                }
            }
        }
        if seen.device.is_some() {
            let mut what = json!(watch::what(method, &trace::sanitize(method, params, true)));
            secrets::hide_value(&mut what, secrets);
            end["what"] = what;
            self.watchers.keep(&end);
            self.remember(&seen, &end, result, secrets);
        }
        self.watchers.tell(end);
        if watching
            && let Some(device) = &seen.device
            && let Some((event, key)) = self.inspected(device, secrets)
            && self.watchers.inspect_changed(device, &key)
        {
            self.watchers.tell(event);
        }
        if let Err(e) = result
            && e.code == NEEDS_USER
        {
            let mut message = json!(e.message);
            secrets::hide_value(&mut message, secrets);
            self.watchers
                .tell(json!({"kind": "needs_user", "device": seen.device,
                "message": message, "hint": e.data["hint"]}));
        }
    }

    /// The screen the agent was last shown on `device`, for a page's inspector (decision D173): each element's bounds
    /// in points, its line as `snapshot` prints it, and the command that taps it. It reads what the actor published
    /// and never asks the device. The key tells one published screen from the next.
    fn inspected(
        &self,
        device: &str,
        secrets: &[String],
    ) -> Option<(Value, Arc<phonedriver_core::render::Rendered>)> {
        let (shown, size) = self
            .actors
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(device)?
            .held
            .borrow()
            .seen
            .clone()?;
        let mut labels: HashMap<&str, usize> = HashMap::new();
        for e in &shown.elements {
            if let Some(l) = e.label.as_deref().filter(|l| !l.is_empty()) {
                *labels.entry(l).or_default() += 1;
            }
        }
        let elements: Vec<Value> = shown
            .elements
            .iter()
            .map(|e| {
                let tap = match e.label.as_deref() {
                    Some(l) if labels.get(l) == Some(&1) && !l.contains('"') => {
                        format!("phonedriver tap \"{l}\"")
                    }
                    _ => format!("phonedriver tap @{}", e.r#ref),
                };
                let b = e.bounds;
                json!({"ref": e.r#ref.to_string(), "b": [b.x, b.y, b.w, b.h], "line": shown.line(e), "tap": tap})
            })
            .collect();
        let mut event = json!({"kind": "inspect", "device": device, "w": size.w, "h": size.h, "elements": elements});
        secrets::hide_value(&mut event, secrets);
        Some((event, shown))
    }

    /// A request for a lane (`emulator-5554+a`, or `+a` for the only device) resolves its device and keeps the lane.
    async fn resolve(&self, requested: Option<&str>) -> Result<String, Error> {
        let Some((device, Some(lane))) = requested.map(lane_of) else {
            return self.resolve_device(requested).await;
        };
        let device = self
            .resolve_device((!device.is_empty()).then_some(device))
            .await?;
        if device.starts_with("sim:") || device.starts_with("ios:") {
            return Err(Error::Refused {
                detail: format!(
                    "a lane is a second screen on an Android phone or emulator, and {device} has no lanes: leave `+{lane}` off"
                ),
            });
        }
        Ok(format!("{device}+{lane}"))
    }

    /// The list for `requested`. While a device calls have gone to is missing from it, adb may be taking its
    /// connection up again (it lists none until it is back), so it is waited for; one that stays away, only once.
    async fn list_when_back(&self, requested: Option<&str>) -> Result<Vec<Listed>, Error> {
        let asked = Instant::now();
        let mut told = false;
        loop {
            let list = self.source.list_for(requested).await?;
            let requested = requested.map(|r| self.source.same_as(r).unwrap_or(r.to_string()));
            let requested = requested.as_deref();
            let away: Vec<String> = {
                let used = self.in_use.lock().unwrap_or_else(|e| e.into_inner());
                match requested {
                    Some(r) if !list.iter().any(|l| names(&l.id, r)) => {
                        used.iter().filter(|id| names(id, r)).cloned().collect()
                    }
                    None if list.is_empty() => used.iter().cloned().collect(),
                    _ => Vec::new(),
                }
            };
            if away.is_empty() {
                return Ok(list);
            }
            if asked.elapsed() >= BACK_WAIT {
                self.in_use
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .retain(|id| !away.contains(id));
                return Ok(list);
            }
            if !std::mem::replace(&mut told, true) {
                progress::say(format!(
                    "{} is no longer listed; waiting up to {} s for it to come back",
                    away.join(", "),
                    BACK_WAIT.as_secs()
                ));
            }
            tokio::time::sleep(BACK_ASK).await;
        }
    }

    /// The Android device that was alone within `ALONE_KEPT`, when adb still lists it and no other.
    async fn still_alone(&self) -> Option<String> {
        let (id, _) = self
            .alone
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .filter(|(_, at)| at.elapsed() < ALONE_KEPT)?;
        let list = self
            .source
            .list_asking(&|_| false, Asked::Kind("android:"))
            .await
            .ok()?;
        matches!(list.as_slice(), [one] if one.id == id).then_some(id)
    }

    async fn resolve_device(&self, requested: Option<&str>) -> Result<String, Error> {
        if requested.is_none()
            && let Some(id) = self.still_alone().await
        {
            return Ok(id);
        }
        let list = self.list_when_back(requested).await?;
        if requested.is_none() {
            *self.alone.lock().unwrap_or_else(|e| e.into_inner()) = match list.as_slice() {
                [one] if one.id.starts_with("android:") => Some((one.id.clone(), Instant::now())),
                _ => None,
            };
        }
        let summaries = || {
            list.iter()
                .map(|l| DeviceSummary {
                    id: l.id.clone(),
                    model: l.model.clone(),
                    os: l.os.clone().unwrap_or_default(),
                })
                .collect::<Vec<_>>()
        };
        let other = requested.and_then(|r| self.source.same_as(r));
        match other.as_deref().or(requested) {
            Some(r) => match list.iter().find(|l| names(&l.id, r)) {
                Some(l) => Ok(l.id.clone()),
                None => {
                    let called: Vec<&str> = list
                        .iter()
                        .filter(|l| called(l, r))
                        .map(|l| l.id.as_str())
                        .collect();
                    match called.as_slice() {
                        [] => {}
                        [one] => return Ok(one.to_string()),
                        several => {
                            return Err(Error::Refused {
                                detail: format!(
                                    "{} Simulators are called \"{r}\": {}; name one by its id",
                                    several.len(),
                                    several.join(", ")
                                ),
                            });
                        }
                    }
                    let list = self.source.list_asking(&|_| false, Asked::Named(r)).await?;
                    Err(Error::NoDevice {
                        requested: Some(r.to_string()),
                        connected: list
                            .iter()
                            .map(|l| DeviceSummary {
                                id: l.id.clone(),
                                model: l.model.clone(),
                                os: l.os.clone().unwrap_or_default(),
                            })
                            .collect(),
                        unasked: vec![],
                        off: self.source.off_named(r).await,
                    })
                }
            },
            None => match list.as_slice() {
                [] => Err(Error::NoDevice {
                    requested: None,
                    connected: vec![],
                    unasked: vec![],
                    off: self.source.off().await,
                }),
                [one] => Ok(one.id.clone()),
                _ => {
                    let ready: Vec<&Listed> = list
                        .iter()
                        .filter(|l| self.source.blocker(&l.id).is_none())
                        .collect();
                    let remembered = crate::start::remembered(&self.home)
                        .filter(|id| ready.iter().any(|l| l.id == *id));
                    match (ready.as_slice(), remembered) {
                        ([one], _) => Ok(one.id.clone()),
                        (_, Some(id)) => Ok(id),
                        _ => Err(Error::AmbiguousDevice {
                            connected: summaries(),
                        }),
                    }
                }
            },
        }
    }

    fn actor(&self, id: &str) -> mpsc::Sender<Job> {
        let spawn = || {
            actor::spawn(
                id.to_string(),
                self.source.clone(),
                self.home.clone(),
                self.secrets.clone(),
                self.ledger.clone(),
                self.scope.clone(),
                self.notices.clone(),
                self.stops.clone(),
            )
        };
        let mut actors = self.actors.lock().unwrap_or_else(|e| e.into_inner());
        let handle = actors.entry(id.to_string()).or_insert_with(spawn);
        if handle.jobs.is_closed() {
            *handle = spawn();
        }
        handle.jobs.clone()
    }

    /// Gives a device a person took over back to the agents: their calls that waited go on (decision D172).
    async fn hand_back(&self, id: &str, session: &str) {
        let ours = self
            .taken
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .is_some_and(|s| s == session);
        if !ours {
            return;
        }
        let _ = self
            .send(id, session, false, DisplayMode::Main, Call::HandBack)
            .await;
        self.taken
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(id);
        self.handed.notify_waiters();
        self.watchers
            .tell(json!({"kind": "takeover", "device": id, "on": false, "session": session}));
    }

    /// Waits while a person other than `session` has `id` taken over, and says so once. A client that goes away or
    /// cancels stops waiting, and the actor then runs nothing of the call (D1223).
    async fn wait_for_the_person(&self, id: &str, session: &str) {
        let mut said = false;
        loop {
            let handed = self.handed.notified();
            tokio::pin!(handed);
            handed.as_mut().enable();
            let held = self
                .taken
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(id)
                .is_some_and(|s| s != session);
            if !held {
                return;
            }
            if !said {
                said = true;
                progress::say(
                    "a person has taken this phone over on the live page; this call waits until they hand it back"
                        .into(),
                );
            }
            tokio::select! {
                () = handed => {}
                () = progress::gone() => return,
            }
        }
    }

    async fn send(
        &self,
        id: &str,
        session: &str,
        share: bool,
        display: DisplayMode,
        call: Call,
    ) -> Result<Value, Error> {
        if !matches!(
            call,
            Call::Take
                | Call::HandBack
                | Call::Person(_)
                | Call::Attach
                | Call::Release
                | Call::Forget
                | Call::ProfileEnd
                | Call::Teach(crate::wire::TeachParams { stop: true, .. })
        ) {
            self.wait_for_the_person(id, session).await;
        }
        if !matches!(
            call,
            Call::Release
                | Call::Forget
                | Call::ProfileEnd
                | Call::Attach
                | Call::HandBack
                | Call::Resume
        ) {
            self.stops.check(id)?;
        }
        let (reply, rx) = oneshot::channel();
        let gone = || Error::DeviceGone { id: id.to_string() };
        let display = match lane_of(id) {
            (_, Some(_)) => DisplayMode::Hidden,
            _ => display,
        };
        let terminal = !self
            .agents
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(session);
        let refused = (!share && call.takes_the_lease())
            .then(|| {
                let actors = self.actors.lock().unwrap_or_else(|e| e.into_inner());
                actors
                    .get(id)
                    .filter(|a| !a.jobs.is_closed())?
                    .held
                    .borrow()
                    .refuses(id, session)
            })
            .flatten();
        if let Some(busy) = refused {
            return Err(busy);
        }
        self.actor(id)
            .send(Job {
                session: session.to_string(),
                terminal,
                share,
                display,
                call,
                tell: progress::sink(),
                hangup: progress::hangup(),
                reply,
                queued: tokio::time::Instant::now(),
            })
            .await
            .map_err(|_| gone())?;
        let (result, phases, settles) = rx
            .await
            .map_err(|_| Error::Crashed { id: id.to_string() })?;
        let _ = PHASES.try_with(|p| p.borrow_mut().extend(phases));
        let _ = SETTLES.try_with(|s| s.borrow_mut().extend(settles));
        self.note(id, &result);
        result
    }

    /// Tells the person when a call ended in a state only they can leave, and forgets what the device needed once it
    /// answers. It never waits: the lookup of the device's name and the system's tool run apart from the call.
    fn note(&self, id: &str, result: &Result<Value, Error>) {
        let (need, what) = match result {
            Ok(_) => return self.notices.notifier.clear(id),
            Err(Error::NeedsUser { action }) => {
                (action.message(), notify::first_sentence(&action.hint()))
            }
            Err(Error::NeedsApproval {
                label,
                category,
                app,
                ..
            }) => (
                format!("approval {label}"),
                phonedriver_core::error::needs_approval(label, app.as_deref(), *category, &[]),
            ),
            Err(_) => return,
        };
        self.notices.tell(id, need, what);
    }

    /// Without a name, the devices that are off. With one (a model, any case, or an id), that device started,
    /// or `already` when a connected device has the name.
    async fn boot(&self, name: Option<&str>) -> Result<Value, Error> {
        let Some(name) = name else {
            return Ok(json!({"off": self.source.off().await}));
        };
        let connected = self
            .source
            .list_asking(&|_| false, Asked::Named(name))
            .await?;
        let booted = match connected.iter().find(|l| named(name, &l.id, &l.model)) {
            Some(on) => Some(Booted {
                device: DeviceSummary {
                    id: on.id.clone(),
                    model: on.model.clone(),
                    os: on.os.clone().unwrap_or_default(),
                },
                already: true,
            }),
            None => self.source.boot(name).await?,
        };
        let Some(Booted { device, already }) = booted else {
            let startable = match self.source.off().await.as_slice() {
                [] => "nothing can be started".into(),
                off => format!("can be started: {}", can_be_started(off)),
            };
            return Err(Error::Refused {
                detail: format!("no device named \"{name}\" is off; {startable}"),
            });
        };
        let mut reply = json!(device);
        if already {
            reply["already"] = json!(true);
        }
        Ok(reply)
    }

    async fn watch_devices(&self) -> Option<Value> {
        self.devices_of_the_farm(false, Asked::All).await.ok()
    }

    async fn devices(&self, asked: Asked<'_>) -> Result<Value, Error> {
        let mut out = Vec::new();
        for l in self.source.list_asking(&|_| false, asked).await? {
            let mut ids: Vec<String> = self
                .actors
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .keys()
                .filter(|id| lane_of(id).0 == l.id)
                .cloned()
                .collect();
            ids.sort();
            if ids.first() != Some(&l.id) {
                ids.insert(0, l.id.clone());
            }
            for id in ids {
                let held = self
                    .actors
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&id)
                    .filter(|a| !a.jobs.is_closed())
                    .map(|a| a.held.borrow().clone())
                    .unwrap_or_default();
                let hidden_display = held.hidden_display;
                let profile = held
                    .device
                    .as_ref()
                    .and_then(|d| d.profile())
                    .map(|p| p.user);
                if id != l.id && held.session.is_none() && hidden_display.is_none() {
                    continue;
                }
                out.push(DeviceEntry {
                    over: self.source.over(&id).filter(|w| !names(&l.id, w)),
                    also: self.source.also(&id),
                    id,
                    model: l.model.clone(),
                    os: l.os.clone().unwrap_or_default(),
                    tier: l.tier.clone(),
                    capabilities: l.capabilities,
                    lease_live: held.session.is_some() && held.live(),
                    lease_idle_s: held.idle().map(|idle| idle.as_secs()),
                    leased_by: held.session,
                    hidden_display,
                    profile,
                    connected: held.device.is_some(),
                    stopped: self.stops.get(&l.id),
                    not_answering: self.source.unanswered(&l.id),
                });
            }
        }
        Ok(serde_json::to_value(out).unwrap_or(Value::Null))
    }

    /// Serves until `shutdown`, or until 15 minutes pass with no client connected and no request.
    pub async fn serve(self: Arc<Self>, path: PathBuf) -> std::io::Result<()> {
        let listener = socket::listen(&path).await?;
        self.serve_on(listener).await
    }

    /// Writes this daemon's human token when called, so only a daemon that holds the socket ever replaces the one
    /// `phonedriver live` reads: a second daemon that lost the bind never gets here (decision D1160).
    pub fn serve_on(
        self: Arc<Self>,
        listener: socket::Listener,
    ) -> impl std::future::Future<Output = std::io::Result<()>> {
        if let Err(e) = human::keep(&self.home, &self.human) {
            eprintln!(
                "cannot write {}: {e}; the live page cannot answer questions or take a phone over",
                human::file(&self.home).display()
            );
        }
        self.accept(listener)
    }

    async fn accept(self: Arc<Self>, listener: socket::Listener) -> std::io::Result<()> {
        use interprocess::local_socket::traits::tokio::Listener as _;
        let mut pruned = Instant::now();
        loop {
            let deadline =
                *self.last_activity.lock().unwrap_or_else(|e| e.into_inner()) + IDLE_EXIT;
            tokio::select! {
                conn = listener.accept() => {
                    let Ok(stream) = conn else { continue };
                    self.touch();
                    let me = self.clone();
                    me.connections.fetch_add(1, Ordering::SeqCst);
                    tokio::spawn(async move {
                        me.clone().connection(stream).await;
                        me.connections.fetch_sub(1, Ordering::SeqCst);
                        me.touch();
                    });
                }
                () = self.stop.notified() => break,
                () = tokio::time::sleep_until(
                    pruned + Duration::from_millis(self.prune_every_ms.load(Ordering::SeqCst))
                ) => {
                    self.finish_sweep().await;
                    let home = self.home.clone();
                    *self.sweep.lock().await = Some(tokio::task::spawn_blocking(move || prune(home)));
                    pruned = Instant::now();
                }
                () = tokio::time::sleep_until(deadline) => {
                    let idle = self.connections.load(Ordering::SeqCst) == 0
                        && !self.farm.is_up()
                        && Instant::now() >= deadline;
                    if idle { break }
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
            }
        }
        self.finish_sweep().await;
        self.end_profiles().await;
        let until = Instant::now() + SHUTDOWN_GRACE;
        while self.connections.load(Ordering::SeqCst) > 0 && Instant::now() < until {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        Ok(())
    }

    /// Counts a command line's connection on the session `default`; true the first time another process has one open
    /// too, since the two then share one lease, one set of refs and one baseline (decision D1285).
    fn one_more_default_line(&self, pid: u64) -> bool {
        let mut lines = self.default_lines.lock().unwrap_or_else(|e| e.into_inner());
        let others = lines.keys().any(|p| *p != pid);
        *lines.entry(pid).or_default() += 1;
        others && !self.told_shared.swap(true, Ordering::SeqCst)
    }

    async fn connection(self: Arc<Self>, stream: socket::Stream) {
        let (read, mut write) = split(stream);
        let mut lines = BufReader::new(read).lines();
        let mut mcp = false;
        let mut sdk = false;
        let mut wants_progress = false;
        let mut sessions: Vec<String> = Vec::new();
        let mut greeted = false;
        let mut watching: Option<watch::Watching> = None;
        let mut video: Option<(mpsc::Receiver<video::Note>, AbortOnDrop)> = None;
        let mut took: Vec<(String, String)> = Vec::new();
        let mut pinned: Vec<(String, String)> = Vec::new();
        let mut shaped: Vec<(String, String)> = Vec::new();
        let mut profiles: Vec<(String, String)> = Vec::new();
        let mut queued: Option<String> = None;
        let mut hung_up = false;
        let mut legs = farm::Legs::default();
        let mut human = false;
        let mut hello: Option<Value> = None;
        let mut a_page = false;
        let mut default_line: Option<u64> = None;
        loop {
            if hung_up {
                break;
            }
            let line = tokio::select! {
                line = async { match queued.take() { Some(line) => Ok(Some(line)), None => lines.next_line().await } } => match line {
                    Ok(Some(line)) => line,
                    _ => break,
                },
                pushed = legs.pushed(), if legs.any() => {
                    let Some(note) = pushed else { continue };
                    if write.write_all(format!("{note}\n").as_bytes()).await.is_err() { break }
                    continue;
                }
                note = async { video.as_mut().unwrap().0.recv().await }, if video.is_some() => {
                    let Some(note) = note else { video = None; continue };
                    if write.write_all(note.line().as_bytes()).await.is_err() { break }
                    continue;
                }
                events = async { watching.as_mut().unwrap().next(|| self.watch_devices()).await }, if watching.is_some() => {
                    let mut dead = false;
                    for mut event in events {
                        if !human {
                            human::unanswerable(&mut event);
                        }
                        let note = json!({"jsonrpc": "2.0", "method": "watch", "params": event});
                        if write.write_all(format!("{note}\n").as_bytes()).await.is_err() {
                            dead = true;
                            break;
                        }
                    }
                    if dead { break }
                    continue;
                }
            };
            if rpc::is_cancel(&line) {
                continue;
            }
            let subscribed =
                (req_is_watch(&line) && watching.is_none()).then(|| self.watchers.subscribe());
            let mut frames = None;
            let (id, result) = match rpc::parse(&line) {
                Ok(mut req) => {
                    let session = req.params["session"]
                        .as_str()
                        .unwrap_or("default")
                        .to_string();
                    let was_human = human;
                    human |= human::presented(&mut req.params, &self.human);
                    if req.method == "hello" {
                        mcp |= req.params["client"] == "mcp";
                        sdk |= req.params["client"] == "sdk";
                        wants_progress = req.params["progress"] == true;
                        hello = Some(req.params.clone());
                    }
                    if let Some(said) = hello
                        .as_ref()
                        .filter(|_| req.method == "hello" || human != was_human)
                    {
                        let mut said = said.clone();
                        if human {
                            said["human"] = json!(true);
                        }
                        legs.remember_hello(&said);
                    }
                    if let Some(named) = req.params["session"].as_str()
                        && !sessions.iter().any(|s| s == named)
                    {
                        sessions.push(named.to_string());
                    }
                    if mcp && req.method == "resume" {
                        req.params["how"] = json!(FROM_AN_AGENTS_CLIENT);
                    }
                    if !human && human::only_the_person(&req.method, &req.params) {
                        let refused = RpcError::from(Error::Refused {
                            detail:
                                "only the live page takes a phone over, answers its questions or lets the agent go on from the page"
                                    .into(),
                        });
                        let out = format!("{}\n", rpc::reply(&req.id, Err(refused)));
                        if write.write_all(out.as_bytes()).await.is_err() {
                            break;
                        }
                        continue;
                    }
                    let (sink, mut said) = tokio::sync::mpsc::unbounded_channel();
                    let attach = req.params["attach"] == true;
                    let binary = req.method == "video"
                        && req.params.as_object_mut().and_then(|p| p.remove("binary"))
                            == Some(Value::Bool(true));
                    let env_call = (req.method == "env").then(|| {
                        (
                            req.params["action"] == "restore",
                            req.params["action"] == "set" && req.params["scoped"] == true,
                            req.params["device"].as_str().map(str::to_string),
                        )
                    });
                    let network_call = (req.method == "network").then(|| {
                        (
                            req.params["clear"] == true
                                || req.params["profile"]
                                    .as_str()
                                    .is_some_and(|p| p.eq_ignore_ascii_case("full")),
                            req.params["scoped"] == true && req.params["profile"].is_string(),
                            req.params["device"].as_str().map(str::to_string),
                        )
                    });
                    let profile_call = (req.method == "profile")
                        .then(|| (req.params["action"] == "rm", req.params["scoped"] == true));
                    let watched = self.watchers.watching();
                    let secrets = if watched {
                        self.secrets
                            .with(secrets::carried(&req.method, &req.params))
                    } else {
                        Vec::new()
                    };
                    let hangup = Arc::new(AtomicBool::new(false));
                    let (result, remote) = {
                        let call = progress::hung_up_by(
                            Some(hangup.clone()),
                            progress::told((wants_progress || watched).then_some(sink), async {
                                match self.target(&req.method, &req.params).await {
                                    Ok(farm::Target::Local) => {
                                        (self.call(&session, &req.method, req.params).await, false)
                                    }
                                    Ok(farm::Target::Host { host, mut params }) => {
                                        if human {
                                            params["human"] = json!(true);
                                        }
                                        let params =
                                            if matches!(req.method.as_str(), "act" | "batch") {
                                                self.with_orders(&session, &params)
                                            } else {
                                                Ok(params)
                                            };
                                        match params {
                                            Ok(params) => (
                                                self.relay(
                                                    &mut legs,
                                                    &host,
                                                    &req.id,
                                                    &req.method,
                                                    &params,
                                                )
                                                .await,
                                                true,
                                            ),
                                            Err(e) => (Err(e), false),
                                        }
                                    }
                                    Err(e) => (Err(e), false),
                                }
                            }),
                        );
                        tokio::pin!(call);
                        loop {
                            tokio::select! {
                                result = &mut call => break result,
                                line = lines.next_line(), if queued.is_none() => match line {
                                    Ok(Some(line)) if rpc::is_cancel(&line) => {
                                        hangup.store(true, Ordering::SeqCst);
                                    }
                                    Ok(Some(line)) => queued = Some(line),
                                    _ => {
                                        hung_up = true;
                                        hangup.store(true, Ordering::SeqCst);
                                        if req.method != "wait" {
                                            break call.await;
                                        }
                                        break (Err(RpcError::from(Error::Refused {
                                            detail: "the client went away".into(),
                                        })), false);
                                    }
                                },
                                Some(message) = said.recv() => {
                                    if watched {
                                        let mut told = json!(message);
                                        secrets::hide_value(&mut told, &secrets);
                                        self.watchers.tell(json!({"kind": "progress", "session": session, "message": told}));
                                    }
                                    if !wants_progress {
                                        continue;
                                    }
                                    let note = json!({"jsonrpc": "2.0", "method": "progress", "params": {"message": message}});
                                    if write.write_all(format!("{note}\n").as_bytes()).await.is_err() {
                                        break call.await;
                                    }
                                }
                            }
                        }
                    };
                    let mut result = result;
                    let early = legs.take_notes();
                    if binary && let Ok(started) = &mut result {
                        started["binary"] = json!(true);
                        let local = (!remote)
                            .then(|| started["device"].as_str())
                            .flatten()
                            .map(|device| (device.to_string(), session.clone(), attach));
                        video = None;
                        frames = Some((local, early));
                    } else {
                        for note in early {
                            let _ = write.write_all(format!("{note}\n").as_bytes()).await;
                        }
                    }
                    if req.method == "watch" && !remote && self.farm.is_up() {
                        self.merge_watch(&mut legs, &session, &mut result).await;
                    }
                    if req.method == "watch"
                        && !human
                        && let Ok(state) = &mut result
                    {
                        state["approvals"]
                            .as_array_mut()
                            .into_iter()
                            .flatten()
                            .for_each(human::unanswerable);
                    }
                    while let Ok(message) = said.try_recv() {
                        if watched {
                            let mut told = json!(message);
                            secrets::hide_value(&mut told, &secrets);
                            self.watchers.tell(
                                json!({"kind": "progress", "session": session, "message": told}),
                            );
                        }
                        if wants_progress {
                            let note = json!({"jsonrpc": "2.0", "method": "progress", "params": {"message": message}});
                            let _ = write.write_all(format!("{note}\n").as_bytes()).await;
                        }
                    }
                    if req.method == "video"
                        && !binary
                        && !remote
                        && video.is_none()
                        && let Ok(started) = &result
                        && let Some(device) = started["device"].as_str()
                    {
                        let (tx, rx) = mpsc::channel(VIDEO_QUEUE);
                        let task = tokio::spawn(self.clone().stream_video(
                            device.to_string(),
                            session.clone(),
                            attach,
                            tx,
                        ));
                        video = Some((rx, AbortOnDrop(task)));
                    }
                    if let Some((restored, scoped, named)) = env_call
                        && !remote
                        && result.is_ok()
                        && (restored || scoped)
                        && let Ok(device) = self.resolve(named.as_deref()).await
                    {
                        let pin = (device, session.clone());
                        pinned.retain(|p| p != &pin);
                        if scoped {
                            pinned.push(pin);
                        }
                    }
                    if let Some((cleared, scoped, named)) = network_call
                        && !remote
                        && result.is_ok()
                        && (cleared || scoped)
                        && let Ok(device) = self.resolve(named.as_deref()).await
                    {
                        let shape = (device, session.clone());
                        shaped.retain(|s| s != &shape);
                        if scoped && !cleared {
                            shaped.push(shape);
                        }
                    }
                    if let Some((removed, scoped)) = profile_call
                        && !remote
                        && let Ok(r) = &result
                        && let Some(device) = r["device"].as_str()
                    {
                        let made = (device.to_string(), session.clone());
                        if removed {
                            profiles.retain(|p| *p != made);
                        } else if scoped && r["made"] == true {
                            profiles.push(made);
                        }
                    }
                    if req.method == "takeover"
                        && !remote
                        && let Ok(r) = &result
                        && r["taken"] == true
                        && let Some(device) = r["device"].as_str()
                    {
                        took.push((device.to_string(), session.clone()));
                    }
                    if let (Some(rx), Ok(state)) = (subscribed, &result) {
                        watching = Some(watch::Watching::new(rx, &state["devices"]));
                    }
                    if human && watching.is_some() && !a_page {
                        a_page = true;
                        self.pages.fetch_add(1, Ordering::SeqCst);
                    }
                    if req.method == "hello" && result.is_ok() && !greeted {
                        greeted = true;
                        self.greeted.fetch_add(1, Ordering::SeqCst);
                        if let Some(said) = &hello
                            && said["client"] == "cli"
                            && session == "default"
                            && let Some(pid) = said["pid"].as_u64()
                            && let Ok(r) = &mut result
                        {
                            default_line = Some(pid);
                            if self.one_more_default_line(pid) {
                                r["note"] = json!(SHARED_DEFAULT);
                            }
                        }
                    }
                    (req.id, result)
                }
                Err(e) => (Value::Null, Err(e)),
            };
            let out = format!("{}\n", rpc::reply(&id, result));
            if write.write_all(out.as_bytes()).await.is_err() {
                break;
            }
            if let Some((local, early)) = frames {
                self.binary_video(&mut lines, &mut write, local, &mut legs, early)
                    .await;
                break;
            }
        }
        if greeted {
            self.greeted.fetch_sub(1, Ordering::SeqCst);
        }
        if let Some(pid) = default_line {
            let mut lines = self.default_lines.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(open) = lines.get_mut(&pid) {
                *open -= 1;
                if *open == 0 {
                    lines.remove(&pid);
                }
            }
        }
        if a_page {
            self.pages.fetch_sub(1, Ordering::SeqCst);
        }
        for (device, session) in took {
            self.hand_back(&device, &session).await;
        }
        for (device, session) in pinned {
            self.put_back_abandoned_pin(&device, &session).await;
        }
        for (device, session) in shaped {
            self.clear_abandoned_network(&device, &session).await;
        }
        for (device, session) in profiles {
            self.remove_abandoned_profile(&device, &session).await;
        }
        if mcp || sdk {
            for session in sessions {
                self.forget(&session).await;
            }
        }
    }

    /// Ends a session that will not come back: an MCP server's name is its process id. An MCP client that exits or is
    /// killed never sends `release`, and its lease would otherwise block the next agent until it lapses. A command
    /// line session is kept, because each command is its own connection and `save` comes after the run.
    async fn forget(&self, session: &str) {
        self.send_to_all(session, || Call::Forget).await;
        self.traces.close(session);
        self.told
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(session);
        self.agents
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(session);
    }

    /// A replay pinned the environment for its run and its connection went without putting it back: it was stopped
    /// with Ctrl-C, killed, or its terminal closed (D533).
    async fn put_back_abandoned_pin(&self, device: &str, session: &str) {
        let restore = Call::Env(EnvParams {
            action: Some(EnvAction::Restore),
            values: Default::default(),
            scoped: true,
        });
        match self
            .send(device, session, false, DisplayMode::Main, restore)
            .await
        {
            Ok(r) => eprintln!(
                "the client that pinned the environment of {device} went away: {}",
                r["line"].as_str().unwrap_or_default()
            ),
            Err(e) => eprintln!(
                "the client that pinned the environment of {device} went away, and putting it back failed: {e}"
            ),
        }
    }

    /// A matrix run put the device on a network for one cell and its connection went without putting it back: it was
    /// stopped with Ctrl-C, killed, or its terminal closed (decision D1143).
    async fn clear_abandoned_network(&self, device: &str, session: &str) {
        let clear = Call::Network(crate::wire::NetworkParams {
            clear: true,
            ..Default::default()
        });
        match self
            .send(device, session, false, DisplayMode::Main, clear)
            .await
        {
            Ok(_) => eprintln!(
                "the client that put {device} on a network for a run went away: its network is the device's own again"
            ),
            Err(e) => eprintln!(
                "the client that put {device} on a network for a run went away, and putting the network back failed: {e}"
            ),
        }
    }

    /// A replay made a profile for its run and its connection went without removing it (D617).
    async fn remove_abandoned_profile(&self, device: &str, session: &str) {
        if let Err(e) = self
            .send(device, session, false, DisplayMode::Main, Call::ProfileEnd)
            .await
        {
            eprintln!(
                "the client that made a profile on {device} went away, and removing it failed: {e}"
            );
        }
    }

    /// Removes every lane's profile before the daemon goes: nothing else would. One still being made is waited for.
    async fn end_profiles(&self) -> Value {
        let lanes: Vec<String> = self
            .actors
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|(_, a)| {
                let held = a.held.borrow();
                held.profile || held.recording
            })
            .map(|(id, _)| id.clone())
            .collect();
        let mut reply = json!({});
        for id in lanes {
            let call = self.send(&id, "daemon", false, DisplayMode::Main, Call::ProfileEnd);
            let why = match tokio::time::timeout(PROFILE_END_LIMIT, call).await {
                Ok(Ok(r)) => {
                    gather_profiles(&mut reply, &r);
                    continue;
                }
                Ok(Err(e)) => e.to_string(),
                Err(_) => format!(
                    "the lane was still busy after {} s",
                    PROFILE_END_LIMIT.as_secs()
                ),
            };
            let left = json!({"profiles_left": [{"device": id, "user": null, "error": why}]});
            gather_profiles(&mut reply, &left);
        }
        reply
    }

    /// Ends the leases a session holds on every device.
    /// Releases every device the session holds. The reply lists the settings still changed on them, as a release
    /// of one device does.
    async fn release_everywhere(&self, session: &str) -> Value {
        self.orders
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(session);
        let replies = self.send_to_all(session, || Call::Release).await;
        let changed: Vec<Value> = replies
            .iter()
            .filter_map(|r| r["settings_changed"].as_array())
            .flatten()
            .cloned()
            .collect();
        let mut reply = if changed.is_empty() {
            json!({})
        } else {
            json!({"settings_changed": changed})
        };
        for r in &replies {
            gather_profiles(&mut reply, r);
        }
        if let Some(ended) = replies.iter().find_map(|r| r.get("recording_ended")) {
            reply["recording_ended"] = ended.clone();
        }
        reply
    }

    async fn send_to_all(&self, session: &str, call: impl Fn() -> Call) -> Vec<Value> {
        let ids: Vec<String> = self
            .actors
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .cloned()
            .collect();
        let mut replies = Vec::new();
        for id in ids {
            if let Ok(reply) = self
                .send(&id, session, false, DisplayMode::Main, call())
                .await
            {
                replies.push(reply);
            }
        }
        replies
    }
}

const VIDEO_QUEUE: usize = 32;

fn gather_profiles(into: &mut Value, reply: &Value) {
    for field in ["profiles_removed", "profiles_left"] {
        let Some(more) = reply[field].as_array() else {
            continue;
        };
        match into[field].as_array_mut() {
            Some(held) => held.extend(more.iter().cloned()),
            None => into[field] = json!(more),
        }
    }
}

struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

fn req_is_watch(line: &str) -> bool {
    rpc::parse(line).is_ok_and(|r| r.method == "watch")
}

fn act_error(e: &serde_json::Error, params: &Value) -> RpcError {
    let kind = params["action"]["kind"].as_str().unwrap_or_default();
    let message = e.to_string();
    if message.starts_with(&format!("unknown variant `{kind}`")) && kind.len() <= 32 {
        return RpcError::invalid_params(format!(
            "this daemon does not know the action `{kind}`: it is older than the client, so run `phonedriver daemon stop` and repeat the command to start a new one"
        ));
    }
    if message.starts_with("unknown variant")
        && message.contains("expected one of")
        && kind.len() <= 32
    {
        let expected = message.split("expected one of").nth(1).unwrap_or_default();
        return RpcError::invalid_params(format!(
            "the {kind} action has a value that is not allowed; expected one of{}",
            expected.split(" at line").next().unwrap_or_default()
        ));
    }
    RpcError::invalid_params(format!(
        "the {kind} action is malformed: {}",
        crate::wire::malformed_reason(e)
    ))
}

/// The reply of a `set` that stopped, as the error of the field it could not set: its code and message, and in
/// `data` where it stopped (`set`) and the screen after it.
fn set_stopped(stop: &Value, reply: &Value, simulator: bool) -> RpcError {
    let code = stop["error"]["code"].as_i64().unwrap_or(-32603) as i32;
    let message = stop["error"]["message"].as_str().unwrap_or_default();
    let mut data = stop["error"]["data"].clone();
    if let Some(data) = data.as_object_mut() {
        data.insert("set".into(), stop["set"].clone());
        if let Some(screen) = reply["observation"]["text"]
            .as_str()
            .filter(|text| !text.is_empty())
        {
            data.insert("screen".into(), json!(screen));
        }
        if let Some(crashed) = reply.get("crashed") {
            data.insert("fault".into(), crashed.clone());
            if simulator {
                data.insert("simulator".into(), json!(true));
            }
        }
    }
    RpcError::new(code, message, data)
}

const FROM_AN_AGENTS_CLIENT: &str = "mcp";

/// Who let a stopped agent go on (decisions D238, D255). From an agent's MCP client only the person's word does: the
/// answer to the question the client showed them, which must be about this stop, or the agent's word that the person
/// said yes. The CLI says whether it ran in a terminal; without one it is an agent passing on the person's word.
fn resumed_by(id: &str, stopped: &stop::Stop, params: &Value) -> Result<&'static str, Error> {
    match params["how"].as_str() {
        Some(FROM_AN_AGENTS_CLIENT) => {}
        Some("page") => return Ok("the live page"),
        Some("terminal") => return Ok("a terminal"),
        _ => return Ok("the agent's word that the person agreed"),
    }
    let label = format!("Let the agent use {id} again");
    let details = vec![stopped.detail()];
    let approval = serde_json::from_value::<crate::wire::Approval>(params["approval"].clone()).ok();
    let approved = serde_json::from_value::<crate::wire::Approved>(params["approved"].clone()).ok();
    match (approval, approved) {
        (Some(crate::wire::Approval::Autonomous), _) => {
            Ok("the agent's word that the person agreed")
        }
        (Some(crate::wire::Approval::Once | crate::wire::Approval::Session), Some(shown))
            if shown.label == label && shown.details == details =>
        {
            Ok("the person's answer to the agent's question")
        }
        _ => Err(Error::NeedsApproval {
            label,
            category: phonedriver_core::error::Category::Resume,
            app: None,
            details,
        }),
    }
}
