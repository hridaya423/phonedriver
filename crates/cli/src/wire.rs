//! Request and reply shapes of the client to daemon protocol (`docs/protocol.md` section 1).

use phonedriver_core::device::Capabilities;
use phonedriver_core::element::{Element, Ref, Role};
use phonedriver_core::error::{Category, Direction};
use phonedriver_core::geometry::Rect;
use phonedriver_core::render::Header;
use serde::{Deserialize, Serialize};

/// What a serde error says about the action, without any value it echoes: a field name or a type, never the text typed.
pub fn malformed_reason(e: &serde_json::Error) -> String {
    without_value(&e.to_string())
}

/// A serde message without the value it quotes (`invalid type: string "…", expected a boolean`): the value may be a
/// secret put in the wrong field. Field names stay, since they are the schema's.
pub fn without_value(message: &str) -> String {
    let m = message.split(" at line ").next().unwrap_or_default();
    if m.starts_with("missing field") || m.starts_with("unknown field") {
        return m.to_string();
    }
    match m.split_once(", expected ") {
        Some((_, want)) => format!("a field has the wrong type or value, expected {want}"),
        None => "a field is missing or has the wrong type".to_string(),
    }
}

/// `reason` (from `without_value`) with the argument it is about, when one is known.
pub fn naming(reason: String, field: Option<&str>) -> String {
    match (reason.strip_prefix("a field has"), field) {
        (Some(rest), Some(field)) => format!("`{field}` has{rest}"),
        _ => reason,
    }
}

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// How long `wait human` waits when the call names no time, in milliseconds.
pub const HANDOFF_TIMEOUT_MS: u64 = 300_000;

pub(crate) const PATH_LEFT_OUT: &str = "(path left out)";
pub(crate) const PATHS_NOTE: &str = "paths left out: a password or code field was on screen; `logs` with `net` and `paths` shows them";
pub(crate) const HIDDEN: &str = "(path left out: a password or code was on screen)";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Target {
    Ref {
        r#ref: Ref,
    },
    Point {
        point: PointJson,
    },
    /// The one element with this id (an Android resource name, an iOS accessibility identifier). When no element
    /// has it, or several do, `text` and `role` find the element as a text target would. Saved steps use it.
    Id {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        role: Option<Role>,
    },
    Text {
        text: String,
        role: Option<Role>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PointJson {
    pub x: f32,
    pub y: f32,
}

/// One sample of a finger path: points on the screen and milliseconds since the gesture began.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PathPoint {
    pub x: f32,
    pub y: f32,
    pub t_ms: u32,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    Tap {
        target: Target,
        count: Option<u32>,
        long: Option<u32>,
        /// The date (`2026-12-18`) or time (`19:45`) to set in the picker this tap opens (decision D122).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        select: Option<String>,
    },
    Gesture {
        fingers: Vec<Vec<PathPoint>>,
    },
    Launch {
        app: String,
        #[serde(default)]
        grant: Vec<String>,
        #[serde(default)]
        restart: bool,
        /// Start the app's launcher shortcut of this name instead (decision D572).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        jump: Option<String>,
        /// Start it again with phonedriver's Compose reader in it (decision D865).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        source: bool,
    },
    Open {
        url: String,
        #[serde(default)]
        app: Option<String>,
    },
    Type {
        text: String,
        into: Option<Target>,
        mode: Option<TypeMode>,
        #[serde(default)]
        secret: bool,
        #[serde(default)]
        submit: bool,
        /// Add to what the field holds instead of replacing it (only with `into`).
        #[serde(default)]
        append: bool,
    },
    Press {
        key: String,
    },
    Clear {
        target: Target,
    },
    Swipe {
        direction: Direction,
        from: Option<Target>,
        distance: Option<f32>,
        #[serde(default)]
        fast: bool,
    },
    Drag {
        from: Target,
        to: Target,
    },
    Pinch {
        direction: PinchDirection,
        at: Option<Target>,
        distance: Option<f32>,
    },
    Scroll {
        direction: Direction,
        #[serde(rename = "in")]
        within: Option<Target>,
        until: Option<Target>,
        max: Option<u32>,
        /// Scroll on and return the list's rows, up to this many (decision D116).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        collect: Option<u32>,
    },
    /// Put each field in the state its value names, in order, and read each back (decision D147).
    Set {
        #[serde(default)]
        fields: Vec<SetField>,
        /// A test persona whose values fill the matching text fields on screen; `fields` override and extend it
        /// (decision D1122).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        persona: Option<String>,
    },
}

/// One field of a `set`: the element, as a tap names it, and the value it should hold (decision D147). A `secret`
/// value is typed as `type` types a secret, and `Debug` leaves it out.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetField {
    pub field: Target,
    pub value: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub secret: bool,
    /// The value is a line for each of as many rows, which a `do` adds one after the other (`Item += milk | eggs`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub rows: bool,
}

impl std::fmt::Debug for SetField {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.secret {
            write!(f, "SetField({:?}, secret)", self.field)
        } else {
            write!(
                f,
                "SetField({:?}, {} chars)",
                self.field,
                self.value.chars().count()
            )
        }
    }
}

/// What a field of a `set` shows once it is done: its name as the request gave it and the value read back from
/// the screen, and whether it already held it, so nothing was touched.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FieldResult {
    pub field: String,
    pub shows: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub already: bool,
    /// What the standing orders tapped after this field was set and before the next (D178).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dismissed: Vec<Dismissed>,
}

impl FieldResult {
    /// `✓ "Name" Ada Lovelace`, or with `=` for a field that was already so, and what the orders dismissed after it.
    pub fn line(&self) -> String {
        let mut line = format!(
            "{} {} {}",
            if self.already { "=" } else { "✓" },
            self.field,
            self.shows
        );
        if !self.dismissed.is_empty() {
            line.push_str(&format!(" · {}", Dismissed::phrase(&self.dismissed)));
        }
        line
    }
}

/// Where a `set` stopped: the fields it did, the one it could not, and the ones after it that it did not try. The
/// field's position is `done.len() + 1`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SetStop {
    pub done: Vec<FieldResult>,
    pub field: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub not_tried: Vec<String>,
}

pub const MAX_TAP_COUNT: u32 = 10;
pub const MAX_LONG_PRESS_MS: u32 = 10_000;

impl Action {
    /// Why the daemon will not run this action, when its parameters alone say so.
    pub fn refusal(&self) -> Option<String> {
        if let Action::Set { fields, persona } = self {
            return crate::daemon::actor::set::refusal(fields, persona.as_deref());
        }
        let Action::Tap {
            count,
            long,
            select,
            ..
        } = self
        else {
            return None;
        };
        if let Some(value) = select {
            if count.is_some() || long.is_some() {
                return Some(
                    "`select` goes with one plain tap: leave out `count` and `long`".into(),
                );
            }
            if let Err(why) = crate::daemon::actor::pick::Want::parse(value) {
                return Some(why);
            }
        }
        if count.is_some_and(|c| c > MAX_TAP_COUNT) {
            return Some(format!(
                "a tap can repeat at most {MAX_TAP_COUNT} times; lower `count`"
            ));
        }
        if long.is_some_and(|l| l > MAX_LONG_PRESS_MS) {
            return Some(format!(
                "a tap can hold for at most {} seconds; lower `long`",
                MAX_LONG_PRESS_MS / 1000
            ));
        }
        None
    }
}

impl std::fmt::Debug for Action {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Action::Tap { target, .. } => write!(f, "Tap({target:?})"),
            Action::Launch { app, .. } => write!(f, "Launch({app})"),
            Action::Open { url, .. } => write!(f, "Open({url})"),
            Action::Gesture { fingers } => write!(f, "Gesture({} fingers)", fingers.len()),
            Action::Type {
                text, into, mode, ..
            } => write!(
                f,
                "Type({} chars, into {into:?}, mode {mode:?})",
                text.chars().count()
            ),
            Action::Press { key } => write!(f, "Press({key})"),
            Action::Clear { target } => write!(f, "Clear({target:?})"),
            Action::Swipe { direction, .. } => write!(f, "Swipe({direction:?})"),
            Action::Drag { from, to } => write!(f, "Drag({from:?} to {to:?})"),
            Action::Pinch { direction, .. } => write!(f, "Pinch({direction:?})"),
            Action::Scroll {
                direction,
                until,
                collect,
                ..
            } => write!(
                f,
                "Scroll({direction:?}, until {until:?}, collect {collect:?})"
            ),
            Action::Set { fields, persona } => match persona {
                Some(persona) => write!(f, "Set({persona}, {fields:?})"),
                None => write!(f, "Set({fields:?})"),
            },
        }
    }
}

/// `out` spreads the fingers to zoom in; `in` brings them together to zoom out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PinchDirection {
    In,
    Out,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TypeMode {
    Paste,
    Set,
    Keys,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WaitCondition {
    Settled(bool),
    Appears(Target),
    Gone(Target),
    Vpn(VpnState),
    Log(LogCondition),
    Notification(NoticeCondition),
    Human(HumanCondition),
    /// A request of the page whose path holds this text finished since the last action (decision D216).
    Request(String),
}

/// A person is asked to do `what` on the device, and the wait ends when `until` holds, or, with none, when the
/// screen has gone to another one and stayed still (decision D165).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HumanCondition {
    pub what: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<Until>,
}

/// What `wait human` waits to see, as `wait` takes it: a text or `@ref` to appear, or to be gone.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Until {
    Appears(Target),
    Gone(Target),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VpnState {
    Up,
    Down,
}

/// A log line written after the wait began that holds `pattern` (`A|B` for either), of `app` when given.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LogCondition {
    pub pattern: String,
    #[serde(default)]
    pub app: Option<String>,
}

/// A notification posted since the session's last action (or since the wait began) whose title or text holds
/// `pattern` (`A|B` for either; empty for any), from `app` when given.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NoticeCondition {
    pub pattern: String,
    #[serde(default)]
    pub app: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Full,
    Diff,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Observation {
    pub header: Header,
    /// The rendered snapshot or diff, exactly what the CLI prints.
    pub text: String,
    pub kind: Kind,
    pub changed: bool,
    pub settled: bool,
    pub settle_ms: u32,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub still_changing: Option<Rect>,
    pub loading: bool,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub elements: Option<Vec<Element>>,
    /// The device's own tree JSON, only when the request asked to capture a fixture.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub capture: Option<String>,
    /// The screen gives nothing to act on: no elements (or a web view with none inside) and no text read from
    /// its pixels.
    #[serde(skip_serializing_if = "std::ops::Not::not", default)]
    pub empty: bool,
    /// What a layout check found, when the request asked for one.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub layout: Option<Vec<LayoutLine>>,
}

/// The kind of a [`LayoutLine`] that is no finding: part of the check could not be made, and the line says why.
pub const LAYOUT_UNCHECKED: &str = "unchecked";
/// The line of an unchecked screen whose windows were not the same after the picture as before it.
pub const LAYOUT_WINDOW_CHANGED: &str = "a window opened or closed during the check";

/// One problem a layout check found: its kind, its line and, where certain, what fixes it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LayoutLine {
    pub kind: String,
    pub line: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub fix: Option<String>,
    /// The ratio of a contrast finding on a stock iOS control (D746). The reply's text counts these in one line
    /// unless the request asked for `layout_all`.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub stock_ratio: Option<f32>,
}

/// What a tap's summary starts with when the control it aimed at did not take the state the tap should have given it.
pub const NOT_CONFIRMED: &str = "not confirmed: ";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActionResult {
    pub ok: bool,
    pub summary: String,
    /// Where a tap landed, in points.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub at: Option<phonedriver_core::geometry::Point>,
    /// Where a swipe or a drag began and ended, in points, for a page to draw (decision D173).
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub path: Vec<phonedriver_core::geometry::Point>,
    /// The field a verified `type` went into and whether it replaced the field's text, for a batch's reply to leave
    /// out what that step already said.
    #[serde(skip)]
    pub typed_into: Option<(phonedriver_core::element::Ref, bool)>,
    /// The fields a `set` read back itself, for a batch's reply to leave out the changes it already said.
    #[serde(skip)]
    pub set_refs: Vec<phonedriver_core::element::Ref>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub via: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub verified: Option<bool>,
    /// Set with `verified: false`: what the field shows and why that is.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub unverified: Option<crate::daemon::verify::Unverified>,
    pub settled: bool,
    pub settle_ms: u32,
    pub changed: bool,
    /// How many times in a row this same action has settled with no change, from the third time on.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub unchanged_repeats: Option<u32>,
    /// How many taps in a row, on a Simulator, nothing was drawn after, from the third on, when they were not all the
    /// same tap (decision D246), and the device, which `doctor` probes only when named (decision D249).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub untouched: Option<Untouched>,
    /// The app that was in front crashed during the action.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub crashed: Option<Crashed>,
    /// What was still moving by itself when the reply was made, and was left out of the wait for the screen to go
    /// quiet (D153).
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub animating: Vec<Animating>,
    /// On a Simulator, the screen was drawing a large change by itself when the action began, so the change the reply
    /// shows may not be the action's (decision D260).
    #[serde(skip_serializing_if = "std::ops::Not::not", default)]
    pub moving: bool,
    /// The screen was off and the action woke it first.
    #[serde(skip_serializing_if = "std::ops::Not::not", default)]
    pub woke: bool,
    /// A swipe-only lock screen was up and the action swiped it away first.
    #[serde(skip_serializing_if = "std::ops::Not::not", default)]
    pub unlocked: bool,
    /// What the call's standing orders tapped, in order (decision D150).
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub dismissed: Vec<Dismissed>,
    /// The rows a `scroll` with `collect` gathered, in the list's order.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub rows: Vec<String>,
    /// Why a tap changed nothing the tree shows, when the device showed it (decision D222).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub nochange: Option<phonedriver_core::nochange::NoChange>,
    /// The fields a `set` did, in order (decision D147).
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub fields: Vec<FieldResult>,
    /// A `set` that stopped: the error of the field it could not set, and where it stopped.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub stopped: Option<StepFailure>,
    pub observation: Observation,
}

/// A region that kept moving before the action and still moved when it ended. `ref` is the element that holds it,
/// when one does.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Animating {
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub r#ref: Option<Ref>,
    pub region: Rect,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Untouched {
    pub taps: u32,
    pub device: String,
}

/// `what` is the exception and the frame that threw it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Crashed {
    pub app: String,
    pub what: String,
    /// The app did not crash: Android declared that it stopped answering (an ANR), and `what` is what it was waiting
    /// for.
    #[serde(skip_serializing_if = "std::ops::Not::not", default)]
    pub not_responding: bool,
    /// It happened before this action, and no reply has said it (decision D682).
    #[serde(skip_serializing_if = "std::ops::Not::not", default)]
    pub earlier: bool,
}

impl Crashed {
    /// A crash of the action's own, as the device's log or crash report names it.
    pub fn stopped(app: String, what: String) -> Crashed {
        Crashed {
            app,
            what,
            not_responding: false,
            earlier: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviceEntry {
    pub id: String,
    pub model: String,
    pub os: String,
    pub tier: String,
    pub capabilities: Capabilities,
    pub leased_by: Option<String>,
    /// Seconds since the leasing session last called.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lease_idle_s: Option<u64>,
    /// The lease will not yield to another session by lapsing: an MCP server's, or a command line's within `TERMINAL_HOLD`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub lease_live: bool,
    /// The virtual display the live device works on, when it works on one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hidden_display: Option<u32>,
    /// The Android user a lane's apps run as, when phonedriver made a profile for it (decision D615).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<u32>,
    /// The daemon holds a connection to the device, so a watcher can see its screen without opening one.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub connected: bool,
    /// The person stopped the agent on this device (decision D238).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stopped: Option<crate::daemon::stop::Stop>,
    /// Why the device was asked about itself and gave nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not_answering: Option<String>,
    /// The connection the device is driven over, when that is not the one its id names (decision D818).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub over: Option<String>,
    /// The device's other connections that are listed now.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub also: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScreenshotResult {
    /// Empty when there is no picture: an `unlabeled` screenshot of a screen with no unlabeled controls. Also empty
    /// when the caller asked for the picture only (`inline_only`), which keeps no file to read.
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub width: u32,
    #[serde(default)]
    pub height: u32,
    #[serde(default)]
    pub scale: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_b64: Option<String>,
    /// The pictures the steps of the last call took: what each was taken after (`step 3`, a row `read each` opened),
    /// and the picture.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kept: Vec<(String, String)>,
    /// How many elements were boxed, when the screenshot asked for marks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub marks: Option<u32>,
    /// How many rows at the top of the picture the system's status bar covers, when the last screen read showed one or
    /// the device names one beside its reads, as an iOS Simulator does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_bar: Option<u32>,
    /// The row of the picture at which a strip the system draws along the bottom begins, where the device names one,
    /// as an iOS Simulator does its home indicator.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_strip: Option<u32>,
    /// The keyboard, the toasts, a heads-up notification and the text caret in the picture, when the screenshot asked
    /// for `transient`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub transient: Vec<Transient>,
    /// The screen point of the picture's top left pixel, when the picture is the part `within` asked for. A pixel
    /// `px,py` of it is the screen point `origin.x + px / scale`, `origin.y + py / scale`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<PointJson>,
    /// The refs of the controls in the strip, in strip order, when the screenshot asked for `unlabeled`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unlabeled: Option<Vec<Ref>>,
    /// The parts of the screen with detail the snapshot has no text for, largest first, when the screenshot asked
    /// for `unexplained` (decision D224). Empty when the snapshot explains the whole screen. The first is also the
    /// picture of `path`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unexplained: Option<Vec<Part>>,
    /// The QR codes and barcodes in a picture sent with the reply, each as a line with its place and its text
    /// (decision D1410).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub codes: Vec<String>,
}

/// One part of the screen cut out of a screenshot. A pixel `px,py` of it is the screen point `origin.x + px`,
/// `origin.y + py`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Part {
    pub origin: PointJson,
    pub width: u32,
    pub height: u32,
    /// Empty when the caller asked for the pictures only (`inline_only`), which keeps no files to read.
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_b64: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct ScreenshotParams {
    #[serde(default)]
    pub inline: bool,
    /// The picture in the reply only: the daemon keeps no file and `path` comes back empty. A caller that hands the path
    /// to something that reads it leaves this out. A daemon that does not know the parameter refuses a request that
    /// carries it, so a client asks only a daemon whose greeting said `inline_shot`.
    #[serde(default)]
    pub inline_only: bool,
    /// The whole screen at its own pixels, for `store-shots`.
    #[serde(default)]
    pub pixels: bool,
    #[serde(default)]
    pub marks: bool,
    /// The picture is this element with [`CROP_MARGIN`] points around it, not the whole screen.
    #[serde(default)]
    pub within: Option<Target>,
    /// The picture is one strip of the controls that have no label, with their refs, not the screen.
    #[serde(default)]
    pub unlabeled: bool,
    /// The pictures are the parts of the screen with detail the snapshot has no text for.
    #[serde(default)]
    pub unexplained: bool,
    /// The whole screen, and only when a good part of it is drawn with nothing in the snapshot that says what it is.
    #[serde(default)]
    pub drawn: bool,
    /// A numbered box around each of these points: where the taps of the call went.
    #[serde(default)]
    pub touched: Vec<PointJson>,
    /// No picture of now, and the ones the `Picture` steps of the last call took.
    #[serde(default)]
    pub kept: bool,
    /// Also name what comes and goes on the screen by itself, for a comparison to leave out: the on-screen keyboard
    /// and on Android toasts, a heads-up notification and the text caret. Of a whole screen only.
    #[serde(default)]
    pub transient: bool,
}

/// A part of a picture that comes and goes by itself, in the picture's pixels.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Transient {
    /// `keyboard`, `toast`, `notification`, `caret`, or `empty field` (a focused field with nothing in it, whose
    /// caret's place is not known).
    pub kind: String,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// Points of screen kept around the element a screenshot is cut to, so its edge and what it touches can be seen.
pub const CROP_MARGIN: f32 = 8.0;

#[derive(Debug, Default, Deserialize)]
pub struct Common {
    pub device: Option<String>,
    #[serde(default)]
    pub share: bool,
    #[serde(default)]
    pub display: phonedriver_core::device::DisplayMode,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct SnapshotParams {
    #[serde(default)]
    pub diff: bool,
    #[serde(default)]
    pub interactive: bool,
    pub within: Option<Ref>,
    pub max_lines: Option<usize>,
    #[serde(default)]
    pub no_settle: bool,
    #[serde(default)]
    pub elements: bool,
    #[serde(default)]
    pub capture: bool,
    #[serde(default)]
    pub pixels: bool,
    pub timeout_ms: Option<u64>,
    #[serde(default)]
    pub audit: bool,
    /// What is drawn wrong on the screen, from its pixels too (decision D585).
    #[serde(default)]
    pub layout: bool,
    /// With `layout`: list the contrast findings on stock iOS controls too (D746).
    #[serde(default)]
    pub layout_all: bool,
    /// Each element's file and line in the app's code, from a debug build (decision D332).
    #[serde(default)]
    pub source: bool,
    /// The folder the command runs in, absolute: source paths are shown from it when the file is there.
    pub folder: Option<std::path::PathBuf>,
}

/// The file and line in the app's code that made one element (`docs/protocol.md`, `where`; decision D332).
#[derive(Clone, Debug, Deserialize)]
pub struct WhereParams {
    pub target: Target,
    pub folder: Option<std::path::PathBuf>,
}

#[derive(Debug, Deserialize)]
pub struct AppsParams {}

#[derive(Clone, Deserialize)]
pub struct ClipboardParams {
    pub set: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct AppParams {
    pub action: String,
    pub app: Option<String>,
    /// For `install`: the app file's absolute path on the daemon's machine.
    pub path: Option<String>,
    /// For `install`: the path as the caller wrote it, which is what a saved step keeps.
    pub given: Option<String>,
    #[serde(default)]
    pub permissions: Vec<String>,
    pub payload: Option<String>,
}

/// `save` or `rewind` a checkpoint of one app's data, or `list` or `rm` the device's checkpoints (decision D160).
#[derive(Clone, Debug, Deserialize)]
pub struct CheckpointParams {
    pub action: String,
    pub name: Option<String>,
    pub app: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordAction {
    Start,
    Stop,
}

/// A recording of the screen to an MP4 file (`docs/protocol.md`, `record`). `path` is absolute, and only for a
/// start; without it the file goes under the daemon's `tmp`. With `fps` (1 to 60) or `ripples`, also only for a
/// start, the file is handed back as a copy at that constant frame rate, 60 with `ripples` alone.
#[derive(Clone, Debug, Deserialize)]
pub struct RecordParams {
    pub action: RecordAction,
    pub path: Option<std::path::PathBuf>,
    pub fps: Option<u32>,
    #[serde(default)]
    pub ripples: bool,
}

/// An installed app, as `build` (`docs/protocol.md`) and `memory` name it.
#[derive(Clone, Debug, Deserialize)]
pub struct BuildParams {
    pub app: String,
}

/// The session's steps (`docs/protocol.md`, `journal`): taken out, read in place with `keep`, or the first `drop` of them
/// removed once the client has stored them.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct JournalParams {
    #[serde(default)]
    pub keep: bool,
    pub drop: Option<usize>,
}

/// `teach` (decision D229): watch a person show a flow on the device and answer, when it ends, with its steps in
/// the form `journal` gives them. `stop` ends the teaching on the device from any session; `discard` with it drops
/// what was taught.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct TeachParams {
    #[serde(default)]
    pub stop: bool,
    #[serde(default)]
    pub discard: bool,
    /// The touches come from the live page's takeover, so a device that cannot give its own may be taught.
    #[serde(default)]
    pub page: bool,
    /// Only say whether a teaching could begin: nothing is watched and nothing is sent.
    #[serde(default)]
    pub check: bool,
    /// The steps already in the file before the ones taught, so that step numbers are the file's lines.
    #[serde(default)]
    pub from: usize,
}

/// An app's recent log lines (`docs/protocol.md`, `logs`). `app` defaults to the one in front.
#[derive(Clone, Debug, Deserialize)]
pub struct LogsParams {
    pub app: Option<String>,
    pub grep: Option<String>,
    /// The last lines to keep; default 20 (40 requests with `net`), 0 keeps all.
    pub head: Option<usize>,
    /// How far back to read, in seconds; default 60.
    pub since_s: Option<u64>,
    /// The web page's requests seen in this session instead of the app's log lines (decision D214).
    #[serde(default)]
    pub net: bool,
    /// With `net`, only the requests that failed.
    #[serde(default)]
    pub failed: bool,
    /// With `net`, show paths even after a password or code field was on screen (decision D775).
    #[serde(default)]
    pub paths: bool,
}

/// The notifications the device shows (`docs/protocol.md`, `notifications`).
#[derive(Clone, Debug, Deserialize)]
pub struct NotificationsParams {
    pub app: Option<String>,
    /// The newest ones to list; default 20.
    pub limit: Option<u32>,
}

/// An app's routes: the links it answers and the entry points it has; with `fuzz` each link gets a fixed list of
/// awkward inputs, one at a time, and a crash is tied to the input that caused it.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct RoutesParams {
    pub app: Option<String>,
    #[serde(default)]
    pub fuzz: bool,
}

/// An app's battery cost: with `begin` the counters now are kept; without it the cost since them, or, with no
/// baseline, over `idle_s` seconds with the app sent home.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct DrainParams {
    pub app: Option<String>,
    #[serde(default)]
    pub begin: bool,
    pub idle_s: Option<u64>,
}

/// What an app changed on disk: with `begin` the data now is kept as the baseline, without it the changes since.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct StorageParams {
    pub app: Option<String>,
    #[serde(default)]
    pub begin: bool,
    /// With `begin`: keep the session's baseline of this app when it holds one, as a replay's storage invariant asks.
    #[serde(default)]
    pub if_none: bool,
}

/// The web page in front, whole (`docs/protocol.md`, `page`).
#[derive(Clone, Debug, Deserialize)]
pub struct PageParams {
    pub grep: Option<String>,
    /// Print everything, however long.
    #[serde(default)]
    pub all: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DemoAction {
    On,
    Off,
}

/// A clean screen for a recording (decision D315): `on` dresses the status bar, `off` puts back what it changed,
/// neither says which it is.
#[derive(Clone, Debug, Deserialize)]
pub struct DemoParams {
    pub action: Option<DemoAction>,
}

/// A moment of the run marked for `store-shots` (decision D471): the steps keep it as a `shot` step.
#[derive(Clone, Debug, Deserialize)]
pub struct MarkParams {
    pub name: String,
}

/// The environment a run depends on (decision D465): no `action` says what is pinned, `set` pins `values` (a
/// key and its value each; `demo` is `on` or `off`), `restore` puts back what was pinned. A `scoped` pin is one a
/// replay made for its own run; `restore` with `scoped` puts back only such a pin.
#[derive(Clone, Debug, Deserialize)]
pub struct EnvParams {
    pub action: Option<EnvAction>,
    #[serde(default)]
    pub values: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub scoped: bool,
}

/// `profile` (decision D615): `new` gives a lane an Android user of its own and installs `apps` into it, `rm` removes
/// it. A `scoped` one is a replay's own, which goes when the replay's connection does.
#[derive(Clone, Debug, Deserialize)]
pub struct ProfileParams {
    pub action: ProfileAction,
    #[serde(default)]
    pub apps: Vec<String>,
    #[serde(default)]
    pub on_phone: bool,
    #[serde(default)]
    pub scoped: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProfileAction {
    New,
    Rm,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EnvAction {
    Set,
    Restore,
}

/// A system setting by key (`docs/protocol.md`, `setting`): `find` searches (`a|b` for several searches), `key`
/// reads, `key` with `value` writes, `values` writes several, `open` shows the settings screen with that key,
/// `restore` puts back what the writes replaced.
#[derive(Clone, Debug, Deserialize)]
pub struct SettingParams {
    pub find: Option<String>,
    pub key: Option<String>,
    pub value: Option<String>,
    pub values: Option<std::collections::BTreeMap<String, String>>,
    pub open: Option<String>,
    /// Write back what these keys were before phonedriver first wrote them on this device; none means every key.
    pub restore: Option<Vec<String>>,
    #[serde(default)]
    pub force: bool,
    #[serde(default = "yes")]
    pub settle: bool,
    pub timeout_ms: Option<u64>,
    pub expect_change_ms: Option<u64>,
}

/// What an emulator's camera shows (decision D480): `qr` text drawn as a QR code, `image_b64` a PNG, or `clear` for
/// nothing. `from` is the device whose screenshot `image_b64` is, kept in the saved step so a scene can name it.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct CameraParams {
    pub qr: Option<String>,
    pub image_b64: Option<String>,
    #[serde(default)]
    pub clear: bool,
    pub from: Option<String>,
}

/// Where the device is (decision D485): `at` a place (`37.77,-122.41`), `route` places joined by `;` or the text of a
/// GPX file to walk at `speed` meters a second, or `clear` to let the device find its own place again.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct LocationParams {
    pub at: Option<String>,
    pub route: Option<String>,
    pub speed: Option<f64>,
    #[serde(default)]
    pub clear: bool,
}

/// `network` with no `profile` prints the device's networks; a `profile` (`offline`, `2g`, `3g`, `lte`, `lossy`)
/// puts the device on that one and `clear`, or the profile `full`, puts the network back (decisions D488, D1144).
/// `scoped` profiles are put back by the daemon when the connection that set them closes first (decision D1143).
#[derive(Clone, Debug, Default, Deserialize)]
pub struct NetworkParams {
    pub profile: Option<String>,
    #[serde(default)]
    pub clear: bool,
    #[serde(default)]
    pub scoped: bool,
}

/// One file to or from the device, or what is there (`docs/protocol.md`, `files`): `push` names a file in `folder`,
/// `pull` a path under the device's Download, Pictures or DCIM, `list` one of those folders or a folder under one,
/// and a call with none of them lists all three. `folder` is the one folder the person allowed, from the client's
/// `PHONEDRIVER_FILES`.
#[derive(Clone, Debug, Deserialize)]
pub struct FilesParams {
    pub folder: Option<std::path::PathBuf>,
    pub push: Option<String>,
    pub pull: Option<String>,
    pub list: Option<String>,
    pub to: Option<phonedriver_core::files::Shelf>,
    #[serde(default)]
    pub approval: Option<Approval>,
    #[serde(default)]
    pub approved: Option<Approved>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct FindParams {
    pub text: String,
    pub role: Option<Role>,
}

/// What the human decided about a guarded tap (decision D27). `Once` and `Session` come from the MCP server after it
/// asked the human; `Autonomous` is the agent's or the environment's word that the human granted full autonomy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Approval {
    Once,
    Session,
    Autonomous,
}

/// What the human was shown when they approved a held action: the label, the screen's details and the app. An
/// approval that carries it covers only that commitment; if the button or the details changed before the action ran,
/// the human is asked again (decision D104), and with another app in front nothing is sent (decision D560).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Approved {
    pub label: String,
    #[serde(default)]
    pub details: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ActParams {
    pub action: Action,
    #[serde(default)]
    pub approval: Option<Approval>,
    #[serde(default)]
    pub approved: Option<Box<Approved>>,
    /// The opt-in categories of tap to ask the human about, besides payments and account deletion (decision D30).
    #[serde(default)]
    pub ask: Vec<Category>,
    #[serde(default = "yes")]
    pub settle: bool,
    pub timeout_ms: Option<u64>,
    /// How long to wait for the first change; the default is 500 ms, or 3 s for `launch` and `open`.
    pub expect_change_ms: Option<u64>,
    /// A secret `type` goes only into a password or one-time code field (decision D105): a replay sets it for the
    /// secrets it reads from the environment.
    #[serde(default)]
    pub secret_field_only: bool,
    /// A replayed step: the screen it was saved on. The action is refused before any touch on another app, or with
    /// a dialog in front where there was none, or none where there was one (decision D110).
    #[serde(default)]
    pub on: Option<OnScreen>,
    /// A replayed step: what the step after it will touch, and the screen that one was saved on. When this target
    /// was not on screen before the action and is there after it, in one place and with nothing drawn over it for
    /// the quiet period, the action's settle ends there instead of waiting for the whole screen (decision D127).
    #[serde(default)]
    pub next: Option<Next>,
    /// Standing orders for this call, as `dismiss:"<label>"` or `alerts:allow|deny|stop` (decision D150).
    #[serde(default)]
    pub expect: Vec<String>,
    /// The reply says in `drawn_ms` when the screen last drew a change larger than a blinking caret before it
    /// settled, which `diff-builds` compares (decision D610).
    #[serde(default)]
    pub drawn: bool,
}

/// `expect`: set the session's standing orders, clear them, or (with neither) list them.
#[derive(Debug, Default, Deserialize)]
pub struct ExpectParams {
    pub set: Option<Vec<String>>,
    #[serde(default)]
    pub clear: bool,
}

/// An interruption a standing order dealt with: the label it tapped and what it did (`dismissed`, `allowed`, `denied`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Dismissed {
    pub label: String,
    pub did: String,
}

impl Dismissed {
    /// `dismissed "Stay signed out", "No thanks", allowed "Allow" (standing orders)`, or nothing for none.
    pub fn phrase(done: &[Dismissed]) -> String {
        let mut out = String::new();
        let mut last = "";
        for d in done {
            if d.did != last {
                if !out.is_empty() {
                    out.push_str(", ");
                }
                out.push_str(&d.did);
                out.push(' ');
                last = &d.did;
            } else {
                out.push_str(", ");
            }
            out.push_str(&phonedriver_core::render::quote(&d.label));
        }
        if !out.is_empty() {
            out.push_str(" (standing orders)");
        }
        out
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Next {
    pub target: Target,
    #[serde(default)]
    pub on: Option<OnScreen>,
}

/// The screen a saved step was done on: the app in front, and whether a dialog, sheet or alert was over it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OnScreen {
    pub app: Option<String>,
    pub over: bool,
}

fn yes() -> bool {
    true
}

pub const MAX_TIME_LIMIT_S: u64 = 600;

/// Run a command in the device's shell (`docs/protocol.md`, `shell`). The command may be a secret, so `Debug` omits it.
#[derive(Clone, Deserialize)]
pub struct ShellParams {
    pub command: String,
    #[serde(default = "yes")]
    pub settle: bool,
    pub timeout_ms: Option<u64>,
    pub expect_change_ms: Option<u64>,
    /// How long the command may run, in seconds; default 30, at most `MAX_TIME_LIMIT_S`.
    pub time_limit_s: Option<u64>,
    pub grep: Option<String>,
    /// Lines of output to keep; default 40, 0 keeps all.
    pub head: Option<usize>,
    #[serde(default)]
    pub force: bool,
    #[serde(default)]
    pub secret: bool,
    /// Also reply with the kept lines of each stream apart, as `stdout` and `stderr`.
    #[serde(default)]
    pub streams: bool,
}

impl std::fmt::Debug for ShellParams {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ShellParams({} chars)", self.command.chars().count())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ShellResult {
    pub exit: i32,
    pub output: String,
    /// Set when the call asked for `streams`.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub stdout: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub stderr: Option<String>,
    pub omitted: usize,
    pub timed_out: bool,
    pub ms: u32,
    /// The settled screen change; absent when settling was skipped or the command only reads.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub action: Option<ActionResult>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct WaitParams {
    pub condition: WaitCondition,
    pub timeout_ms: Option<u64>,
    pub expect_change_ms: Option<u64>,
}

/// What `check` reads: the value the screen shows for `target`. With `equals`, another value is an error.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CheckParams {
    pub target: Target,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub equals: Option<String>,
    /// A name for the value in the reply, for telling two checks of the same label apart.
    #[serde(default, rename = "as", skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// `assert` (decision D380): a condition the screen must meet, kept as a step that a replay holds the screen to.
/// `baseline_png` is the baseline picture a client read from its file, and `baseline_meta` what it was taken on:
/// both are sent with the call and never kept. `timeout_ms` is how long a condition that can come true waits for it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AssertParams {
    #[serde(flatten)]
    pub that: Assertion,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline_png: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline_meta: Option<serde_json::Value>,
    /// Checked and not kept as a step: a replay's invariant is the replay's, not the run's.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unsaved: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "that", rename_all = "kebab-case")]
pub enum Assertion {
    Text {
        text: String,
    },
    NoText {
        text: String,
    },
    Screen {
        text: String,
    },
    Value {
        target: Target,
        equals: String,
    },
    Audit,
    NetClean,
    NetSeen {
        text: String,
    },
    Pixels {
        baseline: String,
        /// `[x, y, width, height]` in points; the whole screen below the status bar when absent.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        region: Option<[f32; 4]>,
        /// The share of the region, in percent, that may differ.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tolerance: Option<f32>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        update: bool,
    },
    /// The frames and memory of the app in front against limits, each the most allowed (decision D1120).
    Perf {
        #[serde(flatten)]
        limits: phonedriver_core::perf::Limits,
    },
    /// The app's data against the session's `storage --begin` baseline (decision D1120).
    Storage {
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        clean: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_added: Option<u64>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        no_secrets: bool,
    },
}

/// `heal` (decision D385): whether the control a saved step names is still there, and if not, which one took its place.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HealParams {
    pub target: Target,
    pub near: serde_json::Value,
}

/// One step of a batch: an action, a check (`{"kind": "check", "target": ..., "equals"?: ..., "as"?: ...}`), a wait (`{"kind": "wait", "condition": ..., "timeout_ms"?: ...}`), whose own
/// timeout stands in for the batch's, or a read of the screen (`{"kind": "snapshot", "find"?: ...}`).
#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    Act(Action),
    Check(CheckParams),
    Assert(AssertParams),
    Wait {
        condition: WaitCondition,
        timeout_ms: Option<u64>,
    },
    /// The screen as `snapshot` shows it, or with `find` the lines that match, read where the step stands
    /// (decision D1190).
    Look {
        find: Option<String>,
    },
    /// Every row of a list whose label fits, selected.
    Select {
        matching: String,
    },
    /// The screen's picture where the step stands, kept for the reply of the whole call.
    Picture,
    /// A control of this name on the screen, else the app.
    Open {
        what: String,
    },
    /// A drawn page larger than the screen, as one picture.
    Around,
    /// A tap on a point of what the last `Around` showed, wherever the page stands now.
    OnPart {
        part: usize,
        x: f32,
        y: f32,
    },
    /// Every row of a list that fits, opened, read and closed again.
    Each {
        matching: String,
    },
    /// A row or tile dragged until it stands just before or after another.
    Move {
        matching: String,
        by: String,
        after: bool,
    },
    /// A tap of the one row the caller chose from the screen this session showed it (decision D1323), sent only
    /// when that row and every row of the list it is in still read as they read then.
    Observed(ObservedTap),
    /// A check held to the value an earlier `check … as` of the same batch read (decision D1325): it reads a fresh
    /// screen and refuses unless the value is exactly that one. Nothing is touched, and the readings live in the one
    /// batch that bound them.
    CheckSame(CheckSameParams),
    /// The platform's own long click on the row the session was shown (decision D1328), by the ref that screen gave
    /// it. The trial of the semantic long press, and nothing an agent can name as an action: it takes no duration, no
    /// count and no point, so an ordinary `tap --long` is never read as one.
    LongPress(ObservedLongPress),
}

/// The kind of a [`Step::LongPress`], which no `Action` has: a daemon older than this step refuses it by name, so a
/// caller cannot be told a press that daemon does not keep.
pub const LONG_PRESS_OBSERVED: &str = "long_press_observed";

/// A long press of a row of the testbed's own hold surface, made by the platform's long click instead of a finger held
/// for a time (decision D1328): the row is the ref the screen this session was shown gave it, and it is the only field
/// the step takes — a duration, a count or a point would be the conversion the trial exists to avoid.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct ObservedLongPress {
    /// The row the caller chose, by the ref the screen this session was shown gave it.
    pub row: Ref,
}

/// The kind of a [`Step::Observed`], which no `Action` has: a daemon older than this step refuses it by name, so a
/// caller cannot be told a guard that daemon does not keep.
pub const TAP_OBSERVED: &str = "tap_observed";

/// A tap bound to the screen the session was shown: the row is the ref that screen gave it, and the guard is the
/// list's own public facts, so a rival row that became cheaper stops the touch instead of being tapped past.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct ObservedTap {
    /// The row the caller chose, by the ref the screen this session was shown gave it.
    pub row: Ref,
}

/// The kind of a [`Step::CheckSame`], which no `Action` has: a daemon older than the step refuses it by name rather
/// than reading a step it cannot keep as one it can (decision D1325). A newer daemon says `check_same` in its `hello`
/// reply, so a client can tell before it sends one.
pub const CHECK_SAME: &str = "check_same";

/// The most readings one batch may hold for `check_same`: 0.2.5 task 3's budget for bound values.
pub const CHECK_SAME_BINDINGS: usize = 8;

/// `{"kind": "check_same", "target": …, "from": "<as of an earlier check of this batch>"}`: reads a target on a fresh
/// screen and holds it to the value an earlier `check … as` of the same batch read, exactly (decision D1325). It
/// touches nothing, and the value it compares is the screen's, never the request's.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CheckSameParams {
    /// The element to read now, as `check` names one: a text, an id or a ref, never a point.
    pub target: Target,
    /// The `as` of an earlier `check` step of this batch, whose reading this step is held to.
    #[serde(rename = "from")]
    pub from: String,
}

impl Step {
    pub fn parse(v: &serde_json::Value) -> Result<Step, String> {
        if v["kind"] == TAP_OBSERVED {
            let mut own = v.clone();
            if let Some(fields) = own.as_object_mut() {
                fields.remove("kind");
                if let Some(other) = fields.keys().find(|k| k.as_str() != "row") {
                    return Err(format!(
                        "a {TAP_OBSERVED} step takes only `row`, not `{other}`"
                    ));
                }
            }
            return serde_json::from_value(own)
                .map(Step::Observed)
                .map_err(|e| {
                    format!(
                        "the {TAP_OBSERVED} step is malformed: {}",
                        malformed_reason(&e)
                    )
                });
        }
        if v["kind"] == LONG_PRESS_OBSERVED {
            let mut own = v.clone();
            if let Some(fields) = own.as_object_mut() {
                fields.remove("kind");
                if let Some(other) = fields.keys().find(|k| k.as_str() != "row") {
                    return Err(format!(
                        "a {LONG_PRESS_OBSERVED} step takes only `row`, not `{other}`"
                    ));
                }
            }
            return serde_json::from_value(own)
                .map(Step::LongPress)
                .map_err(|e| {
                    format!(
                        "the {LONG_PRESS_OBSERVED} step is malformed: {}",
                        malformed_reason(&e)
                    )
                });
        }
        if v["kind"] == "snapshot" {
            if let Some(other) = v
                .as_object()
                .and_then(|o| o.keys().find(|k| !["kind", "find"].contains(&k.as_str())))
            {
                return Err(format!("a snapshot step takes only `find`, not `{other}`"));
            }
            return match &v["find"] {
                serde_json::Value::Null => Ok(Step::Look { find: None }),
                serde_json::Value::String(text) => Ok(Step::Look {
                    find: Some(text.clone()),
                }),
                _ => Err("a snapshot step's `find` is text".into()),
            };
        }
        if v["kind"] == "wait" {
            let condition = serde_json::from_value(v["condition"].clone())
                .map_err(|_| "the wait condition is malformed".to_string())?;
            let timeout_ms = match &v["timeout_ms"] {
                serde_json::Value::Null => None,
                t => Some(
                    t.as_u64()
                        .ok_or("a wait's `timeout_ms` is a whole number of milliseconds")?,
                ),
            };
            return Ok(Step::Wait {
                condition,
                timeout_ms,
            });
        }
        if v["kind"] == "select" {
            return match v["matching"].as_str().map(str::trim) {
                Some(text) if !text.is_empty() => Ok(Step::Select {
                    matching: text.into(),
                }),
                _ => Err("a select step's `matching` is text".into()),
            };
        }
        if v["kind"] == "picture" {
            return Ok(Step::Picture);
        }
        if v["kind"] == "open" && v["what"].is_string() {
            let what = v["what"].as_str().unwrap_or_default();
            return Ok(Step::Open { what: what.into() });
        }
        if v["kind"] == "around" {
            return Ok(Step::Around);
        }
        if v["kind"] == "on_part" {
            return match (v["part"].as_u64(), v["x"].as_f64(), v["y"].as_f64()) {
                (Some(part), Some(x), Some(y)) => Ok(Step::OnPart {
                    part: part as usize,
                    x: x as f32,
                    y: y as f32,
                }),
                _ => Err("a tap on a part has `part`, `x` and `y`".into()),
            };
        }
        if v["kind"] == "move" {
            let text = |v: &serde_json::Value| {
                v.as_str()
                    .map(str::trim)
                    .filter(|t| !t.is_empty())
                    .map(String::from)
            };
            return match (text(&v["matching"]), text(&v["by"])) {
                (Some(what), Some(by)) => Ok(Step::Move {
                    matching: what,
                    by,
                    after: v["after"] == true,
                }),
                _ => Err("a move step's `matching` and `by` are text".into()),
            };
        }
        if v["kind"] == "each" {
            return match v["matching"].as_str().map(str::trim) {
                Some(text) if !text.is_empty() => Ok(Step::Each {
                    matching: text.into(),
                }),
                _ => Err("an each step's `matching` is text".into()),
            };
        }
        if v["kind"] == "assert" {
            let mut own = v.clone();
            if let Some(fields) = own.as_object_mut() {
                fields.remove("kind");
                if let Some(other) = fields.keys().find(|k| k.starts_with("baseline_")) {
                    return Err(format!("an assert step has no `{other}`"));
                }
            }
            let step = serde_json::from_value::<AssertParams>(own)
                .map_err(|e| format!("the assertion is malformed: {}", malformed_reason(&e)))?;
            if matches!(step.that, Assertion::Pixels { .. }) {
                return Err(
                    "`pixels` reads a baseline file, so it is not a step of a batch".into(),
                );
            }
            return Ok(Step::Assert(step));
        }
        if v["kind"] == CHECK_SAME {
            let mut own = v.clone();
            if let Some(fields) = own.as_object_mut() {
                fields.remove("kind");
                if let Some(other) = fields
                    .keys()
                    .find(|k| !["target", "from"].contains(&k.as_str()))
                {
                    return Err(format!(
                        "a {CHECK_SAME} step takes only `target` and `from`, not `{other}`"
                    ));
                }
            }
            let step: CheckSameParams = serde_json::from_value(own).map_err(|e| {
                format!(
                    "the {CHECK_SAME} step is malformed: {}",
                    malformed_reason(&e)
                )
            })?;
            if step.from.trim().is_empty() {
                return Err(format!(
                    "a {CHECK_SAME} step's `from` is the `as` of an earlier `check` of this batch, and is not empty"
                ));
            }
            return Ok(Step::CheckSame(step));
        }
        if v["kind"] == "check" {
            let mut own = v.clone();
            if let Some(fields) = own.as_object_mut() {
                fields.remove("kind");
                if let Some(other) = fields
                    .keys()
                    .find(|k| !["target", "equals", "as"].contains(&k.as_str()))
                {
                    return Err(format!("a check has no `{other}`"));
                }
            }
            return serde_json::from_value(own)
                .map(Step::Check)
                .map_err(|e| format!("the check is malformed: {}", malformed_reason(&e)));
        }
        serde_json::from_value(v.clone())
            .map(Step::Act)
            .map_err(|e| {
                if e.to_string().starts_with("unknown variant") {
                    format!(
                        "the action `{}` is unknown to this daemon, which is older than the client",
                        v["kind"]
                            .as_str()
                            .unwrap_or_default()
                            .chars()
                            .take(32)
                            .collect::<String>()
                    )
                } else {
                    format!("the action is malformed: {}", malformed_reason(&e))
                }
            })
    }
}

/// Reads the whole of a batch's `check_same` grammar before any step runs (decision D1325), giving for each step the
/// earlier step it is held to, if it is one: the `from` name a `check` of this batch bound with `as`, in a step
/// before it. A batch with no `check_same` step is `Ok` after one look at each step's kind and nothing else, so a
/// batch written for an older daemon costs no read and no parse.
///
/// Everything is refused whole, as [`refused_step`] writes it, so nothing is touched on the strength of a plan this
/// daemon cannot keep: a name no earlier `check` bound, a name a later step binds (a forward reference), a name two
/// checks of this batch took, a point target, and more than [`CHECK_SAME_BINDINGS`] readings held in one batch.
pub fn check_same_plan(steps: &[serde_json::Value]) -> Result<Vec<Option<usize>>, String> {
    let mut plan = vec![None; steps.len()];
    if !steps.iter().any(|raw| raw["kind"] == CHECK_SAME) {
        return Ok(plan);
    }
    let mut parsed = Vec::with_capacity(steps.len());
    for raw in steps {
        parsed.push(Step::parse(raw)?);
    }
    let mut named: Vec<(&str, usize)> = Vec::new();
    for (i, step) in parsed.iter().enumerate() {
        let Step::Check(check) = step else {
            continue;
        };
        let Some(name) = check.name.as_deref() else {
            continue;
        };
        if let Some((_, first)) = named.iter().find(|(other, _)| *other == name) {
            return Err(refused_step(
                i + 1,
                &format!(
                    "`as` {name:?} names step {} of this batch too, and a `check_same` reads one reading",
                    first + 1
                ),
            ));
        }
        named.push((name, i));
    }
    let mut bound: Vec<&str> = Vec::new();
    for (i, step) in parsed.iter().enumerate() {
        let Step::CheckSame(held_to) = step else {
            continue;
        };
        if matches!(held_to.target, Target::Point { .. }) {
            return Err(refused_step(
                i + 1,
                "a check_same reads an element, so its target is a text, an id or a ref, not a point",
            ));
        }
        if !bound.contains(&held_to.from.as_str()) {
            if bound.len() == CHECK_SAME_BINDINGS {
                return Err(refused_step(
                    i + 1,
                    &format!(
                        "a batch holds at most {CHECK_SAME_BINDINGS} readings for `check_same`, and this one holds another"
                    ),
                ));
            }
            bound.push(&held_to.from);
        }
        match named
            .iter()
            .find(|(name, _)| *name == held_to.from.as_str())
        {
            Some((_, at)) if *at < i => plan[i] = Some(*at),
            Some((_, at)) => {
                return Err(refused_step(
                    i + 1,
                    &format!(
                        "`from` {:?} names step {}, which comes after this one, and a `check_same` reads a step before it",
                        held_to.from,
                        at + 1
                    ),
                ));
            }
            None => {
                return Err(refused_step(
                    i + 1,
                    &format!(
                        "`from` {:?} names no earlier `check` of this batch with `as`",
                        held_to.from
                    ),
                ));
            }
        }
    }
    Ok(plan)
}

#[derive(Clone, Debug, Deserialize)]
pub struct BatchParams {
    pub steps: Vec<serde_json::Value>,
    /// Only `Autonomous` counts in a batch: a human approves one tap at a time.
    #[serde(default)]
    pub approval: Option<Approval>,
    #[serde(default)]
    pub approved: Option<Box<Approved>>,
    #[serde(default)]
    pub ask: Vec<Category>,
    pub timeout_ms: Option<u64>,
    pub expect_change_ms: Option<u64>,
    /// Standing orders for every step of the batch (decision D150).
    #[serde(default)]
    pub expect: Vec<String>,
    /// A step whose control is not on screen looks for the way to it.
    #[serde(default)]
    pub reach: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StepResult {
    pub summary: String,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub dismissed: Vec<Dismissed>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub rows: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub fields: Vec<FieldResult>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub verified: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub unverified: Option<crate::daemon::verify::Unverified>,
    /// The app that crashed or stopped answering, as this step's reply says it (decision D836).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub crashed: Option<Crashed>,
    /// Why this step changed nothing the tree shows, as a tap's reply says it (decision D1188).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub nochange: Option<phonedriver_core::nochange::NoChange>,
}

/// The step that failed: its 1-based position and the error as `Error::to_rpc` builds it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StepFailure {
    pub step: usize,
    pub error: serde_json::Value,
    /// A `set` step: the fields it set, the one it could not, and the ones it did not try.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub set: Option<SetStop>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BatchResult {
    pub ok: bool,
    /// The steps that ran and succeeded, in order.
    pub steps: Vec<StepResult>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub failed: Option<StepFailure>,
    pub settled: bool,
    pub settle_ms: u32,
    pub changed: bool,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub animating: Vec<Animating>,
    /// What changed from where the agent last looked to the end of the last step that ran.
    pub observation: Observation,
}

/// How the summary of a batch's `snapshot` step begins (decision D1190).
pub const READ: &str = "read ";

/// The refusal of a batch at its `step` (from 1), sent before any step ran: it says so, since a refusal of a step
/// that ran reads `step N of M failed` and lists what ran (decision D1191).
pub fn refused_step(step: usize, why: &str) -> String {
    format!("step {step}: {why}; no step ran")
}

/// Where the `device <id> · <model> · <os> · <size> · <orientation>` line is in a reply, if it has one. The screen
/// comes last in a reply, below a batch's steps and a shell command's output, so the last such line is the device's.
pub fn device_line_at(text: &str) -> Option<usize> {
    let lines: Vec<&str> = text.lines().collect();
    lines.iter().rposition(|l| {
        l.strip_prefix("device ").is_some_and(|rest| {
            let parts: Vec<&str> = rest.split(" · ").collect();
            parts.windows(2).any(|w| {
                w[0].ends_with("pt")
                    && w[0].contains('x')
                    && matches!(w[1], "portrait" | "landscape")
            })
        })
    })
}

/// What a person does on the screen of a phone they took over on the live page (decision D172). A touch's points are
/// fractions of the screen's width and height, so the page need not know the device's size in points.
#[derive(Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PersonInput {
    /// One finger: `[x, y, t_ms]` from the moment it went down. Two points at one place are a tap.
    Touch {
        path: Vec<[f32; 3]>,
    },
    Text {
        text: String,
    },
    Key {
        key: phonedriver_core::device::Key,
    },
    Button {
        button: phonedriver_core::device::Button,
    },
}

impl std::fmt::Debug for PersonInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PersonInput::Touch { path } => write!(f, "Touch({} points)", path.len()),
            PersonInput::Text { text } => write!(f, "Text({} chars)", text.chars().count()),
            PersonInput::Key { key } => write!(f, "Key({key:?})"),
            PersonInput::Button { button } => write!(f, "Button({button:?})"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Action, CheckSameParams, Step, Target, check_same_plan};

    use serde_json::json;

    /// The step a daemon older than `check_same` reads: no `Action` has its shape, so it is refused by name before any
    /// touch rather than run as an action that daemon can keep (decision D1325).
    #[test]
    fn a_check_same_step_is_not_an_action_an_older_daemon_can_run() {
        let step = json!({"kind": "check_same", "target": {"text": "Total"}, "from": "total"});
        assert_eq!(
            Step::parse(&step).unwrap(),
            Step::CheckSame(CheckSameParams {
                target: Target::Text {
                    text: "Total".into(),
                    role: None,
                },
                from: "total".into(),
            })
        );
        assert!(serde_json::from_value::<Action>(step.clone()).is_err());
        let extra = json!({"kind": "check_same", "target": {"text": "Total"}, "from": "total", "equals": "€1"});
        assert_eq!(
            Step::parse(&extra).unwrap_err(),
            "a check_same step takes only `target` and `from`, not `equals`"
        );
        let blank = json!({"kind": "check_same", "target": {"text": "Total"}, "from": " "});
        assert_eq!(
            Step::parse(&blank).unwrap_err(),
            "a check_same step's `from` is the `as` of an earlier `check` of this batch, and is not empty"
        );
        let unnamed = json!({"kind": "check_same", "target": {"text": "Total"}});
        assert!(
            Step::parse(&unnamed)
                .unwrap_err()
                .contains("missing field `from`")
        );
    }

    /// A whole batch's `check_same` grammar, settled before its first step runs (decision D1325): the earlier `check`
    /// each one reads, and a refusal for a name it does not have, a forward reference, a shared name, a point, and a
    /// ninth reading. A batch that holds nothing this way costs one look at each step's kind and no parse.
    #[test]
    fn a_check_same_plan_names_an_earlier_binding_and_refuses_every_other() {
        fn plan(steps: serde_json::Value) -> Result<Vec<Option<usize>>, String> {
            check_same_plan(steps.as_array().unwrap())
        }
        let check = |name: &str| json!({"kind": "check", "target": {"text": "Total"}, "as": name});
        let same =
            |from: &str| json!({"kind": "check_same", "target": {"text": "Total"}, "from": from});
        assert_eq!(
            plan(json!([check("a"), same("a")])),
            Ok(vec![None, Some(0)])
        );
        assert_eq!(
            plan(json!([check("a"), {"kind": "tap"}])),
            Ok(vec![None, None])
        );
        assert_eq!(
            plan(json!([check("a"), same("a"), same("a")])),
            Ok(vec![None, Some(0), Some(0)])
        );
        assert_eq!(
            plan(json!([check("a"), same("b")])).unwrap_err(),
            "step 2: `from` \"b\" names no earlier `check` of this batch with `as`; no step ran"
        );
        assert_eq!(
            plan(json!([same("b"), check("b")])).unwrap_err(),
            "step 1: `from` \"b\" names step 2, which comes after this one, and a `check_same` reads a step before it; no step ran"
        );
        assert_eq!(
            plan(json!([check("a"), check("a"), same("a")])).unwrap_err(),
            "step 2: `as` \"a\" names step 1 of this batch too, and a `check_same` reads one reading; no step ran"
        );
        let point =
            json!({"kind": "check_same", "target": {"point": {"x": 1.0, "y": 2.0}}, "from": "a"});
        assert_eq!(
            plan(json!([check("a"), point])).unwrap_err(),
            "step 2: a check_same reads an element, so its target is a text, an id or a ref, not a point; no step ran"
        );
        let nine: Vec<serde_json::Value> = (0..9)
            .flat_map(|i| [check(&format!("t{i}")), same(&format!("t{i}"))])
            .collect();
        assert_eq!(
            plan(json!(nine)).unwrap_err(),
            "step 18: a batch holds at most 8 readings for `check_same`, and this one holds another; no step ran"
        );
        let mut eight = nine[..16].to_vec();
        eight.push(same("t7"));
        let plan_of_eight: Vec<Option<usize>> = (0..17)
            .map(|i| match i {
                16 => Some(14),
                i if i % 2 == 1 => Some(i - 1),
                _ => None,
            })
            .collect();
        assert_eq!(plan(json!(eight)), Ok(plan_of_eight));
    }
}
