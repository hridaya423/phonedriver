use std::fmt;

use async_trait::async_trait;
use bitflags::bitflags;
use serde::{Deserialize, Serialize};
use tokio::sync::{broadcast, mpsc, watch};

use crate::calendar::CalendarNames;
use crate::element::Element;
use crate::error::{DeviceId, Error, Op};
use crate::files::Shelf;
use crate::geometry::{Point, Rect, Size};
use crate::network::{LogWait, LogWaited, NetworkView};
use crate::notice::Notices;
use crate::raw::RawTree;
use crate::sensor::SensorOp;
use crate::settings::{SettingOp, SettingReply};

pub type Result<T> = std::result::Result<T, Error>;

bitflags! {
    /// What a device can do. The session checks these and returns `Unsupported` instead of calling.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
    pub struct Capabilities: u32 {
        const TREE = 1;
        const FRAMES = 1 << 1;
        const SCREENSHOT = 1 << 2;
        const GESTURE = 1 << 3;
        const MULTI_TOUCH = 1 << 4;
        const KEY = 1 << 5;
        const BUTTON = 1 << 6;
        const OPEN_URL = 1 << 7;
        const TEXT_PASTE = 1 << 8;
        const TEXT_SET = 1 << 9;
        const TEXT_KEYS = 1 << 10;
        const CLIPBOARD = 1 << 11;
        const APPS = 1 << 12;
        const LAUNCH = 1 << 13;
        const FOREGROUND = 1 << 14;
        const SHELL = 1 << 15;
        /// The device sends `DeviceEvent::Locked` whenever its screen turns on or off or its lock state changes.
        const POWER_EVENTS = 1 << 16;
        /// A tree read asks the app's views as they are when it begins, so one begun after the screen went still
        /// shows the still screen (iOS's accessibility service). Android's tree is a cache its events fill, and can
        /// lag the pixels.
        const LIVE_TREE = 1 << 17;
        /// `set_field` puts a value on a named field of a named app, so nothing is typed that another app could
        /// receive (decision D625).
        const FIELD_SET = 1 << 18;
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviceInfo {
    pub id: DeviceId,
    pub model: String,
    pub os: String,
    /// Screen size in points, current orientation.
    pub screen: Size,
    /// Device pixels per point.
    pub density: f32,
    pub capabilities: Capabilities,
}

/// The latest decoded frame's sequence number, when it was shown, and its change against the previous frame.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct FrameRef {
    pub seq: u64,
    /// No later than this, on this computer's clock, the device showed the frame: when an answer came whose device
    /// clock had already passed the frame's (decision D269). `None` while no answer has.
    pub shown_by: Option<std::time::Instant>,
    /// When the device showed the frame, on the device's own clock, in microseconds: the clock its answers read
    /// (decision D284). `None` when the stream's stamps are on another clock, or before any answer has come.
    pub device_us: Option<u64>,
    pub changed_area_pt2: f32,
    pub changed_box: Option<Rect>,
}

/// One access unit of a device's H.264 stream as its agent sent it, in Annex B: a `config` unit holds the parameter
/// sets the pictures after it need.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoUnit {
    pub pts_us: u64,
    pub config: bool,
    pub keyframe: bool,
    pub data: Vec<u8>,
}

/// A device's H.264 stream from now on: `start` (the last parameter sets and every unit since the last keyframe)
/// decodes to the picture on screen, and `next` carries the units after it. A receiver that falls behind is told it
/// lagged and starts again from a new feed; the stream never waits for it.
pub struct VideoFeed {
    pub start: Vec<std::sync::Arc<VideoUnit>>,
    pub next: broadcast::Receiver<std::sync::Arc<VideoUnit>>,
    /// The device's clock against this computer's, from the latest request that read it.
    pub clock: watch::Receiver<Option<ClockSample>>,
}

/// One reading of the clock a device's `VideoUnit::pts_us` counts: a request sent at `sent` was answered with the
/// device's clock at `device_us`, and the answer came at `received`. The device read its clock between the two.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClockSample {
    pub sent: std::time::Instant,
    pub received: std::time::Instant,
    pub device_us: u64,
}

/// The width and height a PNG file says in its header, or `None` when the bytes do not start as a PNG.
pub fn png_size(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 24 || &bytes[..8] != b"\x89PNG\r\n\x1a\n" {
        return None;
    }
    let be = |i: usize| u32::from_be_bytes([bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]]);
    Some((be(16), be(20)))
}

/// Screenshot quality, 0 to 100.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Quality(pub u8);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImageFormat {
    Png,
    Jpeg,
}

#[derive(Clone, PartialEq, Eq)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub format: ImageFormat,
    pub bytes: Vec<u8>,
}

impl fmt::Debug for Image {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Image({}x{} {:?}, {} bytes)",
            self.width,
            self.height,
            self.format,
            self.bytes.len()
        )
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum DeviceEvent {
    WindowChanged {
        package: Option<String>,
    },
    DisplayChanged {
        screen: Size,
        rotation: u8,
    },
    /// Pixels per point changed, so every coordinate the device was built with is stale: reconnect.
    DensityChanged,
    Locked(bool),
    Gone,
    /// The person pressed Volume Down twice within 400 ms on the device (decision D238). The device takes no more
    /// input until `resume`; `at` is the device's own clock, `HH:MM:SS`.
    Stopped {
        at: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TimedPoint {
    pub at: Point,
    pub t_ms: u32,
}

/// Fingers with timed paths in points. A tap is one finger with two points at the same place.
#[derive(Debug, Clone, PartialEq)]
pub struct Gesture {
    pub fingers: Vec<Vec<TimedPoint>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Key {
    Enter,
    Backspace,
    Tab,
    Escape,
    ArrowUp,
    ArrowDown,
    ArrowLeft,
    ArrowRight,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Button {
    Home,
    Back,
    Recents,
    Notifications,
    Lock,
    VolumeUp,
    VolumeDown,
    /// A touch of the fingerprint sensor by the finger a test enrolled. Only an emulator has a sensor that can
    /// be touched from outside.
    Fingerprint,
    /// A touch by a finger that is not enrolled.
    WrongFingerprint,
    /// Turn the screen on its side, as when the device is turned a quarter to the left.
    Landscape,
    /// Turn the screen upright.
    Portrait,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Url(pub String);

/// More backspaces than this, alone in a [`TextInput::Keystrokes`], empty a field on an iPhone or Simulator by
/// selecting all and deleting once. An app with a long field deletes about 20 characters a second, so a longer run was
/// still deleting after the reply, into whatever came to the front.
pub const LONG_ERASE: usize = 32;

/// Text to enter. `Debug` never prints the text, because it may be a secret.
#[derive(Clone, PartialEq, Eq)]
pub enum TextInput {
    Paste(String),
    /// Paste with the clipboard marked sensitive, so the system hides the text in its clipboard preview.
    PasteSecret(String),
    SetValue(String),
    /// Set a secret as the field's value. Where the device falls back to a paste, the clipboard is marked sensitive.
    SetSecret(String),
    Keystrokes(String),
}

impl fmt::Debug for TextInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (mode, text) = match self {
            TextInput::Paste(t) => ("Paste", t),
            TextInput::PasteSecret(t) => ("PasteSecret", t),
            TextInput::SetValue(t) => ("SetValue", t),
            TextInput::SetSecret(t) => ("SetSecret", t),
            TextInput::Keystrokes(t) => ("Keystrokes", t),
        };
        write!(f, "{mode}({} chars)", text.chars().count())
    }
}

#[derive(Clone, PartialEq, Eq)]
pub enum ClipboardOp {
    Get,
    Set(String),
}

impl fmt::Debug for ClipboardOp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ClipboardOp::Get => write!(f, "Get"),
            ClipboardOp::Set(t) => write!(f, "Set({} chars)", t.chars().count()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct AppId(pub String);

/// What an install left on the device.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Installed {
    /// The apps that were not there before: none when the file replaced one, and more than one when something else
    /// was installed meanwhile.
    pub new: Vec<AppId>,
    /// The connection dropped before the device answered, and these are the apps found installed or replaced once
    /// it was back.
    pub cut: Option<Vec<AppId>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct App {
    pub id: AppId,
    pub name: String,
    pub system: bool,
}

/// An Android user profile that a lane's apps run as, made by phonedriver (decision D615).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profile {
    pub user: u32,
    /// Its name on the device, which marks it as phonedriver's to remove.
    pub name: String,
    /// A managed (work) profile, made when the device's one clone profile was taken.
    #[serde(default)]
    pub managed: bool,
}

/// One of an app's launcher shortcuts, as its home screen icon lists them (decision D572).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Shortcut {
    pub id: String,
    /// The short label.
    pub name: String,
    #[serde(default)]
    pub long: Option<String>,
    pub enabled: bool,
    /// What the app says about a shortcut it disabled.
    #[serde(default)]
    pub message: Option<String>,
    /// Declared in the app's manifest rather than set while it ran.
    pub manifest: bool,
    pub rank: i32,
}

/// What `Device::app_op` does to an installed app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppOp {
    Stop,
    ClearData,
    Uninstall,
}

/// What `Device::logs` reads: the log lines of `app` from the last `since`, or (`crashes`) only whether it crashed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogRequest {
    pub app: AppId,
    pub since: std::time::Duration,
    pub crashes: bool,
}

/// `text` is the app's lines, oldest first (empty for a crash-only request). `crash` is the app's last crash in
/// that time: the exception and the frame that threw it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LogReply {
    pub text: String,
    pub crash: Option<String>,
    /// The process that crashed, where the log names it, so that one crash is told apart from the next.
    pub pid: Option<u32>,
}

/// What a device's own log says became of an app's process in a stretch of time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppExit {
    /// Nothing says it ended.
    Alive,
    /// It ended on a signal that a crash raises, named: `SIGTRAP`.
    Crashed(String),
    /// Someone force-quit it, or it called `exit` itself: not a crash.
    Stopped,
    /// It ended some other way, such as a `SIGKILL`.
    Ended,
}

/// The web page in front as its browser has it: the text a person can read on it, whole, in reading order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WebPage {
    pub title: String,
    pub url: String,
    pub text: String,
}

/// A finished screen recording: an MP4 file of `frames` pictures over `ms`. `early` says why it ended before it was
/// stopped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recorded {
    pub path: std::path::PathBuf,
    pub width: u32,
    pub height: u32,
    pub frames: u32,
    pub ms: u64,
    pub early: Option<String>,
}

/// `PHONEDRIVER_HOST_SHELL=1` in the daemon's environment lets `shell` act on the computer as well as the device: on
/// an iOS Simulator run programs and name the Mac's files, on an Android emulator send any console command (decision
/// D108).
pub const HOST_SHELL: &str = "PHONEDRIVER_HOST_SHELL";

/// What a device refuses with when it was told which windows a touch was aimed at (`Device::aim`) and a window outside
/// them has appeared since: nothing was sent (decision D517).
pub const AIM_CHANGED: &str = "a window appeared over the touch";

/// How a device's refusal begins when the app a send was meant for (`Device::keys_for`) is not the one that would get
/// the keys; the other app's id follows, and nothing was sent (decision D924).
pub const KEYS_ELSEWHERE: &str = "the keys would have gone to ";

/// The window of the field the keys are for, and the other windows that were up when the call aimed at it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldWindow {
    pub id: i32,
    pub beside: Vec<i32>,
}

/// How a device's refusal begins when input focus is in one of the windows that were beside the field's
/// (`FieldWindow`) while the field's window is still up; that window's id follows, and nothing was sent (decision D948).
pub const KEYS_IN_WINDOW: &str = "input focus is in window ";

/// What a device refuses with when it had text to put into the focused field and no field had input focus (decision
/// D949).
pub const NO_INPUT_FOCUS: &str = "no field has input focus";

/// Whether the daemon was started with `PHONEDRIVER_HOST_SHELL=1`.
pub fn host_shell() -> bool {
    std::env::var_os(HOST_SHELL).is_some_and(|v| v == "1")
}

/// A command for the device's own shell. `Debug` never prints the command, because it may hold a secret.
#[derive(Clone, PartialEq, Eq)]
pub struct ShellRequest {
    pub command: String,
    pub timeout: std::time::Duration,
}

impl fmt::Debug for ShellRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Shell({} chars)", self.command.chars().count())
    }
}

#[derive(Clone, PartialEq, Eq, Default)]
pub struct ShellReply {
    pub exit: i32,
    pub stdout: String,
    pub stderr: String,
    pub timed_out: bool,
}

impl fmt::Debug for ShellReply {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "ShellReply(exit {}, {} + {} bytes)",
            self.exit,
            self.stdout.len(),
            self.stderr.len()
        )
    }
}

/// Whether the screen is on and whether the keyguard is up (architecture 6.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreenState {
    pub on: bool,
    pub locked: bool,
    /// The keyguard needs a PIN, pattern or password, not just a swipe.
    pub secure: bool,
    /// `locked` is the system's guess: it reports a lock screen on a device with none set, as Android does while
    /// System UI restarts (decision D778).
    pub assumed: bool,
    /// A window has input focus; input sent before that is rejected right after a wake or an unlock.
    pub focused: bool,
}

/// Which screen an Android agent works on (decision D32).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DisplayMode {
    /// The phone's own screen.
    #[default]
    Main,
    /// A virtual display the human cannot see (Android 13 and later).
    Hidden,
}

/// Splits a device id into the device and its lane. `android:emulator-5554+a` is lane `a` of that phone: a hidden
/// display of its own, so several sessions can work on one phone at once (decision D73). A lane name is one to eight
/// lower-case letters and digits; any other suffix is part of the id.
pub fn lane_of(id: &str) -> (&str, Option<&str>) {
    match id.rsplit_once('+') {
        Some((device, lane))
            if (1..=8).contains(&lane.len())
                && lane
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()) =>
        {
            (device, Some(lane))
        }
        _ => (id, None),
    }
}

/// A person's finger on the glass, in points of the screen as it is turned now (decision D229).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Touch {
    /// The first finger went down here.
    Down { at: Point },
    /// The last finger left. The touch began at `from` and ended at `to` after `ms`; `fingers` is the most that
    /// were down at once.
    Up {
        from: Point,
        to: Point,
        ms: u32,
        fingers: u8,
    },
    /// The device read a touch it could not place on the screen, and says why.
    Unplaced { why: &'static str },
}

/// The seam between the domain and each platform (architecture 4.8).
#[async_trait]
pub trait Device: Send + Sync {
    fn info(&self) -> &DeviceInfo;
    /// What a person and an agent should read once a session about how this device is driven, when that was
    /// chosen for them rather than asked for (decision D261).
    fn notice(&self) -> Option<&'static str> {
        None
    }
    /// Gives up on a connection that has stopped answering: what waits for the device fails at once, as when the
    /// connection drops (decision D823).
    fn sever(&self) {}
    /// Names the running agent behind this device, where there is one: another name is another agent, whose screens
    /// are new (decision D930).
    fn agent(&self) -> Option<String> {
        None
    }
    /// The id of the virtual display this device works on, when it works on one.
    fn hidden_display(&self) -> Option<u32> {
        None
    }
    /// The user profile this lane's apps run as, when phonedriver made one for it (decision D615).
    fn profile(&self) -> Option<Profile> {
        None
    }
    /// Gives this lane a profile, or keeps the one it has, and installs `apps` into it. `true` when it was made now.
    async fn profile_new(&self, _apps: &[AppId]) -> Result<(Profile, bool)> {
        Err(Error::Unsupported {
            op: Op::App,
            reason: "only an Android device has user profiles",
        })
    }
    /// Removes this lane's profile and everything in it; `None` when it has none.
    async fn profile_remove(&self) -> Result<Option<Profile>> {
        Ok(None)
    }
    async fn tree(&self) -> Result<RawTree>;
    /// Told as each call starts whether it only looks. Only such a call's tree reads may rest on an earlier walk;
    /// every read of a call that can act is walked (decision D640). A device never told walks every time.
    fn call_begins(&self, _only_looks: bool) {}
    /// Drains what was learned about the device that a call's trace line and `why` keep and no reply says (D641).
    fn take_remarks(&self) -> Vec<String> {
        Vec::new()
    }
    /// `None` when the device has no frame stream and settle polls screenshots.
    fn frames(&self) -> Option<watch::Receiver<FrameRef>>;
    /// The frames numbered after `seq` that the stream still holds, oldest first: `frames()` gives only the newest, and
    /// a settle reads every frame that arrived while it awaited something else. Empty for a device that keeps none.
    fn frames_after(&self, _seq: u64) -> Vec<FrameRef> {
        Vec::new()
    }
    /// When the last gesture that was held back was made: an iOS Simulator holds a touch near the top while it looks
    /// for a notification banner over it. The wait for the screen's answer starts there (decision D882).
    fn gesture_held_until(&self) -> Option<tokio::time::Instant> {
        None
    }
    /// What the frame stream shows moving by itself, for a device whose `frames()` come from a `FrameStore`.
    fn motion(&self) -> Option<std::sync::Arc<crate::motion::Tracker>> {
        None
    }
    /// The crashes and unanswering apps the device tells of as they happen (decision D681); `None` on a device
    /// that only has a log to read.
    fn faults(&self) -> Option<watch::Receiver<crate::fault::Faults>> {
        None
    }
    /// The requests the page in front made, as its browser reported them (decision D214); `None` on a device that
    /// cannot see any.
    fn requests(&self) -> Option<std::sync::Arc<crate::requests::Requests>> {
        None
    }
    /// Whether the only requests this device sees are those of a web page (decision D987).
    fn requests_from_pages_only(&self) -> bool {
        false
    }
    /// What `app` drew since the counters were last reset, and the memory it holds now (decision D445). With `reset`
    /// the frame counters start again after the read, so the next read counts the frames of what comes between.
    async fn perf(&self, _app: &AppId, _reset: bool) -> Result<crate::perf::Reading> {
        Err(Error::Unsupported {
            op: Op::Perf,
            reason: "this device reads no frame times or memory per app; an Android device does",
        })
    }
    /// The memory `app`'s process holds now, in kilobytes; `None` when it is not running (decision D612).
    async fn memory_kb(&self, app: &AppId) -> Result<Option<u64>> {
        Ok(self.perf(app, false).await?.memory_kb)
    }
    /// What `app` keeps on disk now: its preference files, its files and its SQLite tables (decision D452).
    async fn storage(&self, _app: &AppId) -> Result<crate::storage::Snapshot> {
        Err(Error::Unsupported {
            op: Op::Storage,
            reason: "this device cannot read an app's data; an Android emulator, or a debuggable app on a phone, can",
        })
    }
    /// The counters that say what `app` costs a battery: the wake locks its uid holds now, its CPU time and the
    /// device's power estimate for it (decision D449).
    async fn drain(&self, _app: &AppId) -> Result<crate::drain::Reading> {
        Err(Error::Unsupported {
            op: Op::Drain,
            reason: "this device reads no battery counters per app; an Android device does",
        })
    }
    /// The links `app` answers and the components that answer an intent filter (decision D456).
    async fn routes(&self, _app: &AppId) -> Result<crate::routes::Routes> {
        Err(Error::Unsupported {
            op: Op::Routes,
            reason: "this device lists no routes of an app; an Android device does",
        })
    }
    /// Waits until `frames()` has delivered what the screen showed when this was called. `None` when the device
    /// cannot tell, and its stream is taken as current. `Some(Ok(Some(t)))`: the device last presented a frame at
    /// `t` on its own clock (`FrameRef::device_us`), so the frames are not all delivered until one stamped `t` or
    /// later has come (decision D284).
    async fn stream_current(&self) -> Option<Result<Option<u64>>> {
        None
    }
    /// The parts of the screen the system draws by itself, the status bar with its clock and the home indicator: a
    /// change wholly inside one is not an app's answer to a tap elsewhere (decision D277). Empty when not known.
    fn system_bars(&self) -> Vec<Rect> {
        Vec::new()
    }
    /// Whether a web view's page can reach this device's tree a moment after the web view itself, so a read that
    /// finds a web view with nothing readable in it waits for the page (decision D283). Seen only on an iOS
    /// Simulator read through the runner; elsewhere no read waits for it.
    fn web_page_lags(&self) -> bool {
        false
    }
    /// What a report handed to someone else calls this device, when `info().model` is a name its owner gave it.
    fn shared_model(&self) -> Option<String> {
        None
    }
    /// Moves the reads, for the rest of the session, to a route that tells what scrolls, when the route they take
    /// cannot tell and the screen may hold a list (decision D312). True when the next read goes by that route.
    async fn read_what_scrolls(&self) -> bool {
        false
    }
    /// Returns once every input sent before has been confirmed, with the failure of one that was not delivered. The
    /// iOS runner answers a tap when the finger is up, before XCTest confirms it (decision D672), and the daemon asks
    /// here before it settles (D673). Other inputs answer once confirmed.
    async fn landed(&self) -> Result<()> {
        Ok(())
    }
    /// Whether `frames()` follows the screen as it is drawn, so a change made during an input shows when it happens.
    fn frames_follow(&self) -> bool {
        self.info().capabilities.contains(Capabilities::FRAMES)
    }
    async fn screenshot(&self, q: Quality) -> Result<Image>;
    /// The screen at its own pixels, which a store asks for: `screenshot` is one pixel to the point.
    async fn screenshot_pixels(&self) -> Result<Image> {
        self.screenshot(Quality(100)).await
    }
    fn events(&self) -> broadcast::Receiver<DeviceEvent>;
    /// The encoded stream, for a watcher that decodes it itself. `None` when the device sends no H.264.
    fn video(&self) -> Option<VideoFeed> {
        None
    }
    async fn gesture(&self, g: Gesture) -> Result<()>;
    /// Tells the device which windows, by id, the next touch was checked against. A device that can list its own
    /// windows just before it touches sends nothing and refuses with `AIM_CHANGED` when a window outside them (not the
    /// keyboard, a bar or an overlay of the accessibility service) has appeared since. `None` forgets it.
    fn aim(&self, _windows: Option<Vec<i32>>) {}
    /// Names the app the next `text` or Enter key is meant for, and the window of the field when it is aimed at one.
    /// A device that can ask which app and window would get the keys right before it sends them sends nothing, and
    /// refuses with `KEYS_ELSEWHERE` for another app and with `KEYS_IN_WINDOW` for a window that was beside the
    /// field's. Both are for that one send.
    fn keys_for(&self, _app: Option<String>, _window: Option<FieldWindow>) {}
    /// Puts the caret of the focused field of `app` after its last character without a touch. `false` when the device
    /// cannot, and the caller taps there instead.
    async fn caret_to_end(&self, _app: Option<&str>) -> Result<bool> {
        Ok(false)
    }
    /// A scroll: a drag after which the list rests where the finger held still before the lift. A device whose
    /// `gesture` already stops it there plays it as a gesture.
    async fn scroll(&self, g: Gesture) -> Result<()> {
        self.gesture(g).await
    }
    /// A drag that ends held still before the lift (`drag`), after which what it moved rests where the finger held. A
    /// device whose `gesture` already rests it there plays it as a gesture.
    async fn drag(&self, g: Gesture) -> Result<()> {
        self.gesture(g).await
    }
    /// The parts of the screen where a touch that goes down starts a system gesture (Back at the sides, Home at the
    /// bottom, the notification shade at the top), in points, as the platform reports them now (decision D264).
    /// Empty when it reports none: three-button navigation has no side areas, and an iOS device says nothing.
    async fn gesture_zones(&self) -> Vec<Rect> {
        Vec::new()
    }
    /// What the system draws over the app for a moment right now, in points, with its shadow: each Android toast
    /// (`toast`), such as the "pasted from your clipboard" bubble, and a heads-up notification (`notification`). Empty
    /// where the platform names none.
    async fn overlays(&self) -> Vec<(&'static str, Rect)> {
        Vec::new()
    }
    /// The frame of the element a touch at `at` reaches, where the platform can be asked and answers: an iOS
    /// Simulator. It tells which of two elements is on top where the tree has no drawing order.
    async fn hit(&self, _at: Point) -> Result<Option<Rect>> {
        Ok(None)
    }
    async fn key(&self, k: Key) -> Result<()>;
    async fn button(&self, b: Button) -> Result<()>;
    /// Whether a key sent since the last call waited past the time an app gives the keyboard to answer it (2.5 s on
    /// Android): the app then handles the key itself and handles it again when the keyboard answers (decision D319).
    /// Reading it forgets it.
    fn key_maybe_twice(&self) -> bool {
        false
    }
    /// Whether more than [`LONG_ERASE`] backspaces sent at once empty the focused field whatever it holds, because
    /// the device selects all and deletes once.
    fn long_erase_empties(&self) -> bool {
        false
    }
    /// Opens `url`, in `app` when given, and returns the app that handles it when the platform says which.
    async fn open_url(&self, url: &Url, app: Option<&AppId>) -> Result<Option<AppId>>;
    async fn text(&self, t: TextInput) -> Result<()>;
    /// Sets the value of `field` as read on `app`'s screen, on that app's own element. `false` when nothing was set:
    /// `app` is not in front, no element of it is where the field was read, or the element is not the field (a web
    /// page's field is drawn by another process and cannot be set).
    async fn set_field(&self, _app: &AppId, _field: &Element, _t: TextInput) -> Result<bool> {
        Err(Error::Unsupported {
            op: Op::Text,
            reason: "this device cannot set a field where it is",
        })
    }
    async fn clipboard(&self, op: ClipboardOp) -> Result<Option<String>>;
    async fn apps(&self) -> Result<Vec<App>>;
    /// Brings `app` to the front. With `fresh` it opens on its first screen, whatever screens its task still holds.
    async fn launch(&self, app: &AppId, fresh: bool) -> Result<()>;
    async fn foreground(&self) -> Result<Option<AppId>>;
    /// Whether `front`, another app than `app`, shows a screen that `app` opened in its own task: `app` is then in
    /// front (decision D979).
    async fn shows_within(&self, _app: &AppId, _front: &AppId) -> Result<bool> {
        Ok(false)
    }
    /// The app the system's Home goes to, so a reply can name it the home screen; `None` where the device does not say.
    async fn home_app(&self) -> Result<Option<AppId>> {
        Ok(None)
    }
    /// `app`'s launcher shortcuts, read now; `None` where the platform gives no way to list another app's.
    async fn shortcuts(&self, _app: &AppId) -> Result<Option<Vec<Shortcut>>> {
        Ok(None)
    }
    /// Starts the shortcut `id` of `app`.
    async fn start_shortcut(&self, _app: &AppId, _id: &str) -> Result<()> {
        Err(Error::Unsupported {
            op: Op::Launch,
            reason: "this device gives no way to start an app's shortcuts",
        })
    }
    /// Whether this device hears of an app's requests only from a launch made for them (decision D420).
    fn watches_launches(&self) -> bool {
        false
    }
    /// Whether an app that runs without being watched must be stopped to be watched; false where the requests are
    /// heard from outside the app.
    fn watch_needs_restart(&self) -> bool {
        true
    }
    /// Whether `app` runs now under a launch made for its requests.
    async fn watching(&self, _app: &AppId) -> Result<bool> {
        Ok(false)
    }
    /// Brings `app` to the front, started so that its requests are heard (decision D420).
    async fn launch_watched(&self, _app: &AppId) -> Result<()> {
        Err(Error::Unsupported {
            op: Op::Launch,
            reason: "this device hears no app's requests from a launch",
        })
    }
    /// Stops `app` and starts it again with phonedriver's Compose reader in it, so a source read names each Compose
    /// element's file and line (decision D865).
    async fn launch_sourced(&self, _app: &AppId) -> Result<()> {
        Err(Error::Unsupported {
            op: Op::Launch,
            reason: "only an Android app built with Jetpack Compose starts with source lines; launch without `--source`",
        })
    }
    /// Whether `app` has a process now, so a launch can tell a cold start from bringing a running app to the
    /// front. `None` when the platform cannot tell.
    async fn running(&self, _app: &AppId) -> Result<Option<bool>> {
        Ok(None)
    }
    /// Grants runtime permissions to an installed app, before it is launched.
    async fn grant(&self, _app: &AppId, _permissions: &[String]) -> Result<()> {
        Err(Error::Unsupported {
            op: Op::Launch,
            reason: "this device cannot grant permissions",
        })
    }
    /// Takes runtime permissions away from an installed app, so its next request asks again.
    async fn revoke(&self, _app: &AppId, _permissions: &[String]) -> Result<()> {
        Err(Error::Unsupported {
            op: Op::App,
            reason: "this device cannot revoke permissions",
        })
    }
    /// Delivers a push notification with this JSON `payload` to an installed app, as the platform's push service
    /// would, so the app's handling of it can be tested.
    async fn push(&self, _app: &AppId, _payload: &str) -> Result<()> {
        Err(Error::Unsupported {
            op: Op::App,
            reason: "this device cannot be sent a push notification to test an app with",
        })
    }
    /// Reads, dresses or puts back the screen for a recording (decision D315).
    async fn demo(&self, _step: &crate::demo::DemoStep) -> Result<Vec<crate::demo::Before>> {
        Err(Error::Unsupported {
            op: Op::Demo,
            reason: "this device has no status bar phonedriver can dress; Android devices and the iOS Simulator do",
        })
    }
    /// Reads or writes the environment a run depends on (decision D465): locale, time zone, clock, font scale, theme
    /// and animation scale.
    async fn env(&self, _step: &crate::env::EnvStep) -> Result<crate::env::Values> {
        Err(Error::Unsupported {
            op: Op::Env,
            reason: "this device's locale, clock, font and theme are not pinned by phonedriver; an emulator and the iOS Simulator are",
        })
    }
    /// Starts writing the screen's video to an MP4 file at `path`, from the picture now on screen.
    async fn record_start(&self, _path: &std::path::Path) -> Result<()> {
        Err(Error::Unsupported {
            op: Op::Record,
            reason: "this device has no video stream to record; Android devices and the iOS Simulator record",
        })
    }
    /// Ends the recording and finishes its file. `None` when none was running.
    async fn record_stop(&self) -> Result<Option<Recorded>> {
        Err(Error::Unsupported {
            op: Op::Record,
            reason: "this device has no video stream to record; Android devices and the iOS Simulator record",
        })
    }
    /// How long after a crash [`Device::logs`] may still not name it; zero where the log has it at once.
    fn crash_report_delay(&self) -> std::time::Duration {
        std::time::Duration::ZERO
    }
    async fn logs(&self, _req: &LogRequest) -> Result<LogReply> {
        Err(Error::Unsupported {
            op: Op::Logs,
            reason: "this device's app logs cannot be read; Android devices have them",
        })
    }
    /// What became of `app`'s process in the last `since`, from the device's log: faster than a crash report, and
    /// without the function.
    async fn app_exit(&self, _app: &AppId, _since: std::time::Duration) -> Result<AppExit> {
        Err(Error::Unsupported {
            op: Op::Logs,
            reason: "this device's log does not say how an app ended",
        })
    }
    /// Waits for a log line, from now on, that holds one of `req.patterns`; the device streams its own log.
    async fn log_wait(&self, _req: &LogWait) -> Result<LogWaited> {
        Err(Error::Unsupported {
            op: Op::Logs,
            reason: "this device's log cannot be followed; Android devices and the iOS Simulator can",
        })
    }
    /// The touches a person makes on the device itself, from now until the receiver is dropped (decision D230), each
    /// with the moment it arrived here: a caller busy with the device reads them later (decision D654).
    async fn touches(&self) -> Result<mpsc::UnboundedReceiver<(tokio::time::Instant, Touch)>> {
        Err(Error::Unsupported {
            op: Op::Teach,
            reason: "this device's own touches cannot be read; on Android they can, and on any device the live page's takeover can teach",
        })
    }
    /// The networks the device is on, their DNS, and always-on VPN state, as the platform reports them.
    async fn network(&self) -> Result<NetworkView> {
        Err(Error::Unsupported {
            op: Op::Network,
            reason: "this device's networks cannot be read; Android devices can",
        })
    }
    /// Writes `bytes` as the file `name` in a folder of the device's shared storage and tells the device's media
    /// index, so a picture shows in the gallery. Answers the file's path on the device. A file already there is
    /// not replaced.
    async fn file_push(&self, _to: Shelf, _name: &str, _bytes: &[u8]) -> Result<String> {
        Err(Error::Unsupported {
            op: Op::Files,
            reason: "files cannot be copied to or from this device; an Android device's Pictures and Download folders and a Simulator's photo library can",
        })
    }
    /// The bytes of the file at `path`, which `files::shared` made. A file over `limit` bytes is refused.
    async fn file_pull(&self, _path: &str, _limit: u64) -> Result<Vec<u8>> {
        Err(Error::Unsupported {
            op: Op::Files,
            reason: "files cannot be copied to or from this device; an Android device's Pictures and Download folders and a Simulator's photo library can",
        })
    }
    /// Every file under the shelves a pull may read, or under `folder` (which `files::folder` made), with the
    /// device's clock. Hidden files and folders are left out.
    async fn file_list(&self, _folder: Option<&str>) -> Result<crate::files::Listing> {
        Err(Error::Unsupported {
            op: Op::Files,
            reason: "files cannot be copied to or from this device; an Android device's Pictures and Download folders and a Simulator's photo library can",
        })
    }
    /// The names of the months and of the halves of the day in the language `app` (the app in front when `None`)
    /// is drawn in, or `None` when the device cannot tell (decision D125).
    async fn calendar_names(&self, _app: Option<&AppId>) -> Result<Option<CalendarNames>> {
        Ok(None)
    }
    /// The notifications the device is showing, newest first, with the time on its own clock.
    async fn notifications(&self) -> Result<Notices> {
        Err(Error::Unsupported {
            op: Op::Notifications,
            reason: "this device's notifications cannot be listed; an Android device's and an iOS Simulator's can",
        })
    }
    /// The web page `app` shows (the app in front when `None`), read from the browser and not from the screen.
    async fn page(&self, app: Option<&AppId>) -> Result<WebPage> {
        let _ = app;
        Err(Error::Unsupported {
            op: Op::Page,
            reason: "this device's web pages cannot be read whole; on Android, Chrome's and a debug build's can",
        })
    }
    /// Where the app's own code made what `app` shows now, from a framework's debug build (decision D333). It is read
    /// only when asked: an ordinary snapshot never calls it.
    async fn sight(&self, app: &AppId) -> Result<crate::sight::Sight> {
        let _ = app;
        Err(Error::Unsupported {
            op: Op::Sight,
            reason: "this device gives no source lines; on Android, a Flutter or React Native debug build and an app's layout views do",
        })
    }
    /// How many times the apps with a Compose reader have applied changes from recomposing, as one word to compare
    /// before and after a read (decision D908); `None` when no reader runs.
    async fn compose_changes(&self) -> Option<String> {
        None
    }
    /// System settings as typed reads and writes: the index of what there is, one value, or a write (which answers
    /// with the value afterwards).
    async fn setting(&self, _op: SettingOp) -> Result<SettingReply> {
        Err(Error::Unsupported {
            op: Op::Setting,
            reason: "this device has no settings to read or write by key (Android 17 has them); use `shell`, or the Settings app",
        })
    }
    /// Installs the app file at `path` (on the daemon's machine).
    async fn install(&self, _path: &std::path::Path) -> Result<Installed> {
        Err(Error::Unsupported {
            op: Op::App,
            reason: "this device cannot install apps",
        })
    }
    /// A token that changes when the app is removed and installed again, so a record of an install can tell that
    /// app from a later one under the same id. `None` where the device has no such token.
    async fn installed_at(&self, _app: &AppId) -> Result<Option<String>> {
        Ok(None)
    }
    /// A token that changes when the app's package is replaced, which stops the app. `None` where the device has no
    /// such token.
    async fn updated_at(&self, _app: &AppId) -> Result<Option<String>> {
        Ok(None)
    }
    /// The installed app's version as its store shows it, with its build number: `4.37.1 (437001)`. `None` where
    /// the device cannot tell.
    async fn app_build(&self, _app: &AppId) -> Result<Option<String>> {
        Ok(None)
    }
    /// The phone's own serial number, which stays the same when its connection changes. `None` where the device's id
    /// already is that.
    async fn hardware_serial(&self) -> Result<Option<String>> {
        Ok(None)
    }
    async fn app_op(&self, _op: AppOp, _app: &AppId) -> Result<()> {
        Err(Error::Unsupported {
            op: Op::App,
            reason: "this device cannot stop, clear or remove apps",
        })
    }
    /// Saves the whole state of the device (an emulator's disk, memory and running apps) under `name` and returns how
    /// big the saved state is, when the device can say.
    async fn snapshot_save(&self, _name: &str) -> Result<Option<u64>> {
        Err(Error::Unsupported {
            op: Op::App,
            reason: "this device cannot save its whole state; an app's data can be saved with `checkpoint --app`",
        })
    }
    /// Puts the whole state saved under `name` back. The device's apps, screen and connections are the saved ones
    /// when it returns, so everything read from it before is out of date.
    async fn snapshot_load(&self, _name: &str) -> Result<()> {
        Err(Error::Unsupported {
            op: Op::App,
            reason: "this device cannot put its whole state back",
        })
    }
    /// Deletes the state saved under `name`.
    async fn snapshot_delete(&self, _name: &str) -> Result<()> {
        Err(Error::Unsupported {
            op: Op::App,
            reason: "this device keeps no saved state",
        })
    }
    /// Saves the data of `app` into the empty folder `dest` and returns how many bytes it holds. The app is stopped.
    async fn app_data_save(&self, _app: &AppId, _dest: &std::path::Path) -> Result<u64> {
        Err(Error::Unsupported {
            op: Op::App,
            reason: "this device cannot save an app's data",
        })
    }
    /// Replaces the data of `app` with what `app_data_save` put in `from`. The app is stopped.
    async fn app_data_restore(&self, _app: &AppId, _from: &std::path::Path) -> Result<()> {
        Err(Error::Unsupported {
            op: Op::App,
            reason: "this device cannot put an app's data back",
        })
    }
    /// Sets what the device senses (decision D485): its place, until it is cleared.
    async fn sensor(&self, _op: SensorOp) -> Result<()> {
        Err(Error::Unsupported {
            op: Op::Sensor,
            reason: "this device cannot be given a place to be",
        })
    }
    /// Records what the device plays for `millis` (decision D490): mono 16-bit samples.
    async fn listen(&self, _op: crate::audio::Listen) -> Result<Option<crate::audio::Heard>> {
        Err(Error::Unsupported {
            op: Op::Sensor,
            reason: "this device cannot be listened to",
        })
    }
    /// Runs a command in the device's shell and waits for it, killing it after `req.timeout`.
    async fn shell(&self, _req: &ShellRequest) -> Result<ShellReply> {
        Err(Error::Unsupported {
            op: Op::Shell,
            reason: "this device has no shell",
        })
    }
    /// A device with no screen power or lock state reports an awake, unlocked screen.
    async fn screen_state(&self) -> Result<ScreenState> {
        Ok(ScreenState {
            on: true,
            locked: false,
            secure: false,
            focused: true,
            assumed: false,
        })
    }
    async fn wake(&self) -> Result<()> {
        Ok(())
    }
    /// The platform's own tree JSON with a `density` key, for saving fixtures; `None` when the platform has none.
    /// The screen size now, for a device that cannot announce a rotation as `DisplayChanged` in time for the next
    /// header. `None` means the daemon tracks the size from events.
    fn current_screen(&self) -> Option<Size> {
        None
    }
    /// True when a window of `tree` is secure (`FLAG_SECURE`): its pixels are black while its tree reads.
    fn secure_content_hidden(&self, _tree: &RawTree) -> bool {
        false
    }
    async fn capture_tree(&self) -> Result<Option<String>> {
        Ok(None)
    }
    /// Goes back. Returns how, when the platform has more than one way (`nav-button`, `edge-swipe`).
    async fn back(&self) -> Result<Option<&'static str>> {
        self.button(Button::Back).await.map(|()| None)
    }
    /// Closes the on-screen keyboard, which the caller has seen is shown. Returns how. Android's back button closes
    /// it before it goes back.
    async fn hide_keyboard(&self) -> Result<Option<&'static str>> {
        self.back().await?;
        Ok(Some("back"))
    }

    /// The person allowed input again after a `DeviceEvent::Stopped` (decision D238).
    async fn resume(&self) -> Result<()> {
        Ok(())
    }
}
