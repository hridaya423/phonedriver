use std::fmt;

use bitflags::bitflags;
use serde::{Deserialize, Serialize};
use tokio::sync::{broadcast, watch};

use crate::error::{DeviceId, Error};
use crate::geometry::{Point, Rect, Size};

mod apps;
mod environment;
mod files;
mod identity;
mod input;
mod observe;
mod screen;

pub use apps::DeviceApps;
pub use environment::DeviceEnvironment;
pub use files::DeviceFiles;
pub use identity::DeviceCore;
pub use input::{DeviceInput, FillField, Filled};
pub use observe::DeviceObserve;
pub use screen::DeviceScreen;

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

/// A view the platform said took a click: its window, its app and its own identity (`RawNode::source_id`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Click {
    pub window: i32,
    pub package: Option<String>,
    pub node: Option<String>,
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
    QuickSettings,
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

/// Where a web page shows a control, as parts of the view's width and height, and all the names it goes by.
#[derive(Debug, Clone, PartialEq)]
pub struct PageSpot {
    pub x: f32,
    pub y: f32,
    pub names: Vec<String>,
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
/// It is every domain trait at once, so `Arc<dyn Device>` reaches every method; a type gets it by implementing them.
pub trait Device:
    DeviceCore
    + DeviceScreen
    + DeviceInput
    + DeviceApps
    + DeviceObserve
    + DeviceEnvironment
    + DeviceFiles
{
}

impl<
    T: DeviceCore
        + DeviceScreen
        + DeviceInput
        + DeviceApps
        + DeviceObserve
        + DeviceEnvironment
        + DeviceFiles,
> Device for T
{
}
