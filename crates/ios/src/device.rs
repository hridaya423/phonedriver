//! `IosDevice`: the `Device` port over the PhonedriverRunner, Simulator tier (architecture 7, 7.3).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine;
use phonedriver_core::calendar::CalendarNames;
use phonedriver_core::device::{
    App, AppExit, AppId, AppOp, Button, Capabilities, ClipboardOp, DeviceApps, DeviceCore,
    DeviceEnvironment, DeviceEvent, DeviceFiles, DeviceInfo, DeviceInput, DeviceObserve,
    DeviceScreen, FrameRef, Gesture, Image, ImageFormat, Installed, Key, LogReply, LogRequest,
    Quality, Recorded, Result, ScreenState, ShellReply, ShellRequest, TextInput, Url, host_shell,
};
use phonedriver_core::element::{Element, Role};
use phonedriver_core::error::{Error, Op};
use phonedriver_core::geometry::{Rect, Size};
use phonedriver_core::network::{LogWait, LogWaited};
use phonedriver_core::notice::Notices;
use phonedriver_core::raw::RawTree;
use phonedriver_video::frame_store::{Frame, FrameStore};
use serde_json::{Value, json};
use tokio::sync::{Notify, broadcast, watch};
use tokio::task::JoinHandle;
use tokio::time::Instant;

use idevice::ReadWrite;
use idevice::provider::IdeviceProvider;
use idevice::services::installation_proxy::InstallationProxyClient;

use crate::covered;
use crate::map;
use crate::meters::{self, Measured, Want};
use crate::pasteboard::{self, Pasteboard};
use crate::runner::Runner;
use crate::simio::{Frames, Seen, SimIo};
use crate::simtree;
use crate::simulator::{
    PHYSICAL_PUSH, Simulator, check_push_payload, log_stream_command, privacy_service, shell_args,
    simctl, simctl_follow, simctl_shell, simctl_with_input, spawn_args,
};
use crate::transport::{Link, Services, Tunnel};

/// How many levels of the app's accessibility tree a read asks for. React Native nests views deeper than 30. XCTest
/// fails the whole read with `kAXErrorIllegalArgument` when it is asked for 63 or more and the screen is that deep
/// (iOS 26.5 simulator); asked for 62 it returns the screen cut at 62, and the runner reads on below what it cut
/// (decision D4).
const SNAPSHOT_DEPTH: u32 = 62;

/// Luma pixels per point for settle polls: one sample per 4x4 points, as architecture 4.6 measures change.
const POLL_SCALE: f32 = 0.25;
/// After an input or a visible change, settle polls back to back for this long; after that, at `IDLE_POLL`.
const ACTIVE_WINDOW: Duration = Duration::from_secs(3);
const IDLE_POLL: Duration = Duration::from_millis(500);
const RECORDER_START: Duration = Duration::from_secs(10);
const RECORDER_FINISH: Duration = Duration::from_secs(30);
/// For this long after the host last used the device, the poller keeps its screen awake (decision D56). It is the
/// length of a session's hold on a device, so a phone does not lock under an agent that still holds it.
const KEEP_AWAKE: Duration = Duration::from_secs(600);
/// Auto-Lock's shortest setting is 30 s; a nudge every 10 s held an iPhone 13 Pro Max awake at that setting.
const NUDGE_EVERY: Duration = Duration::from_secs(10);
/// The nudge is a Shift key event, and an iPhone that gets one hides its on-screen keyboard for about 1.2 s and shows
/// it again: with a field focused that happened every 10 s, in the middle of a tap or a read (the Testbed's keyboard
/// events, 5% of the taps that followed a `type`). With the keyboard up it is sent only after this long without a call.
const KEYBOARD_QUIET: Duration = Duration::from_secs(20);
/// And then every 25 s, inside Auto-Lock's shortest setting of 30 s.
const KEYBOARD_NUDGE_EVERY: Duration = Duration::from_secs(25);

fn lists_a_keyboard(wire: &Value) -> bool {
    wire["nodes"]
        .as_array()
        .is_some_and(|nodes| nodes.iter().any(|n| n["cls"] == "XCUIElementTypeKeyboard"))
}

/// The lock state a device reports: a locked Simulator is not secure (D355).
fn lock_state(locked: bool, simulator: bool) -> ScreenState {
    ScreenState {
        on: true,
        locked,
        secure: locked && !simulator,
        focused: true,
        assumed: false,
    }
}

/// Never on a Simulator: it ignores the nudge's key event (D56), and the request held the runner for about 220 ms, so
/// a read that came meanwhile waited for it (decision D287).
fn nudge_is_due(
    simulator: bool,
    since_use: Duration,
    since_nudge: Duration,
    locked: bool,
    keyboard: bool,
) -> bool {
    let (quiet, every) = if keyboard {
        (since_use >= KEYBOARD_QUIET, KEYBOARD_NUDGE_EVERY)
    } else {
        (true, NUDGE_EVERY)
    };
    !simulator && !locked && quiet && since_use < KEEP_AWAKE && since_nudge >= every
}
const ACTIVE_CHANGE_PT2: f32 = 128.0;
const EVENT_BACKLOG: usize = 16;
/// How `simio` ends its answer when the accessibility translator names no application in front.
const NO_FRONT_APP: &str = "the Simulator reports no frontmost application";
/// How long a read asks again for the application in front. Each of those answers takes `simio` 3 s. On iOS 27 a
/// restarted translator answered only from about 12 to 15 s after `bootstatus` at load average 10 to 13, six boots
/// of six (decision D850).
const FRONT_APP_WAIT: Duration = Duration::from_secs(25);

/// While an app starts, the runner's snapshot fails with `kAXErrorServerNotFound` until the app's accessibility
/// server answers, or still reports the app that was in front: for about 1.3 s after `simctl launch` returns for
/// Settings (iOS 26.5 Simulator, every launch).
const APP_START_WAIT: Duration = Duration::from_secs(5);
const APP_START_RETRY: Duration = Duration::from_millis(100);
/// How long a read that caught an empty bar over the keys is made again: a SwiftUI keyboard toolbar was empty for
/// about 0.12 s after its number pad showed (iOS 27.0, decision D945).
const BAR_FILLS_WAIT: Duration = Duration::from_secs(1);
/// The first reads after a `launch` wait this long for the app's accessibility server. Observed once in about 40
/// `dev --once` runs on the iOS 26.5 Simulator (a machine in use by other builds): a launch step failed with
/// `runner tree: Error getting main window kAXErrorServerNotFound` after the 5 s above, and 100 launches later
/// (25 of them under a CPU load of 80) it did not come back. A read that finds the app answers at once, so the
/// longer wait costs only an app that never becomes readable.
const LAUNCH_READ_WAIT: Duration = Duration::from_secs(15);
/// A read that fails with `kAXErrorServerNotFound` past the 5 s waits as long as a launch does when an app of the
/// Simulator started less than this ago.
const APP_JUST_STARTED: Duration = Duration::from_secs(20);

/// A Simulator's helper that fails because the Simulator was shut down, or is starting again (`the Simulator's display
/// has no screen buffer`, `Mach port not connected, device may not be ready yet`: seen on a Simulator the runner's
/// `xcodebuild` was booting again after a shutdown), says so in the words every other call uses, and not `run doctor`.
fn gone_when_not_ready(e: Error, shut_down: bool, udid: &str) -> Error {
    let not_ready = |detail: &str| {
        detail.contains("display has no screen buffer")
            || detail.contains("Mach port not connected")
    };
    match e {
        Error::Transport { detail } if shut_down || not_ready(&detail) => Error::DeviceGone {
            id: format!("sim:{udid}"),
        },
        other => other,
    }
}

/// A tree read takes the helper 0.1 to 1 s, and 3 s when the Simulator names no app in front, which one shutting down
/// does (decision D844). A read that takes longer than this asks after the Simulator's state while it waits.
const SHUTDOWN_LOOK_AFTER: Duration = Duration::from_secs(1);
/// `simctl list` takes about 70 ms; asked this often while a read waits.
const SHUTDOWN_LOOK_EVERY: Duration = Duration::from_millis(500);

/// `read`, or `None` once `going_down` says the Simulator is shutting down while `read` still waits.
async fn unless_going_down<T, D: Future<Output = bool>>(
    read: impl Future<Output = T>,
    going_down: impl Fn() -> D,
) -> Option<T> {
    let gone = async {
        tokio::time::sleep(SHUTDOWN_LOOK_AFTER).await;
        while !going_down().await {
            tokio::time::sleep(SHUTDOWN_LOOK_EVERY).await;
        }
    };
    tokio::select! {
        biased;
        done = read => Some(done),
        () = gone => None,
    }
}

/// A Simulator takes up to this long after the lock button for SpringBoard to say it is locked: 0.2 to 1.1 s measured,
/// and an action sent in between reaches a screen that locks under it (`ok tapped · new screen`, and the app's log
/// had no tap, 5 of 10 `press lock` then `tap` pairs on an iOS 26.5 Simulator).
const LOCK_SETTLE: Duration = Duration::from_secs(3);

/// Waits until `locked` is true, for at most `max`; whether it became true.
async fn until_locked(locked: &AtomicBool, max: Duration) -> bool {
    let deadline = Instant::now() + max;
    while !locked.load(Ordering::Relaxed) {
        if Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    true
}

/// How long a read waits for an app that is not readable yet: longer in the 15 s after a launch.
fn read_wait(launched_ago: Option<Duration>) -> Duration {
    match launched_ago {
        Some(ago) if ago < LAUNCH_READ_WAIT => LAUNCH_READ_WAIT,
        _ => APP_START_WAIT,
    }
}

/// Runs `read` until it answers or fails with something other than an app that is not readable yet; an app still not
/// readable after `wait` ends with the reader's own text and how long it waited.
async fn read_when_the_app_registers<F, Fut, R, RFut>(
    wait: Duration,
    mut read: F,
    started_just_now: R,
) -> Result<Value>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<Value>>,
    R: Fn() -> RFut,
    RFut: std::future::Future<Output = bool>,
{
    let began = Instant::now();
    let mut deadline = began + wait;
    let mut asked = false;
    loop {
        match read().await {
            Err(e) if map::app_not_readable_yet(&e) => {
                if Instant::now() >= deadline {
                    let longer = began + LAUNCH_READ_WAIT;
                    if !asked && deadline < longer && map::app_server_not_found(&e) {
                        asked = true;
                        if started_just_now().await {
                            deadline = longer;
                            continue;
                        }
                    }
                    if Instant::now() >= deadline {
                        return Err(match e {
                            Error::Transport { detail } => Error::Transport {
                                detail: format!(
                                    "{detail} (the app was not readable after {} s)",
                                    (Instant::now() - began).as_secs().max(wait.as_secs())
                                ),
                            },
                            other => other,
                        });
                    }
                }
                tokio::time::sleep(APP_START_RETRY).await;
            }
            other => return other,
        }
    }
}

/// The translator answers with the application alone, no frame and no children, while `AccessibilityEnabled` is 0
/// in the Simulator, as it is on one booted a minute before and again after an XCTest session ends. phonedriver
/// writes both preferences when it connects: an app started after that answers at once (36 nodes, 0 s to 3 s after
/// the write, 2026-11-28), and one that was running, or started while they were 0, answers once it takes up
/// `AX_CHANGED` (decision D318): about a second later on iOS 26.5, 1.75 s on iOS 27.0. This is how long it gets
/// once the writes and the notice are done, which take about 0.95 s (decision D893).
const AX_TURNED_ON_WAIT: Duration = Duration::from_secs(3);
/// Characters per second for paste mode. A synthesized Cmd+V does not paste text another app put on the
/// pasteboard (observed on the iOS 26.5 Simulator), so paste types through the runner's text input at a speed
/// that still entered 102 mixed characters exactly in 267 ms; keys mode types at the runner's default 60. A Simulator
/// whose runner is not started types through simio's HID keys instead, paced so Shift holds, where no smart
/// punctuation can change the text (D93, D1155).
const PASTE_SPEED: u32 = 5000;

/// The runner requests that enter `t`. The first modified key after an app starts is dropped (iOS 26.5), so a bare
/// Shift goes before the select-all of a long erase.
fn typed(t: &TextInput) -> Result<Vec<serde_json::Value>> {
    Ok(match t {
        TextInput::Paste(text) | TextInput::PasteSecret(text) => {
            vec![json!({"op": "type", "text": text, "speed": PASTE_SPEED})]
        }
        TextInput::Keystrokes(text)
            if text.len() > phonedriver_core::device::LONG_ERASE
                && text.bytes().all(|b| b == 8) =>
        {
            vec![
                json!({"op": "awake"}),
                json!({"op": "key", "key": "a", "modifiers": ["command"]}),
                json!({"op": "type", "text": "\u{8}"}),
            ]
        }
        TextInput::Keystrokes(text) => vec![json!({"op": "type", "text": text})],
        TextInput::SetValue(_) | TextInput::SetSecret(_) => {
            return Err(Error::Unsupported {
                op: Op::Text,
                reason: "the iOS runner cannot set a field's value; use paste or keys",
            });
        }
    })
}

/// The software keyboard goes while simio's hardware keyboard is attached and comes back 1.04 to 1.13 s after it is
/// detached (3 of 3, iPhone 17 Pro Simulator, iOS 26.5), so keys typed into a focused field wait for it, as the
/// runner's typing leaves it up (decision D1155).
const KEYBOARD_BACK_WAIT: Duration = Duration::from_secs(2);
const KEYBOARD_BACK_POLL: Duration = Duration::from_millis(100);

/// XCTest ends a tap answered at its lift within 10 s of it (the runner's own deadline), so a `landed` that has not
/// come 5 s after that is from a runner that hangs, and the next input is not held behind it (decision D1170).
#[cfg(not(test))]
const LANDED_WAIT: Duration = Duration::from_secs(15);
#[cfg(test)]
const LANDED_WAIT: Duration = Duration::from_secs(2);

/// `1` types a Simulator's secrets as keys, as any text, instead of setting them on their field: for a web page's
/// field, which cannot be set. Keys can reach an app that comes up while they are sent (decision D625).
const SIM_SECRET_KEYS: &str = "PHONEDRIVER_SIM_SECRET_KEYS";

/// `0` sends a Simulator's touches through the runner, as a physical iPhone's go, instead of simio's HID (decision
/// D670).
const SIM_HID: &str = "PHONEDRIVER_SIM_HID";

/// `1` makes a Simulator read its tree and press its buttons through the runner, which is started with the device,
/// as before decision D156: one run with it tells whether a change in a Simulator's behaviour comes from simio's reads.
pub const SIM_RUNNER: &str = "PHONEDRIVER_SIM_RUNNER";

/// A Simulator's runner, started when something needs it (decision D156): text, several fingers, a tap that starts
/// where a banner may be, and every screen simio's tree cannot show. A physical device's runner is started first.
struct Lazy {
    udid: String,
    home: std::path::PathBuf,
    cell: tokio::sync::Mutex<Option<Arc<Runner>>>,
}

impl Lazy {
    fn waiting(udid: &str, home: &Path) -> Lazy {
        Lazy {
            udid: udid.to_string(),
            home: home.to_path_buf(),
            cell: tokio::sync::Mutex::new(None),
        }
    }

    fn started(udid: &str, home: &Path, runner: Runner) -> Lazy {
        Lazy {
            cell: tokio::sync::Mutex::new(Some(Arc::new(runner))),
            ..Lazy::waiting(udid, home)
        }
    }

    async fn get(&self) -> Result<Arc<Runner>> {
        let mut cell = self.cell.lock().await;
        if let Some(runner) = cell.as_ref() {
            return Ok(runner.clone());
        }
        let runner = Arc::new(Runner::start(&self.udid, &self.home).await?);
        *cell = Some(runner.clone());
        Ok(runner)
    }

    fn peek(&self) -> Option<Arc<Runner>> {
        self.cell.try_lock().ok()?.clone()
    }

    /// Sends `req` to the runner once: an input that failed after it was sent may have reached the screen.
    async fn send<F: Future<Output = bool>>(
        &self,
        op: Op,
        req: Value,
        still_booted: impl FnOnce() -> F,
    ) -> Result<Value> {
        let runner = self.get().await?;
        let sent = runner.client.request(op, req).await;
        if !matches!(sent, Err(Error::DeviceGone { .. })) || !still_booted().await {
            return sent;
        }
        // Seen with the runner killed between two calls (iOS 26.5 Simulator): the next `open` answered that the
        // Simulator had been shut down, and said to boot it (decision D753).
        self.forget(&runner).await;
        Err(Error::Transport {
            detail: "the XCTest runner stopped under this input, which may or may not have reached the screen; the next call starts another, and `phonedriver snapshot` shows the screen".into(),
        })
    }

    /// Sends a read. A Simulator's runner that another process started and left (a `device_live` run) stopped while
    /// the Simulator stayed booted, and the next call answered `disconnected` (D270): a read that finds the runner
    /// gone while `still_booted` says the Simulator is there goes once more to a runner found or started again.
    async fn read<F: Future<Output = bool>>(
        &self,
        op: Op,
        req: Value,
        still_booted: impl FnOnce() -> F,
    ) -> Result<Value> {
        let runner = self.get().await?;
        let first = runner.client.request(op, req.clone()).await;
        if !matches!(first, Err(Error::DeviceGone { .. })) || !still_booted().await {
            return first;
        }
        self.forget(&runner).await;
        self.get().await?.client.request(op, req).await
    }

    /// Drops `dead` unless another call already replaced it, so the next `get` finds or starts a runner again.
    async fn forget(&self, dead: &Arc<Runner>) {
        let mut cell = self.cell.lock().await;
        if cell.as_ref().is_some_and(|r| Arc::ptr_eq(r, dead)) {
            *cell = None;
        }
    }
}

/// What a Simulator's tree reads go through while simio serves them: until the runner is needed, then the runner for
/// the rest of the session, so that the elements of one screen are never listed from two sources.
struct Reads {
    simio: AtomicBool,
    /// Whether simio also presses the home and lock buttons and takes screenshots: true from the start of a Simulator
    /// that did not start its runner with it.
    direct: bool,
    /// Whether simio sends a Simulator's touches: true unless [`SIM_HID`] is `0`.
    hid: bool,
    /// Whether simio can send HID keyboard events with a hardware keyboard toggle; cleared on attach failure.
    simio_keyboard: AtomicBool,
    /// True while `type_in_runs` is sending a whole string that simio's HID keyboard cannot handle intact.
    skip_simio_keys: AtomicBool,
    /// The text `type_in_runs` sends through simio's HID keyboard, while it does (decision D1172).
    hid_runs: Mutex<Option<HidRuns>>,
    /// A text cut short between its runs left simio's hardware keyboard attached; whoever takes simio next detaches
    /// it first.
    release_due: Arc<AtomicBool>,
    /// How long a read waits for an app that answers with itself alone.
    ready_wait: Duration,
    /// Accessibility being turned on as the Simulator connected, which a read that finds no frame waits for before
    /// it turns it on again (decision D318).
    accessibility: Mutex<Option<JoinHandle<()>>>,
}

/// A text typed in runs through simio's HID keyboard: the hardware keyboard stays attached from the first run to the
/// last, and the software keyboard comes back once, at the end (decision D1172).
struct HidRuns {
    /// Characters not yet typed.
    left: usize,
    /// The hardware keyboard is attached from an earlier run.
    held: bool,
    /// The software keyboard was up before the first run.
    was_up: bool,
}

/// Detaches the hardware keyboard a text cut short left attached, under the simio lock its caller holds. `due` stays
/// set until the keyboard is detached, so an input that finds it clear comes after the detach.
async fn release_if_due(io: &mut SimIo, due: &AtomicBool) {
    if due.load(Ordering::SeqCst) {
        let _ = io.release_keys().await;
        due.store(false, Ordering::SeqCst);
    }
}

/// The characters `t` types, for text that is typed rather than set.
fn typed_chars(t: &TextInput) -> Option<usize> {
    match t {
        TextInput::Paste(text) | TextInput::PasteSecret(text) | TextInput::Keystrokes(text) => {
            Some(text.chars().count())
        }
        TextInput::SetValue(_) | TextInput::SetSecret(_) => None,
    }
}

enum Host {
    Simulator,
    Cable(Arc<dyn IdeviceProvider>),
    /// Over the network the device closes every lockdown service after the TLS handshake (observed 2026-11-12,
    /// iOS 27.0.1: amfi, the image mounter, the installation proxy), so only the runner's own port is used.
    Network,
    /// Off a Mac over Wi-Fi: the tunnel of the remote pairing reaches the services lockdown closes (decision D103).
    Tunnel(Tunnel),
}

pub struct IosDevice {
    host: Host,
    info: DeviceInfo,
    /// A Simulator's device type, for a report; its name is its owner's.
    shared_model: Option<String>,
    /// The device's own name, which its QuickTime capture device carries (decision D1158).
    capture_name: Option<String>,
    /// A physical iPhone's QuickTime capture: unset until a screenshot asks for it, `None` once it could not start.
    capture: tokio::sync::Mutex<Option<Option<crate::cmio::Capture>>>,
    screen: Mutex<Size>,
    udid: String,
    runner: Arc<Lazy>,
    /// Locked while XCTest finishes a tap the runner answered at its lift (decision D672); holds its failure after.
    tap: Arc<tokio::sync::Mutex<Option<Error>>>,
    reads: Reads,
    store: Arc<FrameStore>,
    activity: Arc<Activity>,
    events: broadcast::Sender<DeviceEvent>,
    poller: JoinHandle<()>,
    follower: Option<JoinHandle<()>>,
    recording: tokio::sync::Mutex<Option<SimRecording>>,
    simio: Option<Arc<tokio::sync::Mutex<SimIo>>>,
    system: tokio::sync::OnceCell<std::path::PathBuf>,
    data: tokio::sync::OnceCell<std::path::PathBuf>,
    /// What the Simulator said of its bars so far (decision D283).
    known: Arc<Mutex<Known>>,
    /// The screen width the status bar was last asked for: once per width, since a Simulator that said nothing about
    /// it once (a status bar hidden by the app) has nothing to say on the next read either.
    asked: Mutex<Option<f32>>,
    /// The requests of the app launched for them (decision D420).
    net: Arc<phonedriver_core::requests::Requests>,
    watch: Mutex<Option<Watch>>,
    /// When the last `launch` began: reads in the 15 s after it wait longer for the app.
    launched: Mutex<Option<Instant>>,
    held: Mutex<Option<Instant>>,
    /// The last time `web_content_runs` found no WebKit content process, and the picture shown then.
    no_web: Mutex<Option<NoWeb>>,
    /// A physical iPhone's tunnel and its pasteboard connection, opened for the first `clipboard` (decision D816).
    pasteboard: tokio::sync::Mutex<Option<Linked>>,
}

struct Linked {
    tunnel: Tunnel,
    pasteboard: Option<Pasteboard<Box<dyn ReadWrite>>>,
}

/// The app whose requests are read: on a Simulator its process and the stream of its log, on an iPhone the capture
/// of its packets.
enum Watch {
    Simulator {
        app: AppId,
        pid: u32,
        _follow: crate::xray::Follow,
    },
    Phone {
        app: AppId,
        capture: crate::pcap::Capture,
    },
}

/// What a Simulator said of its own bars (decision D283).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Known {
    /// The screen width SpringBoard's status bar was read at, and where the bar ends.
    status_bar: Option<(f32, f32)>,
    /// The height of the home indicator's strip, on a device type that says it has no Home button.
    home_indicator: Option<f32>,
}

/// The strip at the bottom that the system draws the home indicator in, in points, on a device type with no Home button:
/// 34 on an iPhone 17 Pro, where it drew at y 860 to 864 of 874 (D277), and 20 on an iPad Pro 11-inch (M5), where it
/// drew at y 1197 to 1202 of 1210 (D657), both iOS 26.5. Nothing reports it.
fn home_strip(family: Option<u64>, home_button: Option<u64>) -> Option<f32> {
    match (family, home_button) {
        (Some(1), Some(2)) => Some(34.0),
        (Some(2), Some(2)) => Some(20.0),
        _ => None,
    }
}

/// The parts of a Simulator's screen held upright that the system draws by itself, as far as the Simulator said
/// (decisions D277, D283): SpringBoard's status bar, from the top to where its items end, when it was read at this
/// width; and the home indicator's strip ([`home_strip`]). What was not said is not a bar.
fn bars(s: Size, known: Known) -> Vec<phonedriver_core::geometry::Rect> {
    use phonedriver_core::geometry::Rect;
    if s.w > s.h {
        return Vec::new();
    }
    let mut bars = Vec::new();
    if let Some((width, bottom)) = known.status_bar
        && width == s.w
    {
        bars.push(Rect {
            x: 0.0,
            y: 0.0,
            w: s.w,
            h: bottom,
        });
    }
    if let Some(strip) = known.home_indicator {
        bars.push(Rect {
            x: 0.0,
            y: s.h - strip,
            w: s.w,
            h: strip,
        });
    }
    bars
}

/// `xcrun simctl io <udid> recordVideo` while it runs. It finishes its file when it is interrupted, not when it
/// is killed.
struct SimRecording {
    recorder: tokio::process::Child,
    path: std::path::PathBuf,
}

impl SimRecording {
    #[cfg(unix)]
    #[allow(unsafe_code)]
    fn interrupt(&self) {
        if let Some(pid) = self
            .recorder
            .id()
            .and_then(|p| libc::pid_t::try_from(p).ok())
        {
            // SAFETY: kill takes no pointers; the pid is the recorder this daemon started and has not reaped.
            unsafe { libc::kill(pid, libc::SIGINT) };
        }
    }

    #[cfg(not(unix))]
    fn interrupt(&self) {}

    /// Interrupts the recorder and reaps it once it has finished its file, without holding up the caller. Nothing
    /// kills it: a recorder killed while it writes the MP4's index leaves a file no player opens.
    fn finish_behind(mut self) {
        self.interrupt();
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move {
                let _ = tokio::time::timeout(RECORDER_FINISH, self.recorder.wait()).await;
            });
        }
    }
}

/// Runs `simctl io recordVideo`. It is not `kill_on_drop`: a `record stop` whose call is dropped, or a daemon that
/// shuts down, leaves the interrupted recorder to finish its file on its own (decision D1170).
fn spawn_recorder(mut command: tokio::process::Command) -> std::io::Result<tokio::process::Child> {
    command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
}

/// A recorder whose `record_start` has not yet seen it start: dropped with its call, it is interrupted.
struct Unstarted(Option<SimRecording>);

impl Drop for Unstarted {
    fn drop(&mut self) {
        if let Some(recording) = self.0.take() {
            recording.finish_behind();
        }
    }
}

struct Activity {
    last: Mutex<Instant>,
    /// When the host last asked the device for something; screen changes do not count.
    used: Mutex<Instant>,
    kick: Notify,
    inputs: AtomicUsize,
    /// How many inputs have started.
    begun: AtomicUsize,
    /// The lock state in the runner's last hello or screenshot reply.
    locked: AtomicBool,
    /// Whether the runner's last snapshot listed the on-screen keyboard.
    keyboard: AtomicBool,
    /// While simio follows the Simulator's screen buffer and lock state, the poller leaves the runner alone.
    followed: AtomicBool,
    /// When a followed picture last changed across the top of the screen, where notification banners come.
    top: Mutex<Instant>,
}

struct Parts {
    host: Host,
    id: String,
    udid: String,
    model: String,
    os: String,
    screen: Size,
    density: f32,
    locked: bool,
    runner: Lazy,
    simio: Option<SimIo>,
    frames: Option<Frames>,
    simio_reads: bool,
    ready_wait: Duration,
    accessibility: Option<JoinHandle<()>>,
    home_indicator: Option<f32>,
}

/// While an input runs, settle polls wait: a poll between the requests of one input (the tree read and the tap of
/// `back`) would push the first frame after the input past the settle detector's first-change window.
struct Busy(Arc<Activity>);

impl Busy {
    fn new(a: &Arc<Activity>) -> Busy {
        a.inputs.fetch_add(1, Ordering::SeqCst);
        a.begun.fetch_add(1, Ordering::SeqCst);
        a.used();
        a.touch();
        Busy(a.clone())
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        self.0.inputs.fetch_sub(1, Ordering::SeqCst);
        self.0.touch();
    }
}

impl Activity {
    fn busy(&self) -> bool {
        self.inputs.load(Ordering::SeqCst) > 0
    }

    /// The count of inputs started so far, or `None` while one runs. The same count before and after a screenshot
    /// says no input ran while it was out.
    fn between_inputs(&self) -> Option<usize> {
        let begun = self.begun.load(Ordering::SeqCst);
        (!self.busy()).then_some(begun)
    }

    fn used(&self) {
        *self.used.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now();
    }

    fn touch(&self) {
        *self.last.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now();
        self.kick.notify_one();
    }

    /// Whether simio has followed the screen for `TOP_QUIET` and no picture in that time changed across the top.
    /// simio sends a picture each time the screen buffer is written, so a screen that holds still sends none.
    fn top_quiet(&self) -> bool {
        self.followed.load(Ordering::SeqCst)
            && self.top.lock().unwrap_or_else(|e| e.into_inner()).elapsed() >= TOP_QUIET
    }

    fn active(&self) -> bool {
        self.last
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .elapsed()
            < ACTIVE_WINDOW
    }
}

impl IosDevice {
    /// What the Simulator tier can do. No `TEXT_SET` (the runner has no set-value). `FRAMES` is added where simio
    /// follows the screen, a picture each time it is drawn (decision D1171); otherwise `frames()` carries polled luma
    /// thumbnails.
    pub const CAPABILITIES: Capabilities = Capabilities::TREE
        .union(Capabilities::SCREENSHOT)
        .union(Capabilities::GESTURE)
        .union(Capabilities::MULTI_TOUCH)
        .union(Capabilities::KEY)
        .union(Capabilities::BUTTON)
        .union(Capabilities::OPEN_URL)
        .union(Capabilities::TEXT_PASTE)
        .union(Capabilities::TEXT_KEYS)
        .union(Capabilities::CLIPBOARD)
        .union(Capabilities::APPS)
        .union(Capabilities::LAUNCH)
        .union(Capabilities::FOREGROUND)
        .union(Capabilities::SHELL)
        .union(Capabilities::POWER_EVENTS);

    /// Connects to `sim` and starts settle polling. `home` holds the runner build. The runner starts with the device
    /// when simio cannot serve reads and presses (a missing framework, or `PHONEDRIVER_SIM_RUNNER=1`), and otherwise
    /// when something needs it (decision D156); a runner an earlier daemon left running is reused (task 5.4).
    pub async fn connect(sim: &Simulator, home: &Path) -> Result<IosDevice> {
        let forced = std::env::var(SIM_RUNNER).is_ok_and(|v| v == "1");
        crate::rax::log_exchanges_if_asked();
        let accessibility = tokio::spawn(run_accessibility(accessibility_commands(
            &Host::Simulator,
            &sim.udid,
        )));
        let (simio, frames) = tokio::join!(
            SimIo::start(home, &sim.udid),
            Frames::start(home, &sim.udid, POLL_SCALE)
        );
        let simio = match simio {
            Ok(io) => Some(io),
            Err(e) => {
                eprintln!("touches on {} go through XCTest: {e}", sim.udid);
                None
            }
        };
        let frames = match frames {
            Ok(f) => Some(f),
            Err(e) => {
                eprintln!("the screen of {} is polled through XCTest: {e}", sim.udid);
                None
            }
        };
        let lazy = !forced
            && frames.is_some()
            && match simio.as_ref().map(|io| &io.translator) {
                Some(Ok(())) => true,
                Some(Err(why)) => {
                    eprintln!(
                        "{} is read through XCTest: the accessibility translator is not usable here: {why}",
                        sim.udid
                    );
                    false
                }
                None => false,
            };
        let ready_wait = AX_TURNED_ON_WAIT;
        let home_indicator = simio
            .as_ref()
            .and_then(|io| home_strip(io.family, io.home_button));
        let (runner, screen, density, os, locked) = if lazy {
            let io = simio.as_ref().expect("lazy needs simio");
            (
                Lazy::waiting(&sim.udid, home),
                Size {
                    w: io.screen.w,
                    h: io.screen.h,
                },
                io.screen.scale,
                sim.os.clone(),
                false,
            )
        } else {
            let runner = Runner::start(&sim.udid, home).await?;
            let hello = runner.hello.clone();
            (
                Lazy::started(&sim.udid, home, runner),
                Size {
                    w: hello.screen.w,
                    h: hello.screen.h,
                },
                hello.screen.scale,
                format!("iOS {}", hello.ios),
                hello.locked,
            )
        };
        let mut device = IosDevice::assemble(Parts {
            host: Host::Simulator,
            id: format!("sim:{}", sim.udid),
            udid: sim.udid.clone(),
            model: sim.name.clone(),
            os,
            screen,
            density,
            locked,
            runner,
            simio,
            frames,
            simio_reads: lazy,
            ready_wait,
            accessibility: Some(accessibility),
            home_indicator,
        })?;
        device.shared_model = Some(format!("{} Simulator", sim.kind));
        Ok(device)
    }

    /// The Runner tier on a attached physical device: builds the runner signed with `team`, starts it and reaches its
    /// port over the cable or the network.
    pub async fn connect_physical(
        device: &crate::transport::Attached,
        name: &str,
        model: &str,
        team: &str,
        home: &Path,
    ) -> Result<IosDevice> {
        crate::rax::log_exchanges_if_asked();
        let id = format!("ios:{}", device.udid);
        let provider = device
            .provider()
            .await
            .map_err(|e| crate::transport::classify(&id, &e))?;
        let runner = Runner::start_device(provider.clone(), &device.udid, team, home).await?;
        let host = match device.link {
            Link::Usb { .. } => Host::Cable(provider),
            Link::Network { .. } => Host::Network,
        };
        IosDevice::physical(host, id, &device.udid, name, model, home, runner)
    }

    /// A device whose runner the person installed, started without Xcode (architecture 7.3): on the cable, or over
    /// Wi-Fi through the remote pairing `phonedriver wifi on` made (decision D103).
    pub async fn connect_installed(
        device: &crate::transport::Attached,
        name: &str,
        model: &str,
        home: &Path,
    ) -> Result<IosDevice> {
        crate::rax::log_exchanges_if_asked();
        let id = format!("ios:{}", device.udid);
        let mut services = Services::open(device, home).await?;
        let runner = Runner::start_installed(device, &mut services, home).await?;
        let host = match services {
            Services::Lockdown(provider) => Host::Cable(provider),
            Services::Tunnel(tunnel) => Host::Tunnel(tunnel),
        };
        IosDevice::physical(host, id, &device.udid, name, model, home, runner)
    }

    fn physical(
        host: Host,
        id: String,
        udid: &str,
        name: &str,
        model: &str,
        home: &Path,
        runner: Runner,
    ) -> Result<IosDevice> {
        let hello = runner.hello.clone();
        let mut device = IosDevice::assemble(Parts {
            host,
            id,
            udid: udid.to_string(),
            model: model.to_string(),
            os: format!("iOS {}", hello.ios),
            screen: Size {
                w: hello.screen.w,
                h: hello.screen.h,
            },
            density: hello.screen.scale,
            locked: hello.locked,
            runner: Lazy::started(udid, home, runner),
            simio: None,
            frames: None,
            simio_reads: false,
            ready_wait: Duration::ZERO,
            accessibility: None,
            home_indicator: None,
        })?;
        device.capture_name = Some(name.to_string());
        Ok(device)
    }

    fn assemble(parts: Parts) -> Result<IosDevice> {
        let Parts {
            host,
            id,
            udid,
            model,
            os,
            screen,
            density,
            locked,
            runner,
            simio,
            frames,
            simio_reads,
            ready_wait,
            accessibility,
            home_indicator,
        } = parts;
        let runner = Arc::new(runner);
        let (events, _) = broadcast::channel(EVENT_BACKLOG);
        let store = Arc::new(FrameStore::new(POLL_SCALE));
        let activity = Arc::new(Activity {
            last: Mutex::new(Instant::now()),
            used: Mutex::new(Instant::now()),
            kick: Notify::new(),
            inputs: AtomicUsize::new(0),
            begun: AtomicUsize::new(0),
            locked: AtomicBool::new(locked),
            keyboard: AtomicBool::new(false),
            followed: AtomicBool::new(frames.is_some()),
            top: Mutex::new(Instant::now()),
        });
        let followed = if frames.is_some() {
            Capabilities::FRAMES
        } else {
            Capabilities::empty()
        };
        let follower = frames.map(|frames| {
            tokio::spawn(follow(
                frames,
                store.clone(),
                activity.clone(),
                events.clone(),
            ))
        });
        let poller = tokio::spawn(poll(
            matches!(host, Host::Simulator),
            runner.clone(),
            store.clone(),
            activity.clone(),
            events.clone(),
        ));
        Ok(IosDevice {
            shared_model: None,
            capture_name: None,
            capture: Default::default(),
            host,
            info: DeviceInfo {
                id,
                model,
                os,
                screen,
                density,
                capabilities: if simio_reads && std::env::var(SIM_SECRET_KEYS).as_deref() != Ok("1")
                {
                    Self::CAPABILITIES | Capabilities::FIELD_SET | followed
                } else {
                    Self::CAPABILITIES | followed
                },
            },
            screen: Mutex::new(screen),
            udid,
            runner,
            tap: Default::default(),
            reads: Reads {
                simio: AtomicBool::new(simio_reads),
                direct: simio_reads,
                hid: std::env::var(SIM_HID).as_deref() != Ok("0"),
                simio_keyboard: AtomicBool::new(simio.as_ref().is_some_and(|io| io.keyboard)),
                skip_simio_keys: AtomicBool::new(false),
                hid_runs: Mutex::new(None),
                release_due: Arc::default(),
                ready_wait,
                accessibility: Mutex::new(accessibility),
            },
            store,
            activity,
            events,
            poller,
            follower,
            recording: tokio::sync::Mutex::new(None),
            simio: simio.map(|io| Arc::new(tokio::sync::Mutex::new(io))),
            system: tokio::sync::OnceCell::new(),
            data: tokio::sync::OnceCell::new(),
            asked: Mutex::new(None),
            net: Arc::new(phonedriver_core::requests::Requests::default()),
            watch: Mutex::new(None),
            launched: Mutex::new(None),
            held: Mutex::new(None),
            no_web: Mutex::new(None),
            pasteboard: Default::default(),
            known: Arc::new(Mutex::new(Known {
                status_bar: None,
                home_indicator,
            })),
        })
    }

    fn screen(&self) -> Size {
        *self.screen.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The screen size the snapshot shows, announcing a change (rotation) as `DisplayChanged`.
    fn follow_orientation(&self, reply: &Value) -> Size {
        let Some(now) = map::screen_of(reply) else {
            return self.screen();
        };
        let mut known = self.screen.lock().unwrap_or_else(|e| e.into_inner());
        if *known != now {
            *known = now;
            let _ = self.events.send(DeviceEvent::DisplayChanged {
                screen: now,
                rotation: u8::from(now.w > now.h),
            });
        }
        now
    }

    /// The folder of this Mac that holds the Simulator's photo originals. A physical iPhone's photos are reached
    /// through no service this tier has.
    async fn photo_library(&self) -> Result<std::path::PathBuf> {
        if !matches!(self.host, Host::Simulator) {
            return Err(Error::Unsupported {
                op: Op::Files,
                reason: "files cannot be copied to or from a physical iPhone; a Simulator's photo library and an Android device's Pictures and Download folders can",
            });
        }
        let devices = crate::simulator::devices_holding(&self.udid).await?;
        crate::simfiles::dcim(&devices, &self.udid).ok_or_else(|| Error::Transport {
            detail: format!(
                "simctl does not say where the data of Simulator {} is",
                self.udid
            ),
        })
    }

    /// A physical iPhone's clipboard goes through the pasteboard service of a CoreDevice tunnel, the route the
    /// no-install tier takes (decisions D144, D816): the runner is an app, and iOS would ask the person before it
    /// read the clipboard.
    async fn phone_clipboard(&self, op: &ClipboardOp) -> Result<Option<String>> {
        let mut slot = self.pasteboard.lock().await;
        if slot.is_none() {
            let tunnel = match &self.host {
                Host::Cable(provider) => Tunnel::over(provider.as_ref())
                    .await
                    .map_err(|e| crate::transport::classify(&self.info.id, &e))?,
                Host::Tunnel(tunnel) => tunnel.clone(),
                Host::Network | Host::Simulator => {
                    return Err(Error::Unsupported {
                        op: Op::Clipboard,
                        reason: "over Wi-Fi from a Mac only the iPhone's runner is reached, which has no clipboard access: plug the cable in",
                    });
                }
            };
            if !tunnel.services().iter().any(|s| s == pasteboard::SERVICE) {
                return Err(Error::Unsupported {
                    op: Op::Clipboard,
                    reason: "this iPhone lists no pasteboard service: iOS 27 lists it while the developer disk image is mounted",
                });
            }
            *slot = Some(Linked {
                tunnel,
                pasteboard: None,
            });
        }
        let linked = slot.as_mut().expect("made above");
        let done =
            pasteboard::clipboard(&mut linked.pasteboard, &linked.tunnel, &self.info.id, op).await;
        if matches!(done, Err(ref e) if !matches!(e, Error::Refused { .. })) {
            *slot = None;
        }
        done
    }

    /// What the app's processes hold and have used (decisions D719 to D722, D1150): out of this Mac's process list
    /// for a Simulator, out of the instruments service of an iPhone or iPad otherwise.
    async fn used(&self, op: Op, app: &AppId, want: Want) -> Result<Measured> {
        let tunnel = match &self.host {
            Host::Simulator => {
                let bundle = simctl(&["get_app_container", &self.udid, &app.0, "app"]).await?;
                return Ok(Measured {
                    used: meters::on_this_mac(&bundle).await?,
                    screen_fps: None,
                });
            }
            Host::Cable(provider) => Tunnel::over(provider.as_ref())
                .await
                .map_err(|e| crate::transport::classify(&self.info.id, &e))?,
            Host::Tunnel(tunnel) => tunnel.clone(),
            Host::Network => {
                return Err(Error::Unsupported {
                    op,
                    reason: "an iPhone or iPad's instruments are not read over Wi-Fi from a Mac; plug it in",
                });
            }
        };
        meters::on_device(tunnel, &self.udid, &app.0, want).await
    }

    fn simulator_only(&self) -> Result<()> {
        match self.host {
            Host::Simulator => Ok(()),
            Host::Cable(_) | Host::Network | Host::Tunnel(_) => Err(Error::Unsupported {
                op: Op::App,
                reason: "installing or removing apps and clearing their data on a physical iPhone is not implemented",
            }),
        }
    }

    /// Asks the runner, once more on a Simulator that is still listed as booted when the runner is gone (D270).
    async fn quiet_the_runner(&self) {
        if matches!(self.host, Host::Simulator) {
            keep_xctest_quiet(&self.udid, &self.runner.home).await;
        }
    }

    async fn request(&self, op: Op, req: Value) -> Result<Value> {
        self.quiet_the_runner().await;
        self.runner.read(op, req, || self.still_booted()).await
    }

    async fn still_booted(&self) -> bool {
        matches!(self.host, Host::Simulator)
            && crate::simulator::Simulator::list()
                .await
                .is_ok_and(|all| all.iter().any(|s| s.udid == self.udid))
    }

    /// Sends an input to the runner once an earlier tap is confirmed. A tap answered early is asked after at once,
    /// so that whatever comes next waits only for what is left of XCTest's time (decision D673).
    async fn input(&self, op: Op, req: Value) -> Result<Value> {
        self.quiet_the_runner().await;
        let busy = Busy::new(&self.activity);
        let mut tap = self.tap.clone().lock_owned().await;
        if let Some(e) = tap.take() {
            return Err(before_this(e));
        }
        let early = req["early"] == true;
        let reply = self.runner.send(op, req, || self.still_booted()).await?;
        if early {
            let runner = self.runner.clone();
            tokio::spawn(async move {
                let _busy = busy;
                let landed = runner.send(Op::Gesture, json!({"op": "landed"}), || async { false });
                *tap = match tokio::time::timeout(LANDED_WAIT, landed).await {
                    Ok(answered) => answered.err(),
                    Err(_) => Some(Error::Transport {
                        detail: format!(
                            "XCTest did not finish the last tap within {} s of its lift",
                            LANDED_WAIT.as_secs()
                        ),
                    }),
                };
            });
        }
        Ok(reply)
    }

    /// Waits for XCTest to finish a tap the runner answered at its lift, so that what reads or touches the screen
    /// next comes as late after it as when the reply waited (decision D673).
    async fn await_tap(&self) {
        drop(self.tap.lock().await);
    }

    /// `landed` before an input that goes past the runner: a tap XCTest failed is this input's error.
    async fn landed_to_act(&self) -> Result<()> {
        self.landed().await.map_err(before_this)?;
        if let Some(simio) = &self.simio
            && self.reads.release_due.load(Ordering::SeqCst)
        {
            release_if_due(&mut *simio.lock().await, &self.reads.release_due).await;
        }
        Ok(())
    }

    /// A screenshot through the phone's QuickTime capture, when it is asked for and works (decision D1158); `None`
    /// sends the screenshot to the runner. A capture that cannot start or fails is not tried again this session, and
    /// why goes to the daemon's log once.
    async fn captured(&self) -> Option<Image> {
        if !matches!(self.host, Host::Cable(_))
            || !crate::cmio::wanted(
                &self.info.os,
                std::env::var(crate::cmio::ENV).ok().as_deref(),
            )
        {
            return None;
        }
        let mut slot = self.capture.lock().await;
        if slot.is_none() {
            let started = async {
                let devices = crate::cmio::list(&self.runner.home).await?;
                let device = crate::cmio::pick(&devices, &self.udid, self.capture_name.as_deref())
                    .ok_or_else(|| Error::Transport {
                        detail: format!(
                            "none of the {} QuickTime capture devices is this phone",
                            devices.len()
                        ),
                    })?;
                crate::cmio::Capture::start(&self.runner.home, &device.id, 1.0 / self.info.density)
                    .await
            }
            .await;
            *slot = Some(
                started
                    .map_err(|e| eprintln!("{} is captured through XCTest: {e}", self.info.id))
                    .ok(),
            );
        }
        let capture = slot.as_mut()?.as_mut()?;
        match capture.png().await {
            Ok(bytes) => {
                let (width, height) = phonedriver_core::device::png_size(&bytes)?;
                Some(Image {
                    width,
                    height,
                    format: ImageFormat::Png,
                    bytes,
                })
            }
            Err(e) => {
                eprintln!("{}'s QuickTime capture stopped: {e}", self.info.id);
                *slot = Some(None);
                None
            }
        }
    }

    /// simio's HID keyboard, on a Simulator whose reads and touches it serves (decision D1155): text and keys go
    /// there and the runner is not started for them. `PHONEDRIVER_SIM_RUNNER=1` and `PHONEDRIVER_SIM_HID=0` send them to
    /// the runner as before.
    /// A runner that already runs types 102 characters in 267 ms and leaves the keyboard up, so it keeps the text.
    fn keyboard(&self) -> Option<&Arc<tokio::sync::Mutex<SimIo>>> {
        self.simio.as_ref().filter(|_| {
            self.reads.direct
                && self.reads.hid
                && self.reads.simio_keyboard.load(Ordering::Relaxed)
                && !self.reads.skip_simio_keys.load(Ordering::Relaxed)
                && self.runner.peek().is_none()
        })
    }

    /// Presses `keys`, the `run` characters of a text when they are one, and waits for the software keyboard to come
    /// back. A run of a text typed in runs leaves the hardware keyboard attached for the next (decision D1172).
    async fn press_keys(
        &self,
        simio: &tokio::sync::Mutex<SimIo>,
        keys: &[crate::simio::HidKey],
        run: Option<usize>,
    ) -> Result<()> {
        let _busy = Busy::new(&self.activity);
        self.landed_to_act().await?;
        let mut io = simio.lock().await;
        let (held, was_up, hold) = {
            let mut runs = self
                .reads
                .hid_runs
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            match (runs.as_mut(), run) {
                (Some(r), Some(n)) => {
                    r.left = r.left.saturating_sub(n);
                    (r.held, r.was_up, r.left > 0)
                }
                _ => (false, false, false),
            }
        };
        let keyboard_was_up = if held {
            was_up
        } else {
            io.tree()
                .await
                .is_ok_and(|read| simtree::keyboard_settled(&read) == Some(true))
        };
        let pressed = io.keys(keys, hold).await;
        if pressed.is_err() && (hold || held) {
            let _ = io.release_keys().await;
        }
        if let Some(r) = self
            .reads
            .hid_runs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_mut()
        {
            r.held = hold && pressed.is_ok();
            r.was_up = keyboard_was_up;
        }
        if let Err(e) = pressed {
            if matches!(e, Error::Unsupported { .. }) {
                return Err(e);
            }
            return Err(self.gone_if_shut_down(e).await);
        }
        if hold {
            return Ok(());
        }
        if keyboard_was_up {
            let until = Instant::now() + KEYBOARD_BACK_WAIT;
            while Instant::now() < until
                && io
                    .tree()
                    .await
                    .is_ok_and(|read| simtree::keyboard_settled(&read).is_none())
            {
                tokio::time::sleep(KEYBOARD_BACK_POLL).await;
            }
        }
        Ok(())
    }

    /// One finger on an upright screen goes through simio, once no banner covers where it starts; the rest goes to
    /// the runner, whose held points already go back and forth (`map::for_xctest`).
    async fn play(&self, g: Gesture, rest: bool) -> Result<()> {
        if let (Some(simio), [path]) = (&self.simio, g.fingers.as_slice())
            && self.reads.hid
            && map::hid_reaches(path, self.screen())
            && let asked = Instant::now()
            && clear_for_hid(simio, path, &self.activity).await?
        {
            let _busy = Busy::new(&self.activity);
            self.landed_to_act().await?;
            if asked.elapsed() >= BANNER_AGAIN {
                *self.held.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
            }
            return match simio.lock().await.touch(path, rest).await {
                Err(e) => Err(self.gone_if_shut_down(e).await),
                ok => ok,
            };
        }
        self.input(Op::Gesture, map::gesture_request(&g)).await?;
        Ok(())
    }

    /// The tree of the app in front as the runner's snapshot wire. While simio serves reads (decision D156) it is
    /// the accessibility translator's tree, unless this screen shows a gap of it: then the runner takes over for the
    /// rest of the session, since a screen listed from two sources would change its elements between two reads.
    async fn snapshot(&self, max_depth: u32) -> Result<Value> {
        self.activity.used();
        self.await_tap().await;
        if self.reads.simio.load(Ordering::Relaxed) {
            keep_automation(&self.udid, false).await;
            match self
                .simio_snapshot(
                    || crate::simulator::going_down(&self.udid),
                    || crate::simulator::restart_translator(&self.udid),
                )
                .await
            {
                Ok(Some(wire)) => return Ok(wire),
                Ok(None) => {}
                Err(e @ Error::DeviceGone { .. }) => return Err(e),
                Err(e) => self.hand_over(&format!("simio's read failed: {e}")),
            }
        }
        if matches!(self.host, Host::Simulator) {
            keep_automation(&self.udid, true).await;
        }
        let launched_ago = self
            .launched
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .map(|at| at.elapsed());
        let mut reply = read_when_the_app_registers(
            read_wait(launched_ago),
            || self.request(Op::Tree, json!({"op": "snapshot", "max_depth": max_depth})),
            || self.an_app_started_just_now(),
        )
        .await?;
        self.leave_out_covered(&mut reply).await;
        self.activity
            .keyboard
            .store(lists_a_keyboard(&reply), Ordering::Relaxed);
        Ok(reply)
    }

    /// Asks the runner about the rows of a list that text lies over (decision D964). A runner that cannot say leaves
    /// the list as it was read.
    async fn leave_out_covered(&self, reply: &mut Value) {
        for cover in covered::covers(reply) {
            let asked = json!({"op": "shown", "nodes": cover.ask()});
            let Ok(said) = self.request(Op::Tree, asked).await else {
                continue;
            };
            let shown: Vec<bool> = said["shown"]
                .as_array()
                .map(|a| a.iter().map(|v| v != false).collect())
                .unwrap_or_default();
            covered::hide(reply, &cover, &shown);
        }
    }

    /// Keeps where SpringBoard's status bar ends at this width, once a read says: the runner's `bar`, or simio's hit
    /// test of the top of the screen (decision D283), which runs beside the reply instead of in it: it took about
    /// 150 ms on an iPhone 17 Pro Simulator. A Simulator held sideways keeps none.
    fn learn_status_bar(&self, screen: Size, from_runner: Option<f32>) {
        if !matches!(self.host, Host::Simulator) || screen.w > screen.h {
            return;
        }
        if let Some(bar) = from_runner {
            self.known
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .status_bar = Some((screen.w, bar));
            return;
        }
        let Some(simio) = self.simio.clone() else {
            return;
        };
        if self
            .asked
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .replace(screen.w)
            == Some(screen.w)
        {
            return;
        }
        let known = self.known.clone();
        tokio::spawn(async move {
            if let Ok(Some(bottom)) = simio.lock().await.status_bar().await {
                known.lock().unwrap_or_else(|e| e.into_inner()).status_bar =
                    Some((screen.w, bottom));
            }
        });
    }

    async fn gone_if_shut_down(&self, e: Error) -> Error {
        let shut = matches!(e, Error::Transport { .. })
            && matches!(self.host, Host::Simulator)
            && crate::simulator::going_down(&self.udid).await;
        gone_when_not_ready(e, shut, &self.udid)
    }

    fn hand_over(&self, why: &str) {
        if self.reads.simio.swap(false, Ordering::Relaxed) {
            eprintln!("{} is read through XCTest from now on: {why}", self.udid);
        }
    }

    /// `None` when this screen is for the runner to read.
    async fn simio_snapshot<D: Future<Output = bool>, R: Future<Output = ()>>(
        &self,
        going_down: impl Fn() -> D,
        repair: impl Fn() -> R,
    ) -> Result<Option<Value>> {
        let Some(simio) = &self.simio else {
            return Ok(None);
        };
        let began = Instant::now();
        let mut deadline = began + self.reads.ready_wait;
        let mut turned_on = false;
        loop {
            let Some(asked) =
                unless_going_down(async { simio.lock().await.tree().await }, &going_down).await
            else {
                let said = Error::Transport {
                    detail: "the Simulator is shutting down".into(),
                };
                return Err(gone_when_not_ready(said, true, &self.udid));
            };
            let read = match asked {
                // A Simulator just booted for the first time names no application in front for a while: 4 of 4 new
                // iPhone 17 Pro Simulators (iOS 26.5, 2026-12-03) answered so once and held SpringBoard at the next
                // read, and one at load average 235 answered so twice (decision D795). One shutting down names none
                // either (decision D844). On iOS 27 a read before SpringBoard's accessibility server is up leaves it
                // naming none until its process restarts (decision D850).
                Err(Error::Transport { detail })
                    if detail.ends_with(NO_FRONT_APP) && began.elapsed() < FRONT_APP_WAIT =>
                {
                    if going_down().await {
                        let said = Error::Transport { detail };
                        return Err(gone_when_not_ready(said, true, &self.udid));
                    }
                    repair().await;
                    tokio::time::sleep(APP_START_RETRY).await;
                    continue;
                }
                asked => asked?,
            };
            return match simtree::translate(&read) {
                Err(simtree::Unfit::Moving(_)) if began.elapsed() < BAR_FILLS_WAIT => {
                    tokio::time::sleep(APP_START_RETRY).await;
                    continue;
                }
                // 13 fresh sessions in 30 handed over on their first read (2026-11-30): the runner of the session
                // before had set the preferences false at its stop, and an app running since then stays without
                // accessibility until told (decision D318).
                Err(simtree::Unfit::NotYet(_)) if Instant::now() < deadline => {
                    if turned_on {
                        tokio::time::sleep(APP_START_RETRY).await;
                    } else {
                        turned_on = true;
                        let at_connect = self
                            .reads
                            .accessibility
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .take()
                            .filter(|t| !t.is_finished());
                        match at_connect {
                            Some(t) => drop(t.await),
                            None => {
                                run_accessibility(accessibility_commands(&self.host, &self.udid))
                                    .await
                            }
                        }
                        deadline = Instant::now() + self.reads.ready_wait;
                    }
                    continue;
                }
                Ok(t) if t.middle_empty && self.web_content_runs().await => {
                    self.hand_over("web content is not in the accessibility translator's tree");
                    Ok(None)
                }
                Ok(t) => Ok(Some(t.wire)),
                Err(
                    simtree::Unfit::Why(why)
                    | simtree::Unfit::NotYet(why)
                    | simtree::Unfit::Moving(why),
                ) => {
                    self.hand_over(why);
                    Ok(None)
                }
            };
        }
    }

    /// Whether an app of this Simulator started less than `APP_JUST_STARTED` ago, whoever started it: `simctl launch`
    /// by another tool left the first read of a connected daemon failing with `kAXErrorServerNotFound` for up to
    /// 16 s, 2 of about 150 reads.
    async fn an_app_started_just_now(&self) -> bool {
        if !matches!(self.host, Host::Simulator) {
            return false;
        }
        tokio::process::Command::new("ps")
            .args(["-axo", "pid=,ppid=,etime=,command="])
            .output()
            .await
            .is_ok_and(|o| {
                map::an_app_started_within(
                    &String::from_utf8_lossy(&o.stdout),
                    &self.udid,
                    APP_JUST_STARTED.as_secs(),
                )
            })
    }

    /// Whether any app of this Simulator has a WebKit content process: a screen that shows nothing in its middle is
    /// then taken for a page. `launchctl list` costs about 245 ms against `ps`'s 38 ms, so it is asked only when
    /// `ps` cannot say (D327).
    ///
    /// A screen whose middle shows nothing is read several times in one call, and `ps` costs 25 to 38 ms each time, so
    /// a `false` holds a short while on the same picture.
    async fn web_content_runs(&self) -> bool {
        let seq = self.store.latest().map(|f| f.seq);
        let followed = self.activity.followed.load(Ordering::SeqCst);
        {
            let mut no_web = self.no_web.lock().unwrap_or_else(|e| e.into_inner());
            if no_web_still(no_web.as_ref(), seq, followed) {
                return false;
            }
            *no_web = None;
        }
        let runs = self.web_content_asked().await;
        if !runs {
            *self.no_web.lock().unwrap_or_else(|e| e.into_inner()) = Some(NoWeb {
                seq,
                at: Instant::now(),
            });
        }
        runs
    }

    async fn web_content_asked(&self) -> bool {
        let ps = tokio::process::Command::new("ps")
            .args(["-axo", "pid=,ppid=,command="])
            .output()
            .await;
        if let Some(runs) = ps
            .ok()
            .and_then(|o| map::web_content_in(&String::from_utf8_lossy(&o.stdout), &self.udid))
        {
            return runs;
        }
        simctl(&["spawn", &self.udid, "launchctl", "list"])
            .await
            .map_or(true, |list| list.contains("com.apple.WebKit.WebContent"))
    }
}

impl IosDevice {
    /// Shows the Simulator's Face ID or Touch ID a face or finger that matches, or one that does not (decision
    /// D69), through the notifications the Simulator's own Features menu posts. A Simulator with nothing enrolled
    /// is enrolled first, since an app asks only when something is.
    async fn show_face(&self, matches: bool) -> Result<()> {
        const ENROLLED: &str = "com.apple.BiometricKit.enrollmentChanged";
        if !matches!(self.host, Host::Simulator) {
            return Err(Error::Unsupported {
                op: Op::Button,
                reason: "an iPhone's Face ID and Touch ID take their owner; only a Simulator's can be answered from here",
            });
        }
        let notify = async |args: &[&str]| {
            let mut all = vec!["spawn", self.udid.as_str(), "notifyutil"];
            all.extend_from_slice(args);
            simctl(&all).await
        };
        if !notify(&["-g", ENROLLED]).await?.trim_end().ends_with(" 1") {
            notify(&["-s", ENROLLED, "1"]).await?;
            notify(&["-p", ENROLLED]).await?;
        }
        let outcome = if matches { "match" } else { "nomatch" };
        // `pearl` is Face ID and `fingerTouch` is Touch ID; a Simulator listens to the one it has.
        for sensor in ["pearl", "fingerTouch"] {
            notify(&[
                "-p",
                &format!("com.apple.BiometricKit_Sim.{sensor}.{outcome}"),
            ])
            .await?;
        }
        Ok(())
    }
}

impl Drop for IosDevice {
    fn drop(&mut self) {
        self.poller.abort();
        if let Some(follower) = &self.follower {
            follower.abort();
        }
        if matches!(self.host, Host::Simulator) {
            restore_xctest_log(&self.udid, &self.runner.home);
        }
        if let Some(recording) = self.recording.get_mut().take() {
            recording.finish_behind();
        }
    }
}

struct NoWeb {
    seq: Option<u64>,
    at: Instant,
}

/// How long a `false` from `web_content_runs` holds where no followed picture tells when the screen changes.
const WEB_UNSEEN_FRESH: Duration = Duration::from_millis(500);
/// How long it holds on a followed screen that stays still: a web view can stand blank and unchanged while WebKit's
/// process starts.
const WEB_STILL_FRESH: Duration = Duration::from_millis(1500);

/// Whether no WebKit content process was found, not long ago, for the picture `seq` shows now. simio sends a picture
/// each time the screen buffer is written, so on a followed screen the same picture is the same screen; the poller's
/// pictures come on a timer and say less.
fn no_web_still(found: Option<&NoWeb>, seq: Option<u64>, followed: bool) -> bool {
    let holds = if followed && seq.is_some() {
        WEB_STILL_FRESH
    } else {
        WEB_UNSEEN_FRESH
    };
    found.is_some_and(|f| f.seq == seq && f.at.elapsed() < holds)
}

/// The error of a tap answered at its lift, as the next input reports it.
/// How far down the screen's middle a notification banner is looked for when a picture is taken (iPhone 17 Pro
/// Simulator, iOS 27.0: the card at y 59 to 125 upright, 8 to 74 sideways).
const BANNER_AT: f32 = 70.0;
/// How far below its card a banner is left out of a picture with it; on a white and on a gray screen no pixel under
/// the card differed.
const BANNER_SHADOW: f32 = 8.0;

/// A banner the hit test no longer finds still takes touches for a moment: on an iOS 27.0 Simulator a touch made as
/// soon as the test lost it was swallowed 3 of 3 times, and one made 0.3 s later reached the app.
const BANNER_LEAVING: Duration = Duration::from_millis(500);
/// The hit test loses a leaving banner as its exit starts, while iOS swallows touches under its card for up to 0.11 s
/// more, and finds a coming one up to 0.14 s after it starts to move (iOS 27.0 Simulator). So a first look that finds
/// nothing does not show that nothing is there.
const BANNER_AGAIN: Duration = Duration::from_millis(150);
/// A banner that comes or leaves moves pixels across the top of the screen for longer than this, and one that the
/// hit test cannot find yet started to move at most 0.14 s before the look (D882).
const TOP_QUIET: Duration = Duration::from_millis(300);
/// simio sends a picture at most 16 ms after the screen buffer is written; a banner that started to move as the first
/// look missed it shows in the pictures by then.
const FRAME_LAG: Duration = Duration::from_millis(50);
const BANNER_WAIT: Duration = Duration::from_secs(8);
const BANNER_LOOK: Duration = Duration::from_millis(100);

/// Waits while `covered` finds a banner where a touch starts. `false` when it cannot say, so the runner has to. A first
/// look that finds none is looked at again, unless `quiet` says the top of the screen held still meanwhile.
async fn clear_of_banner<F: std::future::Future<Output = Result<bool>>>(
    mut covered: impl FnMut() -> F,
    quiet: impl Fn() -> bool,
) -> Result<bool> {
    let began = Instant::now();
    let (mut found, mut again) = (false, false);
    loop {
        match covered().await {
            Err(_) => return Ok(false),
            Ok(false) if found => {
                tokio::time::sleep(BANNER_LEAVING).await;
                return Ok(true);
            }
            Ok(false) if again => return Ok(true),
            Ok(false) => {
                again = true;
                tokio::time::sleep(FRAME_LAG).await;
                if quiet() {
                    return Ok(true);
                }
                tokio::time::sleep(BANNER_AGAIN - FRAME_LAG).await;
            }
            Ok(true) if began.elapsed() >= BANNER_WAIT => {
                return Err(Error::Transport {
                    detail: "a notification banner covers this point and did not leave in 8 s; nothing was touched"
                        .into(),
                });
            }
            Ok(true) => {
                found = true;
                tokio::time::sleep(BANNER_LOOK).await;
            }
        }
    }
}

/// Whether a path may go through the HID port: at once when it starts below the banners or under none, and once a
/// banner over its start has left.
async fn clear_for_hid(
    simio: &tokio::sync::Mutex<SimIo>,
    path: &[phonedriver_core::device::TimedPoint],
    activity: &Activity,
) -> Result<bool> {
    let Some(p) = path.first().filter(|p| p.at.y <= map::BANNER_ZONE) else {
        return Ok(true);
    };
    let at = p.at;
    clear_of_banner(
        || async move { Ok(simio.lock().await.banner(at).await?.is_some()) },
        || activity.top_quiet(),
    )
    .await
}

fn note_change(activity: &Activity, shown: FrameRef) {
    if shown.changed_box.is_some_and(|b| b.y <= map::BANNER_ZONE) {
        *activity.top.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now();
    }
}

fn before_this(e: Error) -> Error {
    match e {
        Error::Transport { detail } => Error::Transport {
            detail: format!(
                "the tap before this was not delivered ({detail}), so nothing was sent"
            ),
        },
        e => e,
    }
}

/// Feeds the frame store with simio's pictures of the Simulator's screen buffer, and announces its lock state,
/// until the helper stops.
async fn follow(
    mut frames: Frames,
    store: Arc<FrameStore>,
    activity: Arc<Activity>,
    events: broadcast::Sender<DeviceEvent>,
) {
    while let Some(seen) = frames.next().await {
        match seen {
            Seen::Picture(l) => {
                let chroma = (l.width.div_ceil(2) * l.height.div_ceil(2)) as usize;
                let frame =
                    Frame::from_i420(l.width, l.height, l.y, vec![128; chroma], vec![128; chroma]);
                let shown = store.publish(frame);
                note_change(&activity, shown);
                if shown.changed_area_pt2 > ACTIVE_CHANGE_PT2 {
                    activity.touch();
                }
            }
            Seen::Locked(locked) => {
                if activity.locked.swap(locked, Ordering::Relaxed) != locked {
                    let _ = events.send(DeviceEvent::Locked(locked));
                }
            }
        }
    }
    activity.followed.store(false, Ordering::SeqCst);
}

/// Feeds the frame store with small luma screenshots: back to back while the screen is busy, slowly when idle. A
/// screenshot an input ran beside is dropped (decision D1005). While simio follows the screen, it only keeps the
/// screen awake.
async fn poll(
    simulator: bool,
    runner: Arc<Lazy>,
    store: Arc<FrameStore>,
    activity: Arc<Activity>,
    events: broadcast::Sender<DeviceEvent>,
) {
    let mut nudged = Instant::now();
    loop {
        if activity.busy() {
            activity.kick.notified().await;
            continue;
        }
        let since_use = activity
            .used
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .elapsed();
        if nudge_is_due(
            simulator,
            since_use,
            nudged.elapsed(),
            activity.locked.load(Ordering::Relaxed),
            activity.keyboard.load(Ordering::Relaxed),
        ) {
            nudged = Instant::now();
            if let Some(runner) = runner.peek() {
                let _ = runner.client.request(Op::Key, json!({"op": "awake"})).await;
            }
        }
        if activity.followed.load(Ordering::SeqCst) {
            tokio::time::sleep(IDLE_POLL).await;
            continue;
        }
        if !activity.active() {
            tokio::select! {
                () = tokio::time::sleep(IDLE_POLL) => {}
                () = activity.kick.notified() => {}
            }
        }
        let Ok(runner) = runner.get().await else {
            tokio::time::sleep(IDLE_POLL).await;
            continue;
        };
        let Some(before) = activity.between_inputs() else {
            continue;
        };
        let reply = runner
            .client
            .request(
                Op::Screenshot,
                json!({"op": "screenshot", "format": "luma", "scale": POLL_SCALE}),
            )
            .await;
        if let Ok(locked) = reply.as_ref().map(|r| r["locked"] == true)
            && activity.locked.swap(locked, Ordering::Relaxed) != locked
        {
            let _ = events.send(DeviceEvent::Locked(locked));
        }
        match reply.as_ref().map(luma_frame) {
            Ok(Some(frame)) => {
                if activity.between_inputs() == Some(before)
                    && store.publish(frame).changed_area_pt2 > ACTIVE_CHANGE_PT2
                {
                    activity.touch();
                }
            }
            Ok(None) | Err(Error::Transport { .. }) => tokio::time::sleep(IDLE_POLL).await,
            Err(_) => {
                let _ = events.send(DeviceEvent::Gone);
                return;
            }
        }
    }
}

fn luma_frame(reply: &Value) -> Option<Frame> {
    let (w, h) = (reply["w"].as_u64()? as u32, reply["h"].as_u64()? as u32);
    let y = base64::engine::general_purpose::STANDARD
        .decode(reply["data_b64"].as_str()?)
        .ok()?;
    if y.len() != (w * h) as usize {
        return None;
    }
    let chroma = (w.div_ceil(2) * h.div_ceil(2)) as usize;
    Some(Frame::from_i420(
        w,
        h,
        y,
        vec![128; chroma],
        vec![128; chroma],
    ))
}

async fn installed_apps(services: &mut Services, id: &str) -> Result<Vec<App>> {
    let gone = |e| crate::transport::classify(&id.to_string(), &e);
    let mut client = services
        .client::<InstallationProxyClient>()
        .await
        .map_err(gone)?;
    let found = client.get_apps(None, None).await.map_err(gone)?;
    let mut apps: Vec<App> = found
        .iter()
        .filter(|(_, info)| {
            let tags: Vec<&str> = info
                .as_dictionary()
                .and_then(|d| d.get("SBAppTags"))
                .and_then(|v| v.as_array())
                .into_iter()
                .flatten()
                .filter_map(|t| t.as_string())
                .collect();
            !crate::map::hidden(&tags)
        })
        .map(|(id, info)| {
            let field = |k: &str| {
                info.as_dictionary()
                    .and_then(|d| d.get(k))
                    .and_then(|v| v.as_string())
            };
            App {
                id: AppId(id.clone()),
                name: field("CFBundleDisplayName")
                    .or(field("CFBundleName"))
                    .unwrap_or(id)
                    .to_string(),
                system: field("ApplicationType") == Some("System"),
            }
        })
        .collect();
    apps.sort_by(|a, b| a.id.0.cmp(&b.id.0));
    Ok(apps)
}

#[async_trait]
impl DeviceCore for IosDevice {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }
    fn shared_model(&self) -> Option<String> {
        self.shared_model.clone()
    }
    fn events(&self) -> broadcast::Receiver<DeviceEvent> {
        self.events.subscribe()
    }
    /// The lock state comes with every screenshot the poller takes (twice a second when idle), so this costs no
    /// request. A locked iPhone is the user's to open: past the lock screen is the passcode, which phonedriver never
    /// enters, so its locked screen is reported as secure whether or not a passcode is set. A Simulator has no
    /// passcode and `press lock` can lock it with no window to open it by hand, so a swipe up opens it (D355).
    async fn screen_state(&self) -> Result<ScreenState> {
        let locked = self.activity.locked.load(Ordering::Relaxed);
        Ok(lock_state(locked, matches!(self.host, Host::Simulator)))
    }
}

#[async_trait]
impl DeviceScreen for IosDevice {
    async fn tree(&self) -> Result<RawTree> {
        let reply = self.snapshot(SNAPSHOT_DEPTH).await?;
        let screen = self.follow_orientation(&reply);
        let tree = map::raw_tree(reply, screen)?;
        self.learn_status_bar(screen, tree.status_bar);
        Ok(tree)
    }
    fn current_screen(&self) -> Option<Size> {
        Some(self.screen())
    }
    /// While simio follows the Simulator's screen; the runner's polled screenshots fall behind it.
    fn frames_follow(&self) -> bool {
        self.activity.followed.load(Ordering::Relaxed)
    }
    /// A Simulator read through the runner: its first read after the testbed's web tab opened held the web view with
    /// nothing readable in it, and the page 675 ms later (iOS 26.5, decisions D277, D283).
    fn web_page_lags(&self) -> bool {
        matches!(self.host, Host::Simulator) && !self.reads.simio.load(Ordering::Relaxed)
    }
    /// A Simulator read through simio: the accessibility translator gives a list's rows but no scroll position and
    /// no scroll bars (iOS 26.5, decision D312), so nothing in its tree says a list scrolls, and a `tap` on a row off
    /// screen could not look. When this screen holds a table, a collection view or a scroll view, the runner reads
    /// from now on, as for any screen simio cannot show.
    async fn read_what_scrolls(&self) -> bool {
        let Some(simio) = self
            .simio
            .as_ref()
            .filter(|_| self.reads.simio.load(Ordering::Relaxed))
        else {
            return false;
        };
        if !simio
            .lock()
            .await
            .tree()
            .await
            .is_ok_and(|read| simtree::holds_a_list(&read))
        {
            return false;
        }
        self.hand_over(
            "a tap looks for its text in a list, and only the runner reads where a list is",
        );
        true
    }
    /// A Simulator's notification banner, which no read of the screen lists, as the band `replay --screens` leaves
    /// out (decision D880). The hit test takes points of the screen held upright: sideways, as `press landscape`
    /// holds it, the top of what is seen lies along that screen's right side.
    async fn overlays(&self) -> Vec<(&'static str, Rect)> {
        let Some(simio) = &self.simio else {
            return Vec::new();
        };
        let screen = self.screen();
        let sideways = screen.w > screen.h;
        let at = match sideways {
            true => phonedriver_core::geometry::Point {
                x: screen.h - BANNER_AT,
                y: screen.w / 2.0,
            },
            false => phonedriver_core::geometry::Point {
                x: screen.w / 2.0,
                y: BANNER_AT,
            },
        };
        let Ok(Some(card)) = simio.lock().await.banner(at).await else {
            return Vec::new();
        };
        let bottom = match sideways {
            true => screen.h - card.x,
            false => card.y + card.h,
        };
        vec![(
            "notification",
            Rect {
                x: 0.0,
                y: 0.0,
                w: screen.w,
                h: bottom + BANNER_SHADOW,
            },
        )]
    }
    async fn hit(
        &self,
        at: phonedriver_core::geometry::Point,
    ) -> Result<Option<phonedriver_core::geometry::Rect>> {
        match &self.simio {
            Some(simio) => simio.lock().await.hit(at).await,
            None => Ok(None),
        }
    }
    /// What a Simulator said of its status bar and home indicator (decisions D277, D283); a phone reports none.
    fn gesture_held_until(&self) -> Option<Instant> {
        *self.held.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn system_bars(&self) -> Vec<phonedriver_core::geometry::Rect> {
        if !matches!(self.host, Host::Simulator) {
            return Vec::new();
        }
        bars(
            self.screen(),
            *self.known.lock().unwrap_or_else(|e| e.into_inner()),
        )
    }
    fn frames(&self) -> Option<watch::Receiver<FrameRef>> {
        Some(self.store.subscribe())
    }
    fn frames_after(&self, seq: u64) -> Vec<FrameRef> {
        self.store.after(seq)
    }
    fn motion(&self) -> Option<Arc<phonedriver_core::motion::Tracker>> {
        Some(self.store.motion())
    }
    async fn screenshot(&self, _q: Quality) -> Result<Image> {
        self.activity.used();
        self.await_tap().await;
        if let (true, Some(simio), true) = (
            self.reads.direct,
            &self.simio,
            self.screen().w < self.screen().h,
        ) {
            let (width, height, bytes) = match simio.lock().await.screenshot().await {
                Ok(shot) => shot,
                Err(e) => return Err(self.gone_if_shut_down(e).await),
            };
            return Ok(Image {
                width,
                height,
                format: ImageFormat::Png,
                bytes,
            });
        }
        if let Some(shot) = self.captured().await {
            return Ok(shot);
        }
        let reply = self
            .request(
                Op::Screenshot,
                json!({"op": "screenshot", "format": "png", "scale": 1}),
            )
            .await?;
        let bytes = reply["data_b64"]
            .as_str()
            .and_then(|s| base64::engine::general_purpose::STANDARD.decode(s).ok())
            .ok_or_else(|| Error::Transport {
                detail: "the runner's screenshot is not base64".into(),
            })?;
        Ok(Image {
            width: reply["w"].as_u64().unwrap_or_default() as u32,
            height: reply["h"].as_u64().unwrap_or_default() as u32,
            format: ImageFormat::Png,
            bytes,
        })
    }
    async fn screenshot_pixels(&self) -> Result<Image> {
        if !matches!(self.host, Host::Simulator) {
            return self.screenshot(Quality(100)).await;
        }
        self.activity.used();
        self.await_tap().await;
        let path = std::env::temp_dir().join(format!(
            "phonedriver-pixels-{}-{}.png",
            std::process::id(),
            self.udid
        ));
        let file = path.to_string_lossy().into_owned();
        let taken = simctl(&["io", &self.udid, "screenshot", "--type=png", &file]).await;
        let bytes = tokio::fs::read(&path).await;
        let _ = tokio::fs::remove_file(&path).await;
        taken?;
        let bytes = bytes.map_err(|e| Error::Transport {
            detail: format!("simctl io screenshot left no picture: {e}"),
        })?;
        let (width, height) =
            phonedriver_core::device::png_size(&bytes).ok_or_else(|| Error::Transport {
                detail: "simctl io screenshot gave no PNG".into(),
            })?;
        Ok(Image {
            width,
            height,
            format: ImageFormat::Png,
            bytes,
        })
    }
    async fn calendar_names(&self, _app: Option<&AppId>) -> Result<Option<CalendarNames>> {
        let reply = self
            .request(Op::Foreground, json!({"op": "calendar_names"}))
            .await?;
        Ok(serde_json::from_value(reply).ok())
    }
    async fn capture_tree(&self) -> Result<Option<String>> {
        let mut reply = self.snapshot(SNAPSHOT_DEPTH).await?;
        if let Some(map) = reply.as_object_mut() {
            map.remove("id");
            map.remove("ok");
        }
        Ok(Some(reply.to_string()))
    }
}

#[async_trait]
impl DeviceInput for IosDevice {
    fn long_erase_empties(&self) -> bool {
        true
    }
    fn text_runs_for(&self, whole: Option<&TextInput>) {
        let skip = whole.is_some_and(|w| crate::simio::keys_for(w).is_none());
        self.reads.skip_simio_keys.store(skip, Ordering::Relaxed);
        let runs = whole
            .filter(|_| !skip)
            .and_then(typed_chars)
            .map(|left| HidRuns {
                left,
                held: false,
                was_up: false,
            });
        let ended = std::mem::replace(
            &mut *self
                .reads
                .hid_runs
                .lock()
                .unwrap_or_else(|e| e.into_inner()),
            runs,
        );
        if ended.is_some_and(|r| r.held)
            && let Some(simio) = self.simio.clone()
        {
            self.reads.release_due.store(true, Ordering::SeqCst);
            let due = self.reads.release_due.clone();
            if let Ok(runtime) = tokio::runtime::Handle::try_current() {
                runtime.spawn(async move { release_if_due(&mut *simio.lock().await, &due).await });
            }
        }
    }
    async fn landed(&self) -> Result<()> {
        self.tap.lock().await.take().map_or(Ok(()), Err)
    }
    async fn gesture(&self, g: Gesture) -> Result<()> {
        self.play(g, false).await
    }
    async fn scroll(&self, g: Gesture) -> Result<()> {
        self.play(g, true).await
    }
    async fn key(&self, k: Key) -> Result<()> {
        if let Some(simio) = self.keyboard() {
            match self
                .press_keys(simio, &[crate::simio::key_for(k)], None)
                .await
            {
                Ok(()) => return Ok(()),
                Err(Error::Unsupported { .. }) => {
                    self.reads.simio_keyboard.store(false, Ordering::Relaxed);
                }
                Err(e) => return Err(e),
            }
        }
        let req = match k {
            Key::Enter => json!({"op": "type", "text": "\n"}),
            // XCTest's delete key, sent as a key, hid the keyboard and erased nothing (iOS 26.5, decision D675).
            Key::Backspace => json!({"op": "type", "text": "\u{8}"}),
            k => json!({"op": "key", "key": map::key_string(k), "modifiers": []}),
        };
        self.input(Op::Key, req).await?;
        Ok(())
    }
    async fn button(&self, b: Button) -> Result<()> {
        if let (true, Some(simio), Button::Home | Button::Lock) =
            (self.reads.direct, &self.simio, b)
        {
            let _busy = Busy::new(&self.activity);
            self.landed_to_act().await?;
            let name = if b == Button::Home { "home" } else { "lock" };
            let was_locked = self.activity.locked.load(Ordering::Relaxed);
            let pressed = simio.lock().await.button(name).await;
            if let Err(e) = pressed {
                return Err(self.gone_if_shut_down(e).await);
            }
            if b == Button::Lock && !was_locked {
                until_locked(&self.activity.locked, LOCK_SETTLE).await;
            }
            return Ok(());
        }
        let name = match b {
            Button::Home => "home",
            Button::Lock => "lock",
            Button::VolumeUp => "volume_up",
            Button::VolumeDown => "volume_down",
            Button::Landscape => "landscape",
            Button::Portrait => "portrait",
            Button::Back => return self.back().await.map(|_| ()),
            Button::Notifications => {
                return self.gesture(map::notifications_swipe(self.screen())).await;
            }
            Button::Recents => {
                return Err(Error::Unsupported {
                    op: Op::Button,
                    reason: "iOS has no recents button",
                });
            }
            Button::Fingerprint | Button::WrongFingerprint => {
                return self.show_face(b == Button::Fingerprint).await;
            }
        };
        self.input(Op::Button, json!({"op": "button", "name": name}))
            .await?;
        Ok(())
    }
    async fn hide_keyboard(&self) -> Result<Option<&'static str>> {
        let _busy = Busy::new(&self.activity);
        let reply = self.snapshot(SNAPSHOT_DEPTH).await?;
        match map::hide_keyboard_plan(&reply, self.screen()) {
            Some(plan) => {
                let (g, how) = plan.gesture();
                self.gesture(g).await?;
                Ok(Some(how))
            }
            None => Ok(None),
        }
    }
    async fn back(&self) -> Result<Option<&'static str>> {
        let _busy = Busy::new(&self.activity);
        let tree = self.tree().await?;
        if tree.nodes.iter().any(|n| n.role == Role::Keyboard) {
            return self.hide_keyboard().await;
        }
        let press = |at| Gesture {
            fingers: vec![vec![
                phonedriver_core::device::TimedPoint { at, t_ms: 0 },
                phonedriver_core::device::TimedPoint { at, t_ms: 0 },
            ]],
        };
        match (map::back_button(&tree), map::page_back(&tree)) {
            (Some(at), _) => {
                self.gesture(press(at)).await?;
                Ok(Some("nav-button"))
            }
            (None, Some(at)) => {
                self.gesture(press(at)).await?;
                Ok(Some("page-back"))
            }
            (None, None) => {
                self.gesture(map::back_swipe(self.screen())).await?;
                Ok(Some("edge-swipe"))
            }
        }
    }
    async fn text(&self, t: TextInput) -> Result<()> {
        if let (Some(simio), Some(keys)) = (self.keyboard(), crate::simio::keys_for(&t)) {
            match self.press_keys(simio, &keys, typed_chars(&t)).await {
                Ok(()) => return Ok(()),
                Err(Error::Unsupported { .. }) => {
                    self.reads.simio_keyboard.store(false, Ordering::Relaxed);
                }
                Err(e) => return Err(e),
            }
        }
        for request in typed(&t)? {
            self.input(Op::Text, request).await?;
        }
        Ok(())
    }
    async fn set_field(&self, app: &AppId, field: &Element, t: TextInput) -> Result<bool> {
        let value = match &t {
            TextInput::SetValue(v) | TextInput::SetSecret(v) => v,
            _ => {
                return Err(Error::Unsupported {
                    op: Op::Text,
                    reason: "a field is set to a value, not typed into",
                });
            }
        };
        let Some(simio) = &self.simio else {
            return Err(Error::Unsupported {
                op: Op::Text,
                reason: "only a Simulator's field can be set where it is",
            });
        };
        self.landed_to_act().await?;
        simio.lock().await.set_value(&app.0, field, value).await
    }
    async fn clipboard(&self, op: ClipboardOp) -> Result<Option<String>> {
        if !matches!(self.host, Host::Simulator) {
            return self.phone_clipboard(&op).await;
        }
        match op {
            ClipboardOp::Get => Ok(Some(simctl(&["pbpaste", &self.udid]).await?)),
            ClipboardOp::Set(text) => {
                simctl_with_input(&["pbcopy", &self.udid], Some(&text)).await?;
                // Seen on a Mac mini with Xcode 27, 2026-11-16: `simctl pbcopy` exited 0 on every booted simulator
                // and `pbpaste` stayed empty, also after the simulator was shut down and booted again.
                if simctl(&["pbpaste", &self.udid]).await? != text {
                    return Err(Error::Refused {
                        detail: "the Simulator's clipboard did not take the text: `xcrun simctl pbcopy` reported success and `pbpaste` gives something else".into(),
                    });
                }
                Ok(None)
            }
        }
    }
}

#[async_trait]
impl DeviceApps for IosDevice {
    async fn open_url(&self, url: &Url, _app: Option<&AppId>) -> Result<Option<AppId>> {
        if matches!(self.host, Host::Simulator)
            && names_a_mac_file(&url.0)
            && !phonedriver_core::device::host_shell()
        {
            return Err(Error::Refused {
                detail: format!(
                    "a file: link on a Simulator opens a file of this Mac, not of the device; start the daemon with {}=1 to allow it",
                    phonedriver_core::device::HOST_SHELL
                ),
            });
        }
        // `simctl openurl` raises a confirmation for a custom scheme and none for a web address (iOS 26.5).
        if matches!(self.host, Host::Simulator)
            && self.reads.direct
            && map::url_handler(&url.0, true).is_some()
        {
            simctl(&["openurl", &self.udid, &url.0])
                .await
                .map_err(|e| map::unhandled_url(e, &url.0))?;
            return Ok(map::url_handler(&url.0, true));
        }
        self.input(Op::OpenUrl, json!({"op": "open_url", "url": url.0}))
            .await
            .map_err(|e| map::unhandled_url(e, &url.0))?;
        Ok(map::url_handler(
            &url.0,
            matches!(self.host, Host::Simulator),
        ))
    }
    async fn apps(&self) -> Result<Vec<App>> {
        match &self.host {
            Host::Cable(provider) => {
                let mut services = Services::Lockdown(provider.clone());
                return Box::pin(installed_apps(&mut services, &self.info.id)).await;
            }
            Host::Tunnel(tunnel) => {
                let mut services = Services::Tunnel(tunnel.clone());
                return Box::pin(installed_apps(&mut services, &self.info.id)).await;
            }
            Host::Network => {
                let json =
                    crate::setup::devicectl(&["info", "apps", "--include-all-apps"], &self.udid)
                        .await?;
                return Ok(map::devicectl_apps(&json));
            }
            Host::Simulator => {}
        }
        let plist = simctl(&["listapps", &self.udid]).await?;
        let json = crate::simulator::plist_to_json(&plist).await?;
        Ok(map::apps(&json))
    }
    async fn app_build(&self, app: &AppId) -> Result<Option<String>> {
        if !matches!(self.host, Host::Simulator) {
            return Ok(None);
        }
        let plist = simctl(&["appinfo", &self.udid, &app.0]).await?;
        let json = crate::simulator::plist_to_json(&plist).await?;
        Ok(map::build(&json))
    }
    async fn running(&self, app: &AppId) -> Result<Option<bool>> {
        if !matches!(self.host, Host::Simulator) {
            return Ok(None);
        }
        let list = simctl(&["spawn", &self.udid, "launchctl", "list"]).await?;
        Ok(Some(map::has_process(&list, &app.0)))
    }
    async fn launch(&self, app: &AppId, _fresh: bool) -> Result<()> {
        *self.launched.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
        {
            let _busy = Busy::new(&self.activity);
            match self.host {
                Host::Simulator => {
                    simctl(&["launch", &self.udid, &app.0]).await?;
                }
                Host::Cable(_) | Host::Network | Host::Tunnel(_) => {
                    self.request(Op::Launch, json!({"op": "activate", "bundle_id": app.0}))
                        .await?;
                }
            }
        }
        let deadline = Instant::now() + APP_START_WAIT;
        while Instant::now() < deadline && self.foreground().await?.as_ref() != Some(app) {
            tokio::time::sleep(APP_START_RETRY).await;
        }
        Ok(())
    }
    fn watches_launches(&self) -> bool {
        matches!(self.host, Host::Simulator | Host::Cable(_))
    }
    fn watch_needs_restart(&self) -> bool {
        matches!(self.host, Host::Simulator)
    }
    async fn watching(&self, app: &AppId) -> Result<bool> {
        let pid = match &*self.watch.lock().unwrap_or_else(|e| e.into_inner()) {
            Some(Watch::Simulator { app: a, pid, .. }) if a == app => *pid,
            Some(Watch::Phone { app: a, .. }) => return Ok(a == app),
            _ => return Ok(false),
        };
        let list = simctl(&["spawn", &self.udid, "launchctl", "list"]).await?;
        Ok(map::pid_of(&list, &app.0) == Some(pid))
    }
    async fn launch_watched(&self, app: &AppId) -> Result<()> {
        if let Host::Cable(provider) = &self.host {
            let old = self.watch.lock().unwrap_or_else(|e| e.into_inner()).take();
            if let Some(Watch::Phone { capture, .. }) = old {
                capture.stop().await;
            }
            let gone = |e| crate::transport::classify(&self.info.id, &e);
            let mut services = Services::Lockdown(provider.clone());
            let found = Box::pin(services.client::<InstallationProxyClient>())
                .await
                .map_err(gone)?
                .get_apps(None, Some(vec![app.0.clone()]))
                .await
                .map_err(gone)?;
            let exe = found
                .get(&app.0)
                .and_then(|i| i.as_dictionary())
                .and_then(|d| d.get("CFBundleExecutable"))
                .and_then(|v| v.as_string())
                .ok_or_else(|| Error::Transport {
                    detail: format!("the iPhone did not name the program of {}", app.0),
                })?
                .to_string();
            let socket = crate::transport::lockdown_service(provider.as_ref(), "com.apple.pcapd")
                .await
                .map_err(|e| Error::Transport {
                    detail: format!(
                        "the iPhone did not open its packet service (com.apple.pcapd): {e}"
                    ),
                })?;
            self.net.set_delivery_lag(crate::pcap::DELIVERY_LAG);
            let capture = crate::pcap::Capture::start(
                idevice::services::pcapd::PcapdClient::new(socket),
                &exe,
                self.net.clone(),
            );
            *self.watch.lock().unwrap_or_else(|e| e.into_inner()) = Some(Watch::Phone {
                app: app.clone(),
                capture,
            });
            return self.launch(app, false).await;
        }
        self.simulator_only()?;
        let container = simctl(&["get_app_container", &self.udid, &app.0, "app"]).await?;
        let system = self
            .system
            .get_or_try_init(|| crate::simulator::runtime_root(&self.udid))
            .await?;
        *self.watch.lock().unwrap_or_else(|e| e.into_inner()) = None;
        let follow =
            crate::xray::Follow::start(&self.udid, system, container.trim(), self.net.clone())
                .await?;
        let started = {
            let _busy = Busy::new(&self.activity);
            crate::simulator::simctl_launch_with(
                &["launch", &self.udid, &app.0],
                &[("SIMCTL_CHILD_CFNETWORK_DIAGNOSTICS", "3")],
            )
            .await?
        };
        let pid = started
            .rsplit(':')
            .next()
            .and_then(|p| p.trim().parse().ok())
            .ok_or_else(|| Error::Transport {
                detail: "simctl launch did not say the app's process".into(),
            })?;
        *self.watch.lock().unwrap_or_else(|e| e.into_inner()) = Some(Watch::Simulator {
            app: app.clone(),
            pid,
            _follow: follow,
        });
        let deadline = Instant::now() + APP_START_WAIT;
        while Instant::now() < deadline && self.foreground().await?.as_ref() != Some(app) {
            tokio::time::sleep(APP_START_RETRY).await;
        }
        Ok(())
    }
    async fn install(&self, path: &Path) -> Result<Installed> {
        self.simulator_only()?;
        let app = path.to_string_lossy().into_owned();
        if !path.is_dir() || path.extension().is_none_or(|e| e != "app") {
            return Err(Error::Refused {
                detail: format!(
                    "`{app}` is not an .app folder, which is what the Simulator installs (an .ipa is not)"
                ),
            });
        }
        simctl(&["install", &self.udid, &app]).await?;
        let plist = format!("{app}/Info.plist");
        let id = crate::simulator::plutil_extract(&plist, "CFBundleIdentifier").await?;
        Ok(Installed {
            new: vec![AppId(id)],
            cut: None,
        })
    }
    async fn app_op(&self, op: AppOp, app: &AppId) -> Result<()> {
        if matches!(op, AppOp::Stop) && !matches!(self.host, Host::Simulator) {
            let _busy = Busy::new(&self.activity);
            self.request(Op::App, json!({"op": "terminate", "bundle_id": app.0}))
                .await?;
            return Ok(());
        }
        self.simulator_only()?;
        match op {
            AppOp::Stop => match simctl(&["terminate", &self.udid, &app.0]).await {
                Err(Error::Transport { detail }) if nothing_to_end(&detail) => {}
                ended => {
                    ended?;
                }
            },
            AppOp::ClearData => {
                let _ = simctl(&["terminate", &self.udid, &app.0]).await;
                let dir = simctl(&["get_app_container", &self.udid, &app.0, "data"]).await?;
                clear_folder(Path::new(dir.trim()))?;
            }
            AppOp::Uninstall => {
                simctl(&["uninstall", &self.udid, &app.0]).await?;
            }
        }
        Ok(())
    }
    async fn app_data_save(&self, app: &AppId, dest: &Path) -> Result<u64> {
        self.simulator_only()?;
        let _ = simctl(&["terminate", &self.udid, &app.0]).await;
        let dir = simctl(&["get_app_container", &self.udid, &app.0, "data"]).await?;
        crate::simdata::save(Path::new(dir.trim()), dest).await
    }
    async fn app_data_restore(&self, app: &AppId, from: &Path) -> Result<()> {
        self.simulator_only()?;
        let _ = simctl(&["terminate", &self.udid, &app.0]).await;
        let dir = simctl(&["get_app_container", &self.udid, &app.0, "data"]).await?;
        crate::simdata::restore(Path::new(dir.trim()), from).await
    }
    async fn grant(&self, app: &AppId, permissions: &[String]) -> Result<()> {
        self.simulator_only()?;
        for name in permissions {
            let service = privacy_service(name)?;
            simctl(&["privacy", &self.udid, "grant", service, &app.0]).await?;
        }
        Ok(())
    }
    async fn push(&self, app: &AppId, payload: &str) -> Result<()> {
        if !matches!(self.host, Host::Simulator) {
            return Err(Error::Unsupported {
                op: Op::App,
                reason: PHYSICAL_PUSH,
            });
        }
        check_push_payload(payload)?;
        simctl_with_input(&["push", &self.udid, &app.0, "-"], Some(payload)).await?;
        Ok(())
    }
    async fn revoke(&self, app: &AppId, permissions: &[String]) -> Result<()> {
        self.simulator_only()?;
        for name in permissions {
            let service = privacy_service(name)?;
            simctl(&["privacy", &self.udid, "revoke", service, &app.0]).await?;
        }
        Ok(())
    }
    async fn foreground(&self) -> Result<Option<AppId>> {
        self.await_tap().await;
        if let (true, Some(simio)) = (self.reads.simio.load(Ordering::Relaxed), &self.simio)
            && let Ok(read) = simio.lock().await.front().await
        {
            return Ok(read["app"]["bundle_id"]
                .as_str()
                .map(|b| AppId(b.to_string())));
        }
        let reply = self.snapshot(0).await?;
        Ok(reply["app"]["bundle_id"]
            .as_str()
            .map(|b| AppId(b.to_string())))
    }
}

#[async_trait]
impl DeviceObserve for IosDevice {
    fn requests(&self) -> Option<Arc<phonedriver_core::requests::Requests>> {
        matches!(self.host, Host::Simulator | Host::Cable(_)).then(|| self.net.clone())
    }
    async fn log_wait(&self, req: &LogWait) -> Result<LogWaited> {
        if !matches!(self.host, Host::Simulator) {
            return Err(Error::Unsupported {
                op: Op::Logs,
                reason: "an iPhone or iPad's log cannot be followed from here; the iOS Simulator's and Android devices' can",
            });
        }
        let container = match &req.app {
            Some(app) => Some(
                simctl(&["get_app_container", &self.udid, &app.0, "app"])
                    .await?
                    .trim()
                    .to_string(),
            ),
            None => None,
        };
        let command =
            log_stream_command(container.as_deref()).map_err(|detail| Error::Refused { detail })?;
        let system = self
            .system
            .get_or_try_init(|| crate::simulator::runtime_root(&self.udid))
            .await?;
        let args =
            spawn_args(&self.udid, &command, system).map_err(|detail| Error::Refused { detail })?;
        simctl_follow(&args, req).await
    }
    async fn routes(&self, app: &AppId) -> Result<phonedriver_core::routes::Routes> {
        if !matches!(self.host, Host::Simulator) {
            return Err(Error::Unsupported {
                op: Op::Routes,
                reason: "routes reads an app's Info.plist on a Simulator; an iPhone's is not read yet",
            });
        }
        let bundle = simctl(&["get_app_container", &self.udid, &app.0, "app"]).await?;
        crate::simsight::routes(Path::new(bundle.trim()))
    }
    async fn storage(&self, app: &AppId) -> Result<phonedriver_core::storage::Snapshot> {
        if !matches!(self.host, Host::Simulator) {
            return Err(Error::Unsupported {
                op: Op::Storage,
                reason: "an iPhone app's data is read only by copying it to this Mac, which storage does not do; a Simulator's is read where it is",
            });
        }
        let data = simctl(&["get_app_container", &self.udid, &app.0, "data"]).await?;
        crate::simsight::storage(&self.udid, &app.0, Path::new(data.trim()).to_path_buf()).await
    }
    fn crash_report_delay(&self) -> Duration {
        match self.host {
            // Observed on an iOS 26.5 Simulator: its report was written 23.9 s after the crash.
            Host::Simulator => Duration::from_secs(40),
            _ => Duration::ZERO,
        }
    }
    /// A Simulator's apps leave their crash reports on this Mac (D356); nothing else of an app's log is read.
    async fn logs(&self, req: &LogRequest) -> Result<LogReply> {
        let unreadable = || Error::Unsupported {
            op: Op::Logs,
            reason: "this device's app logs cannot be read; Android devices have them",
        };
        if !req.crashes || !matches!(self.host, Host::Simulator) {
            return Err(unreadable());
        }
        let dir = crate::crash::reports_dir().ok_or_else(unreadable)?;
        let since = std::time::SystemTime::now()
            .checked_sub(req.since)
            .unwrap_or(std::time::UNIX_EPOCH);
        let bundle = req.app.0.clone();
        let udid = self.udid.clone();
        let crash = tokio::task::spawn_blocking(move || {
            crate::crash::crash_of(&dir, &udid, &bundle, since)
        })
        .await
        .unwrap_or_default();
        Ok(LogReply {
            text: String::new(),
            crash,
            pid: None,
        })
    }
    async fn memory_kb(&self, app: &AppId) -> Result<Option<u64>> {
        Ok(self
            .used(Op::Perf, app, Want::COUNTERS)
            .await?
            .used
            .map(|u| u.memory_kb))
    }
    async fn perf(&self, app: &AppId, reset: bool) -> Result<phonedriver_core::perf::Reading> {
        let simulator = matches!(self.host, Host::Simulator);
        let why = if simulator {
            meters::NO_FRAMES_SIMULATOR
        } else {
            meters::NO_FRAMES_DEVICE
        };
        Ok(meters::perf_reading(
            self.used(Op::Perf, app, Want::perf(reset)).await?,
            why,
            simulator,
        ))
    }
    async fn drain(&self, app: &AppId) -> Result<phonedriver_core::drain::Reading> {
        let used = self.used(Op::Drain, app, Want::COUNTERS).await?.used;
        Ok(meters::drain_reading(
            used,
            meters::up_ms(),
            matches!(self.host, Host::Simulator),
        ))
    }
    /// A Simulator's SpringBoard logs how each app's process ended as it ends (decision D605).
    async fn app_exit(&self, app: &AppId, since: Duration) -> Result<AppExit> {
        let plain = app
            .0
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || ".-_".contains(c));
        if !matches!(self.host, Host::Simulator) || !plain {
            return Err(Error::Unsupported {
                op: Op::Logs,
                reason: "this device's log does not say how an app ended",
            });
        }
        let last = format!("{}s", since.as_secs() + 1);
        let predicate = format!(
            "process == \"SpringBoard\" AND eventMessage CONTAINS \"[app<{}>:\" AND eventMessage CONTAINS \"{}\"",
            app.0,
            crate::crash::EXITED
        );
        let log = simctl(&[
            "spawn",
            &self.udid,
            "log",
            "show",
            "--last",
            &last,
            "--style",
            "compact",
            "--predicate",
            &predicate,
        ])
        .await?;
        Ok(crate::crash::exit_in(&log, &app.0))
    }
    async fn notifications(&self) -> Result<Notices> {
        if !matches!(self.host, Host::Simulator) {
            return Err(Error::Unsupported {
                op: Op::Notifications,
                reason: "a physical iPhone's notifications cannot be listed; an Android device's and an iOS Simulator's can",
            });
        }
        let data = self
            .data
            .get_or_try_init(|| async {
                let devices = crate::simulator::devices_holding(&self.udid).await?;
                crate::simfiles::data(&devices, &self.udid).ok_or_else(|| Error::Transport {
                    detail: format!(
                        "simctl does not say where the data of Simulator {} is",
                        self.udid
                    ),
                })
            })
            .await?;
        Ok(Notices {
            now_ms: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as u64),
            notices: crate::simnotify::read(data).map_err(|detail| Error::Transport { detail })?,
            ..Notices::default()
        })
    }
}

#[async_trait]
impl DeviceEnvironment for IosDevice {
    /// The Simulator's theme, text size, language and 24-hour clock (decision D465), and its status bar's time,
    /// battery and Wi-Fi (decision D1135).
    async fn env(
        &self,
        step: &phonedriver_core::env::EnvStep,
    ) -> Result<phonedriver_core::env::Values> {
        use phonedriver_core::env::EnvStep;
        if !matches!(self.host, Host::Simulator) {
            return Err(Error::Unsupported {
                op: Op::Env,
                reason: "an iPhone's language, text size and clock are its owner's: env pins the iOS Simulator and Android emulators",
            });
        }
        let refused = |detail: String| Error::Refused { detail };
        let run = async |args: Vec<String>| {
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            simctl(&args).await
        };
        let keys: Vec<String> = match step {
            EnvStep::Check(values) => {
                for (key, value) in values {
                    let Some(locale) = value
                        .as_deref()
                        .filter(|_| key == phonedriver_core::env::LOCALE)
                    else {
                        continue;
                    };
                    let system = self
                        .system
                        .get_or_try_init(|| crate::simulator::runtime_root(&self.udid))
                        .await?;
                    if let Some(missing) =
                        crate::simenv::Locales::of(system).and_then(|l| l.missing(locale))
                    {
                        return Err(refused(format!(
                            "locale={locale}: this Simulator's iOS has no {missing}"
                        )));
                    }
                }
                return Ok(Vec::new());
            }
            EnvStep::Read(keys) => keys.clone(),
            EnvStep::Put(values) => {
                let (bar, rest): (phonedriver_core::env::Values, phonedriver_core::env::Values) =
                    values
                        .iter()
                        .cloned()
                        .partition(|(k, _)| phonedriver_core::env::on_status_bar(k, true));
                for (key, value) in &rest {
                    for command in
                        crate::simenv::write(&self.udid, key, value.as_deref()).map_err(refused)?
                    {
                        crate::simenv::run_write(command, &run).await?;
                    }
                }
                if !bar.is_empty() {
                    let list = crate::simenv::read(&self.udid, &bar[0].0).map_err(refused)?;
                    let listed = run(list).await?;
                    for command in crate::simenv::status_bar_writes(&self.udid, &listed, &bar)
                        .map_err(refused)?
                    {
                        run(command).await?;
                    }
                }
                values.iter().map(|(k, _)| k.clone()).collect()
            }
        };
        let mut now = Vec::new();
        for key in keys {
            let command = match crate::simenv::read(&self.udid, &key) {
                Ok(command) => command,
                Err(_) if matches!(step, EnvStep::Read(_)) => continue,
                Err(e) => return Err(refused(e)),
            };
            let (out, failed) = match run(command).await {
                Ok(out) => (out, false),
                Err(_) if matches!(key.as_str(), "clock" | "locale") => (String::new(), true),
                Err(e) => return Err(e),
            };
            let wanted = match step {
                EnvStep::Put(put) => put
                    .iter()
                    .find(|(k, _)| *k == key)
                    .and_then(|(_, v)| v.as_deref()),
                EnvStep::Read(_) | EnvStep::Check(_) => None,
            };
            let value =
                crate::simenv::reported(&key, wanted, crate::simenv::parse(&key, &out, failed));
            now.push((key.clone(), value));
        }
        Ok(now)
    }
    /// The Simulator's status bar through `simctl status_bar` (decision D315). It has no notification icons to hide,
    /// and its overrides are one list, so `Read` gives one key and `Off` clears the list.
    async fn demo(
        &self,
        step: &phonedriver_core::demo::DemoStep,
    ) -> Result<Vec<phonedriver_core::demo::Before>> {
        use phonedriver_core::demo::{Before, DemoStep};
        let run = async |args: Vec<String>| {
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            simctl(&args).await
        };
        let listed = async || {
            run(status_bar_command(
                &self.host,
                &self.udid,
                &StatusBar::List,
            )?)
            .await
            .map(|out| status_bar_overrides(&out))
        };
        match step {
            DemoStep::Read => {
                let set = listed().await?;
                if !set.is_empty() {
                    return Err(Error::Refused {
                        detail: format!(
                            "the status bar is in demo mode already, set by something other than phonedriver: `simctl status_bar list` shows {}; `xcrun simctl status_bar {} clear` removes it",
                            set.join("; "),
                            self.udid
                        ),
                    });
                }
                Ok(vec![Before {
                    key: STATUS_BAR_KEY.into(),
                    was: None,
                }])
            }
            DemoStep::On => {
                run(status_bar_command(
                    &self.host,
                    &self.udid,
                    &StatusBar::Dress,
                )?)
                .await?;
                Ok(Vec::new())
            }
            DemoStep::Off { .. } => {
                run(status_bar_command(
                    &self.host,
                    &self.udid,
                    &StatusBar::Clear,
                )?)
                .await?;
                let left = listed().await?;
                if !left.is_empty() {
                    return Err(Error::Transport {
                        detail: format!(
                            "`simctl status_bar clear` left overrides in place: {}",
                            left.join("; ")
                        ),
                    });
                }
                Ok(Vec::new())
            }
        }
    }
    async fn sensor(&self, op: phonedriver_core::sensor::SensorOp) -> Result<()> {
        use phonedriver_core::sensor::SensorOp;
        if matches!(op, SensorOp::Network(_) | SensorOp::NetworkClear) {
            return Err(Error::Unsupported {
                op: Op::Sensor,
                reason: if matches!(self.host, Host::Simulator) {
                    "a Simulator uses this Mac's network and phonedriver cannot slow or cut it for one Simulator: use the Network Link Conditioner on the Mac, or an Android emulator"
                } else {
                    "an iPhone or iPad's network is shaped through Xcode's Network Link Conditioner, which phonedriver does not drive: not built for a device. Use an Android emulator"
                },
            });
        }
        if !matches!(self.host, Host::Simulator) {
            return Err(Error::Unsupported {
                op: Op::Sensor,
                reason: "an iPhone or iPad's place is set through Xcode's own tools, which phonedriver does not drive: not built for a device yet. Use a Simulator or an Android device",
            });
        }
        match op {
            SensorOp::Location(fix) => {
                let at = format!("{},{}", fix.lat, fix.lon);
                simctl(&["location", &self.udid, "set", &at])
                    .await
                    .map(drop)
            }
            SensorOp::LocationClear => simctl(&["location", &self.udid, "clear"]).await.map(drop),
            SensorOp::Network(_) | SensorOp::NetworkClear => {
                unreachable!("refused above")
            }
        }
    }
    async fn shell(&self, req: &ShellRequest) -> Result<ShellReply> {
        if !matches!(self.host, Host::Simulator) {
            return Err(Error::Unsupported {
                op: Op::Shell,
                reason: "an iPhone or iPad has no shell for anyone to run commands in; use launch, open, type and the other verbs, or a Simulator",
            });
        }
        let system = self
            .system
            .get_or_try_init(|| crate::simulator::runtime_root(&self.udid))
            .await?;
        let args = shell_args(&self.udid, &req.command, system, host_shell())
            .map_err(|detail| Error::Refused { detail })?;
        let (exit, stdout, stderr, timed_out) = simctl_shell(&args, req.timeout).await?;
        Ok(ShellReply {
            exit,
            stdout,
            stderr,
            timed_out,
        })
    }
}

#[async_trait]
impl DeviceFiles for IosDevice {
    /// The Simulator records itself: `simctl io recordVideo` writes H.264 into an MP4. It says `Recording started`
    /// about 300 ms after it is run, and this waits for that line so that the next action is in the video.
    async fn record_start(&self, path: &Path, _fps: Option<u32>) -> Result<()> {
        use tokio::io::{AsyncBufReadExt, BufReader};
        if !matches!(self.host, Host::Simulator) {
            return Err(Error::Unsupported {
                op: Op::Record,
                reason: "recording an iPhone's screen is not built; the iOS Simulator and Android devices record",
            });
        }
        let mut slot = self.recording.lock().await;
        if let Some(running) = slot.as_mut()
            && matches!(running.recorder.try_wait(), Ok(None))
        {
            return Err(Error::Refused {
                detail: "a recording is already running".into(),
            });
        }
        let mut command = crate::simulator::xcrun_simctl(&[
            "io",
            &self.udid,
            "recordVideo",
            "--codec=h264",
            "--force",
        ]);
        command.arg(path);
        let mut recorder = spawn_recorder(command).map_err(|e| Error::Transport {
            detail: format!("cannot run xcrun simctl (is Xcode installed?): {e}"),
        })?;
        let stderr = recorder.stderr.take();
        let mut unstarted = Unstarted(Some(SimRecording {
            recorder,
            path: path.to_path_buf(),
        }));
        let mut said = BufReader::new(stderr.ok_or_else(|| Error::Transport {
            detail: "the Simulator's recorder has no output to read".into(),
        })?)
        .lines();
        let mut last = String::new();
        let started = tokio::time::timeout(RECORDER_START, async {
            while let Ok(Some(line)) = said.next_line().await {
                if line.contains("Recording started") {
                    return true;
                }
                last = line;
            }
            false
        })
        .await
        .unwrap_or(false);
        let mut recording = unstarted.0.take().expect("taken only here");
        if !started {
            let _ = recording.recorder.kill().await;
            return Err(Error::Transport {
                detail: format!("the Simulator's recorder did not start: {last}"),
            });
        }
        // The recorder writes two more lines when it is interrupted; with nobody reading them it would be
        // stopped by the closed pipe before it finishes the file.
        tokio::spawn(async move { while let Ok(Some(_)) = said.next_line().await {} });
        *slot = Some(recording);
        Ok(())
    }
    async fn record_stop(&self) -> Result<Option<Recorded>> {
        let Some(mut recording) = self.recording.lock().await.take() else {
            return Ok(None);
        };
        let early = matches!(recording.recorder.try_wait(), Ok(Some(_)))
            .then(|| "the Simulator's recorder had stopped by itself".to_string());
        if early.is_none() {
            recording.interrupt();
        }
        if tokio::time::timeout(RECORDER_FINISH, recording.recorder.wait())
            .await
            .is_err()
        {
            let _ = recording.recorder.kill().await;
            return Err(Error::Transport {
                detail: "the Simulator's recorder did not finish its file".into(),
            });
        }
        let read =
            phonedriver_video::record::probe(&recording.path).map_err(|e| Error::Transport {
                detail: format!("cannot read {}: {e}", recording.path.display()),
            })?;
        Ok(Some(Recorded {
            path: read.path,
            width: read.width,
            height: read.height,
            frames: read.frames,
            ms: read.ms,
            early,
        }))
    }
    // Seen on a Mac mini with Xcode 27 and iOS 26.5, 2026-11-25: `simctl addmedia` of a PNG and of a JPEG failed
    // with `PHPhotosErrorDomain error 3301` on a simulator in use and on one created a minute before, three times
    // each, so nothing here puts a picture into the library.
    async fn file_push(
        &self,
        _to: phonedriver_core::files::Shelf,
        _name: &str,
        _bytes: &[u8],
    ) -> Result<String> {
        Err(Error::Unsupported {
            op: Op::Files,
            reason: "a file cannot be pushed to an iOS device: a Simulator's photo library can be listed and pulled from, and an Android device takes a push",
        })
    }
    async fn file_pull(&self, path: &str, limit: u64) -> Result<Vec<u8>> {
        let dcim = self.photo_library().await?;
        let refused = |detail| Error::Refused { detail };
        let path = phonedriver_core::files::shared(path).map_err(refused)?;
        let real = crate::simfiles::original(&dcim, &path).map_err(refused)?;
        let size = tokio::fs::metadata(&real)
            .await
            .map_err(|e| refused(format!("cannot read {path}: {e}")))?
            .len();
        if size > limit {
            return Err(refused(format!(
                "{path} is {size} bytes, over the limit of {limit}"
            )));
        }
        tokio::fs::read(&real)
            .await
            .map_err(|e| refused(format!("cannot read {path}: {e}")))
    }
    async fn file_list(&self, folder: Option<&str>) -> Result<phonedriver_core::files::Listing> {
        let dcim = self.photo_library().await?;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        Ok(crate::simfiles::list(&dcim, folder, now))
    }
}

/// The preferences a Simulator's apps read to give the accessibility translator their elements, in the domain
/// `com.apple.Accessibility`. XCTest sets them, and `AutomationEnabled`, to true when a runner starts and all three to
/// false when it stops (iOS 26.5 Simulator, decision D318).
const AX_KEYS: [&str; 2] = ["AccessibilityEnabled", "ApplicationAccessibilityEnabled"];
/// An app that was running while the preferences were false takes them up when this is posted: its whole tree came
/// within a second (D318).
const AX_CHANGED: &str = "com.apple.accessibility.cache.ax";

/// XCTest writes `AutomationEnabled` true as it attaches. While it is true the translator's tree holds a SwiftUI
/// list's rows and no list, so each row read as `text` under a new ref; while it is false XCTest's own tree listed
/// the rows of Settings' General page twice. So it is false for a read by simio and true for one by the runner. A write
/// takes effect at once and stays through the runner's later requests (iOS 26.5 Simulator, decision D570).
fn automation_command(udid: &str, on: bool) -> [&str; 8] {
    [
        "spawn",
        udid,
        "defaults",
        "write",
        "com.apple.Accessibility",
        "AutomationEnabled",
        "-bool",
        if on { "true" } else { "false" },
    ]
}

/// Writes `AutomationEnabled` before a read unless it already is `on`. Anything may have changed it since the last
/// read: another daemon, someone's own UI tests, a runner left by a daemon that was killed. The preferences file on
/// this Mac showed each write by the time `simctl` returned from it, and XCTest's own as it attached, and reading it
/// costs no `simctl spawn`, 0.22 s (iOS 26.5 Simulator, decision D574). A file that cannot be read is written.
async fn keep_automation(udid: &str, on: bool) {
    let set = match preferences_file(udid) {
        Some(file) => plist_says("automation", file, automation_in).await,
        None => None,
    };
    if set == Some(on) {
        return;
    }
    if let Err(e) = simctl(&automation_command(udid, on)).await {
        eprintln!("{udid}: AutomationEnabled was not written, so a list may read wrongly: {e}");
    }
}

/// What `read` says of `file`, parsed again only when the file's modification time, length or inode (`cfprefsd`
/// replaces a file by rename) changed since the last parse of the same `kind`. Every Simulator read and runner request
/// asks, so the parse is off the async workers.
async fn plist_says(
    kind: &'static str,
    file: PathBuf,
    read: fn(&Path) -> Option<bool>,
) -> Option<bool> {
    type Stamp = (std::time::SystemTime, u64, u64);
    type Seen = std::collections::HashMap<(&'static str, PathBuf), (Stamp, Option<bool>)>;
    static SEEN: Mutex<Option<Seen>> = Mutex::new(None);
    let stamp = std::fs::metadata(&file)
        .and_then(|m| Ok((m.modified()?, m.len(), inode(&m))))
        .ok();
    let key = (kind, file);
    if let Some(stamp) = stamp
        && let Some((_, said)) = SEEN
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_or_insert_default()
            .get(&key)
            .filter(|(at, _)| *at == stamp)
    {
        return *said;
    }
    let path = key.1.clone();
    let said = tokio::task::spawn_blocking(move || read(&path))
        .await
        .ok()
        .flatten();
    if let Some(stamp) = stamp {
        SEEN.lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_or_insert_default()
            .insert(key, (stamp, said));
    }
    said
}

#[cfg(unix)]
fn inode(m: &std::fs::Metadata) -> u64 {
    std::os::unix::fs::MetadataExt::ino(m)
}

#[cfg(not(unix))]
fn inode(_: &std::fs::Metadata) -> u64 {
    0
}

fn preferences_file(udid: &str) -> Option<PathBuf> {
    in_preferences(udid, "com.apple.Accessibility.plist")
}

fn in_preferences(udid: &str, name: &str) -> Option<PathBuf> {
    let devices = match crate::simulator::set_of(udid) {
        Some(set) => set,
        None => {
            PathBuf::from(std::env::var_os("HOME")?).join("Library/Developer/CoreSimulator/Devices")
        }
    };
    Some(
        devices
            .join(udid)
            .join("data/Library/Preferences")
            .join(name),
    )
}

/// XCTest logs the value of every field it reads, a secret in a plain field included: `testmanagerd` wrote
/// "Checking '<the value>' for privileged AX value slot attributes" to the Simulator's log at each read by the runner
/// (iOS 26.5, decision D633). So its subsystem is off while this daemon uses a Simulator's runner.
const XCTEST_LOG: &str = "com.apple.dt.xctest";

fn xctest_log_command(udid: &str, off: bool) -> Vec<&str> {
    let mut command = vec!["spawn", udid, "log", "config", "--subsystem", XCTEST_LOG];
    command.extend(if off {
        &["--mode", "level:off"][..]
    } else {
        &["--reset"][..]
    });
    command
}

fn log_is_off(file: &Path) -> bool {
    plist::Value::from_file(file)
        .ok()
        .as_ref()
        .and_then(plist::Value::as_dictionary)
        .and_then(|d| d.get("DEFAULT-OPTIONS")?.as_dictionary()?.get("Level"))
        .and_then(|l| l.as_dictionary()?.get("Enable")?.as_string())
        == Some("off")
}

/// Kept in phonedriver's home while XCTest's log is off by its doing, so a daemon that was killed leaves the next one
/// to put it back.
fn log_mark(home: &Path, udid: &str) -> PathBuf {
    home.join(format!("{LOG_MARK}{udid}"))
}

const LOG_MARK: &str = "xctest-log-off-";

async fn keep_xctest_quiet(udid: &str, home: &Path) {
    let off = match log_setting(udid) {
        Some(file) => plist_says("xctest-log", file, |f| Some(log_is_off(f))).await,
        None => None,
    };
    if off == Some(true) {
        return;
    }
    if let Err(e) = std::fs::write(log_mark(home, udid), "") {
        eprintln!("{udid}: XCTest's log will stay off after release: {e}");
    }
    if let Err(e) = simctl(&xctest_log_command(udid, true)).await {
        eprintln!(
            "{udid}: XCTest's log was not turned off, so the Simulator's log may hold what the runner reads: {e}"
        );
    }
}

/// How XCTest's log stands on a Simulator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum XctestLog {
    Kept,
    /// Off, and the home holds the mark that says it turned it off.
    OffByUs,
    OffByOther,
}

pub fn xctest_log(udid: &str, home: &Path) -> XctestLog {
    if !log_setting(udid).is_some_and(|f| log_is_off(&f)) {
        XctestLog::Kept
    } else if log_mark(home, udid).exists() {
        XctestLog::OffByUs
    } else {
        XctestLog::OffByOther
    }
}

fn log_setting(udid: &str) -> Option<PathBuf> {
    in_preferences(udid, &format!("Logging/Subsystems/{XCTEST_LOG}.plist"))
}

/// The Simulators whose XCTest log `home` turned off and has not seen come back.
pub fn marked(home: &Path) -> Vec<String> {
    let mut udids: Vec<String> = std::fs::read_dir(home)
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let name = entry.ok()?.file_name().into_string().ok()?;
            name.strip_prefix(LOG_MARK).map(str::to_string)
        })
        .collect();
    udids.sort();
    udids
}

/// Whether the setting file holds what `log config --mode level:off` writes and nothing more, so removing it is what
/// `--reset` would do.
fn only_ours(file: &Path) -> bool {
    let Ok(value) = plist::Value::from_file(file) else {
        return false;
    };
    let sole = |v: &plist::Value, key: &str| -> Option<plist::Value> {
        let d = v.as_dictionary()?;
        (d.len() == 1).then(|| d.get(key).cloned())?
    };
    sole(&value, "DEFAULT-OPTIONS")
        .and_then(|options| sole(&options, "Level"))
        .and_then(|level| level.into_dictionary())
        .is_some_and(|level| {
            level.iter().all(|(k, v)| {
                matches!(k.as_str(), "Enable" | "Persist") && v.as_string() == Some("off")
            })
        })
}

/// Puts XCTest's log back where `home` turned it off and nothing is left to: a daemon that was killed releases
/// nothing. Called while no call is being served, and every read through a runner turns the log off again first. A
/// shut-down Simulator cannot be asked, so its setting file is removed.
pub async fn put_back_xctest_logs(home: &Path) {
    for udid in marked(home) {
        let down = crate::simulator::shut_down(&udid).await;
        let Some(file) = log_setting(&udid) else {
            continue;
        };
        let back = if !log_is_off(&file) {
            true
        } else if down {
            only_ours(&file) && std::fs::remove_file(&file).is_ok()
        } else {
            crate::runner::idle(&udid, home).await
                && simctl(&xctest_log_command(&udid, false)).await.is_ok()
        };
        if back {
            let _ = std::fs::remove_file(log_mark(home, &udid));
        } else {
            eprintln!("{udid}: XCTest's log is still off; `phonedriver daemon stop` tries again");
        }
    }
}

fn reset_then_forget<S: AsRef<std::ffi::OsStr>>(
    program: &str,
    args: &[S],
    mark: &Path,
) -> std::io::Result<std::process::Child> {
    std::process::Command::new("/bin/sh")
        .args(["-c", r#"mark=$1; shift; "$@" && rm -f "$mark""#, "sh"])
        .arg(mark)
        .arg(program)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
}

/// Runs as the device is dropped, so it does not wait for `simctl`.
fn restore_xctest_log(udid: &str, home: &Path) {
    let mark = log_mark(home, udid);
    if !mark.exists() {
        return;
    }
    let args = crate::simulator::simctl_args(
        crate::simulator::fork_set().as_deref(),
        &xctest_log_command(udid, false),
    );
    if let Err(e) = reset_then_forget("xcrun", &args, &mark) {
        eprintln!("{udid}: XCTest's log was not put back: {e}");
    }
}

fn automation_in(preferences: &Path) -> Option<bool> {
    let file = plist::Value::from_file(preferences).ok()?;
    let value = file.as_dictionary()?.get("AutomationEnabled")?;
    // On the iOS 27.0 Simulator `defaults write -bool` stores the integer 0 or 1.
    value
        .as_boolean()
        .or_else(|| match value.as_signed_integer()? {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        })
}

const STATUS_BAR_KEY: &str = "status bar overrides";

pub(crate) const IPHONE_STATUS_BAR: &str = "an iPhone's status bar cannot be dressed: iOS gives no way to set its clock, battery or signal; the iOS Simulator and Android devices can";

enum StatusBar {
    List,
    Dress,
    Clear,
}

/// The `simctl status_bar` command for a demo step. A phone's status bar has no override: Apple gives one only to
/// the Simulator.
fn status_bar_command(host: &Host, udid: &str, what: &StatusBar) -> Result<Vec<String>> {
    if !matches!(host, Host::Simulator) {
        return Err(Error::Unsupported {
            op: Op::Demo,
            reason: IPHONE_STATUS_BAR,
        });
    }
    let tail: &[&str] = match what {
        StatusBar::List => &["list"],
        StatusBar::Clear => &["clear"],
        StatusBar::Dress => &[
            "override",
            "--time",
            "9:41",
            "--batteryState",
            "discharging",
            "--batteryLevel",
            "100",
            "--wifiBars",
            "3",
            "--cellularMode",
            "active",
            "--cellularBars",
            "4",
            "--dataNetwork",
            "wifi",
            "--operatorName",
            "",
        ],
    };
    Ok(["status_bar", udid]
        .iter()
        .chain(tail)
        .map(|s| s.to_string())
        .collect())
}

/// The overrides `simctl status_bar list` shows, one per line, without its heading and rule.
fn status_bar_overrides(listed: &str) -> Vec<String> {
    listed
        .lines()
        .map(str::trim)
        .filter(|l| {
            !l.is_empty()
                && !l.starts_with("Current Status Bar Overrides")
                && !l.chars().all(|c| c == '=')
        })
        .map(String::from)
        .collect()
}

/// The `simctl` commands that turn accessibility on in a Simulator's apps, running ones included, the writes before
/// the notice. None for a phone: its accessibility is its owner's.
fn accessibility_commands(host: &Host, udid: &str) -> Vec<Vec<String>> {
    if !matches!(host, Host::Simulator) {
        return Vec::new();
    }
    let mut out: Vec<Vec<String>> = AX_KEYS
        .iter()
        .map(|key| {
            [
                "spawn",
                udid,
                "defaults",
                "write",
                "com.apple.Accessibility",
                key,
                "-bool",
                "true",
            ]
            .map(String::from)
            .to_vec()
        })
        .collect();
    out.push(
        ["spawn", udid, "notifyutil", "-p", AX_CHANGED]
            .map(String::from)
            .to_vec(),
    );
    out
}

async fn run_accessibility(commands: Vec<Vec<String>>) {
    let run = async |c: &Vec<String>| {
        let _ = simctl(&c.iter().map(String::as_str).collect::<Vec<_>>()).await;
    };
    let Some((notice, writes)) = commands.split_last() else {
        return;
    };
    futures::future::join_all(writes.iter().map(run)).await;
    run(notice).await;
}

fn clear_folder(dir: &Path) -> Result<()> {
    let transport = |detail| Error::Transport { detail };
    let entries = std::fs::read_dir(dir).map_err(|e| {
        transport(format!(
            "cannot read the app's data folder {}: {e}",
            dir.display()
        ))
    })?;
    let mut failed = Vec::new();
    for entry in entries {
        let removed = entry
            .map_err(|e| format!("an entry ({e})"))
            .and_then(|entry| {
                let path = entry.path();
                let gone = if path.is_dir() {
                    std::fs::remove_dir_all(&path)
                } else {
                    std::fs::remove_file(&path)
                };
                gone.map_err(|e| format!("{} ({e})", entry.file_name().to_string_lossy()))
            });
        if let Err(what) = removed {
            failed.push(what);
        }
    }
    if failed.is_empty() {
        return Ok(());
    }
    Err(transport(format!(
        "the app's data was not fully cleared; could not remove {}",
        failed.join(", ")
    )))
}

/// A Simulator shares the Mac's file system, so a `file:` link shows a Mac file inside the device (D108).
fn names_a_mac_file(url: &str) -> bool {
    url.trim_start()
        .get(..5)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("file:"))
}

/// `simctl terminate` exits 3, "found nothing to terminate", for an app that is not running.
fn nothing_to_end(simctl_error: &str) -> bool {
    simctl_error.starts_with("simctl terminate exited with exit status: 3:")
}

#[cfg(test)]
mod tests {
    #[tokio::test(start_paused = true)]
    async fn no_web_content_found_holds_while_a_followed_screen_shows_the_same_picture() {
        use super::{NoWeb, WEB_UNSEEN_FRESH, no_web_still};
        let found = NoWeb {
            seq: Some(7),
            at: tokio::time::Instant::now(),
        };
        assert!(no_web_still(Some(&found), Some(7), true));
        assert!(no_web_still(Some(&found), Some(7), false));
        assert!(!no_web_still(Some(&found), Some(8), true), "a new picture");
        assert!(!no_web_still(None, Some(7), true));
        tokio::time::advance(WEB_UNSEEN_FRESH).await;
        assert!(no_web_still(Some(&found), Some(7), true));
        assert!(
            !no_web_still(Some(&found), Some(7), false),
            "polled, and old"
        );
        tokio::time::advance(Duration::from_millis(1000)).await;
        assert!(
            !no_web_still(Some(&found), Some(7), true),
            "a blank web view holds still while WebKit starts"
        );
        let unseen = NoWeb {
            seq: None,
            at: tokio::time::Instant::now(),
        };
        assert!(no_web_still(Some(&unseen), None, true));
        tokio::time::advance(WEB_UNSEEN_FRESH).await;
        assert!(
            !no_web_still(Some(&unseen), None, true),
            "no picture to go by"
        );
    }

    #[test]
    fn a_long_field_is_emptied_by_selecting_all_and_one_delete() {
        use phonedriver_core::device::TextInput;
        let erase = |n: usize| super::typed(&TextInput::Keystrokes("\u{8}".repeat(n))).unwrap();
        assert_eq!(
            erase(32),
            [serde_json::json!({"op": "type", "text": "\u{8}".repeat(32)})]
        );
        assert_eq!(
            erase(400),
            [
                serde_json::json!({"op": "awake"}),
                serde_json::json!({"op": "key", "key": "a", "modifiers": ["command"]}),
                serde_json::json!({"op": "type", "text": "\u{8}"}),
            ]
        );
        let words = format!("{}a", "\u{8}".repeat(40));
        assert_eq!(
            super::typed(&TextInput::Keystrokes(words.clone())).unwrap(),
            [serde_json::json!({"op": "type", "text": words})]
        );
    }

    use super::*;

    fn not_registered() -> Error {
        Error::Transport {
            detail: "runner tree: Error getting main window kAXErrorServerNotFound".into(),
        }
    }

    #[tokio::test(start_paused = true)]
    async fn an_app_readable_at_nine_seconds_is_read_in_the_wait_after_a_launch() {
        let began = Instant::now();
        let read = read_when_the_app_registers(
            read_wait(Some(Duration::ZERO)),
            || async {
                if began.elapsed() < Duration::from_secs(9) {
                    Err(not_registered())
                } else {
                    Ok(json!({"app": {"bundle_id": "x"}}))
                }
            },
            || async { false },
        )
        .await
        .unwrap();
        assert_eq!(read["app"]["bundle_id"], "x");
        assert!(began.elapsed() < Duration::from_secs(10));
    }

    #[tokio::test(start_paused = true)]
    async fn an_app_never_readable_fails_with_the_same_text_and_the_wait() {
        let began = Instant::now();
        let e = read_when_the_app_registers(
            read_wait(Some(Duration::ZERO)),
            || async { Err(not_registered()) },
            || async { false },
        )
        .await
        .unwrap_err();
        let said = e.to_string();
        assert!(
            said.contains("runner tree: Error getting main window kAXErrorServerNotFound"),
            "{said}"
        );
        assert!(said.contains("not readable after 15 s"), "{said}");
        assert!(began.elapsed() >= Duration::from_secs(15));
    }

    async fn read_at_nine_seconds(error: Error, started: bool) -> (Result<Value>, Duration) {
        let began = Instant::now();
        let read = read_when_the_app_registers(
            read_wait(None),
            || async {
                if began.elapsed() < Duration::from_secs(9) {
                    Err(match &error {
                        Error::Transport { detail } => Error::Transport {
                            detail: detail.clone(),
                        },
                        _ => unreachable!(),
                    })
                } else {
                    Ok(json!({"app": {"bundle_id": "x"}}))
                }
            },
            || async move { started },
        )
        .await;
        (read, began.elapsed())
    }

    #[tokio::test(start_paused = true)]
    async fn an_app_another_tool_just_started_is_waited_for_up_to_15_s() {
        let (read, took) = read_at_nine_seconds(not_registered(), true).await;
        assert_eq!(read.unwrap()["app"]["bundle_id"], "x");
        assert!(took < Duration::from_secs(10), "{took:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn an_app_that_has_run_for_long_and_does_not_answer_fails_at_5_s() {
        let (read, took) = read_at_nine_seconds(not_registered(), false).await;
        let said = read.unwrap_err().to_string();
        assert!(said.contains("not readable after 5 s"), "{said}");
        assert!(took < Duration::from_secs(6), "{took:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn only_a_server_not_found_is_waited_for_longer() {
        let cannot = Error::Transport {
            detail: "runner tree: kAXErrorCannotComplete".into(),
        };
        let (read, took) = read_at_nine_seconds(cannot, true).await;
        assert!(read.is_err());
        assert!(took < Duration::from_secs(6), "{took:?}");
    }

    #[test]
    fn a_helper_that_failed_on_a_simulator_that_is_not_ready_says_the_device_is_gone() {
        let transport = |d: &str| Error::Transport { detail: d.into() };
        for (detail, shut) in [
            ("simio: the Simulator's display has no screen buffer", false),
            (
                "simio: Mach port not connected, device may not be ready yet",
                false,
            ),
            ("simio: something else", true),
        ] {
            let gone = gone_when_not_ready(transport(detail), shut, "U");
            assert!(
                matches!(&gone, Error::DeviceGone { id } if id == "sim:U"),
                "{detail}: {gone:?}"
            );
        }
        let kept = gone_when_not_ready(transport("simio: something else"), false, "U");
        assert!(matches!(kept, Error::Transport { .. }), "{kept:?}");
        let other = gone_when_not_ready(Error::Refused { detail: "x".into() }, true, "U");
        assert!(matches!(other, Error::Refused { .. }), "{other:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn the_lock_button_waits_for_the_simulator_to_say_it_is_locked() {
        let locked = Arc::new(AtomicBool::new(false));
        let flag = locked.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(1100)).await;
            flag.store(true, Ordering::Relaxed);
        });
        let began = Instant::now();
        assert!(until_locked(&locked, LOCK_SETTLE).await);
        assert!(began.elapsed() >= Duration::from_millis(1100));
        assert!(began.elapsed() < Duration::from_millis(1300));
        let never = AtomicBool::new(false);
        assert!(!until_locked(&never, LOCK_SETTLE).await);
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn a_first_read_that_finds_no_app_yet_is_made_again_on_simio() {
        let home = tempfile::tempdir().unwrap();
        crate::simio::stand_in(
            home.path(),
            r#"#!/bin/bash
echo '{"ok":true,"axp":true,"screen":{"w":402,"h":874,"scale":3}}'
reads=0
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -E 's/.*"id":([0-9]+).*/\1/')
  case "$line" in *'"op":"tree"'*) reads=$((reads+1));; esac
  if [ "$reads" -le 2 ]; then
    echo "{\"id\":$id,\"ok\":false,\"error\":\"the Simulator reports no frontmost application\"}"
  else
    echo "{\"id\":$id,\"ok\":true,\"app\":{\"bundle_id\":\"com.apple.springboard\",\"pid\":1},\"nodes\":[{\"p\":-1,\"t\":1,\"l\":\" \",\"b\":[0,0,402,874],\"e\":1},{\"p\":0,\"t\":9,\"l\":\"Settings\",\"b\":[171,407,60,60],\"e\":1}]}"
  fi
done
"#,
        );
        let device = IosDevice::assemble(Parts {
            host: Host::Simulator,
            id: "sim:U-NEW".into(),
            udid: "U-NEW".into(),
            model: "iPhone".into(),
            os: "iOS 26.5".into(),
            screen: Size { w: 402.0, h: 874.0 },
            density: 3.0,
            locked: false,
            runner: Lazy::waiting("U-NEW", home.path()),
            simio: Some(SimIo::start(home.path(), "U-NEW").await.unwrap()),
            frames: None,
            simio_reads: true,
            ready_wait: AX_TURNED_ON_WAIT,
            accessibility: None,
            home_indicator: None,
        })
        .unwrap();
        let read = device
            .simio_snapshot(|| async { false }, || async {})
            .await
            .unwrap()
            .unwrap();
        assert_eq!(read["nodes"][1]["text"], "Settings");
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn text_and_keys_on_a_simulator_simio_serves_go_to_its_keyboard_and_start_no_runner() {
        let home = tempfile::tempdir().unwrap();
        crate::simio::stand_in(
            home.path(),
            r#"#!/bin/bash
echo '{"ok":true,"axp":true,"keyboard":true,"screen":{"w":402,"h":874,"scale":3}}'
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -E 's/.*"id":([0-9]+).*/\1/')
  printf '%s\n' "$line" | sed -E 's/.*"op":"([a-z_]+)".*/\1/' >> "$(dirname "$0")/ops"
  echo "{\"id\":$id,\"ok\":true}"
done
"#,
        );
        let device = IosDevice::assemble(Parts {
            host: Host::Simulator,
            id: "sim:U-KEYS".into(),
            udid: "U-KEYS".into(),
            model: "iPhone".into(),
            os: "iOS 26.5".into(),
            screen: Size { w: 402.0, h: 874.0 },
            density: 3.0,
            locked: false,
            runner: Lazy::waiting("U-KEYS", home.path()),
            simio: Some(SimIo::start(home.path(), "U-KEYS").await.unwrap()),
            frames: None,
            simio_reads: true,
            ready_wait: AX_TURNED_ON_WAIT,
            accessibility: None,
            home_indicator: None,
        })
        .unwrap();
        device
            .text(TextInput::Keystrokes("Gary@Mail.com".into()))
            .await
            .unwrap();
        device
            .text(TextInput::PasteSecret("hunter2".into()))
            .await
            .unwrap();
        device.key(Key::Enter).await.unwrap();
        let ops = std::fs::read_dir(home.path().join("simio"))
            .unwrap()
            .map(|dir| std::fs::read_to_string(dir.unwrap().path().join("ops")).unwrap())
            .next()
            .unwrap();
        assert_eq!(
            ops.lines().collect::<Vec<_>>(),
            ["tree", "keys", "tree", "keys", "tree", "keys"]
        );
        assert!(
            device.runner.cell.lock().await.is_none(),
            "no runner started"
        );
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn keys_typed_into_a_focused_field_wait_for_its_keyboard_to_come_back() {
        let home = tempfile::tempdir().unwrap();
        crate::simio::stand_in(
            home.path(),
            r#"#!/bin/bash
echo '{"ok":true,"axp":true,"keyboard":true,"screen":{"w":402,"h":874,"scale":3}}'
keys=$(for i in $(seq 10); do printf ',{"t":20,"f":0}'; done)
typed=0; reads=0
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -E 's/.*"id":([0-9]+).*/\1/')
  case "$line" in
    *'"op":"keys"'*) typed=1; echo "{\"id\":$id,\"ok\":true}";;
    *)
      if [ $typed = 1 ]; then reads=$((reads+1)); echo $reads > "$(dirname "$0")/reads"; fi
      if [ $typed = 1 ] && [ $reads -lt 3 ]; then shown=""; else shown="$keys"; fi
      echo "{\"id\":$id,\"ok\":true,\"nodes\":[{\"t\":49,\"f\":1}$shown]}";;
  esac
done
"#,
        );
        let device = IosDevice::assemble(Parts {
            host: Host::Simulator,
            id: "sim:U-BACK".into(),
            udid: "U-BACK".into(),
            model: "iPhone".into(),
            os: "iOS 26.5".into(),
            screen: Size { w: 402.0, h: 874.0 },
            density: 3.0,
            locked: false,
            runner: Lazy::waiting("U-BACK", home.path()),
            simio: Some(SimIo::start(home.path(), "U-BACK").await.unwrap()),
            frames: None,
            simio_reads: true,
            ready_wait: AX_TURNED_ON_WAIT,
            accessibility: None,
            home_indicator: None,
        })
        .unwrap();
        assert!(!device.info().capabilities.contains(Capabilities::FRAMES));
        let began = Instant::now();
        device
            .text(TextInput::Keystrokes("ok".into()))
            .await
            .unwrap();
        let reads = std::fs::read_dir(home.path().join("simio"))
            .unwrap()
            .map(|dir| std::fs::read_to_string(dir.unwrap().path().join("reads")).unwrap())
            .next()
            .unwrap();
        assert_eq!(reads.trim(), "3", "read until the keys came back");
        assert!(began.elapsed() < KEYBOARD_BACK_WAIT);
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn the_runs_of_one_text_keep_the_hardware_keyboard_attached_until_the_last() {
        let home = tempfile::tempdir().unwrap();
        crate::simio::stand_in(
            home.path(),
            r#"#!/bin/bash
echo '{"ok":true,"axp":true,"keyboard":true,"screen":{"w":402,"h":874,"scale":3}}'
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -E 's/.*"id":([0-9]+).*/\1/')
  case "$line" in
    *'"op":"keys"'*)
      case "$line" in
        *'"hold":true'*)
          echo keys-hold >> "$(dirname "$0")/ops"
          if [ -e "$(dirname "$0")/fail-hold" ]; then echo "{\"id\":$id,\"ok\":false,\"error\":\"no\"}"; continue; fi;;
        *) echo keys >> "$(dirname "$0")/ops";;
      esac;;
    *'"op":"release_keys"'*) echo release >> "$(dirname "$0")/ops";;
  esac
  echo "{\"id\":$id,\"ok\":true}"
done
"#,
        );
        let device = IosDevice::assemble(Parts {
            host: Host::Simulator,
            id: "sim:U-HOLD".into(),
            udid: "U-HOLD".into(),
            model: "iPhone".into(),
            os: "iOS 26.5".into(),
            screen: Size { w: 402.0, h: 874.0 },
            density: 3.0,
            locked: false,
            runner: Lazy::waiting("U-HOLD", home.path()),
            simio: Some(SimIo::start(home.path(), "U-HOLD").await.unwrap()),
            frames: None,
            simio_reads: true,
            ready_wait: AX_TURNED_ON_WAIT,
            accessibility: None,
            home_indicator: None,
        })
        .unwrap();
        let ops = || -> Vec<String> {
            std::fs::read_dir(home.path().join("simio"))
                .unwrap()
                .filter_map(|dir| std::fs::read_to_string(dir.ok()?.path().join("ops")).ok())
                .flat_map(|all| all.lines().map(str::to_string).collect::<Vec<_>>())
                .collect()
        };
        let text = |n: usize| TextInput::Paste("a".repeat(n));
        device.text_runs_for(Some(&text(40)));
        for run in [16, 16, 8] {
            device.text(text(run)).await.unwrap();
        }
        device.text_runs_for(None);
        assert_eq!(ops(), ["keys-hold", "keys-hold", "keys"]);

        device.text_runs_for(Some(&text(40)));
        device.text(text(16)).await.unwrap();
        device.text_runs_for(None);
        device.text(text(2)).await.unwrap();
        assert_eq!(ops()[3..], ["keys-hold", "release", "keys"]);

        for dir in std::fs::read_dir(home.path().join("simio")).unwrap() {
            std::fs::write(dir.unwrap().path().join("fail-hold"), "").unwrap();
        }
        device.text_runs_for(Some(&text(40)));
        assert!(device.text(text(16)).await.is_err());
        device.text_runs_for(None);
        assert_eq!(ops()[6..], ["keys-hold", "release"]);
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn simio_without_keyboard_capability_or_when_runs_disallow_it_skips_hid_keyboard() {
        let home = tempfile::tempdir().unwrap();
        crate::simio::stand_in(
            home.path(),
            r#"#!/bin/bash
echo '{"ok":true,"axp":true,"keyboard":false,"screen":{"w":402,"h":874,"scale":3}}'
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -E 's/.*"id":([0-9]+).*/\1/')
  echo "{\"id\":$id,\"ok\":true}"
done
"#,
        );
        let no_kb = IosDevice::assemble(Parts {
            host: Host::Simulator,
            id: "sim:U-NOKB".into(),
            udid: "U-NOKB".into(),
            model: "iPhone".into(),
            os: "iOS 26.5".into(),
            screen: Size { w: 402.0, h: 874.0 },
            density: 3.0,
            locked: false,
            runner: Lazy::waiting("U-NOKB", home.path()),
            simio: Some(SimIo::start(home.path(), "U-NOKB").await.unwrap()),
            frames: None,
            simio_reads: true,
            ready_wait: AX_TURNED_ON_WAIT,
            accessibility: None,
            home_indicator: None,
        })
        .unwrap();
        assert!(no_kb.keyboard().is_none());

        let home2 = tempfile::tempdir().unwrap();
        crate::simio::stand_in(
            home2.path(),
            r#"#!/bin/bash
echo '{"ok":true,"axp":true,"keyboard":true,"screen":{"w":402,"h":874,"scale":3}}'
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -E 's/.*"id":([0-9]+).*/\1/')
  echo "{\"id\":$id,\"ok\":true}"
done
"#,
        );
        let with_kb = IosDevice::assemble(Parts {
            host: Host::Simulator,
            id: "sim:U-RUNS".into(),
            udid: "U-RUNS".into(),
            model: "iPhone".into(),
            os: "iOS 26.5".into(),
            screen: Size { w: 402.0, h: 874.0 },
            density: 3.0,
            locked: false,
            runner: Lazy::waiting("U-RUNS", home2.path()),
            simio: Some(SimIo::start(home2.path(), "U-RUNS").await.unwrap()),
            frames: None,
            simio_reads: true,
            ready_wait: AX_TURNED_ON_WAIT,
            accessibility: None,
            home_indicator: None,
        })
        .unwrap();
        assert!(with_kb.keyboard().is_some());
        // "--" straddling a 16-char run boundary or >200 chars must bypass simio keyboard for all runs.
        with_kb.text_runs_for(Some(&TextInput::Paste("123456789012345--abc".into())));
        assert!(with_kb.keyboard().is_none());
        with_kb.text_runs_for(Some(&TextInput::Paste("a".repeat(201))));
        assert!(with_kb.keyboard().is_none());
        // Plain ASCII <= 200 chars keeps simio keyboard.
        with_kb.text_runs_for(Some(&TextInput::Paste("a".repeat(40))));
        assert!(with_kb.keyboard().is_some());
        with_kb.text_runs_for(None);
        assert!(with_kb.keyboard().is_some());

        // Runtime hardware-keyboard attach failure returns no_keyboard:true -> Unsupported -> disables simio_keyboard.
        let home3 = tempfile::tempdir().unwrap();
        crate::simio::stand_in(
            home3.path(),
            r#"#!/bin/bash
echo '{"ok":true,"axp":true,"keyboard":true,"screen":{"w":402,"h":874,"scale":3}}'
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -E 's/.*"id":([0-9]+).*/\1/')
  case "$line" in
    *'"op":"keys"'*) echo "{\"id\":$id,\"ok\":false,\"no_keyboard\":true,\"error\":\"refused\"}";;
    *) echo "{\"id\":$id,\"ok\":true}";;
  esac
done
"#,
        );
        let fail_kb = IosDevice::assemble(Parts {
            host: Host::Simulator,
            id: "sim:U-FAILKB".into(),
            udid: "U-FAILKB".into(),
            model: "iPhone".into(),
            os: "iOS 26.5".into(),
            screen: Size { w: 402.0, h: 874.0 },
            density: 3.0,
            locked: false,
            runner: Lazy::waiting("U-FAILKB", home3.path()),
            simio: Some(SimIo::start(home3.path(), "U-FAILKB").await.unwrap()),
            frames: None,
            simio_reads: true,
            ready_wait: AX_TURNED_ON_WAIT,
            accessibility: None,
            home_indicator: None,
        })
        .unwrap();
        let simio = fail_kb.keyboard().unwrap();
        let err = fail_kb
            .press_keys(simio, &[crate::simio::key_for(Key::Enter)], None)
            .await
            .unwrap_err();
        assert!(matches!(err, Error::Unsupported { .. }), "got {err:?}");
    }

    #[test]
    fn a_keyboard_is_settled_once_its_keys_show_or_nothing_holds_the_focus() {
        let keys: Vec<Value> = (0..10).map(|_| json!({"t": 20, "f": 0})).collect();
        let read = |focused: bool, with_keys: bool| {
            let mut nodes = vec![json!({"t": 49, "f": focused})];
            if with_keys {
                nodes.extend(keys.clone());
            }
            json!({ "nodes": nodes })
        };
        assert_eq!(simtree::keyboard_settled(&read(true, true)), Some(true));
        assert_eq!(simtree::keyboard_settled(&read(true, false)), None);
        assert_eq!(simtree::keyboard_settled(&read(false, false)), Some(false));
    }

    /// A SwiftUI keyboard toolbar was listed without its `Done` from 0.39 to 0.49 s after the tap that raised a
    /// number pad, and the read took that for a gap and left the session to XCTest (iOS 27.0, decision D945).
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn a_toolbar_over_the_keys_that_is_still_empty_is_read_again() {
        let home = tempfile::tempdir().unwrap();
        crate::simio::stand_in(
            home.path(),
            r#"#!/bin/bash
echo '{"ok":true,"axp":true,"screen":{"w":402,"h":874,"scale":3}}'
reads=0
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -E 's/.*"id":([0-9]+).*/\1/')
  reads=$((reads+1))
  done_button=""
  if [ $reads -gt 3 ]; then done_button=',{"p":1,"t":9,"l":"Done","b":[319,530,62,36],"e":1,"w":3}'; fi
  echo "{\"id\":$id,\"ok\":true,\"app\":{\"bundle_id\":\"dev.phonedriver.testbed\",\"pid\":1},\"nodes\":[{\"p\":-1,\"t\":1,\"l\":\"Testbed\",\"b\":[0,0,402,874],\"e\":1,\"w\":1},{\"p\":0,\"t\":24,\"l\":\"Toolbar\",\"b\":[0,524,402,48],\"e\":1,\"w\":3}$done_button,{\"p\":0,\"t\":20,\"l\":\"1\",\"b\":[5,596,132,54],\"e\":1,\"w\":2},{\"p\":0,\"t\":9,\"l\":\"Amount\",\"b\":[32,340,338,22],\"e\":1,\"w\":1}]}"
done
"#,
        );
        let device = IosDevice::assemble(Parts {
            host: Host::Simulator,
            id: "sim:U-BAR".into(),
            udid: "U-BAR".into(),
            model: "iPhone".into(),
            os: "iOS 27.0".into(),
            screen: Size { w: 402.0, h: 874.0 },
            density: 3.0,
            locked: false,
            runner: Lazy::waiting("U-BAR", home.path()),
            simio: Some(SimIo::start(home.path(), "U-BAR").await.unwrap()),
            frames: None,
            simio_reads: true,
            ready_wait: AX_TURNED_ON_WAIT,
            accessibility: None,
            home_indicator: None,
        })
        .unwrap();
        let read = device
            .simio_snapshot(|| async { false }, || async {})
            .await
            .unwrap()
            .expect("simio reads the screen once the bar has filled");
        assert!(read.to_string().contains("Done"), "{read}");
    }

    /// On an iOS 27.0 Simulator an app that was running while accessibility was off answered 2.7 s after it was
    /// turned on, the writes taking the first 0.95 s (decision D893).
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn an_app_slow_to_answer_once_accessibility_is_on_is_still_read_by_simio() {
        let home = tempfile::tempdir().unwrap();
        crate::simio::stand_in(
            home.path(),
            r#"#!/bin/bash
echo '{"ok":true,"axp":true,"screen":{"w":402,"h":874,"scale":3}}'
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -E 's/.*"id":([0-9]+).*/\1/')
  if [ -e "$0.on" ]; then
    echo "{\"id\":$id,\"ok\":true,\"app\":{\"bundle_id\":\"com.apple.springboard\",\"pid\":1},\"nodes\":[{\"p\":-1,\"t\":1,\"l\":\" \",\"b\":[0,0,402,874],\"e\":1},{\"p\":0,\"t\":9,\"l\":\"Settings\",\"b\":[171,407,60,60],\"e\":1}]}"
  else
    echo "{\"id\":$id,\"ok\":true,\"app\":{\"bundle_id\":\"com.apple.springboard\",\"pid\":1},\"nodes\":[{\"p\":-1,\"t\":1,\"b\":[0,0,0,0],\"e\":1}]}"
  fi
done
"#,
        );
        let device = IosDevice::assemble(Parts {
            host: Host::Simulator,
            id: "sim:U-LATE".into(),
            udid: "U-LATE".into(),
            model: "iPhone".into(),
            os: "iOS 27.0".into(),
            screen: Size { w: 402.0, h: 874.0 },
            density: 3.0,
            locked: false,
            runner: Lazy::waiting("U-LATE", home.path()),
            simio: Some(SimIo::start(home.path(), "U-LATE").await.unwrap()),
            frames: None,
            simio_reads: true,
            ready_wait: AX_TURNED_ON_WAIT,
            accessibility: None,
            home_indicator: None,
        })
        .unwrap();
        let simio = std::fs::read_dir(home.path().join("simio"))
            .unwrap()
            .map(|dir| dir.unwrap().path().join("simio"))
            .next()
            .unwrap();
        let on = PathBuf::from(format!("{}.on", simio.display()));
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(2700)).await;
            std::fs::write(on, "").unwrap();
        });
        let read = device
            .simio_snapshot(|| async { false }, || async {})
            .await
            .unwrap()
            .expect("read by simio, not handed to XCTest");
        assert_eq!(read["nodes"][1]["text"], "Settings");
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn a_translator_that_names_no_front_app_is_restarted_before_it_is_asked_again() {
        let home = tempfile::tempdir().unwrap();
        crate::simio::stand_in(
            home.path(),
            r#"#!/bin/bash
echo '{"ok":true,"axp":true,"screen":{"w":402,"h":874,"scale":3}}'
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -E 's/.*"id":([0-9]+).*/\1/')
  if [ -e "$0.restarted" ]; then
    echo "{\"id\":$id,\"ok\":true,\"app\":{\"bundle_id\":\"com.apple.springboard\",\"pid\":1},\"nodes\":[{\"p\":-1,\"t\":1,\"l\":\" \",\"b\":[0,0,402,874],\"e\":1},{\"p\":0,\"t\":9,\"l\":\"Settings\",\"b\":[171,407,60,60],\"e\":1}]}"
  else
    echo "{\"id\":$id,\"ok\":false,\"error\":\"the Simulator reports no frontmost application\"}"
  fi
done
"#,
        );
        let device = IosDevice::assemble(Parts {
            host: Host::Simulator,
            id: "sim:U-EARLY".into(),
            udid: "U-EARLY".into(),
            model: "iPhone".into(),
            os: "iOS 27.0".into(),
            screen: Size { w: 402.0, h: 874.0 },
            density: 3.0,
            locked: false,
            runner: Lazy::waiting("U-EARLY", home.path()),
            simio: Some(SimIo::start(home.path(), "U-EARLY").await.unwrap()),
            frames: None,
            simio_reads: true,
            ready_wait: AX_TURNED_ON_WAIT,
            accessibility: None,
            home_indicator: None,
        })
        .unwrap();
        let simio = std::fs::read_dir(home.path().join("simio"))
            .unwrap()
            .map(|dir| dir.unwrap().path().join("simio"))
            .next()
            .unwrap();
        let restarted = PathBuf::from(format!("{}.restarted", simio.display()));
        let read = device
            .simio_snapshot(
                || async { false },
                || async { std::fs::write(&restarted, "").unwrap() },
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(read["nodes"][1]["text"], "Settings");
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn a_translator_ready_only_after_three_slow_restarts_is_still_read() {
        let home = tempfile::tempdir().unwrap();
        crate::simio::stand_in(
            home.path(),
            r#"#!/bin/bash
echo '{"ok":true,"axp":true,"screen":{"w":402,"h":874,"scale":3}}'
reads=0
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -E 's/.*"id":([0-9]+).*/\1/')
  case "$line" in *'"op":"tree"'*) reads=$((reads+1));; esac
  if [ "$reads" -le 3 ]; then
    echo "{\"id\":$id,\"ok\":false,\"error\":\"the Simulator reports no frontmost application\"}"
  else
    echo "{\"id\":$id,\"ok\":true,\"app\":{\"bundle_id\":\"com.apple.springboard\",\"pid\":1},\"nodes\":[{\"p\":-1,\"t\":1,\"l\":\" \",\"b\":[0,0,402,874],\"e\":1},{\"p\":0,\"t\":9,\"l\":\"Settings\",\"b\":[171,407,60,60],\"e\":1}]}"
  fi
done
"#,
        );
        let device = IosDevice::assemble(Parts {
            host: Host::Simulator,
            id: "sim:U-SLOW".into(),
            udid: "U-SLOW".into(),
            model: "iPhone".into(),
            os: "iOS 27.0".into(),
            screen: Size { w: 402.0, h: 874.0 },
            density: 3.0,
            locked: false,
            runner: Lazy::waiting("U-SLOW", home.path()),
            simio: Some(SimIo::start(home.path(), "U-SLOW").await.unwrap()),
            frames: None,
            simio_reads: true,
            ready_wait: AX_TURNED_ON_WAIT,
            accessibility: None,
            home_indicator: None,
        })
        .unwrap();
        let read = device
            .simio_snapshot(
                || async { false },
                || tokio::time::sleep(Duration::from_millis(5500)),
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(read["nodes"][1]["text"], "Settings");
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn a_read_stops_asking_for_the_front_app_of_a_simulator_that_is_shutting_down() {
        let home = tempfile::tempdir().unwrap();
        crate::simio::stand_in(
            home.path(),
            r#"#!/bin/bash
echo '{"ok":true,"axp":true,"screen":{"w":402,"h":874,"scale":3}}'
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -E 's/.*"id":([0-9]+).*/\1/')
  echo "{\"id\":$id,\"ok\":false,\"error\":\"the Simulator reports no frontmost application\"}"
done
"#,
        );
        let device = IosDevice::assemble(Parts {
            host: Host::Simulator,
            id: "sim:U-OFF".into(),
            udid: "U-OFF".into(),
            model: "iPhone".into(),
            os: "iOS 26.5".into(),
            screen: Size { w: 402.0, h: 874.0 },
            density: 3.0,
            locked: false,
            runner: Lazy::waiting("U-OFF", home.path()),
            simio: Some(SimIo::start(home.path(), "U-OFF").await.unwrap()),
            frames: None,
            simio_reads: true,
            ready_wait: AX_TURNED_ON_WAIT,
            accessibility: None,
            home_indicator: None,
        })
        .unwrap();
        let began = Instant::now();
        let restarts = AtomicUsize::new(0);
        let read = device
            .simio_snapshot(
                || async { true },
                || async {
                    restarts.fetch_add(1, Ordering::Relaxed);
                },
            )
            .await;
        assert_eq!(restarts.load(Ordering::Relaxed), 0);
        assert!(
            matches!(&read, Err(Error::DeviceGone { id }) if id == "sim:U-OFF"),
            "{read:?}"
        );
        assert!(
            began.elapsed() < Duration::from_secs(5),
            "{:?}",
            began.elapsed()
        );
    }

    /// The helper takes 3 s to say a Simulator names no app in front, and one shutting down names none (D844).
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn a_read_the_helper_has_not_answered_ends_as_soon_as_the_simulator_is_going_down() {
        let home = tempfile::tempdir().unwrap();
        crate::simio::stand_in(
            home.path(),
            "#!/bin/bash\necho '{\"ok\":true,\"axp\":true,\"screen\":{\"w\":402,\"h\":874,\"scale\":3}}'\nread -r line\nexec sleep 30\n",
        );
        let device = IosDevice::assemble(Parts {
            host: Host::Simulator,
            id: "sim:U-GOING".into(),
            udid: "U-GOING".into(),
            model: "iPhone".into(),
            os: "iOS 26.5".into(),
            screen: Size { w: 402.0, h: 874.0 },
            density: 3.0,
            locked: false,
            runner: Lazy::waiting("U-GOING", home.path()),
            simio: Some(SimIo::start(home.path(), "U-GOING").await.unwrap()),
            frames: None,
            simio_reads: true,
            ready_wait: AX_TURNED_ON_WAIT,
            accessibility: None,
            home_indicator: None,
        })
        .unwrap();
        let began = Instant::now();
        let asked = AtomicUsize::new(0);
        let read = tokio::time::timeout(
            Duration::from_secs(10),
            device.simio_snapshot(
                || async { asked.fetch_add(1, Ordering::Relaxed) >= 1 },
                || async {},
            ),
        )
        .await
        .expect("the read ended");
        assert!(
            matches!(&read, Err(Error::DeviceGone { id }) if id == "sim:U-GOING"),
            "{read:?}"
        );
        let took = began.elapsed();
        assert!(
            took >= SHUTDOWN_LOOK_AFTER + SHUTDOWN_LOOK_EVERY && took < Duration::from_secs(3),
            "{took:?}"
        );
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn a_dropped_connection_ends_the_helper_that_followed_the_simulators_screen() {
        let home = tempfile::tempdir().unwrap();
        crate::simio::stand_in(
            home.path(),
            "#!/bin/sh\necho $$ > \"$0.pid\"\necho '{\"ok\":true}'\nexec sleep 30\n",
        );
        let frames = Frames::start(home.path(), "U-FOLLOWED", POLL_SCALE)
            .await
            .unwrap();
        let pid_file = std::fs::read_dir(home.path().join("simio"))
            .unwrap()
            .map(|dir| dir.unwrap().path().join("simio.pid"))
            .next()
            .unwrap();
        let pid = std::fs::read_to_string(pid_file).unwrap();
        let alive = || {
            let ps = std::process::Command::new("ps")
                .args(["-o", "stat=", "-p", pid.trim()])
                .output()
                .unwrap();
            let state = String::from_utf8_lossy(&ps.stdout);
            !state.trim().is_empty() && !state.trim_start().starts_with('Z')
        };
        let device = IosDevice::assemble(Parts {
            host: Host::Simulator,
            id: "sim:U-FOLLOWED".into(),
            udid: "U-FOLLOWED".into(),
            model: "iPhone".into(),
            os: "iOS 26.5".into(),
            screen: Size { w: 402.0, h: 874.0 },
            density: 3.0,
            locked: false,
            runner: Lazy::waiting("U-FOLLOWED", home.path()),
            simio: None,
            frames: Some(frames),
            simio_reads: false,
            ready_wait: Duration::ZERO,
            accessibility: None,
            home_indicator: None,
        })
        .unwrap();
        assert!(device.info().capabilities.contains(Capabilities::FRAMES));
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(alive());
        drop(device);
        for _ in 0..100 {
            if !alive() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let _ = std::process::Command::new("kill").arg(pid.trim()).status();
        panic!("the helper outlived the connection");
    }

    #[test]
    fn only_the_fifteen_seconds_after_a_launch_wait_longer() {
        assert_eq!(read_wait(None), Duration::from_secs(5));
        assert_eq!(
            read_wait(Some(Duration::from_secs(14))),
            Duration::from_secs(15)
        );
        assert_eq!(
            read_wait(Some(Duration::from_secs(60))),
            Duration::from_secs(5)
        );
    }

    #[test]
    fn an_iphones_status_bar_is_refused_with_words() {
        let e = status_bar_command(&Host::Network, "U", &StatusBar::Dress).unwrap_err();
        assert!(e.to_string().contains("iPhone"), "{e}");
        let dress = status_bar_command(&Host::Simulator, "U", &StatusBar::Dress).unwrap();
        assert_eq!(&dress[..4], ["status_bar", "U", "override", "--time"]);
        assert_eq!(dress[4], "9:41");
    }

    #[test]
    fn an_empty_override_list_is_its_heading_and_rule() {
        assert!(
            status_bar_overrides("Current Status Bar Overrides:\n=============================\n")
                .is_empty()
        );
        let set = status_bar_overrides(
            "Current Status Bar Overrides:\n=============================\nTime: 9:41\nBattery: discharging, 100%\n",
        );
        assert_eq!(set, ["Time: 9:41", "Battery: discharging, 100%"]);
    }

    #[test]
    fn accessibility_is_turned_on_in_running_apps_only_on_a_simulator() {
        let on = accessibility_commands(&Host::Simulator, "U");
        let joined: Vec<String> = on.iter().map(|c| c.join(" ")).collect();
        assert_eq!(
            joined,
            [
                "spawn U defaults write com.apple.Accessibility AccessibilityEnabled -bool true",
                "spawn U defaults write com.apple.Accessibility ApplicationAccessibilityEnabled -bool true",
                "spawn U notifyutil -p com.apple.accessibility.cache.ax",
            ]
        );
        assert!(accessibility_commands(&Host::Network, "U").is_empty());
    }

    mod system_bars {
        use super::*;
        use phonedriver_core::geometry::Rect;

        fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
            Rect { x, y, w, h }
        }

        fn inside(bars: &[Rect], r: Rect) -> bool {
            bars.iter().any(|bar| bar.contains(r))
        }

        /// The iPad Pro 11-inch (M5) Simulator drew a home indicator 270 x 5 points at y 1197 of 1210 for about a second
        /// after a launch: 18 of 20 baselines kept right after one failed `assert pixels` four seconds later.
        #[test]
        fn an_ipad_with_no_home_button_has_its_indicator_s_strip() {
            let ipad = Size {
                w: 834.0,
                h: 1210.0,
            };
            let b = bars(
                ipad,
                Known {
                    status_bar: Some((834.0, 24.0)),
                    home_indicator: home_strip(Some(2), Some(2)),
                },
            );
            assert!(inside(&b, rect(282.0, 1197.0, 270.0, 5.0)), "{b:?}");
            assert!(!inside(&b, rect(380.0, 1160.0, 60.0, 25.0)), "{b:?}");
            assert_eq!(home_strip(Some(2), Some(1)), None);
            assert_eq!(home_strip(Some(1), Some(2)), Some(34.0));
        }

        /// An iPad's status bar is 24 points and its navigation bar starts under it, so the title is the app's.
        #[test]
        fn an_ipad_keeps_its_navigation_title_out_of_the_bars() {
            let ipad = Size {
                w: 820.0,
                h: 1180.0,
            };
            let b = bars(
                ipad,
                Known {
                    status_bar: Some((820.0, 24.0)),
                    home_indicator: None,
                },
            );
            assert!(!inside(&b, rect(300.0, 30.0, 220.0, 30.0)), "{b:?}");
            assert!(inside(&b, rect(20.0, 4.0, 40.0, 14.0)), "{b:?}");
            assert!(!inside(&b, rect(380.0, 1170.0, 60.0, 5.0)), "{b:?}");
        }

        /// A notch iPhone's status bar ends at 47 points, and the app's own bar starts there.
        #[test]
        fn a_notch_iphone_s_status_bar_ends_where_springboard_says() {
            let iphone = Size { w: 390.0, h: 844.0 };
            let b = bars(
                iphone,
                Known {
                    status_bar: Some((390.0, 47.0)),
                    home_indicator: Some(34.0),
                },
            );
            assert!(!inside(&b, rect(100.0, 50.0, 190.0, 8.0)), "{b:?}");
            assert!(inside(&b, rect(52.0, 16.0, 44.0, 16.0)), "{b:?}");
            assert!(inside(&b, rect(130.0, 830.0, 130.0, 5.0)), "{b:?}");
        }

        #[test]
        fn bars_the_simulator_did_not_say_are_none() {
            let iphone = Size { w: 402.0, h: 874.0 };
            assert_eq!(bars(iphone, Known::default()), Vec::new());
            let other_width = Known {
                status_bar: Some((874.0, 24.0)),
                home_indicator: None,
            };
            assert_eq!(bars(iphone, other_width), Vec::new());
        }
    }

    #[test]
    fn xctests_log_is_turned_off_and_reset_in_the_simulator() {
        assert_eq!(
            xctest_log_command("U", true).join(" "),
            "spawn U log config --subsystem com.apple.dt.xctest --mode level:off"
        );
        assert_eq!(
            xctest_log_command("U", false).join(" "),
            "spawn U log config --subsystem com.apple.dt.xctest --reset"
        );
    }

    /// The file `log config` writes on an iOS 26.5 Simulator.
    #[test]
    fn xctests_log_is_off_only_when_its_file_says_so() {
        let home = tempfile::tempdir().unwrap();
        let file = home.path().join("com.apple.dt.xctest.plist");
        assert!(!log_is_off(&file));
        for (enable, off) in [("off", true), ("default", false)] {
            let mut level = plist::Dictionary::new();
            level.insert("Enable".into(), plist::Value::String(enable.into()));
            let mut options = plist::Dictionary::new();
            options.insert("Level".into(), plist::Value::Dictionary(level));
            let mut top = plist::Dictionary::new();
            top.insert("DEFAULT-OPTIONS".into(), plist::Value::Dictionary(options));
            plist::Value::Dictionary(top).to_file_binary(&file).unwrap();
            assert_eq!(log_is_off(&file), off, "{enable}");
        }
    }

    #[test]
    fn the_marks_a_home_holds_name_the_simulators_it_turned_the_log_off_on() {
        let home = tempfile::tempdir().unwrap();
        assert!(marked(home.path()).is_empty());
        std::fs::write(log_mark(home.path(), "AB-12"), "").unwrap();
        std::fs::write(home.path().join("daemon.log"), "").unwrap();
        assert_eq!(marked(home.path()), ["AB-12"]);
    }

    /// `log config --mode level:off` writes `Enable` and `Persist`, and `--reset` removes the file (iOS 26.5).
    #[test]
    fn a_shut_down_simulator_s_setting_is_removed_only_when_it_holds_nothing_else() {
        let home = tempfile::tempdir().unwrap();
        let file = home.path().join("com.apple.dt.xctest.plist");
        let ours = r#"<plist version="1.0"><dict><key>DEFAULT-OPTIONS</key><dict><key>Level</key>
            <dict><key>Enable</key><string>off</string><key>Persist</key><string>off</string></dict>
            </dict></dict></plist>"#;
        std::fs::write(&file, ours).unwrap();
        assert!(only_ours(&file));
        let more = ours.replace("</dict></plist>", "<key>Theirs</key><true/></dict></plist>");
        std::fs::write(&file, more).unwrap();
        assert!(!only_ours(&file));
        std::fs::write(
            &file,
            ours.replace("<string>off</string><key>", "<string>debug</string><key>"),
        )
        .unwrap();
        assert!(!only_ours(&file));
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn a_mark_whose_simulator_logs_again_is_forgotten() {
        let home = tempfile::tempdir().unwrap();
        let mark = log_mark(home.path(), "00000000-0000-0000-0000-000000000000");
        std::fs::write(&mark, "").unwrap();
        put_back_xctest_logs(home.path()).await;
        assert!(!mark.exists());
    }

    #[cfg(unix)]
    #[test]
    fn the_mark_goes_only_when_simctl_put_the_log_back() {
        let home = tempfile::tempdir().unwrap();
        for (program, kept) in [("false", true), ("true", false)] {
            let mark = log_mark(home.path(), "U");
            std::fs::write(&mark, "").unwrap();
            reset_then_forget::<&str>(program, &[], &mark)
                .unwrap()
                .wait()
                .unwrap();
            assert_eq!(mark.exists(), kept, "{program}");
        }
    }

    #[test]
    fn automation_is_written_in_the_simulator_s_accessibility_preferences() {
        for (on, word) in [(true, "true"), (false, "false")] {
            assert_eq!(
                automation_command("U", on).join(" "),
                format!(
                    "spawn U defaults write com.apple.Accessibility AutomationEnabled -bool {word}"
                )
            );
        }
    }

    #[test]
    fn automation_is_read_from_the_preferences_file_and_is_unknown_without_one() {
        let home = tempfile::tempdir().unwrap();
        let file = home.path().join("com.apple.Accessibility.plist");
        assert_eq!(automation_in(&file), None);
        for on in [true, false] {
            let mut preferences = plist::Dictionary::new();
            preferences.insert("AutomationEnabled".into(), plist::Value::Boolean(on));
            plist::Value::Dictionary(preferences)
                .to_file_binary(&file)
                .unwrap();
            assert_eq!(automation_in(&file), Some(on));
        }
    }

    #[tokio::test]
    async fn a_preferences_file_is_parsed_again_only_once_it_changed() {
        static READS: AtomicUsize = AtomicUsize::new(0);
        fn counted(file: &Path) -> Option<bool> {
            READS.fetch_add(1, Ordering::SeqCst);
            automation_in(file)
        }
        let home = tempfile::tempdir().unwrap();
        let file = home.path().join("com.apple.Accessibility.plist");
        let write = |on: bool| {
            let mut preferences = plist::Dictionary::new();
            preferences.insert("AutomationEnabled".into(), plist::Value::Boolean(on));
            plist::Value::Dictionary(preferences)
                .to_file_binary(&file)
                .unwrap();
        };
        let said = || plist_says("test-automation", file.clone(), counted);
        assert_eq!(said().await, None);
        assert_eq!(said().await, None);
        assert_eq!(
            READS.load(Ordering::SeqCst),
            2,
            "a missing file is looked for each time"
        );
        write(true);
        assert_eq!(said().await, Some(true));
        assert_eq!(said().await, Some(true));
        assert_eq!(READS.load(Ordering::SeqCst), 3);
        std::thread::sleep(Duration::from_millis(10));
        write(false);
        assert_eq!(said().await, Some(false));
        assert_eq!(said().await, Some(false));
        assert_eq!(READS.load(Ordering::SeqCst), 4);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_preferences_file_replaced_by_rename_with_its_old_time_and_length_is_parsed_again() {
        let home = tempfile::tempdir().unwrap();
        let file = home.path().join("com.apple.Accessibility.plist");
        let stamp =
            std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_800_000_000);
        let write = |path: &Path, on: bool| {
            let mut preferences = plist::Dictionary::new();
            preferences.insert("AutomationEnabled".into(), plist::Value::Boolean(on));
            plist::Value::Dictionary(preferences)
                .to_file_binary(path)
                .unwrap();
            std::fs::File::options()
                .write(true)
                .open(path)
                .unwrap()
                .set_modified(stamp)
                .unwrap();
        };
        let said = || plist_says("test-renamed", file.clone(), automation_in);
        write(&file, true);
        let length = std::fs::metadata(&file).unwrap().len();
        assert_eq!(said().await, Some(true));
        let new = home.path().join("new.plist");
        write(&new, false);
        std::fs::rename(&new, &file).unwrap();
        assert_eq!(std::fs::metadata(&file).unwrap().len(), length);
        assert_eq!(said().await, Some(false));
    }

    #[tokio::test(start_paused = true)]
    async fn a_read_that_ends_while_the_simulator_s_state_is_asked_is_answered_at_once() {
        let began = Instant::now();
        let read = unless_going_down(
            async {
                tokio::time::sleep(SHUTDOWN_LOOK_AFTER + std::time::Duration::from_millis(20))
                    .await;
                7
            },
            || async {
                tokio::time::sleep(std::time::Duration::from_secs(10)).await;
                false
            },
        )
        .await;
        assert_eq!(read, Some(7));
        assert_eq!(
            began.elapsed(),
            SHUTDOWN_LOOK_AFTER + std::time::Duration::from_millis(20)
        );
    }

    #[test]
    fn automation_stored_as_a_number_is_read_as_the_switch_it_is() {
        let home = tempfile::tempdir().unwrap();
        let file = home.path().join("com.apple.Accessibility.plist");
        for (stored, read) in [(0, Some(false)), (1, Some(true)), (2, None)] {
            let mut preferences = plist::Dictionary::new();
            preferences.insert(
                "AutomationEnabled".into(),
                plist::Value::Integer(stored.into()),
            );
            plist::Value::Dictionary(preferences)
                .to_file_binary(&file)
                .unwrap();
            assert_eq!(automation_in(&file), read, "stored {stored}");
        }
    }

    #[test]
    fn an_app_that_was_not_running_counts_as_ended_and_other_failures_do_not() {
        let said = |code| {
            format!("simctl terminate exited with exit status: {code}: An error was encountered")
        };
        assert!(nothing_to_end(&said(3)));
        assert!(!nothing_to_end(&said(4)));
        assert!(!nothing_to_end(
            "cannot run xcrun simctl (is Xcode installed?): no"
        ));
    }

    /// The Simulator's HID touches near the top of the screen, where a notification banner may lie (D879).
    #[cfg(target_os = "macos")]
    mod banner {
        use super::lost_runner::lazy;
        use super::*;
        use crate::runner::fake;

        /// A Simulator whose helper answers its banner looks with `looks`, a shell `case` arm that reads `$asked`, and
        /// writes down every op it gets.
        async fn simulator(
            udid: &str,
            looks: &str,
        ) -> (
            IosDevice,
            tokio::sync::mpsc::UnboundedReceiver<Value>,
            tempfile::TempDir,
        ) {
            let (runner, token, home) = lazy(udid).await;
            let received = fake::runner(&token, udid, "answers", None).await;
            crate::simio::stand_in(
                home.path(),
                &r#"#!/bin/bash
echo '{"ok":true,"axp":true,"screen":{"w":402,"h":874,"scale":3}}'
asked=0
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -E 's/.*"id":([0-9]+).*/\1/')
  op=$(printf '%s' "$line" | sed -E 's/.*"op":"([a-z_]+)".*/\1/')
  echo "$op" >> "$(dirname "$0")/ops"
  if [ "$op" = banner ]; then
    asked=$((asked+1))
    LOOKS
  else
    echo "{\"id\":$id,\"ok\":true}"
  fi
done
"#
                .replace("LOOKS", looks),
            );
            let device = IosDevice::assemble(Parts {
                host: Host::Simulator,
                id: format!("sim:{udid}"),
                udid: udid.into(),
                model: "iPhone".into(),
                os: "iOS 27.0".into(),
                screen: Size { w: 402.0, h: 874.0 },
                density: 3.0,
                locked: false,
                runner,
                simio: Some(SimIo::start(home.path(), udid).await.unwrap()),
                frames: None,
                simio_reads: true,
                ready_wait: AX_TURNED_ON_WAIT,
                accessibility: None,
                home_indicator: None,
            })
            .unwrap();
            (device, received, home)
        }

        fn helper_ops(home: &Path) -> Vec<String> {
            let dir = std::fs::read_dir(home.join("simio"))
                .unwrap()
                .next()
                .unwrap()
                .unwrap();
            std::fs::read_to_string(dir.path().join("ops"))
                .unwrap_or_default()
                .lines()
                .map(str::to_string)
                .collect()
        }

        fn runner_ops(received: &mut tokio::sync::mpsc::UnboundedReceiver<Value>) -> Vec<String> {
            std::iter::from_fn(|| received.try_recv().ok())
                .filter_map(|r| r["op"].as_str().map(str::to_string))
                .filter(|op| op != "screenshot" && op != "key")
                .collect()
        }

        fn tap_near_the_top() -> Gesture {
            phonedriver_core::gesture::tap(
                phonedriver_core::geometry::Point { x: 200.0, y: 120.0 },
                1,
                None,
            )
        }

        const SAYS: &str =
            r#"echo "{\"id\":$id,\"ok\":true,\"covered\":$covered,\"frame\":[8,59,386,66]}""#;

        #[tokio::test]
        async fn the_app_in_front_is_asked_of_the_helper_without_a_tree_read() {
            let (device, mut received, home) = simulator("U-FRONT", "true").await;
            assert_eq!(device.foreground().await.unwrap(), None);
            assert_eq!(helper_ops(home.path()), ["front"]);
            assert_eq!(runner_ops(&mut received), Vec::<String>::new());
        }

        #[tokio::test]
        async fn a_touch_near_the_top_under_no_banner_asks_the_runner_nothing() {
            let looks = format!("covered=false; {SAYS}");
            let (device, mut received, home) = simulator("U-CLEAR", &looks).await;
            let asked = tokio::time::Instant::now();
            device.gesture(tap_near_the_top()).await.unwrap();
            assert_eq!(runner_ops(&mut received), Vec::<String>::new());
            assert_eq!(helper_ops(home.path()), ["banner", "banner", "touch"]);
            let held = device.gesture_held_until().expect("the look held it back");
            assert!(held >= asked + BANNER_AGAIN);
            let lower = phonedriver_core::geometry::Point { x: 200.0, y: 500.0 };
            device
                .gesture(phonedriver_core::gesture::tap(lower, 1, None))
                .await
                .unwrap();
            assert_eq!(device.gesture_held_until(), Some(held));
        }

        #[tokio::test]
        async fn a_touch_under_a_banner_is_made_once_the_banner_has_been_gone_a_moment() {
            let looks =
                format!("if [ $asked -le 3 ]; then covered=true; else covered=false; fi; {SAYS}");
            let (device, mut received, home) = simulator("U-COVERED", &looks).await;
            let began = std::time::Instant::now();
            device.gesture(tap_near_the_top()).await.unwrap();
            assert!(
                began.elapsed() >= Duration::from_millis(700),
                "{:?}",
                began.elapsed()
            );
            assert_eq!(
                helper_ops(home.path()),
                ["banner", "banner", "banner", "banner", "touch"]
            );
            assert_eq!(runner_ops(&mut received), Vec::<String>::new());
        }

        #[tokio::test]
        async fn a_touch_goes_through_the_runner_when_the_helper_cannot_say_what_is_there() {
            let looks = r#"echo "{\"id\":$id,\"ok\":false,\"error\":\"the Simulator reports no frontmost application\"}""#;
            let (device, mut received, home) = simulator("U-UNSURE", looks).await;
            device.gesture(tap_near_the_top()).await.unwrap();
            assert_eq!(
                runner_ops(&mut received).first().map(String::as_str),
                Some("gesture")
            );
            assert_eq!(helper_ops(home.path()), ["banner"]);
        }

        /// `replay --screens` leaves out what this names, so a banner that came by does not stop it (decision D880).
        #[tokio::test]
        async fn a_banner_is_named_for_a_picture_as_a_band_across_the_screen_to_below_its_card() {
            let looks =
                r#"echo "{\"id\":$id,\"ok\":true,\"covered\":true,\"frame\":[8,59,386,66]}""#;
            let (device, mut received, _home) = simulator("U-BAND", looks).await;
            let found = device.overlays().await;
            assert_eq!(found.len(), 1, "{found:?}");
            let (kind, r) = found[0];
            assert_eq!(kind, "notification");
            assert_eq!((r.x, r.y, r.w), (0.0, 0.0, 402.0), "{r:?}");
            assert!((126.0..=140.0).contains(&(r.y + r.h)), "{r:?}");
            assert_eq!(runner_ops(&mut received), Vec::<String>::new());
        }

        /// An iOS 27.0 Simulator's hit test takes points of the screen held upright, whichever way it is held.
        #[tokio::test]
        async fn a_banner_on_a_sideways_screen_is_asked_for_where_it_lies_held_upright() {
            let looks = format!(
                "covered=false; [[ $line == *'\"x\":332.0'* && $line == *'\"y\":437.0'* ]] && covered=true; {}",
                SAYS.replace("[8,59,386,66]", "[328,159,66,556]")
            );
            let (device, _received, _home) = simulator("U-SIDEWAYS", &looks).await;
            *device.screen.lock().unwrap() = Size { w: 874.0, h: 402.0 };
            let found = device.overlays().await;
            assert_eq!(found.len(), 1, "{found:?}");
            let r = found[0].1;
            assert_eq!(
                (r.x, r.y, r.w, r.h),
                (0.0, 0.0, 874.0, 402.0 - 328.0 + 8.0),
                "{r:?}"
            );
        }

        #[tokio::test]
        async fn a_screen_with_no_banner_or_no_answer_names_no_area() {
            let looks = format!(
                "if [ $asked -le 1 ]; then covered=false; {SAYS}; else echo \"{{\\\"id\\\":$id,\\\"ok\\\":false,\\\"error\\\":\\\"no\\\"}}\"; fi"
            );
            let (device, _received, home) = simulator("U-NONE", &looks).await;
            assert_eq!(device.overlays().await, []);
            assert_eq!(device.overlays().await, []);
            assert_eq!(helper_ops(home.path()), ["banner", "banner"]);
        }

        /// The hit test loses a leaving banner while iOS still takes its touches, and finds a coming one after it has
        /// started to move (decision D882).
        #[tokio::test(start_paused = true)]
        async fn a_touch_that_finds_no_banner_looks_once_more_before_it_is_made() {
            let looks = std::cell::Cell::new(0);
            let clear = |says: &'static [bool]| {
                looks.set(0);
                let looks = &looks;
                clear_of_banner(
                    move || {
                        let at = looks.replace(looks.get() + 1);
                        async move { Ok(says.get(at).copied().unwrap_or(false)) }
                    },
                    || false,
                )
            };
            let began = Instant::now();
            assert!(clear(&[]).await.unwrap());
            assert_eq!(
                (began.elapsed(), looks.get()),
                (Duration::from_millis(150), 2)
            );
            let began = Instant::now();
            assert!(clear(&[false, true, true]).await.unwrap());
            assert_eq!(
                (began.elapsed(), looks.get()),
                (Duration::from_millis(850), 4)
            );
        }

        /// The second look is for a banner the hit test cannot find yet or no longer finds; either moves pixels
        /// across the top, which the followed screen shows.
        #[tokio::test(start_paused = true)]
        async fn a_first_look_that_finds_no_banner_is_enough_where_the_top_of_the_screen_held_still()
         {
            let looks = std::cell::Cell::new(0);
            let began = Instant::now();
            let clear = clear_of_banner(
                || {
                    looks.set(looks.get() + 1);
                    async { Ok(false) }
                },
                || true,
            );
            assert!(clear.await.unwrap());
            assert_eq!((began.elapsed(), looks.get()), (FRAME_LAG, 1));
            assert!(FRAME_LAG < BANNER_AGAIN);
        }

        fn frame(top: u8, bottom: u8) -> Frame {
            let (w, h) = (402u32, 874u32);
            let mut y = vec![bottom; (w * h) as usize];
            y[..(w * 300) as usize].fill(top);
            let chroma = (w.div_ceil(2) * h.div_ceil(2)) as usize;
            Frame::from_i420(w, h, y, vec![128; chroma], vec![128; chroma])
        }

        #[tokio::test(start_paused = true)]
        async fn the_top_is_quiet_only_on_a_followed_screen_whose_top_has_not_changed_for_a_while()
        {
            let (device, _received, _home) = simulator("U-QUIET", "true").await;
            let activity = &device.activity;
            assert!(!activity.top_quiet(), "nothing follows the screen");
            activity.followed.store(true, Ordering::SeqCst);
            assert!(!activity.top_quiet(), "the screen was followed only now");
            tokio::time::advance(TOP_QUIET).await;
            assert!(activity.top_quiet());
            let store = FrameStore::new(1.0);
            note_change(activity, store.publish(frame(10, 10)));
            note_change(activity, store.publish(frame(10, 200)));
            assert!(activity.top_quiet(), "only the bottom changed");
            note_change(activity, store.publish(frame(200, 200)));
            assert!(!activity.top_quiet(), "the top changed");
            tokio::time::advance(TOP_QUIET).await;
            assert!(activity.top_quiet());
        }

        /// The device's own store holds pictures a quarter of a pixel to the point, and says where they changed in
        /// points.
        #[tokio::test(start_paused = true)]
        async fn a_change_at_the_top_of_a_quarter_scale_picture_is_measured_in_points() {
            let (device, _received, _home) = simulator("U-SCALE", "true").await;
            let activity = &device.activity;
            activity.followed.store(true, Ordering::SeqCst);
            let picture = |changed_rows: std::ops::Range<usize>| {
                let (w, h) = (100u32, 218u32);
                let mut y = vec![10u8; (w * h) as usize];
                y[changed_rows.start * w as usize..changed_rows.end * w as usize].fill(200);
                let chroma = (w.div_ceil(2) * h.div_ceil(2)) as usize;
                Frame::from_i420(w, h, y, vec![128; chroma], vec![128; chroma])
            };
            note_change(activity, device.store.publish(picture(0..0)));
            tokio::time::advance(TOP_QUIET).await;
            let below = device.store.publish(picture(60..80));
            assert_eq!(below.changed_box.map(|b| b.y), Some(240.0));
            note_change(activity, below);
            assert!(activity.top_quiet(), "240 pt down, though 60 pixels down");
            note_change(activity, device.store.publish(picture(0..0)));
            assert!(activity.top_quiet());
            let at_top = device.store.publish(picture(40..45));
            assert_eq!(at_top.changed_box.map(|b| b.y), Some(160.0));
            note_change(activity, at_top);
            assert!(!activity.top_quiet(), "160 pt down");
        }

        #[tokio::test]
        async fn a_touch_near_a_still_top_of_a_followed_screen_looks_for_a_banner_once() {
            let looks = format!("covered=false; {SAYS}");
            let (device, _received, home) = simulator("U-STILL", &looks).await;
            device.activity.followed.store(true, Ordering::SeqCst);
            *device.activity.top.lock().unwrap() = Instant::now() - TOP_QUIET;
            device.gesture(tap_near_the_top()).await.unwrap();
            assert_eq!(helper_ops(home.path()), ["banner", "touch"]);
            *device.activity.top.lock().unwrap() = Instant::now();
            device.gesture(tap_near_the_top()).await.unwrap();
            assert_eq!(
                helper_ops(home.path()),
                ["banner", "touch", "banner", "banner", "touch"]
            );
        }

        #[tokio::test(start_paused = true)]
        async fn a_banner_that_stays_is_an_error_and_not_a_wait_without_end() {
            let began = Instant::now();
            let stays = clear_of_banner(|| async { Ok(true) }, || true).await;
            assert!(
                matches!(&stays, Err(Error::Transport { detail }) if detail.contains("nothing was touched")),
                "{stays:?}"
            );
            assert_eq!(began.elapsed(), Duration::from_secs(8));
        }
    }

    mod lost_runner {
        use super::*;
        use crate::runner::{Token, fake};

        pub(super) async fn lazy(udid: &str) -> (Lazy, Token, tempfile::TempDir) {
            let home = tempfile::tempdir().unwrap();
            let token = Token::generate().unwrap();
            token.keep(home.path(), udid).unwrap();
            (Lazy::waiting(udid, home.path()), token, home)
        }

        fn gone(r: &Result<Value>) -> bool {
            matches!(r, Err(Error::DeviceGone { .. }))
        }

        async fn phone(
            udid: &str,
            name: &'static str,
        ) -> (
            IosDevice,
            tokio::sync::mpsc::UnboundedReceiver<Value>,
            tempfile::TempDir,
        ) {
            let (_, token, home) = lazy(udid).await;
            let received = fake::runner(&token, udid, name, None).await;
            let runner = Runner::start(udid, home.path()).await.unwrap();
            let id = format!("ios:{udid}");
            let phone = IosDevice::physical(
                Host::Network,
                id,
                udid,
                "Test iPhone",
                "iPhone",
                home.path(),
                runner,
            );
            (phone.unwrap(), received, home)
        }

        /// The ops the runner got, without the screenshots and nudges of the poller beside the calls.
        fn asked(received: &mut tokio::sync::mpsc::UnboundedReceiver<Value>) -> Vec<String> {
            std::iter::from_fn(|| received.try_recv().ok())
                .filter_map(|r| r["op"].as_str().map(str::to_string))
                .filter(|op| op != "screenshot" && op != "key")
                .collect()
        }

        fn tap() -> Gesture {
            phonedriver_core::gesture::tap(
                phonedriver_core::geometry::Point { x: 100.0, y: 300.0 },
                1,
                None,
            )
        }

        fn polled(phone: &IosDevice) -> u64 {
            phone.store.latest().map_or(0, |f| f.seq)
        }

        /// Reads run beside inputs on one connection (D1005): a picture asked for before a tap and answered after it
        /// started would reach the settle detector as a picture of the tapped screen.
        #[tokio::test]
        async fn a_screenshot_still_out_when_an_input_starts_is_not_kept() {
            let (phone, mut received, _home) = phone("PAINTS", "paints").await;
            while received.recv().await.unwrap()["op"] != "screenshot" {}
            let before = polled(&phone);
            phone.gesture(tap()).await.unwrap();
            assert_eq!(polled(&phone), before);
            let after = tokio::time::Instant::now();
            while polled(&phone) == before {
                assert!(after.elapsed() < std::time::Duration::from_secs(5));
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        }

        #[tokio::test]
        async fn the_screen_is_not_polled_while_a_tap_answered_at_its_lift_is_unconfirmed() {
            let (phone, mut received, _home) = phone("UNLANDED", "paints-unlanded").await;
            phone.gesture(tap()).await.unwrap();
            tokio::time::sleep(std::time::Duration::from_millis(600)).await;
            let got: Vec<Value> = std::iter::from_fn(|| received.try_recv().ok()).collect();
            let landed = got.iter().position(|r| r["op"] == "landed").expect("asked");
            let since: Vec<&Value> = got[landed..]
                .iter()
                .filter(|r| r["op"] == "screenshot")
                .collect();
            assert!(since.is_empty(), "{} screenshots", since.len());
        }

        #[tokio::test]
        async fn a_tap_answered_at_its_lift_is_confirmed_without_a_read_asking() {
            let (phone, mut received, _home) = phone("CONFIRM", "answers").await;
            phone.gesture(tap()).await.unwrap();
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            assert_eq!(asked(&mut received), ["gesture", "landed"]);
        }

        #[tokio::test]
        async fn a_read_after_a_tap_answered_at_its_lift_waits_for_xctest_to_finish_it() {
            let (phone, mut received, _home) = phone("LANDED", "answers").await;
            phone.gesture(tap()).await.unwrap();
            let _ = phone.foreground().await;
            let _ = phone.foreground().await;
            phone.gesture(tap()).await.unwrap();
            phone.gesture(tap()).await.unwrap();
            let _ = phone
                .screenshot(phonedriver_core::device::Quality(80))
                .await;
            assert_eq!(
                asked(&mut received),
                [
                    "gesture", "landed", "snapshot", "snapshot", "gesture", "landed", "gesture",
                    "landed"
                ]
            );
        }

        #[tokio::test]
        async fn a_runner_that_never_confirms_a_tap_holds_the_next_input_only_for_a_while() {
            let (phone, mut received, _home) = phone("HUNG-TAP", "busy").await;
            phone.gesture(tap()).await.unwrap();
            let e = tokio::time::timeout(LANDED_WAIT * 3, phone.landed())
                .await
                .expect("the wait for the tap ends")
                .unwrap_err()
                .to_string();
            assert!(e.contains("did not finish the last tap"), "{e}");
            phone.gesture(tap()).await.unwrap();
            assert_eq!(asked(&mut received)[..3], ["gesture", "landed", "gesture"]);
        }

        #[tokio::test]
        async fn a_tap_xctest_failed_after_its_reply_fails_the_next_input_once_and_sends_nothing() {
            let (phone, mut received, _home) = phone("LOST-TAP", "loses-a-tap").await;
            phone.gesture(tap()).await.unwrap();
            let _ = phone.foreground().await;
            let e = phone.gesture(tap()).await.unwrap_err().to_string();
            assert!(e.contains("event synthesis failed"), "{e}");
            assert!(e.contains("so nothing was sent"), "{e}");
            phone.gesture(tap()).await.unwrap();
            let e = phone.landed().await.unwrap_err().to_string();
            assert!(e.contains("event synthesis failed"), "{e}");
            assert!(!e.contains("nothing was sent"), "{e}");
            assert_eq!(
                asked(&mut received),
                ["gesture", "landed", "snapshot", "gesture", "landed"]
            );
            phone.gesture(tap()).await.unwrap();
            let _ = phone.landed().await;
            assert_eq!(asked(&mut received), ["gesture", "landed"]);
        }

        #[tokio::test]
        async fn stopping_an_app_on_a_phone_asks_the_runner_to_end_it() {
            use phonedriver_core::device::{AppOp, DeviceApps};
            let (phone, mut received, _home) = phone("STOP", "answers").await;
            phone
                .app_op(AppOp::Stop, &AppId("com.example".into()))
                .await
                .unwrap();
            assert_eq!(asked(&mut received), ["terminate"]);
        }

        #[tokio::test]
        async fn a_runner_given_at_the_start_is_replaced_for_the_same_device_and_home() {
            let (_, token, home) = lazy("LOST-GIVEN").await;
            let _first = fake::runner(&token, "LOST-GIVEN", "first", Some(1)).await;
            let given = Runner::start("LOST-GIVEN", home.path()).await.unwrap();
            let lazy = Lazy::started("LOST-GIVEN", home.path(), given);
            let read = || json!({"op": "snapshot"});
            let r = lazy
                .read(Op::Tree, read(), || async { true })
                .await
                .unwrap();
            assert_eq!(r["from"], "first");
            let _second = fake::runner(&token, "LOST-GIVEN", "second", None).await;
            let r = lazy
                .read(Op::Tree, read(), || async { true })
                .await
                .unwrap();
            assert_eq!(r["from"], "second");
        }

        #[tokio::test]
        async fn a_read_after_the_runner_stopped_goes_to_the_new_runner_and_answers() {
            let (lazy, token, _home) = lazy("LOST-READ").await;
            let _first = fake::runner(&token, "LOST-READ", "first", Some(1)).await;
            let read = || json!({"op": "snapshot"});
            let r = lazy
                .read(Op::Tree, read(), || async { true })
                .await
                .unwrap();
            assert_eq!(r["from"], "first");
            let mut second = fake::runner(&token, "LOST-READ", "second", None).await;
            let r = lazy
                .read(Op::Tree, read(), || async { true })
                .await
                .unwrap();
            assert_eq!(r["from"], "second");
            assert_eq!(second.recv().await.unwrap()["op"], "snapshot");
        }

        #[tokio::test]
        async fn an_input_to_a_runner_that_stopped_says_so_and_the_next_goes_to_a_new_one() {
            let (lazy, token, _home) = lazy("LOST-NEXT").await;
            let _first = fake::runner(&token, "LOST-NEXT", "first", Some(0)).await;
            let tap = || json!({"op": "tap", "x": 10, "y": 10});
            let r = lazy.send(Op::Gesture, tap(), || async { true }).await;
            assert!(
                matches!(&r, Err(Error::Transport { detail }) if detail.contains("runner stopped")),
                "{r:?}"
            );
            let mut second = fake::runner(&token, "LOST-NEXT", "second", None).await;
            let r = lazy.send(Op::Gesture, tap(), || async { true }).await;
            assert_eq!(r.unwrap()["from"], "second");
            assert_eq!(second.recv().await.unwrap()["op"], "tap");
        }

        #[tokio::test]
        async fn an_input_is_sent_once_whatever_fails_after_it() {
            let (lazy, token, _home) = lazy("LOST-INPUT").await;
            let mut first = fake::runner(&token, "LOST-INPUT", "first", Some(0)).await;
            let mut second = fake::runner(&token, "LOST-INPUT", "second", None).await;
            let r = lazy
                .send(
                    Op::Gesture,
                    json!({"op": "tap", "x": 10, "y": 10}),
                    || async { false },
                )
                .await;
            assert!(gone(&r), "{r:?}");
            assert_eq!(first.recv().await.unwrap()["op"], "tap");
            assert!(
                first.recv().await.is_none(),
                "the first runner got the tap twice"
            );
            assert!(
                second.try_recv().is_err(),
                "the tap went to a second runner"
            );
        }

        #[tokio::test]
        async fn a_simulator_that_is_shut_down_answers_disconnected_at_once() {
            let (lazy, token, _home) = lazy("LOST-SHUT").await;
            let _first = fake::runner(&token, "LOST-SHUT", "first", Some(0)).await;
            let mut second = fake::runner(&token, "LOST-SHUT", "second", None).await;
            // A daemon holds its runner by the time the Simulator goes. Finding it tries the runner ports in turn,
            // up to 228 ms on an idle Windows machine and past this bound on a loaded one.
            lazy.get().await.unwrap();
            let t = Instant::now();
            let r = lazy
                .read(Op::Tree, json!({"op": "snapshot"}), || async { false })
                .await;
            assert!(gone(&r), "{r:?}");
            assert!(t.elapsed() < Duration::from_secs(1), "{:?}", t.elapsed());
            assert!(
                second.try_recv().is_err(),
                "the read went to a second runner"
            );
        }
    }

    /// A recorder that, like `simctl io recordVideo`, takes a while after SIGINT to finish its file.
    #[cfg(unix)]
    fn slow_finishing_recorder(dir: &Path) -> SimRecording {
        let said = dir.join("said");
        let mut command = tokio::process::Command::new("sh");
        command.arg("-c").arg(format!(
            "trap 'sleep 0.3; echo finished > {}; exit 0' INT; while :; do sleep 0.05; done",
            said.display()
        ));
        let recorder = spawn_recorder(command).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        SimRecording {
            recorder,
            path: dir.join("x.mp4"),
        }
    }

    #[cfg(unix)]
    fn finished(dir: &Path) {
        let began = Instant::now();
        while !dir.join("said").exists() {
            assert!(
                began.elapsed() < Duration::from_secs(5),
                "the recorder was killed before it finished its file"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(
            std::fs::read_to_string(dir.join("said")).unwrap().trim(),
            "finished"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_recorder_left_by_a_device_or_a_dropped_stop_finishes_its_file_and_is_never_killed() {
        let dropped = tempfile::tempdir().unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let recording = slow_finishing_recorder(dropped.path());
            let began = Instant::now();
            recording.finish_behind();
            assert!(began.elapsed() < Duration::from_millis(250));
        });
        drop(runtime);
        finished(dropped.path());

        let cancelled = tempfile::tempdir().unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let mut recording = slow_finishing_recorder(cancelled.path());
            recording.interrupt();
            let stop = tokio::time::timeout(Duration::from_millis(20), recording.recorder.wait());
            assert!(stop.await.is_err(), "a stop whose call is dropped mid-wait");
        });
        drop(runtime);
        finished(cancelled.path());
    }

    #[test]
    fn a_file_link_names_a_mac_file_in_any_case_and_a_web_link_does_not() {
        for url in [
            "file:///Users/me/.ssh/id_ed25519",
            "FILE:///etc/hosts",
            " file:/tmp/x",
        ] {
            assert!(names_a_mac_file(url), "{url}");
        }
        for url in ["https://example.com/file:", "myapp://file", "fil", ""] {
            assert!(!names_a_mac_file(url), "{url}");
        }
    }

    #[test]
    fn a_locked_simulator_has_no_passcode_and_a_locked_iphone_may_have_one() {
        assert!(!lock_state(true, true).secure);
        assert!(lock_state(true, true).locked);
        assert!(lock_state(true, false).secure);
        assert!(!lock_state(false, false).secure);
    }

    #[test]
    fn a_nudge_is_due_every_10_seconds_while_the_device_was_used_in_the_last_10_minutes_and_is_unlocked()
     {
        let s = Duration::from_secs;
        assert!(nudge_is_due(false, s(0), s(10), false, false));
        assert!(nudge_is_due(false, s(599), s(11), false, false));
        assert!(!nudge_is_due(false, s(5), s(9), false, false));
        assert!(!nudge_is_due(false, s(600), s(60), false, false));
        assert!(!nudge_is_due(false, s(5), s(10), true, false));
    }

    #[test]
    fn with_the_keyboard_up_a_nudge_waits_for_20_seconds_without_a_call() {
        let s = Duration::from_secs;
        assert!(!nudge_is_due(false, s(0), s(10), false, true));
        assert!(!nudge_is_due(false, s(19), s(60), false, true));
        assert!(nudge_is_due(false, s(20), s(25), false, true));
        assert!(!nudge_is_due(false, s(20), s(24), false, true));
    }

    #[test]
    fn a_snapshot_that_holds_the_keyboard_says_so() {
        let with = json!({"nodes": [{"cls": "XCUIElementTypeApplication"}, {"cls": "XCUIElementTypeKeyboard"}]});
        let without = json!({"nodes": [{"cls": "XCUIElementTypeApplication"}]});
        assert!(
            lists_a_keyboard(&with) && !lists_a_keyboard(&without) && !lists_a_keyboard(&json!({}))
        );
    }

    #[test]
    fn a_simulator_is_never_nudged() {
        let s = Duration::from_secs;
        assert!(!nudge_is_due(true, s(0), s(10), false, false));
        assert!(!nudge_is_due(true, s(599), s(60), false, false));
    }

    #[test]
    #[cfg(unix)]
    fn clearing_an_app_folder_empties_it_and_names_what_it_could_not_remove() {
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::tempdir().unwrap();
        let data = home.path().join("data");
        std::fs::create_dir_all(data.join("Library/Caches")).unwrap();
        std::fs::write(data.join("Library/Caches/a"), "x").unwrap();
        std::fs::write(data.join("note"), "x").unwrap();
        clear_folder(&data).unwrap();
        assert_eq!(std::fs::read_dir(&data).unwrap().count(), 0);

        std::fs::create_dir_all(data.join("kept")).unwrap();
        std::fs::write(data.join("kept/a"), "x").unwrap();
        std::fs::write(data.join("note"), "x").unwrap();
        std::fs::set_permissions(data.join("kept"), std::fs::Permissions::from_mode(0o500))
            .unwrap();
        let error = clear_folder(&data).unwrap_err().to_string();
        std::fs::set_permissions(data.join("kept"), std::fs::Permissions::from_mode(0o700))
            .unwrap();
        assert!(error.contains("not fully cleared"), "{error}");
        assert!(error.contains("kept"), "{error}");
        assert!(!data.join("note").exists());

        let error = clear_folder(&home.path().join("gone"))
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("cannot read the app's data folder"),
            "{error}"
        );
    }
}
