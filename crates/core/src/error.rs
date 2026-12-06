use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::element::Ref;
use crate::geometry::{Point, Rect};
use crate::render::plural;

pub type DeviceId = String;
pub type SessionName = String;
/// A rendered element line, such as `@e9 button "Network & internet"`.
pub type ElementLine = String;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviceSummary {
    pub id: DeviceId,
    pub model: String,
    pub os: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    Up,
    Down,
    Left,
    Right,
}

impl Direction {
    pub fn name(self) -> &'static str {
        match self {
            Direction::Up => "up",
            Direction::Down => "down",
            Direction::Left => "left",
            Direction::Right => "right",
        }
    }

    pub fn opposite(self) -> Direction {
        match self {
            Direction::Up => Direction::Down,
            Direction::Down => Direction::Up,
            Direction::Left => Direction::Right,
            Direction::Right => Direction::Left,
        }
    }
}

/// What a guarded tap does (decision D30). `Payment` and `Account` are always asked about; the rest only when the
/// human turned them on with `PHONEDRIVER_ASK`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Category {
    Payment,
    Account,
    Send,
    Delete,
    Install,
    /// A file copied to or from a person's phone (decision D119): asked for every transfer.
    Files,
    /// The agent let go on after the person stopped it (decisions D238, D255): asked every time.
    Resume,
}

impl Category {
    pub const OPT_IN: [Category; 3] = [Category::Send, Category::Delete, Category::Install];

    pub fn name(self) -> &'static str {
        match self {
            Category::Payment => "payment",
            Category::Account => "account",
            Category::Send => "send",
            Category::Delete => "delete",
            Category::Install => "install",
            Category::Files => "files",
            Category::Resume => "resume",
        }
    }

    pub fn what(self) -> &'static str {
        match self {
            Category::Payment => "spends money or cannot be undone",
            Category::Account => "deletes an account",
            Category::Send => "sends a message or post",
            Category::Delete => "deletes something",
            Category::Install => "installs or removes an app",
            Category::Files => "copies a file to or from the phone",
            Category::Resume => "lets the agent act on the phone again after the person stopped it",
        }
    }

    pub fn always(self) -> bool {
        !Category::OPT_IN.contains(&self)
    }

    pub fn from_opt_in(word: &str) -> Option<Category> {
        Category::OPT_IN
            .into_iter()
            .find(|c| c.name().eq_ignore_ascii_case(word))
    }
}

/// Why a field is filled only with secret text (decision D30).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SecretKind {
    Password,
    Code,
    CardCode,
}

impl SecretKind {
    pub fn what(self) -> &'static str {
        match self {
            SecretKind::Password => "a password field",
            SecretKind::Code => "a one-time code field",
            SecretKind::CardCode => "a PIN or card security code field",
        }
    }
}

/// Why a search by scrolling stopped without finding its target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ScrollEnd {
    /// The list moved, then stopped moving: its end.
    Ended,
    /// The list never moved.
    Stuck,
    /// The scroll limit came first.
    Limit,
}

/// `45s`, or minutes rounded to the nearest from one minute on.
pub fn span(secs: u64) -> String {
    if secs < 60 {
        format!("{secs}s")
    } else {
        format!("{}m", (secs + 30) / 60)
    }
}

fn not_as_expected(what: &str, shows: Option<&str>, expected: &str) -> String {
    let expected = crate::render::quote(expected);
    match shows {
        Some(shows) => format!(
            "{what} shows {}, not {expected}",
            crate::render::quote(shows)
        ),
        None => format!("{what} shows no value to compare with {expected}"),
    }
}

fn stale_message(r: Ref, unseen: bool) -> String {
    if unseen {
        format!("@{r} belongs to an earlier screen or another session")
    } else {
        format!("@{r} is no longer on screen")
    }
}

fn covered(behind_keyboard: bool, by: Option<&str>) -> String {
    match (behind_keyboard, by) {
        (true, _) => "under the keyboard".into(),
        (false, Some(name)) => format!("under the {name}"),
        (false, None) => "off screen".into(),
    }
}

fn not_reached(query: &str, scrolls: u32, end: ScrollEnd, last: Option<&str>) -> String {
    match end {
        ScrollEnd::Ended => {
            let at = last.map_or_else(String::new, |l| format!(" at \"{l}\""));
            format!(
                "scrolled {} and the list ended{at}; \"{query}\" is not in it",
                plural(scrolls.into(), "time")
            )
        }
        ScrollEnd::Stuck => {
            format!(
                "the list did not move after {}; \"{query}\" not found",
                plural(scrolls.into(), "scroll")
            )
        }
        ScrollEnd::Limit => format!(
            "scrolled {} and \"{query}\" is still not on screen",
            plural(scrolls.into(), "time")
        ),
    }
}

/// The operations a session can ask a device for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Op {
    Tree,
    Screenshot,
    Gesture,
    Key,
    Button,
    OpenUrl,
    Text,
    Clipboard,
    Apps,
    Launch,
    Foreground,
    Ocr,
    App,
    Shell,
    Display,
    Setting,
    Logs,
    Record,
    Page,
    Sight,
    Network,
    Notifications,
    Files,
    Teach,
    Demo,
    Sensor,
    Perf,
    Storage,
    Drain,
    Routes,
    Env,
}

impl Op {
    pub fn name(self) -> &'static str {
        match self {
            Op::Tree => "tree",
            Op::Screenshot => "screenshot",
            Op::Gesture => "gesture",
            Op::Key => "key",
            Op::Button => "button",
            Op::OpenUrl => "open_url",
            Op::Text => "text",
            Op::Clipboard => "clipboard",
            Op::Apps => "apps",
            Op::Launch => "launch",
            Op::Foreground => "foreground",
            Op::Ocr => "ocr",
            Op::App => "app",
            Op::Shell => "shell",
            Op::Display => "display",
            Op::Setting => "setting",
            Op::Logs => "logs",
            Op::Record => "record",
            Op::Page => "page",
            Op::Sight => "source",
            Op::Network => "network",
            Op::Notifications => "notifications",
            Op::Files => "files",
            Op::Teach => "teach",
            Op::Demo => "demo",
            Op::Sensor => "sensor",
            Op::Perf => "perf",
            Op::Storage => "storage",
            Op::Drain => "drain",
            Op::Routes => "routes",
            Op::Env => "env",
        }
    }
}

/// Something only a person can do (architecture 4.7).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum UserAction {
    UnlockDevice,
    AcceptUsbDebugging,
    EnableUsbDebugging,
    AllowXiaomiInjection,
    TrustComputer,
    EnableDeveloperMode,
    MountDeveloperImage,
    SetSigningTeam,
    /// This Mac holds an Apple Development certificate that macOS will not sign with; `reason` is the word
    /// `security find-identity` gives, such as `CSSMERR_TP_NOT_TRUSTED`.
    FixSigningCertificate {
        reason: String,
    },
    ChooseSigningTeam {
        teams: Vec<String>,
    },
    RegisterDevice,
    InstallRunner,
    PairForWifi,
    ApproveSystemPrompt {
        text: String,
    },
    EnableUiAutomation,
}

impl UserAction {
    pub fn message(&self) -> String {
        match self {
            UserAction::UnlockDevice => {
                "The device is locked. Unlock it by hand; phonedriver never enters passcodes.".into()
            }
            UserAction::AcceptUsbDebugging => {
                "The device is asking whether to allow USB debugging from this computer.".into()
            }
            UserAction::EnableUsbDebugging => "USB debugging is off on the device.".into(),
            UserAction::AllowXiaomiInjection => {
                "This Xiaomi device blocks input from USB debugging until a second setting is on."
                    .into()
            }
            UserAction::TrustComputer => "The device does not trust this computer yet.".into(),
            UserAction::EnableDeveloperMode => "Developer Mode is off on the device.".into(),
            UserAction::MountDeveloperImage => {
                "The Developer Disk Image is not mounted on the device.".into()
            }
            UserAction::SetSigningTeam => {
                "Running on an iPhone or iPad needs an Apple developer team to sign the runner. This Mac has no valid Apple Development certificate, and PHONEDRIVER_TEAM is not set."
                    .into()
            }
            UserAction::FixSigningCertificate { reason } => {
                format!(
                    "This Mac has an Apple Development certificate, but macOS will not sign with it ({reason})."
                )
            }
            UserAction::ChooseSigningTeam { teams } => {
                format!(
                    "This Mac has Apple Development certificates for several teams ({}), and phonedriver does not choose between them.",
                    teams.join(", ")
                )
            }
            UserAction::RegisterDevice => {
                "This iPhone or iPad is not registered with the Apple developer team that signs the runner, so the runner cannot be installed on it."
                    .into()
            }
            UserAction::InstallRunner => {
                "The PhonedriverRunner app is not installed on the device. Without Xcode, phonedriver cannot build and sign it, so it starts the copy you install."
                    .into()
            }
            UserAction::PairForWifi => {
                "This computer has no Wi-Fi pairing with the device, or one made before phonedriver 0.1.7, which cannot check that the device on the network is the one it paired with. Without Xcode, phonedriver reaches a device on Wi-Fi through a pairing it makes once over the cable."
                    .into()
            }
            UserAction::ApproveSystemPrompt { text } => {
                format!("The device shows a prompt only a person may answer: \"{text}\".")
            }
            UserAction::EnableUiAutomation => {
                "The runner started on the device and did not answer. After each restart, iOS asks for the device's passcode once (\"Enable UI Automation\") before XCTest may drive it; phonedriver never enters passcodes.".into()
            }
        }
    }

    pub fn hint(&self) -> String {
        match self {
            UserAction::UnlockDevice => "Unlock the device, then retry the command.",
            UserAction::AcceptUsbDebugging => "Tap Allow on the device's USB debugging prompt.",
            UserAction::EnableUsbDebugging => {
                "Turn on Settings > Developer options > USB debugging on the device."
            }
            UserAction::AllowXiaomiInjection => {
                "Turn on Settings > Developer options > USB debugging (Security settings)."
            }
            UserAction::TrustComputer => "Unlock the device and tap Trust on its prompt.",
            UserAction::EnableDeveloperMode => {
                "Turn on Settings > Privacy & Security > Developer Mode, then restart the device."
            }
            UserAction::MountDeveloperImage => "Run `phonedriver ios setup` to mount the image.",
            UserAction::SetSigningTeam => {
                "Open Xcode > Settings > Accounts, sign in with your Apple Account, then choose Manage Certificates and add an Apple Development certificate. phonedriver reads the team from it. To name a team yourself, set PHONEDRIVER_TEAM to its ID (ten letters and digits, under Membership details on developer.apple.com/account), export it in the shell that starts the daemon and run `phonedriver daemon stop` if one is already running. `phonedriver ios setup` checks all of this."
            }
            UserAction::FixSigningCertificate { reason } if reason == "CSSMERR_TP_NOT_TRUSTED" => {
                "Download \"Worldwide Developer Relations - G3\" from https://www.apple.com/certificateauthority/ and open it to add it to the keychain: macOS cannot follow the certificate back to Apple, most often because that intermediate certificate is missing. Then run `phonedriver ios setup`."
            }
            UserAction::FixSigningCertificate { .. } => {
                "Open Xcode > Settings > Accounts, choose Manage Certificates and add a new Apple Development certificate, then run `phonedriver ios setup`."
            }
            UserAction::ChooseSigningTeam { .. } => {
                "Set PHONEDRIVER_TEAM to the team that should sign the runner. Export it in the shell that starts the daemon and run `phonedriver daemon stop` if one is already running."
            }
            UserAction::RegisterDevice => {
                "Run `phonedriver ios register` with the device connected and unlocked. It adds the device to your Apple developer account, then retry the command."
            }
            UserAction::InstallRunner => {
                "Run `phonedriver ios setup`: it says where PhonedriverRunner.ipa is. Install that on the device with Sideloadly, signed with your Apple ID, turn on Developer Mode if the device asks, then retry."
            }
            UserAction::PairForWifi => {
                "Connect the device with the cable, unlock it and run `phonedriver wifi on`. Then unplug it and retry."
            }
            UserAction::ApproveSystemPrompt { .. } => {
                "Answer the prompt on the device, then retry."
            }
            UserAction::EnableUiAutomation => {
                "Ask the device's owner to enter its passcode on the \"Enable UI Automation\" prompt, then retry the command. If the prompt is gone, retry and watch the device for it."
            }
        }
        .into()
    }
}

/// A system window over part of the app: whose it is, whether it is a call's, and whether it lies at the top.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Banner {
    pub who: String,
    pub call: bool,
    pub top: bool,
}

/// Every failure an agent can see, each written to be acted on.
#[derive(Debug, Clone, PartialEq, thiserror::Error, Serialize)]
#[serde(tag = "code_name", rename_all = "snake_case")]
pub enum Error {
    #[error("{}", no_device(requested.as_deref(), connected, unasked, off))]
    NoDevice {
        /// The id passed with `--device` or `PHONEDRIVER_DEVICE` that matches no connected device.
        requested: Option<String>,
        connected: Vec<DeviceSummary>,
        /// Why a place the device could be (adb, the simulators) gave no list, so the device may be there.
        #[serde(skip_serializing_if = "Vec::is_empty")]
        unasked: Vec<String>,
        /// With nothing connected, the devices that are off and that `boot` can start.
        #[serde(skip_serializing_if = "Vec::is_empty")]
        off: Vec<DeviceSummary>,
    },
    #[error("{} devices are connected; pick one", connected.len())]
    AmbiguousDevice { connected: Vec<DeviceSummary> },
    #[error("device {id} disconnected")]
    DeviceGone { id: DeviceId },
    /// The daemon failed partway through a call on this device; the next call connects it again.
    #[error("phonedriver failed partway through the call on {id}")]
    Crashed { id: DeviceId },
    #[error("{}", not_as_expected(what, shows.as_deref(), expected))]
    NotAsExpected {
        /// What was checked, as the reply names it: `"Total"`, `@e9`.
        what: String,
        shows: Option<String>,
        expected: String,
    },
    #[error("device {id} is leased by session {held_by}")]
    DeviceBusy {
        id: DeviceId,
        held_by: SessionName,
        /// Seconds since the holder last called.
        idle_s: u64,
        /// Seconds until the lease lapses without another call.
        expires_s: u64,
    },
    #[error("device {id} is driven by another phonedriver daemon (pid {pid} on {host})")]
    DeviceDriven {
        id: DeviceId,
        pid: u32,
        host: String,
    },
    #[error("{}", action.message())]
    NeedsUser { action: UserAction },
    #[error("{}", stale_message(*r#ref, *unseen))]
    StaleRef {
        #[serde(rename = "ref")]
        r#ref: Ref,
        closest: Option<ElementLine>,
        /// This session has not been shown the ref: it comes from another session or an older daemon.
        unseen: bool,
        /// The screen as it is now, against the one the session last saw, when the reply carries it (issue #37):
        /// empty when nothing differs.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        screen: Option<Box<str>>,
    },
    #[error("{}", not_found(query, covered.as_deref()))]
    NotFound {
        /// Boxed slices here and in `similar` for the same limit as `looked`.
        query: Box<str>,
        similar: Box<[ElementLine]>,
        /// Ways the screen can still scroll, as `scroll` arguments: `down`, `right --within @e1`.
        #[serde(default)]
        scrolls: Vec<String>,
        /// What a `tap` scrolled, and scrolled back, while it looked for the text: `down 6 times`, `right to the
        /// end` (decision D140). `scrolls` then holds the ways that go further than it looked. A boxed slice, since
        /// with a `Vec` here and `stayed` an `Error` is 128 bytes, where clippy's `result_large_err` begins.
        #[serde(default, skip_serializing_if = "<[String]>::is_empty")]
        looked: Box<[String]>,
        /// The look could not tell how far it had scrolled, so the screen is where it stopped.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        stayed: bool,
        /// Something on the screen scrolls up. A `tap` does not look there, since a drag that reaches the top pulls
        /// to refresh (decision D140); the hint names the `scroll` that does.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        above: bool,
        /// A dialog is in front, so nothing behind it can be tapped until it is answered.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        dialog: bool,
        /// A system window lies over part of the app, so what was looked for may be under it (decision D568). Boxed
        /// for the same limit as `looked`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        covered: Option<Box<Banner>>,
        /// A text field whose typed value is what was looked for, as its line: a text target names an element, not
        /// what is typed in it (decision D943). Never a password field. Boxed for the same limit as `looked`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        held: Option<Box<str>>,
        /// As `StaleRef::screen`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        screen: Option<Box<str>>,
    },
    #[error("unknown key \"{key}\"")]
    UnknownKey { key: String, valid: Vec<String> },
    #[error("{}", needs_approval(label, app.as_deref(), *category, details))]
    NeedsApproval {
        label: String,
        category: Category,
        app: Option<String>,
        /// Visible text near the button that says what is being bought or done.
        details: Vec<String>,
    },
    #[error(
        "@{} is {}: plain text is not typed into it. The user's own password or code needs their word; a test value you make up needs no asking",
        r#ref,
        kind.what()
    )]
    SecretField {
        #[serde(rename = "ref")]
        r#ref: Ref,
        kind: SecretKind,
    },
    #[error("no app named \"{query}\"")]
    NoApp {
        query: String,
        /// Installed apps whose name shares a word with the query or is close to it, as `Name (id)`.
        similar: Vec<String>,
        /// Every installed app's name, when none is similar and the device has few.
        #[serde(skip_serializing_if = "Vec::is_empty")]
        installed: Vec<String>,
    },
    #[error("{} elements match \"{query}\"", matches.len())]
    Ambiguous {
        query: String,
        matches: Vec<ElementLine>,
    },
    #[error(
        "{}@{} is {}",
        if *hid_keyboard { "hid the keyboard, but " } else { "" },
        r#ref,
        covered(*behind_keyboard, covered_by.as_deref())
    )]
    OffScreen {
        #[serde(rename = "ref")]
        r#ref: Ref,
        scroll_hint: Direction,
        /// The element is on screen but the keyboard covers it.
        behind_keyboard: bool,
        /// The element is on screen but this one (a floating `Toolbar`) covers its center.
        covered_by: Option<String>,
        /// Where a tap sent as a point reaches it, when no scroll can bring it out of what covers it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tap_at: Option<Point>,
        /// The call hid the keyboard to reach the element before it refused, so the screen has changed
        /// (decision D942).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        hid_keyboard: bool,
    },
    #[error("@{} is disabled", r#ref)]
    Disabled {
        #[serde(rename = "ref")]
        r#ref: Ref,
    },
    #[error("{}", unsupported(op, reason))]
    Unsupported { op: Op, reason: &'static str },
    #[error("the screen was still changing after {waited_ms} ms")]
    NotSettled {
        waited_ms: u32,
        still_changing: Rect,
    },
    #[error("timed out after {waited_ms} ms waiting for {condition}")]
    Timeout { waited_ms: u32, condition: String },
    #[error("no text field has focus and no keyboard is shown, so nothing was typed")]
    NotFocused {
        /// The text fields on screen, as lines.
        fields: Vec<ElementLine>,
    },
    #[error("{x},{y} is outside the screen, which is {w}x{h} points")]
    PointOffScreen { x: f32, y: f32, w: f32, h: f32 },
    #[error("{}", not_reached(query, *scrolls, *end, last.as_deref()))]
    NotReached {
        query: String,
        scrolls: u32,
        end: ScrollEnd,
        /// The label of the last row in the scroll direction, when the list ended.
        last: Option<String>,
    },
    #[error("another UiAutomation client ({holder}) owns the accessibility bridge")]
    AutomationConflict { holder: String },
    #[error("connection error: {detail}")]
    Transport { detail: String },
    /// The connection to the device dropped during an input that is not sent again, so it may or may not have landed;
    /// `detail` is the whole message (decisions D740, D741).
    #[error("{detail}")]
    Interrupted { detail: String },
    /// The device answered and did not do what was asked; `detail` is the whole message.
    #[error("{detail}")]
    Refused { detail: String },
    /// A `tap` with `select` opened something it could not set, or the picker read back another value. The picker
    /// was not confirmed (decision D122).
    #[error("{detail}")]
    NotPicked {
        detail: String,
        /// Wheels with no button to confirm them show other values than when the picker opened, so the values are
        /// already taken (decision D969).
        #[serde(default)]
        changed: bool,
        /// The screen as it was left.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        screen: Option<String>,
    },
    /// A field of a `set` read back as something other than what was asked, or is not one `set` can put in a state.
    /// The fields before it stay set (decision D147).
    #[error("{detail}")]
    NotSet { detail: String },
    /// A person took the device over on the `phonedriver live` page and handed it back since the session's last call,
    /// so the screen that call was made against is gone: it did nothing (decision D172).
    #[error("a person used the phone on the live page and handed it back; this call did nothing")]
    HandedBack {
        /// The whole screen as the person left it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        screen: Option<String>,
    },
    /// The person stopped the agent: Volume Down twice on the phone, or Stop on the live page (decision D238).
    /// Nothing reaches the device until they run `phonedriver resume`. `at` is the time on the clock where they did it.
    #[error("the person stopped the agent {}", stopped_where(*on, at))]
    UserStopped { on: StoppedOn, at: String },
    /// An `assert` did not hold (decision D380): `detail` says what the screen showed instead.
    #[error("assert failed: {detail}")]
    AssertFailed {
        detail: String,
        /// Which assertion: `text`, `no-text`, `value`, `screen`, `pixels`, `audit`, `net-clean`, `net-seen`.
        kind: String,
        expected: String,
        actual: String,
        /// How long it waited for the screen to meet it, in milliseconds.
        waited_ms: u64,
    },
}

/// Where the person stopped the agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StoppedOn {
    /// Volume Down pressed twice within 400 ms on the phone itself.
    Phone,
    /// The Stop button of the `phonedriver live` page.
    Page,
}

fn stopped_where(on: StoppedOn, at: &str) -> String {
    match on {
        StoppedOn::Phone => format!("on the phone (Volume Down twice, {at})"),
        StoppedOn::Page => format!("on the live page ({at})"),
    }
}

fn no_device(
    requested: Option<&str>,
    connected: &[DeviceSummary],
    unasked: &[String],
    off: &[DeviceSummary],
) -> String {
    let Some(requested) = requested else {
        return match off {
            [] => "no device is connected".into(),
            off => format!(
                "no device is connected; can be started: {}",
                can_be_started(off)
            ),
        };
    };
    if !off.is_empty() {
        return format!("device \"{requested}\" is off");
    }
    let unasked: String = unasked
        .iter()
        .map(|why| format!("; could not ask: {why}"))
        .collect();
    if connected.is_empty() {
        return format!("no device \"{requested}\"; none is connected{unasked}");
    }
    let list = connected
        .iter()
        .map(|d| format!("{} ({})", d.id, d.model))
        .collect::<Vec<_>>()
        .join(", ");
    let lane = match requested.contains('+') && crate::device::lane_of(requested).1.is_none() {
        true => "; a lane name is 1 to 8 lowercase letters or digits",
        false => "",
    };
    format!("no device \"{requested}\"{lane}; connected: {list}{unasked}")
}

/// The first six devices that are off, as `iPhone 17 (iOS 26.5)`, and how many more there are.
pub fn can_be_started(off: &[DeviceSummary]) -> String {
    let shown = off
        .iter()
        .take(6)
        .map(|d| format!("{} ({})", d.model, d.os))
        .collect::<Vec<_>>()
        .join(", ");
    match off.len().saturating_sub(6) {
        0 => shown,
        more => format!("{shown} and {more} more"),
    }
}

/// `#share` is both an id and a text (decision D244), so a miss names both readings (D259).
fn unsupported(op: &Op, reason: &str) -> String {
    if reason.starts_with("this screen kept the keyboard") {
        return format!("press hide-keyboard did not close the keyboard: {reason}");
    }
    format!("{} is not supported on this device: {reason}", op.name())
}

/// The hint's sentence that sends the reader to read the screen; a reply that shows it says so instead (D1192).
pub const SNAPSHOT_TO_SEE: &str = "Run `phonedriver snapshot` to see what is on screen.";

fn above_hint(query: &str, above: &bool) -> String {
    match above {
        false => String::new(),
        true => format!(
            " It may be above: `phonedriver scroll up --until {}` looks there.",
            crate::render::quote(query)
        ),
    }
}

fn not_found(query: &str, covered: Option<&Banner>) -> String {
    let said = match query
        .strip_prefix('#')
        .filter(|id| !id.is_empty() && !id.contains(char::is_whitespace))
    {
        Some(id) => format!("no element has the id \"{id}\", and no text \"{query}\" is on screen"),
        None => format!("no element matches \"{query}\""),
    };
    let Some(b) = covered else {
        return said;
    };
    let noun = if b.top { "banner" } else { "window" };
    let thing = if b.call {
        "an incoming call's banner".to_string()
    } else if b.who.starts_with("the ") {
        format!("{}'s {noun}", b.who)
    } else {
        format!("a {} {noun}", b.who)
    };
    let place = if b.top {
        "the top of the screen"
    } else {
        "part of the screen"
    };
    format!("{said}; {thing} covers {place}, so the element may be under it: wait or dismiss it")
}

/// The refusal's message: what the tap is, and the screen text that says what it commits.
pub fn needs_approval(
    label: &str,
    app: Option<&str>,
    category: Category,
    details: &[String],
) -> String {
    let what = category.what();
    let mut text = match app {
        Some(app) => format!("\"{label}\" in {app} {what}: it needs the human's approval"),
        None => format!("\"{label}\" {what}: it needs the human's approval"),
    };
    if !details.is_empty() {
        text.push_str("\nOn screen:");
        for d in details {
            text.push_str("\n  ");
            text.push_str(d);
        }
    }
    text
}

/// Ends a `Refused` detail when some of the asked writes were made before the refusal; the writes follow it.
pub const ALREADY_SET: &str = "; already set: ";

/// Inside a `Refused` from a touch that was aimed at one app and would have landed on another (decision D362).
pub const TOOK_THE_SCREEN: &str = " took the screen (";

/// Inside a `Refused` from a call Android's declaration of an unanswering app ended or kept from running (D682).
pub const STOPPED_ANSWERING: &str = "stopped answering";

/// Starts a `Refused` from `demo off` that ran and left values not as they were (decision D315).
pub const NOT_PUT_BACK: &str = "demo off could not put back: ";
/// How a refusal starts when an install never reached the device's installer.
pub const INSTALL_NOT_BEGUN: &str = "nothing was installed: the install did not begin";
/// How a refusal starts when the connection dropped while the device was installing and nothing shows it landed.
pub const INSTALL_DROPPED: &str = "the connection to the device dropped during the install";

fn ids(devices: &[DeviceSummary]) -> String {
    devices
        .iter()
        .map(|d| d.id.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

impl Error {
    /// JSON-RPC error code (`docs/protocol.md` section 1).
    pub fn rpc_code(&self) -> i32 {
        match self {
            Error::NoDevice { .. } => -32001,
            Error::AmbiguousDevice { .. } => -32002,
            Error::DeviceGone { .. } => -32003,
            Error::DeviceBusy { .. } => -32004,
            Error::DeviceDriven { .. } => -32021,
            Error::NeedsUser { .. } => -32005,
            Error::StaleRef { .. } => -32006,
            Error::NotFound { .. } => -32007,
            Error::Ambiguous { .. } => -32008,
            Error::OffScreen { .. } => -32009,
            Error::Disabled { .. } => -32022,
            Error::Unsupported { .. } => -32011,
            Error::NotSettled { .. } => -32012,
            Error::Timeout { .. } => -32013,
            Error::AutomationConflict { .. } => -32014,
            Error::Transport { .. } => -32015,
            Error::NotReached { .. } => -32016,
            Error::NoApp { .. } => -32017,
            Error::UnknownKey { .. } => -32018,
            Error::NeedsApproval { .. } => -32019,
            Error::SecretField { .. } => -32020,
            Error::NotFocused { .. } => -32023,
            Error::PointOffScreen { .. } => -32024,
            Error::Refused { .. } => -32025,
            Error::Interrupted { .. } => -32033,
            Error::Crashed { .. } => -32026,
            Error::NotAsExpected { .. } => -32027,
            Error::NotPicked { .. } => -32028,
            Error::NotSet { .. } => -32029,
            Error::HandedBack { .. } => -32030,
            Error::UserStopped { .. } => -32031,
            Error::AssertFailed { .. } => -32032,
        }
    }

    /// The next thing to do, starting with a verb.
    pub fn hint(&self) -> String {
        match self {
            Error::NotFound {
                covered: Some(_), ..
            } => "Run the same command again once it is gone. `phonedriver snapshot` shows what is over the app.".into(),
            Error::NotFound { dialog: true, .. } => format!(
                "A dialog is in front: what is behind it cannot be tapped until it is answered. {}",
                self.hint_of()
            ),
            Error::NotFound {
                held: Some(line),
                similar,
                looked,
                ..
            } => {
                let field = line.split(' ').next().unwrap_or_default();
                let held = format!(
                    "A field holds that text: {line}. A text target names an element, not what is typed in it: use its ref, e.g. `type --into {field}`."
                );
                if similar.is_empty() && looked.is_empty() {
                    held
                } else {
                    format!("{held} {}", self.hint_of())
                }
            }
            _ => self.hint_of(),
        }
    }

    fn hint_of(&self) -> String {
        match self {
            Error::NoDevice {
                requested: Some(requested),
                off,
                ..
            } if !off.is_empty() => format!(
                "Start it with `phonedriver boot {requested}`, then run the command again."
            ),
            Error::NoDevice { off, .. } if !off.is_empty() => {
                "Start one with `phonedriver boot <name>`.".into()
            }
            Error::NoDevice { unasked, .. } if !unasked.is_empty() => {
                "Run `phonedriver doctor`: the device may be where the list could not be read (adb not running, a dropped tunnel).".into()
            }
            Error::NoDevice {
                requested: Some(_),
                connected,
                ..
            } if !connected.is_empty() => format!(
                "Pass `--device <id>` (or set PHONEDRIVER_DEVICE) to one of: {}.",
                ids(connected)
            ),
            Error::NoDevice { .. } => {
                "Connect a device or start an emulator; `phonedriver doctor` says what is missing (adb, USB debugging, a dropped tunnel).".into()
            }
            Error::AmbiguousDevice { connected } => {
                let named: Vec<String> = connected
                    .iter()
                    .map(|d| format!("{} ({})", d.id, d.model))
                    .collect();
                format!("Pass `--device <id>` with one of: {}.", named.join(", "))
            }
            Error::DeviceGone { id } if id.to_string().starts_with("sim:") => format!(
                "The Simulator was shut down or is restarting: `phonedriver boot {id}` starts it, then run the command again. A call that was running when it went down may have acted: `phonedriver snapshot` shows the screen."
            ),
            Error::DeviceGone { .. } => {
                "Reconnect the device, then run `phonedriver devices`. A call that was running when it went down may have acted: `phonedriver snapshot` shows the screen.".into()
            }
            Error::NotAsExpected { .. } => "The check did not hold, so no step after it ran.".into(),
            Error::HandedBack { .. } => "Use the screen below: it is the phone as the person left it.".into(),
            Error::AssertFailed { .. } => "Run `phonedriver snapshot` to see what the screen shows now; the assertion did not hold, nothing was touched and no step after it ran.".into(),
            Error::UserStopped { .. } => "Stop and tell your user; once they say go on, run `phonedriver resume`. Nothing was sent after the stop.".into(),
            Error::NotSet { .. } => "Check the screen below: the fields before this one stay set and the ones after it were not tried. Run `set` again for the rest; a field already as asked is left alone.".into(),
            Error::NotPicked { changed: true, .. } => "These wheels keep each value as it is turned: set them by hand on the screen below, back to what they showed if the change is not wanted.".into(),
            Error::NotPicked { screen: Some(_), .. } => "Set it by hand on the screen below, or close what the tap opened: nothing was confirmed.".into(),
            Error::NotPicked { .. } => "Run `phonedriver snapshot`, then set it by hand or cancel it: nothing was confirmed.".into(),
            Error::Crashed { .. } => "Run `phonedriver snapshot` before you repeat the call: it stopped partway and may have acted. The device connects again on the next call; daemon.log has the failure.".into(),
            Error::DeviceBusy {
                id,
                held_by,
                idle_s,
                expires_s,
            } => {
                let wait = format!(
                    "Wait for session {held_by} to release it (idle {}, lease expires in {}), or use another device",
                    span(*idle_s),
                    span(*expires_s)
                );
                match held_by.as_str() {
                    agent if agent.starts_with("mcp-") => {
                        let released = format!(
                            "{wait}. Its agent releases it with the `devices` tool and `release: true`"
                        );
                        match id.strip_prefix("android:").map(|_| crate::device::lane_of(id)) {
                            Some((device, lane)) => {
                                let other = if lane == Some("b") { "c" } else { "b" };
                                format!("{released}; `--device {device}+{other}` is a screen of your own beside it (Android 13 or later).")
                            }
                            None => format!("{released}."),
                        }
                    }
                    "default" => format!("{wait}, or ask the user to run `phonedriver release`."),
                    cli => format!(
                        "{wait}, or ask the user to run `PHONEDRIVER_SESSION={cli} phonedriver release`."
                    ),
                }
            }
            Error::DeviceDriven { pid, host, .. } => format!(
                "Stop that daemon (`kill {pid}` on {host}) or use another device, then retry."
            ),
            Error::NeedsUser { action } => action.hint(),
            Error::StaleRef { unseen: true, .. } => {
                "Run `phonedriver snapshot` to read the screen, then use its refs; refs are per session.".into()
            }
            Error::StaleRef {
                closest,
                screen: Some(screen),
                ..
            } => {
                let from = if screen.is_empty() {
                    "The screen is as you last saw it: use a ref from it"
                } else {
                    "Use a ref from the screen below"
                };
                match closest {
                    Some(line) => format!("{from}; closest now: {line}"),
                    None => format!("{from}."),
                }
            }
            Error::StaleRef { closest, .. } => match closest {
                Some(line) => {
                    format!("Run `phonedriver snapshot` for fresh refs; closest now: {line}")
                }
                None => "Run `phonedriver snapshot` for fresh refs.".into(),
            },
            Error::NotFound {
                query,
                similar,
                scrolls,
                looked,
                stayed,
                above,
                ..
            } if !looked.is_empty() => {
                let next = if !similar.is_empty() {
                    format!(" Use one of these instead: {}", similar.join("; "))
                } else if !scrolls.is_empty() {
                    let ways: Vec<String> = scrolls
                        .iter()
                        .map(|way| format!("`phonedriver scroll {way} --until {}`", crate::render::quote(query)))
                        .collect();
                    format!(" {} looks further.", ways.join(" or "))
                } else {
                    String::new()
                };
                let back = if *stayed {
                    " without finding it. The screen is where that left it."
                } else {
                    " and back without finding it."
                };
                let (off, scrolled): (Vec<&str>, Vec<&str>) = looked
                    .iter()
                    .map(String::as_str)
                    .partition(|l| l.starts_with("not "));
                let mut said = match scrolled.as_slice() {
                    [] => String::new(),
                    s => format!("Scrolled {}{back}", s.join(" and ")),
                };
                for o in off {
                    said = format!("{said} Did not drag {}.", &o[4..]);
                }
                format!("{}{next}{}", said.trim_start(), above_hint(query, above))
            }
            Error::NotFound { similar, .. } if !similar.is_empty() => {
                format!("Use one of these instead: {}", similar.join("; "))
            }
            Error::NotFound {
                query,
                scrolls,
                screen,
                above,
                ..
            } if !scrolls.is_empty() => {
                let ways: Vec<String> = scrolls
                    .iter()
                    .map(|way| format!("`phonedriver scroll {way} --until {}`", crate::render::quote(query)))
                    .collect();
                format!(
                    "It may be off screen: {} drags until it shows.{}{}",
                    ways.join(" or "),
                    above_hint(query, above),
                    if screen.is_some() {
                        ""
                    } else {
                        " Or run `phonedriver snapshot` to see what is on screen."
                    }
                )
            }
            Error::NotFound {
                query,
                screen: Some(screen),
                above,
                ..
            } if screen.is_empty() => format!(
                "The screen is as you last saw it, and nothing on it matches.{}",
                above_hint(query, above)
            ),
            Error::NotFound {
                screen: Some(_), ..
            } => "Use what the screen below shows.".into(),
            Error::NotFound { query, above, .. } => format!(
                "{SNAPSHOT_TO_SEE}{}",
                above_hint(query, above)
            ),
            Error::UnknownKey { valid, .. } => {
                format!("Use one of these keys: {}.", valid.join("; "))
            }
            Error::SecretField { .. } => "Use `--secret` (stdin or PHONEDRIVER_SECRET) on a `type` of its own.".into(),
            Error::NeedsApproval { .. } => "Ask the user in chat whether to do it; run the same command again with `--autonomous` only when they say yes or have granted full autonomy.".into(),
            Error::NoApp { similar, .. } if !similar.is_empty() => {
                format!("Use one of these installed apps: {}.", similar.join("; "))
            }
            Error::NoApp { installed, .. } if !installed.is_empty() => format!(
                "Use one of the installed apps if one does the job: {}.",
                installed.join(", ")
            ),
            Error::NoApp { .. } => "Use `phonedriver apps` to list the installed apps.".into(),
            Error::NotFocused { fields } if !fields.is_empty() => format!(
                "Pass `--into` with the field to type into: {}.",
                fields.join("; ")
            ),
            Error::NotFocused { .. } => "Tap the field first, or pass `--into` with its text.".into(),
            Error::PointOffScreen { w, h, .. } => format!(
                "Use points, not pixels: an `x,y` inside 0,0 to {w},{h}, or a ref from `phonedriver snapshot`."
            ),
            Error::Ambiguous { matches, .. } if matches.iter().all(|m| m.starts_with('@')) => {
                format!("Use a ref instead: {}", matches.join("; "))
            }
            Error::Ambiguous { matches, .. } => {
                format!(
                    "Use text that only one of these has: {}.",
                    matches.join("; ")
                )
            }
            Error::OffScreen {
                behind_keyboard: true,
                scroll_hint,
                ..
            } => format!(
                "Hide the keyboard with `phonedriver press hide-keyboard`, or `phonedriver scroll {}` to bring the element above it.",
                scroll_hint.name()
            ),
            Error::OffScreen {
                tap_at: Some(at), ..
            } => format!(
                "Tap its point instead: `phonedriver tap {},{}`. The strip along the side of the screen runs its whole height, so no scroll moves it out.",
                at.x.round(),
                at.y.round()
            ),
            Error::OffScreen {
                scroll_hint,
                covered_by: Some(name),
                ..
            } => format!(
                "Scroll first: `phonedriver scroll {}` moves the element out from under the {name}; where nothing scrolls, it stays covered until that goes.",
                scroll_hint.name()
            ),
            Error::Disabled { .. } => "Run `phonedriver snapshot` to see what the app wants first (a required field, a selection, a permission); it greys this out until then. Tap its `x,y` only if you are sure.".into(),
            Error::OffScreen { scroll_hint, .. } => {
                format!("Scroll first: `phonedriver scroll {}`.", scroll_hint.name())
            }
            Error::Unsupported { op: Op::Text, .. } => {
                "Use `--mode paste` or `--mode keys`; `set` works only where the device can set field values.".into()
            }
            Error::Unsupported { op: Op::Key, .. } => {
                "Use `phonedriver press enter` or tap the field's Done button to end editing.".into()
            }
            Error::Unsupported { op: Op::Display, .. } => {
                "Leave out `--display hidden` (and unset `PHONEDRIVER_DISPLAY`) to work on the phone's own screen.".into()
            }
            Error::Unsupported {
                op: Op::OpenUrl, ..
            } => "Use a link an installed app opens, such as `https:`, or `phonedriver launch` an app by name.".into(),
            Error::Unsupported { op: Op::Page, .. } => {
                "`phonedriver snapshot` lists a web view's text as the app draws it, and `phonedriver find` and `scroll --until` look further down it.".into()
            }
            Error::Unsupported { op: Op::Ocr, .. } => {
                "Use `phonedriver screenshot` to look at the screen instead.".into()
            }
            Error::Unsupported { op: Op::Record, .. } => {
                "Use `phonedriver screenshot` for a still of the screen, or record on a device that can (`phonedriver devices` lists them).".into()
            }
            Error::Unsupported { op: Op::Demo, .. } => {
                "Use an iOS Simulator or a newer Android to dress a status bar; nothing was changed on this one.".into()
            }
            Error::Unsupported { .. } => {
                "Run `phonedriver doctor` to see what this device supports.".into()
            }
            Error::NotSettled { .. } => {
                "Run `phonedriver snapshot --no-settle` to see the screen as it is.".into()
            }
            Error::Timeout { condition, .. } if condition.starts_with("a new notification") => {
                "Increase `--timeout`, or run `phonedriver notifications` to list the ones that are up.".into()
            }
            Error::Timeout { condition, .. } if condition.starts_with("a person to finish: ") => {
                let asked = condition["a person to finish: ".len()..]
                    .rsplit_once(" (")
                    .map_or(condition.as_str(), |(asked, _)| asked);
                format!(
                    "The person did not finish ({asked}). Run `phonedriver snapshot` to see where they stopped, then `wait human` again with a longer `--timeout`."
                )
            }
            Error::Timeout { .. } => {
                "Increase `--timeout`, or run `phonedriver snapshot` to check the screen.".into()
            }
            Error::NotReached {
                end: ScrollEnd::Ended,
                ..
            } => "Scroll the other way if it may be earlier in the list, or run `phonedriver snapshot` to see where the list ended.".into(),
            Error::NotReached {
                end: ScrollEnd::Stuck,
                ..
            } => "Use `--within <list ref>` to name the list that should scroll, or run `phonedriver snapshot`.".into(),
            Error::NotReached {
                end: ScrollEnd::Limit,
                ..
            } => "Increase `--max` to keep scrolling, or run `phonedriver snapshot` to see where the list is.".into(),
            Error::AutomationConflict { holder } => {
                format!("Stop {holder}, then retry the command.")
            }
            Error::Transport { .. } => "Run `phonedriver doctor` to check the connection.".into(),
            Error::Refused { detail } if detail.starts_with("an incoming call") && detail.contains(TOOK_THE_SCREEN) => "The person answers or declines the call on the phone; then run the same command again.".into(),
            Error::Refused { detail } if detail.starts_with(crate::device::AIM_CHANGED) => "`snapshot` shows what is over the app; once it is gone, run the same command again.".into(),
            Error::Refused { detail } if detail.contains(STOPPED_ANSWERING) => "`snapshot` shows what is in front now; if Android put its \"isn't responding\" dialog up, its buttons close the app or wait for it.".into(),
            Error::Refused { detail } if detail.contains(TOOK_THE_SCREEN) => "`snapshot` shows what is in front; once the app you meant is there again, run the same command again.".into(),
            Error::Refused { detail } if detail.starts_with("focus moved to ") => "Run `phonedriver snapshot` to see what is in front; `phonedriver launch` the app you meant, then run the same command again.".into(),
            Error::Refused { detail } if detail.starts_with("the screen turned off") || detail.starts_with("the screen locked") => "Wake the screen (a PIN lock needs the person), then run the same command again.".into(),
            Error::Refused { detail } if detail.contains(ALREADY_SET) => "Check what the message names before you run the command again: the writes it lists as already set were made, the rest were not.".into(),
            Error::Refused { detail } if detail.starts_with("the emulator console asks for a token") => "phonedriver reads the token from `.emulator_console_auth_token` in its home folder (`HOME`, or `USERPROFILE` on Windows). Copy that file from the home folder of the account that started the emulator, or run phonedriver with `HOME` set to that folder, then run the command again.".into(),
            Error::Refused { detail } if detail.starts_with(INSTALL_NOT_BEGUN) => "Fix what the message names (`phonedriver devices` lists the devices that are connected), then run the same command again.".into(),
            Error::Refused { detail } if detail.starts_with(INSTALL_DROPPED) => "Once `phonedriver devices` lists the device, `phonedriver apps` shows what is there; running the same command again is safe.".into(),
            Error::Refused { detail } if detail.starts_with(NOT_PUT_BACK) => "Run `phonedriver demo off` again: what was there before stays written down until each value is back.".into(),
            Error::Refused { detail } if detail.starts_with("no app on this device opens ") => "Use a link an installed app opens, such as `https:`, or `phonedriver launch` an app by name.".into(),
            Error::Refused { detail } if detail.starts_with("no device named") => "Run `phonedriver devices` to see the devices, and `phonedriver boot` for the ones that can be started.".into(),
            Error::Refused { detail } if detail.starts_with("no source line for") && detail.contains("this device gives no source lines") => "Nothing was changed, and asking again gives the same answer: a Flutter or React Native debug build and layout views on Android give lines of code, this device does not, and `snapshot` and `tap` work on this screen as they are.".into(),
            Error::Refused { detail } if detail.starts_with("no source line for") => "Nothing was changed: the message says what the app or the project needs, and `snapshot` and `tap` work on this screen as they are.".into(),
            Error::Refused { .. } => String::new(),
            Error::Interrupted { .. } => {
                "Check with the command the message names, `phonedriver snapshot` where it names none, and send only what did not land: running the whole call again can repeat what did."
                    .into()
            }
        }
    }

    /// The JSON-RPC `error` object: `{code, message, data: {code_name, hint, ...fields}}`.
    pub fn to_rpc(&self) -> Value {
        let mut data = serde_json::to_value(self).unwrap_or_else(|_| json!({}));
        if let Value::Object(map) = &mut data {
            let hint = self.hint();
            if !hint.is_empty() {
                map.insert("hint".into(), Value::String(hint));
            }
        }
        json!({ "code": self.rpc_code(), "message": self.to_string(), "data": data })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    #[test]
    fn a_password_field_refusal_tells_an_agent_that_a_made_up_test_value_needs_no_asking() {
        let e = Error::SecretField {
            r#ref: Ref(44),
            kind: SecretKind::Password,
        };
        let text = format!("{e} {}", e.hint());
        assert_eq!(text.matches("`--secret`").count(), 1, "{text}");
        assert!(!text.contains("MCP"), "{text}");
        assert!(
            text.chars().count() <= 260,
            "{}: {text}",
            text.chars().count()
        );
        assert!(
            text.contains("test value you make up needs no asking"),
            "{text}"
        );
        assert!(!text.starts_with("Ask"), "{text}");
    }

    #[test]
    fn a_cover_whose_name_has_its_own_article_is_said_without_a_second_one() {
        let said = |top| {
            not_found(
                "Send",
                Some(&Banner {
                    who: "the home screen".into(),
                    call: false,
                    top,
                }),
            )
        };
        assert!(said(false).contains("; the home screen's window covers part of the screen,"));
        assert!(said(true).contains("; the home screen's banner covers the top of the screen,"));
    }

    #[test]
    fn a_scroll_count_of_one_is_singular() {
        let not_reached = |scrolls, end| {
            Error::NotReached {
                query: "Row 640".into(),
                scrolls,
                end,
                last: None,
            }
            .to_string()
        };
        assert_eq!(
            not_reached(1, ScrollEnd::Stuck),
            "the list did not move after 1 scroll; \"Row 640\" not found"
        );
        assert_eq!(
            not_reached(1, ScrollEnd::Limit),
            "scrolled 1 time and \"Row 640\" is still not on screen"
        );
        assert!(not_reached(2, ScrollEnd::Stuck).contains("after 2 scrolls"));
    }
    use crate::element::Ref;
    use crate::geometry::Rect;

    #[test]
    fn several_devices_are_named_with_their_models() {
        let e = Error::AmbiguousDevice {
            connected: vec![
                summary(),
                DeviceSummary {
                    id: "ios:00008110".into(),
                    model: "iPhone 17".into(),
                    os: "iOS 26.5".into(),
                },
            ],
        };
        assert_eq!(
            e.hint(),
            "Pass `--device <id>` with one of: android:emulator-5554 (Pixel 9), ios:00008110 (iPhone 17)."
        );
    }

    fn summary() -> DeviceSummary {
        DeviceSummary {
            id: "android:emulator-5554".into(),
            model: "Pixel 9".into(),
            os: "Android 17".into(),
        }
    }

    fn all_user_actions() -> Vec<UserAction> {
        vec![
            UserAction::UnlockDevice,
            UserAction::AcceptUsbDebugging,
            UserAction::EnableUsbDebugging,
            UserAction::AllowXiaomiInjection,
            UserAction::TrustComputer,
            UserAction::EnableDeveloperMode,
            UserAction::MountDeveloperImage,
            UserAction::SetSigningTeam,
            UserAction::FixSigningCertificate {
                reason: "CSSMERR_TP_NOT_TRUSTED".into(),
            },
            UserAction::FixSigningCertificate {
                reason: "CSSMERR_TP_CERT_EXPIRED".into(),
            },
            UserAction::ChooseSigningTeam {
                teams: vec!["TEAMONE".into(), "TEAMTWO".into()],
            },
            UserAction::RegisterDevice,
            UserAction::InstallRunner,
            UserAction::PairForWifi,
            UserAction::EnableUiAutomation,
            UserAction::ApproveSystemPrompt {
                text: "Use Face ID?".into(),
            },
        ]
    }

    #[test]
    fn pairing_for_wifi_says_the_cable_is_needed_once() {
        let hint = UserAction::PairForWifi.hint();
        assert!(hint.contains("`phonedriver wifi on`"), "{hint}");
        assert!(hint.contains("cable"), "{hint}");
        assert!(UserAction::PairForWifi.message().contains("Wi-Fi"));
    }

    #[test]
    fn a_focus_that_moved_says_how_to_get_back() {
        let hint = Error::Refused {
            detail: "focus moved to com.android.mms; nothing was sent".into(),
        }
        .hint();
        assert!(
            hint.contains("`phonedriver snapshot`") && hint.contains("`phonedriver launch`"),
            "{hint}"
        );
    }

    #[test]
    fn a_lane_name_that_is_no_lane_name_is_told_what_one_is() {
        let said = |requested: &str| {
            Error::NoDevice {
                requested: Some(requested.into()),
                connected: vec![DeviceSummary {
                    id: "android:emulator-5554".into(),
                    model: "Pixel".into(),
                    os: String::new(),
                }],
                unasked: Vec::new(),
                off: Vec::new(),
            }
            .to_string()
        };
        assert!(
            said("android:emulator-5554+A")
                .contains("a lane name is 1 to 8 lowercase letters or digits"),
            "{}",
            said("android:emulator-5554+A")
        );
        assert!(!said("android:nothing").contains("lane"));
    }

    #[test]
    fn a_phone_an_mcp_server_holds_says_how_it_is_released_and_offers_a_lane() {
        let hint = Error::DeviceBusy {
            id: "android:emulator-5554".into(),
            held_by: "mcp-39180".into(),
            idle_s: 3,
            expires_s: 597,
        }
        .hint();
        assert!(
            hint.contains("`release: true`") && hint.contains("`--device android:emulator-5554+b`"),
            "{hint}"
        );
    }

    fn all_errors() -> Vec<Error> {
        let mut v = vec![
            Error::NoDevice {
                requested: None,
                connected: vec![],
                unasked: vec![],
                off: vec![],
            },
            Error::NoDevice {
                requested: Some("sim:BAD".into()),
                connected: vec![summary()],
                unasked: vec![],
                off: vec![],
            },
            Error::AmbiguousDevice {
                connected: vec![
                    summary(),
                    DeviceSummary {
                        id: "ios:00008110".into(),
                        model: "iPhone 14 Plus".into(),
                        os: "iOS 26.5".into(),
                    },
                ],
            },
            Error::DeviceGone {
                id: "android:emulator-5554".into(),
            },
            Error::Crashed {
                id: "android:emulator-5554".into(),
            },
            Error::DeviceBusy {
                id: "android:emulator-5554".into(),
                held_by: "agent-2".into(),
                idle_s: 180,
                expires_s: 420,
            },
            Error::DeviceDriven {
                id: "android:emulator-5554".into(),
                pid: 4242,
                host: "mac.local".into(),
            },
            Error::StaleRef {
                r#ref: Ref(4),
                closest: Some("@e9 button \"Network & internet\"".into()),
                unseen: false,
                screen: None,
            },
            Error::NotFound {
                query: "Wifi".into(),
                similar: ["@e4 button \"Wi‑Fi\"".into()].into(),
                scrolls: vec![],
                looked: Box::default(),
                stayed: false,
                dialog: false,
                covered: None,
                held: None,
                above: false,
                screen: None,
            },
            Error::Ambiguous {
                query: "Dark theme".into(),
                matches: vec![
                    "@e7 button \"Dark theme\"".into(),
                    "@e8 switch \"Dark theme\" on".into(),
                ],
            },
            Error::OffScreen {
                r#ref: Ref(30),
                scroll_hint: Direction::Down,
                behind_keyboard: false,
                covered_by: None,
                tap_at: None,
                hid_keyboard: false,
            },
            Error::OffScreen {
                r#ref: Ref(32),
                scroll_hint: Direction::Down,
                behind_keyboard: false,
                covered_by: Some("Toolbar".into()),
                tap_at: None,
                hid_keyboard: false,
            },
            Error::OffScreen {
                r#ref: Ref(31),
                scroll_hint: Direction::Down,
                behind_keyboard: true,
                covered_by: None,
                tap_at: None,
                hid_keyboard: false,
            },
            Error::Disabled { r#ref: Ref(5) },
            Error::Unsupported {
                op: Op::Clipboard,
                reason: "the Simulator tier has no pasteboard service",
            },
            Error::NotSettled {
                waited_ms: 5000,
                still_changing: Rect {
                    x: 0.0,
                    y: 100.0,
                    w: 360.0,
                    h: 200.0,
                },
            },
            Error::Timeout {
                waited_ms: 10_000,
                condition: "appears \"Done\"".into(),
            },
            Error::NoApp {
                query: "phonedriver testbed".into(),
                similar: vec!["Testbed (dev.phonedriver.testbed)".into()],
                installed: vec![],
            },
            Error::NoApp {
                query: "Zork".into(),
                similar: vec![],
                installed: vec![],
            },
            Error::NoApp {
                query: "Notes".into(),
                similar: vec![],
                installed: vec!["Reminders".into(), "Safari".into()],
            },
            Error::UnknownKey {
                key: "bogus".into(),
                valid: vec!["home".into(), "back".into()],
            },
            Error::NeedsApproval {
                label: "Place order · $12.00".into(),
                category: Category::Payment,
                app: Some("Testbed".into()),
                details: vec!["Total $12.00".into()],
            },
            Error::NotFocused {
                fields: vec!["@e40 textbox \"Search Wikipedia\"".into()],
            },
            Error::NotFocused { fields: vec![] },
            Error::PointOffScreen {
                x: 540.0,
                y: 1200.0,
                w: 411.0,
                h: 923.0,
            },
            Error::SecretField {
                r#ref: Ref(3),
                kind: SecretKind::Password,
            },
            Error::SecretField {
                r#ref: Ref(4),
                kind: SecretKind::Code,
            },
            Error::NotReached {
                query: "Safari".into(),
                scrolls: 3,
                end: ScrollEnd::Ended,
                last: Some("Developer".into()),
            },
            Error::NotReached {
                query: "Row 640".into(),
                scrolls: 2,
                end: ScrollEnd::Stuck,
                last: None,
            },
            Error::NotReached {
                query: "Row 640".into(),
                scrolls: 30,
                end: ScrollEnd::Limit,
                last: None,
            },
            Error::AutomationConflict {
                holder: "io.appium.uiautomator2.server".into(),
            },
            Error::Transport {
                detail: "adb server closed the stream".into(),
            },
            Error::Refused {
                detail: "battery_saver_screen/battery_saver was not set: Preference not enabled"
                    .into(),
            },
            Error::Interrupted {
                detail: "the connection dropped during this tap".into(),
            },
            Error::NotPicked {
                detail: "no calendar with dated days is on screen".into(),
                changed: false,
                screen: None,
            },
            Error::NotSet {
                detail: "\"Dark theme\" still shows off after it was tapped".into(),
            },
            Error::HandedBack { screen: None },
            Error::UserStopped {
                on: StoppedOn::Phone,
                at: "14:02:07".into(),
            },
            Error::AssertFailed {
                detail: "\"Receipt\" is not on the screen".into(),
                kind: "text".into(),
                expected: "\"Receipt\" on the screen".into(),
                actual: "\"Cart\"".into(),
                waited_ms: 5000,
            },
        ];
        v.extend(
            all_user_actions()
                .into_iter()
                .map(|action| Error::NeedsUser { action }),
        );
        v
    }

    fn code_of(e: &Error) -> (i32, &'static str) {
        match e {
            Error::NoDevice { .. } => (-32001, "no_device"),
            Error::AmbiguousDevice { .. } => (-32002, "ambiguous_device"),
            Error::DeviceGone { .. } => (-32003, "device_gone"),
            Error::DeviceBusy { .. } => (-32004, "device_busy"),
            Error::DeviceDriven { .. } => (-32021, "device_driven"),
            Error::NeedsUser { .. } => (-32005, "needs_user"),
            Error::StaleRef { .. } => (-32006, "stale_ref"),
            Error::NotFound { .. } => (-32007, "not_found"),
            Error::Ambiguous { .. } => (-32008, "ambiguous"),
            Error::OffScreen { .. } => (-32009, "off_screen"),
            Error::Disabled { .. } => (-32022, "disabled"),
            Error::Unsupported { .. } => (-32011, "unsupported"),
            Error::NotSettled { .. } => (-32012, "not_settled"),
            Error::Timeout { .. } => (-32013, "timeout"),
            Error::AutomationConflict { .. } => (-32014, "automation_conflict"),
            Error::Transport { .. } => (-32015, "transport"),
            Error::NotReached { .. } => (-32016, "not_reached"),
            Error::NoApp { .. } => (-32017, "no_app"),
            Error::UnknownKey { .. } => (-32018, "unknown_key"),
            Error::NeedsApproval { .. } => (-32019, "needs_approval"),
            Error::SecretField { .. } => (-32020, "secret_field"),
            Error::NotFocused { .. } => (-32023, "not_focused"),
            Error::PointOffScreen { .. } => (-32024, "point_off_screen"),
            Error::Refused { .. } => (-32025, "refused"),
            Error::Interrupted { .. } => (-32033, "interrupted"),
            Error::Crashed { .. } => (-32026, "crashed"),
            Error::NotAsExpected { .. } => (-32027, "not_as_expected"),
            Error::NotPicked { .. } => (-32028, "not_picked"),
            Error::NotSet { .. } => (-32029, "not_set"),
            Error::HandedBack { .. } => (-32030, "handed_back"),
            Error::UserStopped { .. } => (-32031, "user_stopped"),
            Error::AssertFailed { .. } => (-32032, "assert_failed"),
        }
    }

    const VERBS: &[&str] = &[
        "Run",
        "Connect",
        "Pass",
        "Reconnect",
        "Wait",
        "Use",
        "Scroll",
        "Increase",
        "Stop",
        "Unlock",
        "Tap",
        "Ask",
        "Turn",
        "Open",
        "Answer",
        "Check",
        "Hide",
        "Set",
        "Download",
    ];

    #[test]
    fn every_variant_serializes_with_code_name_message_and_hint() {
        for e in all_errors() {
            let (code, name) = code_of(&e);
            let v = e.to_rpc();
            assert_eq!(v["code"], json!(code), "{e:?}");
            assert_eq!(e.rpc_code(), code);
            assert_eq!(v["data"]["code_name"], json!(name), "{e:?}");
            let message = v["message"].as_str().unwrap();
            assert!(!message.is_empty(), "{e:?}");
            let Some(hint) = v["data"]["hint"].as_str() else {
                assert!(matches!(e, Error::Refused { .. }), "{e:?} has no hint");
                continue;
            };
            let first = hint.split_whitespace().next().unwrap_or("");
            assert!(
                VERBS.contains(&first),
                "hint of {name} starts with {first:?}: {hint}"
            );
        }
    }

    #[test]
    fn the_sdks_error_list_names_every_error_kind_with_its_code() {
        let listed: Value =
            serde_json::from_str(include_str!("../../../packaging/sdk/errors.json")).unwrap();
        let mut listed: Vec<(i64, String)> = listed["errors"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|e| Some((e["code"].as_i64()?, e["name"].as_str()?.to_string())))
            .collect();
        let mut served: Vec<(i64, String)> = all_errors()
            .iter()
            .map(|e| {
                let (code, name) = code_of(e);
                (i64::from(code), name.to_string())
            })
            .chain([
                (-32027, "not_as_expected".to_string()),
                (-32010, "version_mismatch".to_string()),
                (-32039, "scope_mismatch".to_string()),
                (-32602, "invalid_params".to_string()),
            ])
            .collect();
        listed.sort();
        served.sort();
        served.dedup();
        assert_eq!(
            listed, served,
            "packaging/sdk/errors.json and the daemon's error kinds differ; update errors.json and run node packaging/sdk/generate.mjs"
        );
    }

    #[test]
    fn a_recording_or_a_demo_a_phone_cannot_do_says_what_to_use_instead_of_doctor() {
        let hint = |op| Error::Unsupported { op, reason: "x" }.hint();
        assert!(
            hint(Op::Record).contains("screenshot"),
            "{}",
            hint(Op::Record)
        );
        assert!(hint(Op::Demo).contains("Simulator"), "{}", hint(Op::Demo));
        assert!(!hint(Op::Record).contains("doctor") && !hint(Op::Demo).contains("doctor"));
    }

    #[test]
    fn a_refusal_that_has_no_next_step_of_its_own_carries_no_hint() {
        let plain = Error::Refused {
            detail: "no recording is running; `record start` begins one".into(),
        };
        assert!(
            plain.to_rpc()["data"].get("hint").is_none(),
            "{}",
            plain.to_rpc()
        );
        let own = Error::Refused {
            detail: format!("{NOT_PUT_BACK} the bar"),
        };
        assert!(
            own.to_rpc()["data"]["hint"]
                .as_str()
                .unwrap()
                .starts_with("Run `phonedriver demo off`")
        );
    }

    #[test]
    fn a_device_a_cli_session_holds_names_the_command_that_frees_it_and_one_an_agent_holds_does_not()
     {
        let busy = |held_by: &str| {
            Error::DeviceBusy {
                id: "sim:A".into(),
                held_by: held_by.into(),
                idle_s: 10,
                expires_s: 590,
            }
            .hint()
        };
        assert!(
            busy("default").contains("ask the user to run `phonedriver release`"),
            "{}",
            busy("default")
        );
        assert!(
            busy("tests").contains("`PHONEDRIVER_SESSION=tests phonedriver release`"),
            "{}",
            busy("tests")
        );
        assert!(
            !busy("mcp-4242").contains("release`"),
            "{}",
            busy("mcp-4242")
        );
    }

    #[test]
    fn variant_fields_travel_in_data() {
        let v = Error::StaleRef {
            r#ref: Ref(4),
            closest: None,
            unseen: false,
            screen: None,
        }
        .to_rpc();
        assert_eq!(v["data"]["ref"], json!("e4"));
        let v = Error::NeedsUser {
            action: UserAction::ApproveSystemPrompt {
                text: "Use Face ID?".into(),
            },
        }
        .to_rpc();
        assert_eq!(v["data"]["action"]["kind"], json!("approve_system_prompt"));
        assert_eq!(v["data"]["action"]["text"], json!("Use Face ID?"));
        assert!(v["message"].as_str().unwrap().contains("Use Face ID?"));
    }

    #[test]
    fn a_page_a_device_cannot_read_whole_sends_the_reader_to_snapshot_and_not_doctor() {
        let e = Error::Unsupported {
            op: Op::Page,
            reason: "this device's web pages cannot be read whole",
        };
        let hint = e.hint();
        assert!(hint.contains("`phonedriver snapshot`"), "{hint}");
        assert!(!hint.contains("doctor"), "{hint}");
    }

    #[test]
    fn a_keyboard_that_stayed_up_is_not_called_an_unsupported_key() {
        let e = Error::Unsupported {
            op: Op::Key,
            reason: "this screen kept the keyboard when it was told to hide",
        };
        assert!(
            e.to_string()
                .starts_with("press hide-keyboard did not close the keyboard"),
            "{e}"
        );
        let e = Error::Unsupported {
            op: Op::Key,
            reason: "no such key",
        };
        assert_eq!(
            e.to_string(),
            "key is not supported on this device: no such key"
        );
    }

    #[test]
    fn a_refused_where_says_asking_again_gives_the_same_answer() {
        let e = Error::Refused {
            detail: "no source line for @e5 button \"Taps\": this device gives no source lines"
                .into(),
        };
        assert!(
            e.hint().contains("asking again gives the same answer"),
            "{}",
            e.hint()
        );
    }

    #[test]
    fn a_console_that_asks_for_a_token_says_where_phonedriver_reads_it_and_not_to_run_doctor() {
        let e = Error::Refused {
            detail: "the emulator console asks for a token: `.emulator_console_auth_token`, from the home folder of whoever started the emulator, has to be in the home folder here".into(),
        };
        let hint = e.hint();
        assert!(
            hint.contains(".emulator_console_auth_token") && hint.contains("`HOME`"),
            "{hint}"
        );
        assert!(!hint.contains("doctor"), "{hint}");
    }

    #[test]
    fn a_refused_where_that_a_change_would_fix_does_not_say_asking_again_gives_the_same_answer() {
        for detail in [
            "no source line for @e5 button \"Taps\": com.example.rn gives no source lines: it is a React Native app, and no Metro answers on this machine at port 8081",
            "no source line for @e5 button \"Taps\": com.example.rn gives no source lines: React has drawn nothing yet; read again once its screen is up",
            "no source line for @e6 button \"Pay\": the app's own widgets with its text were made in 2 places",
        ] {
            let hint = Error::Refused {
                detail: detail.into(),
            }
            .hint();
            assert!(
                !hint.contains("asking again gives the same answer"),
                "{hint}"
            );
            assert!(!hint.contains("only a Flutter debug build"), "{hint}");
            assert!(hint.contains("`snapshot` and `tap` work"), "{hint}");
        }
    }

    #[test]
    fn a_simulator_that_disconnected_is_told_to_boot_not_to_reconnect() {
        let e = Error::DeviceGone {
            id: "sim:B3FA".into(),
        };
        assert!(
            e.hint().contains("`phonedriver boot sim:B3FA`"),
            "{}",
            e.hint()
        );
        assert!(e.hint().contains("may have acted"), "{}", e.hint());
        let e = Error::DeviceGone {
            id: "android:emulator-5554".into(),
        };
        assert!(e.hint().starts_with("Reconnect"), "{}", e.hint());
    }

    #[test]
    fn a_device_asked_for_that_is_off_says_it_is_off_and_how_to_start_it() {
        let off = DeviceSummary {
            id: "sim:B3FA".into(),
            model: "iPhone 17 Pro".into(),
            os: "iOS 26.5".into(),
        };
        let e = Error::NoDevice {
            requested: Some("sim:B3FA".into()),
            connected: vec![],
            unasked: vec![],
            off: vec![off],
        };
        assert_eq!(e.to_string(), "device \"sim:B3FA\" is off");
        assert_eq!(
            e.hint(),
            "Start it with `phonedriver boot sim:B3FA`, then run the command again."
        );
    }

    #[test]
    fn stale_ref_hint_names_snapshot_and_closest() {
        let e = Error::StaleRef {
            r#ref: Ref(4),
            closest: Some("@e9 button \"Network & internet\"".into()),
            unseen: false,
            screen: None,
        };
        let hint = e.hint();
        assert!(hint.contains("phonedriver snapshot"), "{hint}");
        assert!(hint.contains("@e9 button \"Network & internet\""), "{hint}");
        assert!(e.to_string().contains("@e4"));
    }

    #[test]
    fn a_ref_this_session_never_saw_says_so_and_how_to_get_refs() {
        let e = Error::StaleRef {
            r#ref: Ref(5),
            closest: None,
            unseen: true,
            screen: None,
        };
        let message = e.to_string();
        assert!(
            message.contains("@e5") && message.contains("earlier screen or another session"),
            "{message}"
        );
        assert!(!message.contains("no longer on screen"), "{message}");
        let hint = e.hint();
        assert!(hint.contains("phonedriver snapshot"), "{hint}");
        assert!(hint.contains("per session"), "{hint}");
    }

    #[test]
    fn unlock_message_says_we_never_enter_passcodes() {
        let m = Error::NeedsUser {
            action: UserAction::UnlockDevice,
        }
        .to_string();
        assert!(m.contains("Unlock"), "{m}");
        assert!(m.contains("never enters passcodes"), "{m}");
    }

    #[test]
    fn user_actions_each_have_message_and_verb_hint() {
        for a in all_user_actions() {
            assert!(!a.message().is_empty());
            let first = a.hint().split_whitespace().next().unwrap_or("").to_string();
            assert!(VERBS.contains(&first.as_str()), "{a:?}: {}", a.hint());
        }
    }

    #[test]
    fn rpc_value_has_exactly_the_protocol_keys() {
        let v = Error::Transport { detail: "x".into() }.to_rpc();
        let keys: Vec<&String> = v.as_object().unwrap().keys().collect();
        assert_eq!(keys, ["code", "data", "message"]);
        assert!(matches!(v["data"], Value::Object(_)));
    }

    #[test]
    fn a_device_id_that_matches_nothing_is_named_and_the_connected_ones_listed() {
        let e = Error::NoDevice {
            requested: Some("sim:BAD".into()),
            connected: vec![summary()],
            unasked: vec![],
            off: vec![],
        };
        assert_eq!(
            e.to_string(),
            "no device \"sim:BAD\"; connected: android:emulator-5554 (Pixel 9)"
        );
        assert_eq!(
            e.hint(),
            "Pass `--device <id>` (or set PHONEDRIVER_DEVICE) to one of: android:emulator-5554."
        );
        let none = Error::NoDevice {
            requested: Some("sim:BAD".into()),
            connected: vec![],
            unasked: vec![],
            off: vec![],
        };
        assert_eq!(none.to_string(), "no device \"sim:BAD\"; none is connected");
        assert!(none.hint().starts_with("Connect a device"));
        assert!(
            none.hint().contains("phonedriver doctor"),
            "{}",
            none.hint()
        );
        assert_eq!(
            Error::NoDevice {
                requested: None,
                connected: vec![],
                unasked: vec![],
                off: vec![],
            }
            .to_string(),
            "no device is connected"
        );
        let adb_down = Error::NoDevice {
            requested: Some("emulator-5554".into()),
            connected: vec![],
            unasked: vec!["connection error: cannot reach the adb server".into()],
            off: vec![],
        };
        assert_eq!(
            adb_down.to_string(),
            "no device \"emulator-5554\"; none is connected; could not ask: connection error: cannot reach the adb server"
        );
        assert!(adb_down.hint().starts_with("Run `phonedriver doctor`"));
    }

    #[test]
    fn with_nothing_connected_the_devices_that_are_off_are_named_with_how_to_start_one() {
        let off = |n: usize| -> Vec<DeviceSummary> {
            (1..=n)
                .map(|i| DeviceSummary {
                    id: format!("sim:{i}"),
                    model: format!("iPhone {i}"),
                    os: "iOS 26.5".into(),
                })
                .collect()
        };
        let e = Error::NoDevice {
            requested: None,
            connected: vec![],
            unasked: vec![],
            off: off(2),
        };
        assert_eq!(
            e.to_string(),
            "no device is connected; can be started: iPhone 1 (iOS 26.5), iPhone 2 (iOS 26.5)"
        );
        assert_eq!(e.hint(), "Start one with `phonedriver boot <name>`.");
        assert_eq!(
            can_be_started(&off(8)),
            "iPhone 1 (iOS 26.5), iPhone 2 (iOS 26.5), iPhone 3 (iOS 26.5), iPhone 4 (iOS 26.5), iPhone 5 (iOS 26.5), iPhone 6 (iOS 26.5) and 2 more"
        );
    }

    /// Issue #69: with Apple's intermediate certificate missing, the Mac was told it had no certificate at all.
    #[test]
    fn a_certificate_macos_refuses_is_named_with_the_reason_and_the_missing_intermediate() {
        let e = Error::NeedsUser {
            action: UserAction::FixSigningCertificate {
                reason: "CSSMERR_TP_NOT_TRUSTED".into(),
            },
        };
        let message = e.to_string();
        assert!(
            message.contains("has an Apple Development certificate"),
            "{message}"
        );
        assert!(message.contains("CSSMERR_TP_NOT_TRUSTED"), "{message}");
        let hint = e.hint();
        assert!(
            hint.contains("Worldwide Developer Relations - G3"),
            "{hint}"
        );
        assert!(hint.contains("apple.com/certificateauthority"), "{hint}");
        let expired = Error::NeedsUser {
            action: UserAction::FixSigningCertificate {
                reason: "CSSMERR_TP_CERT_EXPIRED".into(),
            },
        }
        .hint();
        assert!(!expired.contains("Worldwide"), "{expired}");
        assert!(expired.contains("Manage Certificates"), "{expired}");
    }

    #[test]
    fn the_missing_signing_team_says_where_to_find_it_and_shows_no_example_id() {
        let e = Error::NeedsUser {
            action: UserAction::SetSigningTeam,
        };
        let hint = e.hint();
        for needle in [
            "PHONEDRIVER_TEAM",
            "Xcode > Settings > Accounts",
            "Apple Development certificate",
            "phonedriver ios setup",
            "phonedriver daemon stop",
        ] {
            assert!(hint.contains(needle), "{needle} not in {hint}");
        }
        assert!(!hint.contains("doctor"), "{hint}");
        let message = e.to_string();
        assert!(!message.contains("connection"), "{message}");
        assert!(
            !hint.chars().any(|c| c.is_ascii_digit())
                && !message.chars().any(|c| c.is_ascii_digit()),
            "no example id: {hint} / {message}"
        );
        assert_eq!(e.rpc_code(), -32005);
    }

    #[test]
    fn an_unknown_key_is_called_a_key_and_lists_the_valid_ones() {
        let e = Error::UnknownKey {
            key: "bogus".into(),
            valid: vec!["home".into(), "back".into()],
        };
        assert_eq!(e.to_string(), "unknown key \"bogus\"");
        assert_eq!(e.hint(), "Use one of these keys: home; back.");
    }
}
