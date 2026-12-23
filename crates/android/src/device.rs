//! `AndroidDevice`: the `Device` port over the on-device agent.

use async_trait::async_trait;
use phonedriver_core::calendar::CalendarNames;
use phonedriver_core::device::{
    App, AppId, AppOp, Button, Capabilities, ClipboardOp, DeviceApps, DeviceCore,
    DeviceEnvironment, DeviceEvent, DeviceFiles, DeviceInfo, DeviceInput, DeviceObserve,
    DeviceScreen, DisplayMode, FieldWindow, FillField, Filled, FrameRef, Gesture, Image,
    ImageFormat, Installed, Key, LogReply, LogRequest, Profile, Quality, Recorded, Result,
    ScreenState, ShellReply, ShellRequest, Shortcut, TextInput, Touch, Url, WebPage,
};
use phonedriver_core::element::Actions;
use phonedriver_core::error::{Error, Op};
use phonedriver_core::files::Shelf;
use phonedriver_core::geometry::{Rect, Size};
use phonedriver_core::gesture;
use phonedriver_core::network::{LogWait, LogWaited, NetworkView};
use phonedriver_core::notice::Notices;
use phonedriver_core::raw::{NodeFlags, RawNode, RawTree};
use phonedriver_core::settings::{SettingOp, SettingReply, SettingsIndex};
use phonedriver_video::frame_store::FrameStore;
use phonedriver_video::image::{encode_png, scaled_size};
use phonedriver_video::stream::VideoStream;
use serde_json::{Value, json};
use tokio::sync::{broadcast, watch};

use crate::adb::{Adb, ShellPacket};
use crate::agent::{Agent, AgentLog, Farewell, Launched};
use crate::console;
use crate::control::Control;
use crate::devtools;
use crate::dumped;
use crate::logs;
use crate::map;
use crate::network;
use crate::notifications;
use crate::profile;
use crate::settings;

/// How long before its lift a scroll says it rested; the time is stamped, not spent (decision D1360).
const REST_MS: u32 = 150;
const FIRST_FRAME_WAIT: std::time::Duration = std::time::Duration::from_secs(2);
/// How much longer a lit screen's first frame is waited for. A software encoder on a loaded API 37 emulator gave its
/// first frame up to 5 s late.
const LATE_FRAME_WAIT: std::time::Duration = std::time::Duration::from_secs(8);
/// An agent that has not answered a barrier within this is gone. On a loaded API 37 emulator it answered within
/// 323 ms.
const BARRIER_WAIT: std::time::Duration = std::time::Duration::from_millis(1500);
/// How long past what the agent said it was behind an answered barrier is waited for in the stream. On a loaded API 37
/// emulator it came up to 13.1 s past, and a verdict of gone after 1.5 s ended recordings on a live emulator (D656).
const BEHIND_WAIT: std::time::Duration = std::time::Duration::from_secs(30);
/// How long `record start` waits for the full-size stream's first picture. On a loaded API 37 emulator a new encoder's
/// first keyframe came 247 to 646 ms after it was asked for (D320).
const FULL_SIZE_WAIT: std::time::Duration = std::time::Duration::from_secs(3);
/// The finger `press fingerprint` touches the sensor with, which is the one to enroll with, and one that is
/// never enrolled.
const ENROLLED_FINGER: u32 = 1;
const OTHER_FINGER: u32 = 2;
const EVENT_BACKLOG: usize = 64;
/// What an Android device can do. Each flag is named, so one added to `Capabilities` is off here until it is.
const CAPABILITIES: Capabilities = Capabilities::TREE
    .union(Capabilities::FRAMES)
    .union(Capabilities::SCREENSHOT)
    .union(Capabilities::GESTURE)
    .union(Capabilities::MULTI_TOUCH)
    .union(Capabilities::KEY)
    .union(Capabilities::BUTTON)
    .union(Capabilities::OPEN_URL)
    .union(Capabilities::TEXT_PASTE)
    .union(Capabilities::TEXT_SET)
    .union(Capabilities::TEXT_KEYS)
    .union(Capabilities::CLIPBOARD)
    .union(Capabilities::APPS)
    .union(Capabilities::LAUNCH)
    .union(Capabilities::FOREGROUND)
    .union(Capabilities::SHELL)
    .union(Capabilities::POWER_EVENTS);

pub struct AndroidDevice {
    adb: Adb,
    serial: String,
    named: String,
    info: DeviceInfo,
    hidden_display: Option<u32>,
    display: crate::agent::DisplaySize,
    api: u32,
    density: f32,
    // Before `control`: dropping a split write half shuts the socket's sending side, and the goodbye goes first.
    farewell: Farewell,
    control: Control,
    video: VideoStream,
    events: broadcast::Sender<DeviceEvent>,
    log: AgentLog,
    launched: std::sync::Arc<Launched>,
    settings: tokio::sync::OnceCell<std::sync::Arc<SettingsIndex>>,
    net: devtools::Follower,
    crashes: Option<crate::crashes::Tail>,
    trees: crate::treecache::TreeMemo,
    zones: crate::zones::Zones,
    /// How far down a hidden display's own status bar reached on the last tree read.
    hidden_bar: std::sync::Mutex<Option<f32>>,
    late_key: std::sync::atomic::AtomicBool,
    placed: std::sync::atomic::AtomicBool,
    aim: std::sync::Mutex<Option<(Vec<i32>, std::time::Instant)>>,
    keys_for: std::sync::Mutex<Option<KeysFor>>,
    lane: Option<String>,
    profile: std::sync::Mutex<Option<Profile>>,
}

/// A device dropped while both of its streams run was let go on purpose, and says goodbye; one whose stream ended may
/// be wanted again over another connection (decision D820).
impl Drop for AndroidDevice {
    fn drop(&mut self) {
        if self.video.ended() || self.control.ended() {
            self.farewell.unsaid();
        }
    }
}

/// How long what a touch was aimed at holds: an aim older than this belongs to a call that sent nothing.
const AIM_LIFE: std::time::Duration = std::time::Duration::from_secs(3);

/// What `keys_for` named for the next send, and when.
type KeysFor = (String, Option<FieldWindow>, std::time::Instant);

fn key_press(keycode: i32) -> Value {
    json!({"op": "key", "keycode": keycode, "action": "press"})
}

/// The console's `network speed` and `network delay` for `link`, and whether airplane mode is on (decisions D488 and
/// D1144). `lossy` is a slow link whose delay jumps between 300 and 1500 ms (`delay min:max`, in ms) at 128 kbit/s up
/// and 384 down (`speed up:down`): the console cannot drop packets.
fn shaping(link: Option<phonedriver_core::sensor::Link>) -> (&'static str, &'static str, bool) {
    use phonedriver_core::sensor::Link;
    match link {
        None => ("full", "none", false),
        Some(Link::Offline) => ("full", "none", true),
        Some(Link::G2) => ("edge", "edge", false),
        Some(Link::G3) => ("umts", "umts", false),
        Some(Link::Lte) => ("lte", "none", false),
        Some(Link::Lossy) => ("128:384", "300:1500", false),
    }
}

/// The `user_rotation` that turns the default display to landscape or portrait. Quarter 0 is the panel's natural
/// orientation, which is landscape on most tablets; `display` is any reading of the display and its rotation.
fn user_rotation(display: crate::agent::DisplaySize, landscape: bool) -> u8 {
    let natural_landscape = if display.rotation.is_multiple_of(2) {
        display.w > display.h
    } else {
        display.h > display.w
    };
    u8::from(landscape != natural_landscape)
}

/// A console that wants a token nobody gave is a refusal the person can fix, not a broken connection.
fn console_failed(detail: String) -> Error {
    if detail.starts_with(console::NEEDS_TOKEN) {
        Error::Refused { detail }
    } else {
        Error::Transport { detail }
    }
}

/// Why a semantic long press was not performed: a node the caller resolved, refused before the platform was asked, or
/// declined by it once asked (decision D1328). Each is a reply with the node named, never a fallback to a held finger
/// at the same place, whose cost is the wait the action exists to remove.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Refusal {
    /// The agent cannot read a node's identity, so no node can be named at all.
    Identity,
    /// No node of the fresh read carries the identity the caller resolved.
    Gone,
    /// More than one does.
    Ambiguous,
    /// The node is not in the window the call was aimed at.
    Window,
    /// Its window is not of the app the call was aimed at.
    App,
    /// It has moved, changed size or changed kind since it was read.
    Moved,
    /// It is not visible to the user now.
    Hidden,
    /// It is disabled now.
    Disabled,
    /// It has no area on the screen now.
    Area,
    /// Another window is drawn over it now.
    Covered,
    /// It does not offer a long click now.
    Unsupported,
    /// The agent's walk stopped before it reached the node.
    Unwalked,
    /// The app answered the action with `false`: it was asked once and not again.
    Declined,
}

impl Refusal {
    fn say(self, app: &AppId, target: &RawNode) -> String {
        let named = name(target);
        match self {
            Refusal::Identity => "this agent cannot read a node's identity (getSourceNodeId), so no node can be asked for a long click, and nothing was sent".into(),
            Refusal::Gone => format!("{named} is not on the screen any more, so nothing was sent"),
            Refusal::Ambiguous => format!("{named} names more than one node on the screen, so which one to press cannot be told, and nothing was sent"),
            Refusal::Window => format!("{named} is no longer in the window it was read in, so nothing was sent"),
            Refusal::App => format!("{named} is not in {} now, so nothing was sent", app.0),
            Refusal::Moved => format!("{named} has moved or changed since it was read, so nothing was sent"),
            Refusal::Hidden => format!("{named} is not visible to the user now, so nothing was sent"),
            Refusal::Disabled => format!("{named} is disabled"),
            Refusal::Area => format!("{named} has no area on the screen now, so nothing was sent"),
            Refusal::Covered => format!("a window is drawn over {named} now, so nothing was sent"),
            Refusal::Unsupported => format!("{named} does not offer a long click, so nothing was sent"),
            Refusal::Unwalked => format!("the screen is too large to walk to {named}, so nothing was sent"),
            Refusal::Declined => format!("{named} did not take the long click: the app answered the action with false, so it was asked once and not again, and no finger was sent"),
        }
    }
}

/// How a refusal names the node it was about: its label, else its id, else what it is.
fn name(n: &RawNode) -> String {
    match (&n.label, &n.resource_id) {
        (Some(label), _) => format!("{label:?}"),
        (None, Some(id)) => format!("#{id}"),
        (None, None) => format!("the {} node", n.role.name()),
    }
}

/// The request that asks `ACTION_LONG_CLICK` of `asked`, checked against `fresh`: the read of the screen taken for
/// this call, on which one node carries the identity the caller resolved, in that node's own window, of `app`, with the
/// bounds it was read at, visible to the user, enabled, with an area, offering a long click and clear of any window
/// drawn over it (decision D1328). The request names that node, never a point on the glass.
fn long_click_request(
    fresh: &RawTree,
    app: &AppId,
    asked: &RawNode,
) -> std::result::Result<Value, Refusal> {
    let id = asked.source_id.as_deref().ok_or(Refusal::Identity)?;
    let mut found = None;
    let mut count = 0;
    for (i, n) in fresh.nodes.iter().enumerate() {
        if n.source_id.as_deref() == Some(id) {
            count += 1;
            found = Some(i);
        }
    }
    let Some(at) = found else {
        return Err(Refusal::Gone);
    };
    if count > 1 {
        return Err(Refusal::Ambiguous);
    }
    let node = &fresh.nodes[at];
    let Some(window) = fresh.windows.iter().find(|w| w.id == node.window) else {
        return Err(Refusal::Window);
    };
    if window.id != asked.window {
        return Err(Refusal::Window);
    }
    if window.package.as_deref() != Some(app.0.as_str()) {
        return Err(Refusal::App);
    }
    if node.bounds != asked.bounds {
        return Err(Refusal::Moved);
    }
    if !node
        .flags
        .contains(NodeFlags::VISIBLE | NodeFlags::VISIBLE_TO_USER)
    {
        return Err(Refusal::Hidden);
    }
    if !node.flags.contains(NodeFlags::ENABLED) {
        return Err(Refusal::Disabled);
    }
    if node.bounds.area() <= 0.0 {
        return Err(Refusal::Area);
    }
    if !node.actions.contains(Actions::LONG_PRESS) {
        return Err(Refusal::Unsupported);
    }
    if covered(fresh, window.id, node.bounds) {
        return Err(Refusal::Covered);
    }
    let b = node.bounds;
    let package = app.0.as_str();
    Ok(json!({
        "op": "long_click",
        "node": id,
        "window": window.id,
        "package": package,
        "class": &node.class,
        "area": [b.x, b.y, b.x + b.w, b.y + b.h],
    }))
}

/// Whether a window of the read is drawn over `bounds` of window `id`: one with a higher layer that meets it. The
/// system's edge bars are not in a read, so what this catches is a dialog, the shade, an overlay or the keyboard.
fn covered(tree: &RawTree, id: i32, bounds: Rect) -> bool {
    let Some(own) = tree.windows.iter().find(|w| w.id == id) else {
        return true;
    };
    tree.windows
        .iter()
        .any(|w| w.id != id && w.layer > own.layer && w.bounds.clip(bounds).is_some())
}

/// What the agent answered to `ACTION_LONG_CLICK`: the one dispatch, or why nothing was. Nothing here asks again and
/// nothing falls back to a touch, whether or not the platform was reached (decision D1328).
fn long_click_reply(app: &AppId, target: &RawNode, reply: &Value) -> Result<()> {
    if reply["aim_changed"].as_bool() == Some(true) {
        return Err(Error::Refused {
            detail: phonedriver_core::device::AIM_CHANGED.into(),
        });
    }
    let refused = |why: Refusal| {
        Err(Error::Refused {
            detail: why.say(app, target),
        })
    };
    if let Some(key) = reply["refused"].as_str() {
        return refused(match key {
            "identity" => Refusal::Identity,
            "none" => Refusal::Gone,
            "ambiguous" => Refusal::Ambiguous,
            "window" => Refusal::Window,
            "package" => Refusal::App,
            "class" | "moved" => Refusal::Moved,
            "hidden" => Refusal::Hidden,
            "disabled" => Refusal::Disabled,
            "area" => Refusal::Area,
            "covered" => Refusal::Covered,
            "unsupported" => Refusal::Unsupported,
            "limit" => Refusal::Unwalked,
            other => {
                return Err(Error::Transport {
                    detail: format!(
                        "the agent refused a long click for a reason this daemon does not know ({other})"
                    ),
                });
            }
        });
    }
    match reply["dispatched"].as_bool() {
        Some(true) => Ok(()),
        Some(false) => refused(Refusal::Declined),
        None => Err(Error::Transport {
            detail:
                "the agent's long click reply says neither that it dispatched nor why it did not"
                    .into(),
        }),
    }
}

/// Every reason the agent gives for not setting the text of a field of a `fill`, in the order its checks run.
const FILL_REFUSALS: [&str; 15] = [
    "identity",
    "window",
    "package",
    "none",
    "ambiguous",
    "class",
    "moved",
    "hidden",
    "disabled",
    "area",
    "covered",
    "unsupported",
    "uneditable",
    "sensitive",
    "declined",
];

/// The one request that sets the text of `fields` of `app`, each naming its own node and the class and bounds it was
/// read at, so the agent checks every field against a walk taken now and asks the platform's own set for it. No point
/// and no finger is in it (decisions D1328, D1357).
fn fill_request(app: &AppId, fields: &[FillField]) -> Value {
    let entries: Vec<Value> = fields
        .iter()
        .map(|f| {
            let n = &f.node;
            let b = n.bounds;
            json!({
                "package": app.0,
                "node": n.source_id,
                "window": n.window,
                "class": &n.class,
                "area": [b.x, b.y, b.x + b.w, b.y + b.h],
                "text": f.text,
                "sensitive": f.sensitive,
            })
        })
        .collect();
    json!({"op": "fill", "fields": entries})
}

/// What the agent answered to a `fill`: how many of its fields it set before the first it refused. The caller sets
/// that field and every later one the way it always has, so the reason is not carried: a reason this daemon does not
/// know is a transport error, as an unknown long click's is (decision D1328).
fn fill_reply(reply: &Value) -> Result<Filled> {
    let set = reply["set"]
        .as_u64()
        .map(|n| n as usize)
        .ok_or_else(|| Error::Transport {
            detail: format!("the agent's fill reply does not say how many fields it set: {reply}"),
        })?;
    match reply["refused"].as_str() {
        Some(why) if !FILL_REFUSALS.contains(&why) => Err(Error::Transport {
            detail: format!(
                "the agent refused a fill for a reason this daemon does not know ({why})"
            ),
        }),
        _ => Ok(Filled { set }),
    }
}

impl AndroidDevice {
    /// Deploys and starts the agent on `serial`, connects both streams, and starts decoding video. It returns
    /// once the first frame has been decoded, so settle and screenshots have a picture from the start. A screen
    /// that is off and a hidden display may draw nothing: there it returns after 2 s without one. Otherwise a
    /// stream that closes, or stays quiet for 10 s, is an error (D562).
    /// `info().screen` is the size at connect time; a later rotation arrives as `DeviceEvent::DisplayChanged`.
    /// Dropping the last device of an agent says goodbye to it, and it ends at once.
    /// With a `lane`, the device works on a hidden display of its own beside the device's other lanes, and its id is
    /// `android:<serial>+<lane>` (decision D73).
    pub async fn connect(
        adb: &Adb,
        serial: &str,
        display: DisplayMode,
        lane: Option<&str>,
    ) -> Result<AndroidDevice> {
        AndroidDevice::connect_as(adb, serial, serial, display, lane, None).await
    }

    /// `connect` over the connection `serial` to a device whose id names `named`, which may be another of its
    /// connections and need not be listed (decision D818). The agent this daemon already runs for `named` is used.
    pub async fn connect_as(
        adb: &Adb,
        serial: &str,
        named: &str,
        display: DisplayMode,
        lane: Option<&str>,
        boot: Option<&str>,
    ) -> Result<AndroidDevice> {
        let id = match lane {
            Some(lane) => format!("android:{named}+{lane}"),
            None => format!("android:{named}"),
        };
        let mut timing = crate::launch_timing::Connect::asked(id.clone());
        let Agent {
            farewell,
            control,
            video,
            hello,
            log,
            launched,
        } = Agent::start_timed(adb, serial, named, display, lane, boot, timing.as_mut()).await?;
        let density = hello.density;
        let (events, _) = broadcast::channel(EVENT_BACKLOG);
        let screen_long_pt = hello.display.w.max(hello.display.h) as f32 / density;
        let video = VideoStream::spawn(video, FrameStore::fitted(screen_long_pt));
        let has = match lane {
            Some(lane) => profile::of_lane(&shell_of(adb, serial), lane).await?,
            None => None,
        };
        let crashes = (!launched.crash_push)
            .then(|| crate::crashes::Tail::follow(adb.clone(), serial.to_string()));
        let device = AndroidDevice {
            lane: lane.map(str::to_string),
            profile: std::sync::Mutex::new(has),
            adb: adb.clone(),
            serial: serial.to_string(),
            named: named.to_string(),
            info: DeviceInfo {
                id: id.clone(),
                model: hello.model,
                os: format!("Android API {}", hello.api),
                screen: Size {
                    w: hello.display.w as f32 / density,
                    h: hello.display.h as f32 / density,
                },
                density,
                capabilities: CAPABILITIES,
            },
            hidden_display: hello.hidden_display,
            display: hello.display,
            api: hello.api,
            density,
            control: Control::new(id, control, density, events.clone()),
            video,
            farewell,
            zones: crate::zones::Zones::default(),
            hidden_bar: Default::default(),
            late_key: std::sync::atomic::AtomicBool::new(false),
            placed: std::sync::atomic::AtomicBool::new(false),
            aim: std::sync::Mutex::new(None),
            keys_for: std::sync::Mutex::new(None),
            events,
            log,
            launched,
            settings: tokio::sync::OnceCell::new(),
            net: devtools::Follower::default(),
            crashes,
            trees: Default::default(),
        };
        let hidden = device.hidden_display.is_some();
        let waiting = timing.as_ref().map(|_| std::time::Instant::now());
        let picture = first_picture(
            &device.video,
            &device.info.id,
            FIRST_FRAME_WAIT,
            LATE_FRAME_WAIT,
            async { Ok(hidden || !device.screen_state().await?.on) },
        );
        // The first touch asks for these, and they are read by the time the picture is here.
        let zones = async {
            device.gesture_zones().await;
            std::future::pending().await
        };
        tokio::select! {
            biased;
            picture = picture => picture,
            never = zones => never,
        }
        .inspect_err(|_| {
            eprintln!(
                "the screen stream of {} did not start; the agent said: {}",
                device.info.id,
                video_lines(&device.log.recent()).join(" | ")
            )
        })?;
        if let (Some(timing), Some(waiting)) = (timing.as_mut(), waiting) {
            timing.took("first_frame", "connect", waiting);
        }
        Ok(device)
    }

    fn emulator(&self) -> bool {
        [&self.serial, &self.named]
            .iter()
            .any(|s| s.starts_with("emulator-"))
    }

    /// The Android user a lane's own apps run as: its profile's, or the main user's. `None` off a lane, where an app
    /// command keeps meaning what it meant before lanes had users.
    fn lane_user(&self) -> Option<u32> {
        self.profile()
            .map(|p| p.user)
            .or_else(|| self.lane.as_ref().map(|_| 0))
    }

    /// `request`, to be carried out as the lane's profile when it has one.
    fn for_the_profile(&self, mut request: Value) -> Value {
        if let Some(p) = self.profile() {
            request["user"] = json!(p.user);
        }
        request
    }

    /// Refuses what reads or changes the main user whatever user is asked for, on a lane that runs as another.
    fn main_user_only(&self, what: &str) -> Result<()> {
        match self.profile() {
            Some(p) => Err(Error::Refused {
                detail: format!(
                    "{what} would read or change the main user, not this lane's profile (Android user {}), so it is refused here: use the device without a lane, or a lane without a profile",
                    p.user
                ),
            }),
            None => Ok(()),
        }
    }

    async fn dumped_notifications(&self, now_ms: u64) -> Result<Notices> {
        let unread = || Error::Transport {
            detail: "the notification service did not name its notifications".into(),
        };
        let named = self.printed(dumped::RECORDS).await?;
        let mut read = Vec::new();
        for (package, records) in dumped::records(&named).ok_or_else(unread)? {
            let words = match dumped::command(&package) {
                Some(command) => {
                    let dump = self.printed(&command).await?;
                    dumped::words(&String::from_utf8_lossy(&dump), &package, &records)
                }
                None => Err("a name that is no package's".to_string()),
            };
            read.push((package, words));
        }
        Ok(dumped::notices(now_ms, read))
    }

    async fn printed(&self, command: &str) -> Result<Vec<u8>> {
        let out = tokio::time::timeout(DUMP_LIMIT, self.adb.shell(&self.serial, command))
            .await
            .map_err(|_| Error::Transport {
                detail: format!("`{command}` did not end within {} s", DUMP_LIMIT.as_secs()),
            })??;
        Ok(out.stdout)
    }

    async fn pm(&self, cmd: &str) -> Result<String> {
        let out = self.adb.shell(&self.serial, cmd).await?.stdout_text();
        let last = out
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("");
        if last.trim() == "Success" {
            Ok(out)
        } else {
            Err(Error::Transport {
                detail: format!("`{cmd}` said: {}", last.trim()),
            })
        }
    }

    /// A connection to the emulator's console and the token it may ask for, or why there is none. `op` is what
    /// a refusal names.
    async fn console(
        &self,
        op: Op,
        phone: &'static str,
    ) -> Result<(tokio::net::TcpStream, Option<String>)> {
        let port = console::port(&self.serial)
            .or_else(|| console::port(&self.named))
            .ok_or(Error::Unsupported { op, reason: phone })?;
        let token = console::token();
        let stream = if self.adb.is_local() {
            console::connect(&format!("127.0.0.1:{port}"))
                .await
                .map_err(|detail| Error::Transport { detail })?
        } else {
            // Behind `ADB_SERVER_SOCKET` the console's machine is not this one. The emulator's own network gives
            // its host's loopback the address 10.0.2.2, so `nc` on the device reaches the console.
            self.adb
                .exec_stream(&self.serial, &format!("nc 10.0.2.2 {port}"))
                .await?
        };
        Ok((stream, token))
    }

    /// `avd snapshot <verb> <name>` on this emulator's console (decision D161); an empty `name` is `list`.
    async fn snapshot(&self, verb: &str, name: &str) -> Result<String> {
        let (stream, token) = self
            .console(
                Op::App,
                "only an Android emulator can save its whole state; a phone has no console",
            )
            .await?;
        let name = (!name.is_empty()).then_some(name);
        console::snapshot_on(stream, token.as_deref(), verb, name)
            .await
            .map_err(console_failed)
    }

    /// Puts this emulator on `link`, or back to full speed (`None`), through the console's speed and delay and, for
    /// `offline`, airplane mode (decision D488): the console has no way to cut the network.
    async fn set_network(&self, link: Option<phonedriver_core::sensor::Link>) -> Result<()> {
        let (speed, delay, offline) = shaping(link);
        for command in [
            format!("network speed {speed}"),
            format!("network delay {delay}"),
        ] {
            let (stream, token) = self
                .console(
                    Op::Sensor,
                    "a phone's network is its own: phonedriver can slow or cut only an emulator's. Use an emulator",
                )
                .await?;
            console::command_on(stream, token.as_deref(), &command)
                .await
                .map_err(|detail| Error::Transport { detail })?;
        }
        crate::sensor::airplane(&self.adb, &self.serial, offline).await
    }

    /// Touches the emulator's fingerprint sensor through its console (decision D63).
    async fn touch_sensor(&self, finger: u32) -> Result<()> {
        let (stream, token) = self
            .console(
                Op::Button,
                "a phone's fingerprint sensor takes its owner's finger; only an emulator's can be touched from here",
            )
            .await?;
        console::touch_sensor_on(stream, token.as_deref(), finger)
            .await
            .map_err(console_failed)
    }

    async fn play(&self, g: Gesture, rest: bool, rested: bool) -> Result<()> {
        let length = g
            .fingers
            .iter()
            .filter_map(|f| f.last())
            .map(|p| p.t_ms)
            .max()
            .unwrap_or(0);
        let mut request = map::gesture_request(&g, self.density, rest);
        if rested {
            request["rested"] = true.into();
        }
        let aimed = self
            .aim
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
            .filter(|(_, at)| at.elapsed() < AIM_LIFE);
        if let Some((windows, _)) = aimed {
            request["aim"] = windows.into();
        }
        let reply = self
            .timed(
                Op::Gesture,
                request,
                std::time::Duration::from_millis(length.into()),
            )
            .await?;
        if reply["aim_changed"].as_bool() == Some(true) {
            return Err(Error::Refused {
                detail: phonedriver_core::device::AIM_CHANGED.into(),
            });
        }
        Ok(())
    }

    async fn simple(&self, op: Op, req: Value) -> Result<Value> {
        self.timed(op, req, std::time::Duration::ZERO).await
    }

    /// The tree a `tree` reply stands for, with what every read of the agent's screen asks of a reply: the navigation
    /// zones it carries kept, the memo kept as the tree the next reply may be told in terms of, the phone's own screen
    /// off taken from it, the bar of a hidden display left out, and a web view's page followed.
    fn tree_of(
        &self,
        held: Option<std::sync::Arc<crate::treecache::Held>>,
        reply: &Value,
    ) -> Result<RawTree> {
        self.zones.hear(reply);
        let mut tree = self.trees.accept(held, reply, self.density)?;
        tree.screen_off = reply["off"].as_bool().unwrap_or(false);
        if self.hidden_display.is_some() {
            *self.hidden_bar.lock().unwrap_or_else(|e| e.into_inner()) = tree.status_bar;
            phonedriver_core::taken::leave_out_taskbar(&mut tree);
        } else {
            phonedriver_core::taken::leave_out_navigation_bar(&mut tree);
        }
        crate::treecache::report(&self.trees, &self.info.id, reply, &tree, self.density);
        if let Some(app) = web_view_app(&tree) {
            self.net.saw(&self.adb, &self.serial, &app);
        }
        Ok(tree)
    }

    async fn full_size_recording(&self, path: &std::path::Path, fps: Option<u32>) -> Result<()> {
        let size = full_size(&self.video, FULL_SIZE_WAIT, fps, |req| {
            self.simple(Op::Record, req)
        })
        .await?;
        self.video_caught_up(Op::Record).await?;
        if fps.is_some() {
            stream_shows(&self.video, size, FULL_SIZE_WAIT).await?;
        }
        self.video
            .record_start(path)
            .map_err(|e| Error::Transport {
                detail: format!("cannot record to {}: {e}", path.display()),
            })?;
        if let Err(e) = self.simple(Op::Record, json!({"op": "sync_frame"})).await {
            let _ = self.video.record_stop();
            return Err(e);
        }
        Ok(())
    }

    /// A request whose answer also reads the device's clock, which places the video's frames on this computer's
    /// (D221, D269).
    async fn timed(&self, op: Op, req: Value, runs_for: std::time::Duration) -> Result<Value> {
        let sent = std::time::Instant::now();
        let reply = self.control.request(op, req, runs_for).await?;
        if let Some(device_us) = reply["now_us"].as_u64() {
            self.video.clock(phonedriver_core::device::ClockSample {
                sent,
                received: std::time::Instant::now(),
                device_us,
            });
        }
        Ok(reply)
    }

    async fn video_caught_up(&self, op: Op) -> Result<()> {
        caught_up(&self.video, &self.info.id, BARRIER_WAIT, |number| {
            self.simple(op, barrier_request(number))
        })
        .await
        .map(|_| ())
    }

    async fn press(&self, op: Op, keycode: i32) -> Result<()> {
        let reply = self.simple(op, key_press(keycode)).await?;
        self.keyed(&reply);
        Ok(())
    }

    /// Sends a request that types, for the app and window `keys_for` named: the agent sends nothing when another app
    /// would get the keys, and answers with that app (decision D924), or when a window beside the field's keeps input
    /// focus, and answers with that window (D948).
    async fn send_keys(&self, op: Op, mut request: Value) -> Result<()> {
        let meant = self
            .keys_for
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
            .filter(|(_, _, at)| at.elapsed() < AIM_LIFE);
        if let Some((app, window, _)) = &meant {
            request["app"] = app.as_str().into();
            if let Some(w) = window {
                request["window"] = json!({"id": w.id, "beside": w.beside});
            }
        }
        let meant = meant.map(|(app, _, _)| app);
        let mut reply = self.simple(op, request.clone()).await?;
        if let (Some(meant), Some(moved)) = (&meant, reply["focus_moved"].as_str()) {
            let activities = self
                .adb
                .shell(&self.serial, "dumpsys activity activities")
                .await?
                .stdout_text();
            if crate::keys::same_app(&activities, meant, moved) {
                request["app"] = moved.into();
                reply = self.simple(op, request).await?;
            }
        }
        if let Some(moved) = reply["focus_moved"].as_str() {
            return Err(Error::Refused {
                detail: format!("{}{moved}", phonedriver_core::device::KEYS_ELSEWHERE),
            });
        }
        if let Some(window) = reply["window_focus"].as_i64() {
            return Err(Error::Refused {
                detail: format!("{}{window}", phonedriver_core::device::KEYS_IN_WINDOW),
            });
        }
        if reply["no_focus"].as_bool() == Some(true) {
            return Err(Error::Refused {
                detail: phonedriver_core::device::NO_INPUT_FOCUS.into(),
            });
        }
        self.keyed(&reply);
        Ok(())
    }

    /// Notes a key the agent sent that waited past the keyboard's turn: `key_ms` is the longest a key took from its
    /// DOWN to its UP being handled, and an app logs `Timeout waiting for IME to handle input event after 2500 ms`
    /// before it handles a key the keyboard has not answered (decision D319).
    fn keyed(&self, reply: &Value) {
        if reply["key_ms"]
            .as_u64()
            .is_some_and(|ms| ms >= map::KEYBOARD_TURN_MS)
        {
            self.late_key
                .store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }

    /// Runs one of the Settings app's functions and returns its JSON. Older Android has no `app_function`
    /// service; a build whose Settings lacks the function answers "App function not found".
    async fn settings_function(&self, function: &str, parameters: &Value) -> Result<String> {
        let out = self
            .adb
            .shell(&self.serial, &settings::command(function, parameters))
            .await?;
        let text = out.stdout_text();
        if text.trim_start().starts_with('{') {
            return Ok(text);
        }
        let said = format!("{text}{}", String::from_utf8_lossy(&out.stderr));
        if said.contains("Can't find service") || said.contains("App function not found") {
            return Err(Error::Unsupported {
                op: Op::Setting,
                reason: "this device has no settings to read or write by key (Android 17 has them); use `shell`, or the Settings app",
            });
        }
        let first = said.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
        Err(Error::Refused {
            detail: format!("the Settings app did not run {function}: {}", first.trim()),
        })
    }

    async fn pm_permissions(&self, verb: &str, app: &AppId, permissions: &[String]) -> Result<()> {
        package_name(app)?;
        let own = user_flag(self.profile().map(|p| p.user));
        let mut full = Vec::new();
        for name in permissions {
            let permission = permission_name(name)?;
            let out = self
                .adb
                .shell(
                    &self.serial,
                    &format!("pm {verb}{own} {} {permission}", app.0),
                )
                .await?;
            let text = format!(
                "{}{}",
                out.stdout_text(),
                String::from_utf8_lossy(&out.stderr)
            );
            if out.exit_code != 0 || text.contains("Exception") || text.contains("Error") {
                let first = text.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
                return Err(Error::Transport {
                    detail: format!("`pm {verb} {} {permission}` said: {}", app.0, first.trim()),
                });
            }
            full.push(permission);
        }
        let dump = self
            .adb
            .shell(
                &self.serial,
                &format!(
                    "dumpsys package {} | grep -E 'granted=|^ *User [0-9]+:'",
                    app.0
                ),
            )
            .await?
            .stdout_text();
        for permission in &full {
            let user = self.profile().map_or(0, |p| p.user);
            if let Some(why) = unapplied(&dump, verb, permission, user) {
                return Err(Error::Refused {
                    detail: format!("`pm {verb} {} {permission}` changed nothing: {why}", app.0),
                });
            }
        }
        Ok(())
    }
}

#[async_trait]
impl DeviceCore for AndroidDevice {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }
    fn sever(&self) {
        self.control.sever();
    }
    fn agent(&self) -> Option<String> {
        Some(self.launched.name.clone())
    }
    fn hidden_display(&self) -> Option<u32> {
        self.hidden_display
    }
    fn profile(&self) -> Option<Profile> {
        self.profile
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
    async fn profile_new(&self, apps: &[AppId]) -> Result<(Profile, bool)> {
        for app in apps {
            package_name(app)?;
        }
        let Some(lane) = self.lane.as_deref() else {
            return Err(Error::Refused {
                detail: "a profile goes on a lane".into(),
            });
        };
        let (made, new) =
            profile::give(&shell_of(&self.adb, &self.serial), &self.serial, lane, apps).await?;
        *self.profile.lock().unwrap_or_else(|e| e.into_inner()) = Some(made.clone());
        Ok((made, new))
    }
    async fn profile_remove(&self) -> Result<Option<Profile>> {
        let Some(had) = self.profile() else {
            return Ok(None);
        };
        profile::remove(&shell_of(&self.adb, &self.serial), had.user).await?;
        *self.profile.lock().unwrap_or_else(|e| e.into_inner()) = None;
        Ok(Some(had))
    }
    fn call_begins(&self, only_looks: bool) {
        self.trees.call_begins(only_looks)
    }
    fn take_remarks(&self) -> Vec<String> {
        self.trees.take_remarks()
    }
    fn events(&self) -> broadcast::Receiver<DeviceEvent> {
        self.events.subscribe()
    }
    async fn screen_state(&self) -> Result<ScreenState> {
        let reply = self.simple(Op::Foreground, json!({"op": "power"})).await?;
        Ok(ScreenState {
            on: reply["screen_on"].as_bool().unwrap_or(true),
            locked: reply["locked"].as_bool().unwrap_or(false),
            secure: reply["secure_keyguard"].as_bool().unwrap_or(false),
            assumed: reply["lock_assumed"].as_bool().unwrap_or(false),
            focused: reply["focused"].as_bool().unwrap_or(true),
        })
    }
    async fn hardware_serial(&self) -> Result<Option<String>> {
        Ok(Some(self.adb.hardware_serial(&self.serial).await?))
    }
    async fn wake(&self) -> Result<()> {
        self.simple(Op::Button, json!({"op": "wake"})).await?;
        Ok(())
    }
    async fn resume(&self) -> Result<()> {
        self.simple(Op::Button, json!({"op": "resume"})).await?;
        Ok(())
    }
}

#[async_trait]
impl DeviceScreen for AndroidDevice {
    async fn tree(&self) -> Result<RawTree> {
        let held = self.trees.held();
        let request = self.trees.request(held.as_deref());
        let reply = self.simple(Op::Tree, request).await?;
        self.tree_of(held, &reply)
    }
    fn frames(&self) -> Option<watch::Receiver<FrameRef>> {
        Some(self.video.store.subscribe())
    }
    fn frames_after(&self, seq: u64) -> Vec<FrameRef> {
        self.video.store.after(seq)
    }
    fn motion(&self) -> Option<std::sync::Arc<phonedriver_core::motion::Tracker>> {
        Some(self.video.store.motion())
    }
    async fn stream_current(&self) -> Option<Result<Option<u64>>> {
        Some(
            caught_up(&self.video, &self.info.id, BARRIER_WAIT, |number| {
                let mut req = barrier_request(number);
                req["presented"] = json!(true);
                self.simple(Op::Screenshot, req)
            })
            .await
            .map(|reply| reply["drawn_us"].as_u64()),
        )
    }
    fn video(&self) -> Option<phonedriver_core::device::VideoFeed> {
        Some(self.video.feed())
    }
    async fn screenshot(&self, _q: Quality) -> Result<Image> {
        let store = &self.video.store;
        if let Err(e) = watchable(&self.video, &self.info.id, FIRST_FRAME_WAIT).await {
            match e {
                Error::DeviceGone { .. } => {
                    // Observed on GitHub's Linux runner (2026-11-17, 2026-11-24): the stream ended while the
                    // keyboard came up, and nothing kept why. The agent prints the reason; the daemon's log is
                    // where it is read.
                    eprintln!(
                        "the video stream of {} ended; the agent said: {}",
                        self.info.id,
                        video_lines(&self.log.recent()).join(" | ")
                    );
                }
                Error::Timeout { .. } if self.screen_state().await.is_ok_and(|s| !s.on) => {
                    return Err(Error::Refused {
                        detail: "no picture: the screen is off, which draws nothing; any action wakes it first, such as `press home`".into(),
                    });
                }
                _ => {}
            }
            return Err(e);
        }
        let barrier = self.video_caught_up(Op::Screenshot);
        let (width, height, bytes) = newest_png(store, barrier).await?;
        Ok(Image {
            width,
            height,
            format: ImageFormat::Png,
            bytes,
        })
    }
    async fn screenshot_pixels(&self) -> Result<Image> {
        if self.hidden_display.is_some() {
            return self.screenshot(Quality(100)).await;
        }
        let out = self.adb.shell(&self.serial, "screencap -p").await?;
        let size = out
            .stdout
            .get(..24)
            .and_then(phonedriver_core::device::png_size);
        match (out.exit_code, size) {
            (0, Some((width, height))) => Ok(Image {
                width,
                height,
                format: ImageFormat::Png,
                bytes: out.stdout,
            }),
            _ => Err(Error::Transport {
                detail: format!(
                    "screencap gave no picture ({})",
                    String::from_utf8_lossy(&out.stderr).trim()
                ),
            }),
        }
    }
    async fn gesture_zones(&self) -> Vec<Rect> {
        if self.hidden_display.is_some() {
            let bar = *self.hidden_bar.lock().unwrap_or_else(|e| e.into_inner());
            return crate::zones::hidden(bar, self.info.screen.w);
        }
        let nav = match self.zones.heard() {
            Some(nav) => Some(nav),
            None => self
                .simple(Op::Gesture, json!({"op": "navigation"}))
                .await
                .ok(),
        };
        let key = nav.as_ref().and_then(crate::zones::key);
        let read = async {
            let out = self
                .adb
                .shell(&self.serial, "dumpsys window displays")
                .await
                .ok()?;
            Some(out.stdout_text())
        };
        self.zones.get(key, read, self.density).await
    }
    async fn overlays(&self) -> Vec<(&'static str, Rect)> {
        let mut found = match &self.hidden_display {
            Some(_) => Vec::new(),
            None => match self.adb.shell(&self.serial, "dumpsys window windows").await {
                Ok(out) => crate::overlays::parse(&out.stdout_text(), self.density),
                Err(_) => Vec::new(),
            },
        };
        if let Ok(reply) = self.simple(Op::Foreground, json!({"op": "caret"})).await {
            found.extend(crate::overlays::caret(&reply, self.density));
        }
        found
    }
    async fn compose_changes(&self) -> Option<String> {
        compose_changes(&self.adb, &self.serial).await
    }
    async fn calendar_names(&self, app: Option<&AppId>) -> Result<Option<CalendarNames>> {
        if self.profile().is_some() {
            return Ok(None);
        }
        let app = match app {
            Some(app) => Some(app.clone()),
            None => self.foreground().await?,
        };
        let reply = self
            .simple(
                Op::Foreground,
                json!({"op": "calendar_names", "package": app.map(|a| a.0)}),
            )
            .await?;
        Ok(serde_json::from_value(reply).ok())
    }
    fn secure_content_hidden(&self, tree: &RawTree) -> bool {
        tree.windows
            .iter()
            .filter(|w| w.kind == "application")
            .any(|w| {
                let b = w.bounds;
                let middle = Rect {
                    x: b.x,
                    y: b.y + b.h * 0.25,
                    w: b.w,
                    h: b.h * 0.5,
                };
                let shows_text = tree.nodes.iter().any(|n| {
                    n.window == w.id
                        && n.label.is_some()
                        && n.flags.contains(NodeFlags::VISIBLE_TO_USER)
                });
                shows_text && self.video.store.region_is_black(middle)
            })
    }
    async fn capture_tree(&self) -> Result<Option<String>> {
        let mut reply = self.simple(Op::Tree, json!({"op": "tree"})).await?;
        if let Some(map) = reply.as_object_mut() {
            map.remove("id");
            map.remove("ok");
            map.remove("gen");
            map.insert("density".into(), self.density.into());
        }
        Ok(Some(reply.to_string()))
    }
}

#[async_trait]
impl DeviceInput for AndroidDevice {
    fn aim(&self, windows: Option<Vec<i32>>) {
        *self.aim.lock().unwrap_or_else(|e| e.into_inner()) =
            windows.map(|w| (w, std::time::Instant::now()));
    }
    async fn gesture(&self, g: Gesture) -> Result<()> {
        self.play(g, false, false).await
    }
    /// Long-presses `target`, the node of `app`'s screen a caller resolved, with the platform's own long click
    /// (`performAction(ACTION_LONG_CLICK)`) instead of a finger held for `tap`'s `long` milliseconds (decision D1328).
    ///
    /// It resolves again on a read taken for this call (`tree` with no `have`, so the agent walks the screen and its
    /// cache answers nothing), refuses with the reason rather than sending anything when the node is gone, ambiguous,
    /// elsewhere, moved, hidden, disabled, covered or without the action, and asks the platform once: nothing is
    /// retried and nothing falls back to a touch, whether or not the action was dispatched. The caller keeps the guards
    /// above this — the approval guard, the aim, the settle whose diff reads the effect — and nothing an agent can send
    /// reaches it: the only step that asks for it is a `long_press_observed` one, which no verb, tool or SDK names.
    async fn long_click(&self, app: &AppId, target: &RawNode) -> Result<()> {
        let fresh = map::raw_tree(
            &self.simple(Op::Tree, json!({"op": "tree"})).await?,
            self.density,
        )?;
        let mut request =
            long_click_request(&fresh, app, target).map_err(|why| Error::Refused {
                detail: why.say(app, target),
            })?;
        let aimed = self
            .aim
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
            .filter(|(_, at)| at.elapsed() < AIM_LIFE);
        if let Some((windows, _)) = aimed {
            request["aim"] = windows.into();
        }
        let reply = self
            .timed(Op::Gesture, request, std::time::Duration::ZERO)
            .await?;
        long_click_reply(app, target, &reply)
    }
    /// Sets the text of each of `fields`, in one request, with `ACTION_SET_TEXT`: the agent refreshes each node on a
    /// walk taken for it and asks the platform once per field, without focusing any of them and without a touch
    /// (decision D1357). A field it refuses ends the run there — nothing is retried and nothing falls back to a tap —
    /// and the caller sets that field and the rest the way it did before.
    async fn fill(&self, app: &AppId, fields: &[FillField]) -> Result<Filled> {
        let mut request = fill_request(app, fields);
        let aimed = self
            .aim
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
            .filter(|(_, at)| at.elapsed() < AIM_LIFE);
        if let Some((windows, _)) = aimed {
            request["aim"] = windows.into();
        }
        let reply = self
            .timed(Op::Text, request, std::time::Duration::ZERO)
            .await?;
        fill_reply(&reply)
    }
    async fn scroll(&self, g: Gesture) -> Result<()> {
        self.play(gesture::brisk(g, REST_MS), true, true).await
    }
    async fn drag(&self, g: Gesture) -> Result<()> {
        self.play(g, true, false).await
    }
    fn keys_for(&self, app: Option<String>, window: Option<FieldWindow>) {
        *self.keys_for.lock().unwrap_or_else(|e| e.into_inner()) =
            app.map(|a| (a, window, std::time::Instant::now()));
    }
    async fn caret_to_end(&self, app: Option<&str>) -> Result<bool> {
        let request = json!({"op": "caret_end", "app": app});
        let reply = self.simple(Op::Text, request).await?;
        Ok(reply["moved"].as_bool().unwrap_or(false))
    }
    async fn key(&self, k: Key) -> Result<()> {
        if k == Key::Enter {
            return self.send_keys(Op::Key, key_press(map::keycode(k))).await;
        }
        self.press(Op::Key, map::keycode(k)).await
    }
    async fn button(&self, b: Button) -> Result<()> {
        match b {
            Button::Fingerprint => return self.touch_sensor(ENROLLED_FINGER).await,
            Button::WrongFingerprint => return self.touch_sensor(OTHER_FINGER).await,
            Button::Landscape | Button::Portrait => {
                // With auto-rotate on, Android ignores `user_rotation`, so it is turned off first.
                let quarter = user_rotation(self.display, b == Button::Landscape);
                self.adb
                    .shell(
                        &self.serial,
                        &format!(
                            "settings put system accelerometer_rotation 0; settings put system user_rotation {quarter}"
                        ),
                    )
                    .await?;
                return Ok(());
            }
            _ => {}
        }
        match map::button_keycode(b) {
            Some(code) => self.press(Op::Button, code).await,
            None => {
                self.simple(Op::Button, json!({"op": "notifications"}))
                    .await?;
                Ok(())
            }
        }
    }
    async fn text(&self, t: TextInput) -> Result<()> {
        self.send_keys(Op::Text, map::text_request(&t)).await
    }
    fn key_maybe_twice(&self) -> bool {
        self.late_key
            .swap(false, std::sync::atomic::Ordering::SeqCst)
    }
    async fn clipboard(&self, op: ClipboardOp) -> Result<Option<String>> {
        match op {
            ClipboardOp::Get => {
                let reply = self
                    .simple(Op::Clipboard, json!({"op": "clipboard_get"}))
                    .await?;
                Ok(reply["text"].as_str().map(str::to_string))
            }
            ClipboardOp::Set(text) => {
                self.simple(Op::Clipboard, json!({"op": "clipboard_set", "text": text}))
                    .await?;
                Ok(None)
            }
        }
    }
    async fn touches(
        &self,
    ) -> Result<tokio::sync::mpsc::UnboundedReceiver<(tokio::time::Instant, Touch)>> {
        if self.hidden_display.is_some() {
            return Err(Error::Unsupported {
                op: Op::Teach,
                reason: "a hidden display has no glass to touch; teach on the device's own screen",
            });
        }
        let listing = self
            .adb
            .shell(&self.serial, crate::touches::LIST)
            .await?
            .stdout_text();
        let sizes = self.adb.shell(&self.serial, "wm size").await?.stdout_text();
        let upright = sizes
            .lines()
            .rev()
            .filter_map(|l| l.split_once("size: ")?.1.trim().split_once('x'))
            .find_map(|(w, h)| Some((w.parse::<f32>().ok()?, h.parse::<f32>().ok()?)))
            .map(|(w, h)| (w / self.density, h / self.density))
            .ok_or_else(|| Error::Transport {
                detail: format!("`wm size` gave no size: {}", sizes.trim()),
            })?;
        let mut reader = crate::touches::Reader::new(&listing, upright);
        if let Some(reason) = reader.unreadable() {
            return Err(Error::Unsupported {
                op: Op::Teach,
                reason,
            });
        }
        let screen = self.info.screen;
        let mut turned = (screen.w > screen.h) != (upright.0 > upright.1);
        let mut stream = self
            .adb
            .shell_stream(&self.serial, crate::touches::STREAM)
            .await?;
        let mut events = self.events.subscribe();
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        tokio::spawn(async move {
            let read = async {
                let mut pending = Vec::<u8>::new();
                while let Ok(Some(packet)) = stream.next().await {
                    let ShellPacket::Stdout(data) = packet else {
                        continue;
                    };
                    while let Ok(event) = events.try_recv() {
                        if let DeviceEvent::DisplayChanged { rotation, .. } = event {
                            turned = rotation != 0;
                        }
                    }
                    pending.extend(data);
                    while let Some(end) = pending.iter().position(|b| *b == b'\n') {
                        let line: Vec<u8> = pending.drain(..=end).collect();
                        let touch = match reader.line(&String::from_utf8_lossy(&line)) {
                            Some(Touch::Up { .. }) if turned => Touch::Unplaced {
                                why: "a touch while the screen is turned; touches are read upright only",
                            },
                            Some(Touch::Down { .. }) if turned => continue,
                            Some(touch) => touch,
                            None => continue,
                        };
                        if tx.send((tokio::time::Instant::now(), touch)).is_err() {
                            return;
                        }
                    }
                }
            };
            tokio::select! {
                () = tx.closed() => {}
                () = read => {}
            }
        });
        Ok(rx)
    }
}

#[async_trait]
impl DeviceApps for AndroidDevice {
    async fn open_url(&self, url: &Url, app: Option<&AppId>) -> Result<Option<AppId>> {
        let request = json!({"op": "open_url", "url": url.0, "package": app.map(|a| a.0.as_str())});
        let reply = self
            .simple(Op::OpenUrl, self.for_the_profile(request))
            .await
            .map_err(map::open_refused)?;
        Ok(reply["package"].as_str().map(|p| AppId(p.to_string())))
    }
    async fn apps(&self) -> Result<Vec<App>> {
        let reply = app_list(&self.control).await?;
        Ok(reply["apps"]
            .as_array()
            .map(|apps| {
                apps.iter()
                    .filter_map(|a| {
                        Some(App {
                            id: AppId(a["package"].as_str()?.to_string()),
                            name: a["label"].as_str()?.to_string(),
                            system: a["system"].as_bool().unwrap_or(false),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default())
    }
    async fn launch(&self, app: &AppId, fresh: bool) -> Result<()> {
        let request = json!({"op": "launch", "package": app.0, "fresh": fresh});
        let profile = self.profile();
        match (
            self.simple(Op::Launch, self.for_the_profile(request)).await,
            profile,
        ) {
            (Ok(_), _) => Ok(()),
            (Err(e), Some(p)) => {
                package_name(app)?;
                let listed = self
                    .adb
                    .shell(&self.serial, &format!("pm list packages --user {}", p.user))
                    .await?
                    .stdout_text();
                if listed
                    .lines()
                    .any(|l| l.trim().strip_prefix("package:") == Some(&app.0))
                {
                    return Err(e);
                }
                Err(Error::Refused {
                    detail: format!(
                        "{} is not installed in this lane's profile (Android user {}): `phonedriver profile new --device {}+{} --app {}` adds it",
                        app.0,
                        p.user,
                        self.serial,
                        self.lane.as_deref().unwrap_or_default(),
                        app.0
                    ),
                })
            }
            (Err(e), None) => Err(e),
        }
    }
    async fn shortcuts(&self, app: &AppId) -> Result<Option<Vec<Shortcut>>> {
        self.main_user_only("an app's shortcuts (`launch --jump`)")?;
        let reply = self
            .simple(Op::Launch, json!({"op": "shortcuts", "package": app.0}))
            .await?;
        serde_json::from_value(reply["shortcuts"].clone())
            .map(Some)
            .map_err(|e| Error::Transport {
                detail: format!("the agent's shortcuts did not parse: {e}"),
            })
    }
    async fn start_shortcut(&self, app: &AppId, id: &str) -> Result<()> {
        self.main_user_only("an app's shortcuts (`launch --jump`)")?;
        self.simple(
            Op::Launch,
            json!({"op": "start_shortcut", "package": app.0, "shortcut": id}),
        )
        .await?;
        Ok(())
    }
    async fn running(&self, app: &AppId) -> Result<Option<bool>> {
        package_name(app)?;
        if let Some(p) = self.profile() {
            let out = self.adb.shell(&self.serial, "ps -A -o UID,NAME").await?;
            return Ok(Some(runs_as(&out.stdout_text(), p.user, &app.0)));
        }
        let out = self
            .adb
            .shell(&self.serial, &format!("pidof {}", app.0))
            .await?;
        Ok(Some(
            !String::from_utf8_lossy(&out.stdout).trim().is_empty(),
        ))
    }
    async fn grant(&self, app: &AppId, permissions: &[String]) -> Result<()> {
        self.pm_permissions("grant", app, permissions).await
    }
    async fn push(&self, _app: &AppId, _payload: &str) -> Result<()> {
        Err(Error::Unsupported {
            op: Op::App,
            reason: "an Android app's push messages reach it through Google Play services, which only that service may send, and the shell cannot stand in for it; `cmd notification post` can show a notification, but from the shell's package and not from the app, so it does not test the app. Send the push from the Firebase console or its HTTP API, or call a receiver your debug build exposes with `shell`",
        })
    }
    async fn revoke(&self, app: &AppId, permissions: &[String]) -> Result<()> {
        self.pm_permissions("revoke", app, permissions).await
    }
    async fn launch_sourced(&self, app: &AppId) -> Result<()> {
        self.main_user_only("starting an app with its Compose reader")?;
        if !crate::native::COMPOSE_LINES {
            return Err(Error::Refused {
                detail: format!(
                    "Compose source lines are not in this release, so `launch {} --source` has nothing to start; launch it without `--source`",
                    app.0
                ),
            });
        }
        crate::compose::launch(&self.adb, &self.serial, app).await
    }
    async fn foreground(&self) -> Result<Option<AppId>> {
        let reply = self.simple(Op::Foreground, json!({"op": "state"})).await?;
        Ok(reply["foreground"].as_str().map(|p| AppId(p.to_string())))
    }
    async fn shows_within(&self, app: &AppId, front: &AppId) -> Result<bool> {
        let out = self
            .adb
            .shell(&self.serial, "dumpsys activity activities")
            .await?;
        Ok(crate::keys::same_app(&out.stdout_text(), &app.0, &front.0))
    }
    async fn home_app(&self) -> Result<Option<AppId>> {
        let resolve = "cmd package resolve-activity --brief -a android.intent.action.MAIN -c android.intent.category.HOME";
        let out = self.adb.shell(&self.serial, resolve).await?;
        Ok(resolved_home(&out.stdout_text()))
    }
    async fn install(&self, path: &std::path::Path) -> Result<Installed> {
        self.main_user_only("`install`")?;
        let bytes = std::fs::read(path).map_err(|e| Error::Refused {
            detail: format!("cannot read {}: {e}", path.display()),
        })?;
        crate::install::install(&self.adb, &self.serial, &bytes).await
    }
    async fn installed_at(&self, app: &AppId) -> Result<Option<String>> {
        package_name(app)?;
        let out = self
            .adb
            .shell(
                &self.serial,
                &format!("dumpsys package {} | grep firstInstallTime", app.0),
            )
            .await?;
        first_install_time(&out.stdout_text())
            .map(Some)
            .ok_or_else(|| Error::Transport {
                detail: format!("`dumpsys package {}` shows no firstInstallTime", app.0),
            })
    }
    async fn updated_at(&self, app: &AppId) -> Result<Option<String>> {
        package_name(app)?;
        let out = self
            .adb
            .shell(
                &self.serial,
                &format!("dumpsys package {} | grep lastUpdateTime", app.0),
            )
            .await?;
        Ok(dumped(&out.stdout_text(), "lastUpdateTime="))
    }
    async fn app_build(&self, app: &AppId) -> Result<Option<String>> {
        package_name(app)?;
        let out = self
            .adb
            .shell(
                &self.serial,
                &format!(
                    "dumpsys package {} | grep -E 'versionCode=|versionName='",
                    app.0
                ),
            )
            .await?;
        Ok(version(&out.stdout_text()))
    }
    async fn app_op(&self, op: AppOp, app: &AppId) -> Result<()> {
        let id = &app.0;
        if id.is_empty()
            || !id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_')
        {
            return Err(Error::Transport {
                detail: format!("{id:?} is not a package name"),
            });
        }
        // `am force-stop` and `pm uninstall` mean every user unless one is named, so a lane names its own.
        let own = user_flag(self.lane_user());
        match op {
            AppOp::Stop => {
                self.adb
                    .shell(&self.serial, &format!("am force-stop{own} {id}"))
                    .await?;
            }
            AppOp::ClearData => {
                self.pm(&format!("pm clear{own} {id}")).await?;
            }
            AppOp::Uninstall => {
                self.pm(&format!("pm uninstall{own} {id}")).await?;
            }
        }
        Ok(())
    }
    async fn app_data_save(&self, app: &AppId, dest: &std::path::Path) -> Result<u64> {
        self.main_user_only("reading an app's data (`checkpoint --app`)")?;
        package_name(app)?;
        crate::appdata::save(&self.adb, &self.serial, &app.0, dest).await
    }
    async fn app_data_restore(&self, app: &AppId, from: &std::path::Path) -> Result<()> {
        self.main_user_only("replacing an app's data")?;
        package_name(app)?;
        crate::appdata::restore(&self.adb, &self.serial, &app.0, from).await
    }
}

#[async_trait]
impl DeviceObserve for AndroidDevice {
    fn requests(&self) -> Option<std::sync::Arc<phonedriver_core::requests::Requests>> {
        Some(self.net.requests())
    }
    fn requests_from_pages_only(&self) -> bool {
        true
    }
    fn faults(&self) -> Option<watch::Receiver<phonedriver_core::fault::Faults>> {
        self.launched.crash_push.then(|| self.control.faults())
    }
    async fn page(&self, app: Option<&AppId>) -> Result<WebPage> {
        self.main_user_only("`page`")?;
        let front = match app {
            Some(app) => app.clone(),
            None => self.foreground().await?.ok_or(Error::Refused {
                detail: "no app is in front".into(),
            })?,
        };
        devtools::page(&self.adb, &self.serial, &front).await
    }
    async fn sight(&self, app: &AppId) -> Result<phonedriver_core::sight::Sight> {
        self.main_user_only("reading source lines")?;
        crate::flutter::sight(&self.adb, &self.serial, app).await
    }
    async fn logs(&self, req: &LogRequest) -> Result<LogReply> {
        package_name(&req.app)?;
        if let Some(pushed) = crate::faults::crash_since(&self.control.faults().borrow(), req) {
            return Ok(pushed);
        }
        if req.crashes
            && let Some(log) = self.crashes.as_ref().and_then(|c| c.since(req.since))
        {
            return Ok(LogReply {
                text: String::new(),
                crash: logs::crash_of(&log, &req.app.0),
                pid: logs::crashed_process(&log, &req.app.0),
            });
        }
        let seconds = req.since.as_secs() + 1;
        let run = |command: String| async move {
            let request = ShellRequest {
                command,
                timeout: LOGS_LIMIT,
            };
            Ok::<_, Error>(self.shell(&request).await?.stdout)
        };
        let crashes = run(logs::crash_command(seconds)).await?;
        let crash = logs::crash_of(&crashes, &req.app.0);
        let pid = logs::crashed_process(&crashes, &req.app.0);
        let text = if req.crashes {
            String::new()
        } else {
            run(logs::app_command(&req.app.0, seconds, self.lane_user())).await?
        };
        Ok(LogReply { text, crash, pid })
    }
    async fn log_wait(&self, req: &LogWait) -> Result<LogWaited> {
        let package = match &req.app {
            Some(app) => {
                package_name(app)?;
                Some(app.0.as_str())
            }
            None => None,
        };
        let mut stream = self
            .adb
            .shell_stream(
                &self.serial,
                &logs::watch_command(package, self.lane_user()),
            )
            .await?;
        let deadline = tokio::time::Instant::now() + req.timeout;
        let (mut pending, mut seen) = (Vec::<u8>::new(), 0usize);
        let mut said = String::new();
        loop {
            let packet = match tokio::time::timeout_at(deadline, stream.next()).await {
                Err(_) => return Ok(LogWaited { line: None, seen }),
                Ok(packet) => packet?,
            };
            match packet {
                Some(ShellPacket::Stdout(data)) => {
                    pending.extend(data);
                    while let Some(end) = pending.iter().position(|b| *b == b'\n') {
                        let line: Vec<u8> = pending.drain(..=end).collect();
                        let line = String::from_utf8_lossy(&line).trim_end().to_string();
                        if line.is_empty() || logs::is_marker(&line) {
                            continue;
                        }
                        seen += 1;
                        if req.matches(&line) {
                            return Ok(LogWaited {
                                line: Some(line),
                                seen,
                            });
                        }
                    }
                }
                Some(ShellPacket::Stderr(data)) => said.push_str(&String::from_utf8_lossy(&data)),
                Some(ShellPacket::Exit(_)) | None => {
                    return Err(Error::Transport {
                        detail: match req.app.as_ref() {
                            Some(app) if said.trim().is_empty() => {
                                format!("the log of {} ended: is it installed?", app.0)
                            }
                            _ => format!("the log ended: {}", said.trim()),
                        },
                    });
                }
            }
        }
    }
    async fn notifications(&self) -> Result<Notices> {
        self.main_user_only("`notifications`")?;
        let reply = self
            .simple(Op::Notifications, json!({"op": "active_notifications"}))
            .await?;
        if reply["refused"] == true {
            let now = reply["device_ms"].as_u64();
            return match now {
                Some(now) if self.api <= dumped::LAST_API => self.dumped_notifications(now).await,
                _ => Err(Error::Unsupported {
                    op: Op::Notifications,
                    reason: "this Android does not let the shell read notifications as objects",
                }),
            };
        }
        notifications::read(&reply).ok_or_else(|| Error::Transport {
            detail: "the agent did not send the notifications".into(),
        })
    }
    async fn network(&self) -> Result<NetworkView> {
        let request = ShellRequest {
            command: network::COMMAND.to_string(),
            timeout: NETWORK_LIMIT,
        };
        let reply = self.shell(&request).await?;
        if reply.timed_out || reply.stdout.trim().is_empty() {
            return Err(Error::Transport {
                detail: format!(
                    "the device did not print its connectivity state within {} s",
                    NETWORK_LIMIT.as_secs()
                ),
            });
        }
        Ok(network::parse(&reply.stdout))
    }
    async fn perf(&self, app: &AppId, reset: bool) -> Result<phonedriver_core::perf::Reading> {
        self.main_user_only("`perf`")?;
        package_name(app)?;
        let out = self
            .adb
            .shell(&self.serial, &crate::perf::command(&app.0, reset))
            .await?;
        Ok(crate::perf::parse(
            &out.stdout_text(),
            reset,
            self.emulator(),
        ))
    }
    async fn drain(&self, app: &AppId) -> Result<phonedriver_core::drain::Reading> {
        self.main_user_only("`drain`")?;
        package_name(app)?;
        let package = self
            .adb
            .shell(&self.serial, &format!("dumpsys package {}", app.0))
            .await?
            .stdout_text();
        let uid = crate::drain::uid_of(&package).ok_or_else(|| Error::Transport {
            detail: format!("{} has no user id on this device: is it installed?", app.0),
        })?;
        let out = self.adb.shell(&self.serial, crate::drain::COMMAND).await?;
        Ok(crate::drain::parse(
            &out.stdout_text(),
            uid,
            self.emulator(),
        ))
    }
    async fn storage(&self, app: &AppId) -> Result<phonedriver_core::storage::Snapshot> {
        self.main_user_only("`storage`")?;
        package_name(app)?;
        crate::storage::read(&self.adb, &self.serial, &app.0).await
    }
    async fn routes(&self, app: &AppId) -> Result<phonedriver_core::routes::Routes> {
        package_name(app)?;
        let out = self
            .adb
            .shell(&self.serial, &format!("dumpsys package {}", app.0))
            .await?;
        Ok(crate::routes::parse(&out.stdout_text(), &app.0))
    }
}

#[async_trait]
impl DeviceEnvironment for AndroidDevice {
    /// The environment through the shell user's `cmd` and `settings` (decision D465).
    async fn env(
        &self,
        step: &phonedriver_core::env::EnvStep,
    ) -> Result<phonedriver_core::env::Values> {
        self.main_user_only("`env`")?;
        use phonedriver_core::env::EnvStep;
        let sh = async |cmd: String| -> Result<String> {
            let out = self.adb.shell(&self.serial, &cmd).await?;
            if out.exit_code != 0 {
                return Err(Error::Refused {
                    detail: format!(
                        "env: the device said {}",
                        String::from_utf8_lossy(&out.stderr).trim()
                    ),
                });
            }
            Ok(out.stdout_text())
        };
        let refused = |detail: String| Error::Refused { detail };
        let keys = match step {
            EnvStep::Check(values) => {
                let time = values
                    .iter()
                    .any(|(k, v)| k == phonedriver_core::env::TIME && v.is_some());
                if time
                    && !sh(crate::env::DEMO_MODE_DUMP.into())
                        .await?
                        .contains("isInDemoMode=")
                {
                    return Err(refused(
                        "time: this Android's SystemUI does not say whether the status bar is in demo mode, so a pinned time could not be read back or put back (seen on Android 8)".into(),
                    ));
                }
                let must_have_current: Vec<String> = values
                    .iter()
                    .filter(|(k, v)| {
                        v.is_some()
                            && matches!(
                                k.as_str(),
                                phonedriver_core::env::LOCALE
                                    | phonedriver_core::env::TZ
                                    | phonedriver_core::env::WIFI
                            )
                    })
                    .map(|(k, _)| k.clone())
                    .collect();
                if !must_have_current.is_empty() {
                    let cmd = crate::env::read_command(&must_have_current).map_err(refused)?;
                    let current = crate::env::parse_read(&sh(cmd).await?);
                    for (k, v) in current {
                        if v.is_none() {
                            return Err(refused(format!(
                                "{k}: this device did not report a current {k}, so it could not be put back"
                            )));
                        }
                    }
                }
                return Ok(Vec::new());
            }
            EnvStep::Read(keys) => keys.clone(),
            EnvStep::Put(values) => {
                sh(crate::env::put_command(values).map_err(refused)?).await?;
                values.iter().map(|(k, _)| k.clone()).collect()
            }
        };
        let cmd = crate::env::read_command(&keys).map_err(refused)?;
        Ok(crate::env::parse_read(&sh(cmd).await?))
    }
    /// SystemUI's demo mode (decision D315), through `settings` and `am broadcast` as the shell user. Not yet proven
    /// on a phone: a maker's SystemUI may leave out the demo receiver, and then `on` changes nothing on screen.
    async fn demo(
        &self,
        step: &phonedriver_core::demo::DemoStep,
    ) -> Result<Vec<phonedriver_core::demo::Before>> {
        use phonedriver_core::demo::DemoStep;
        let sh = async |cmd: String| -> Result<String> {
            let out = self.adb.shell(&self.serial, &cmd).await?;
            if out.exit_code != 0 {
                return Err(Error::Transport {
                    detail: format!(
                        "demo: the device said {}",
                        String::from_utf8_lossy(&out.stderr).trim()
                    ),
                });
            }
            Ok(out.stdout_text())
        };
        let read = async || {
            crate::demo::parse_read(&sh(crate::demo::read_command()).await?)
                .map_err(|detail| Error::Transport { detail })
        };
        match step {
            DemoStep::Read => {
                let dump = sh(crate::demo::read_command()).await?;
                if let Some(refusal) = crate::demo::cannot_tell(&dump) {
                    return Err(refusal);
                }
                let (was, in_demo) =
                    crate::demo::parse_read(&dump).map_err(|detail| Error::Transport { detail })?;
                if let Some(detail) = crate::demo::dressed_by_another(in_demo, &was) {
                    return Err(Error::Refused { detail });
                }
                Ok(was)
            }
            DemoStep::On => {
                sh(crate::demo::on_command()).await?;
                let (_, mut in_demo) = read().await?;
                // Seen on the API 37 emulator under load (2026-12-01, 1 round of 10): SystemUI took `enter` before it
                // saw `sysui_demo_allowed` at 1 and ignored the dressing, while the icon flag took.
                if !in_demo {
                    sh(crate::demo::dress_command()).await?;
                    let until = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
                    (_, in_demo) = read().await?;
                    while !in_demo && tokio::time::Instant::now() < until {
                        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                        (_, in_demo) = read().await?;
                    }
                }
                if !in_demo {
                    return Err(crate::demo::not_dressed());
                }
                tokio::time::sleep(crate::demo::ON_DRAWN).await;
                let dump = sh(crate::demo::read_command()).await?;
                Ok(if crate::demo::clock_without_receiver(&dump) {
                    vec![phonedriver_core::demo::Before {
                        key: phonedriver_core::demo::PART_CLOCK.into(),
                        was: None,
                    }]
                } else {
                    Vec::new()
                })
            }
            DemoStep::Off { was } => {
                let battery = crate::demo::real_battery(&sh("dumpsys battery".into()).await?)
                    .ok_or_else(|| Error::Transport {
                        detail: "demo off: `dumpsys battery` gave no level, so the bar's battery could not be put back; nothing was changed".into(),
                    })?;
                let off = crate::demo::off_command(was, battery)
                    .map_err(|detail| Error::Refused { detail })?;
                sh(off).await?;
                // SystemUI handles `exit` after the broadcast returns: on the API 37 emulator a read straight after
                // it still said isInDemoMode=true, and a moment later false.
                let until = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
                let (mut now, mut in_demo) = read().await?;
                while in_demo && tokio::time::Instant::now() < until {
                    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                    (now, in_demo) = read().await?;
                }
                crate::demo::left_after_off(was, &now, in_demo)?;
                tokio::time::sleep(crate::demo::OFF_DRAWN).await;
                Ok(Vec::new())
            }
        }
    }
    async fn setting(&self, op: SettingOp) -> Result<SettingReply> {
        self.main_user_only("`setting`")?;
        match op {
            SettingOp::Index => {
                let index = self
                    .settings
                    .get_or_try_init(|| async {
                        let reply = self
                            .settings_function(settings::INDEX_FUNCTION, &json!({}))
                            .await?;
                        settings::index(&reply)
                            .map(std::sync::Arc::new)
                            .map_err(|detail| Error::Refused {
                                detail: format!(
                                    "the Settings app's index could not be read: {detail}"
                                ),
                            })
                    })
                    .await?;
                Ok(SettingReply::Index(index.clone()))
            }
            SettingOp::Get(key) => {
                for function in settings::STATE_FUNCTIONS {
                    let reply = match self.settings_function(function, &json!({})).await {
                        Ok(reply) => reply,
                        Err(Error::Refused { .. } | Error::Unsupported { .. }) => continue,
                        Err(e) => return Err(e),
                    };
                    if let Some((value, hint)) = settings::value(&reply, &key) {
                        return Ok(SettingReply::Value { value, hint });
                    }
                }
                Err(Error::Refused {
                    detail: format!("the device reported no value for {key}"),
                })
            }
            SettingOp::Set { key, value } => {
                let reply = self
                    .settings_function(
                        settings::WRITE_FUNCTION,
                        &settings::write_parameters(&key, &value),
                    )
                    .await?;
                match settings::written(&reply) {
                    Ok(value) => Ok(SettingReply::Value { value, hint: None }),
                    Err(why) => Err(Error::Refused {
                        detail: format!("{key} was not set: {why}"),
                    }),
                }
            }
        }
    }
    async fn snapshot_save(&self, name: &str) -> Result<Option<u64>> {
        self.snapshot("save", name).await?;
        Ok(self
            .snapshot("list", "")
            .await
            .ok()
            .and_then(|list| console::snapshot_size(&list, name)))
    }
    async fn snapshot_load(&self, name: &str) -> Result<()> {
        self.snapshot("load", name).await?;
        // Observed on the API 31 emulator: the console answers OK and adb then reports the device offline for
        // a few seconds (`adb refused host:transport:emulator-5556: device offline`).
        let began = std::time::Instant::now();
        loop {
            let up = self
                .adb
                .shell(&self.serial, "echo up")
                .await
                .is_ok_and(|out| out.stdout_text().trim() == "up");
            if up {
                return Ok(());
            }
            if began.elapsed() > std::time::Duration::from_secs(60) {
                return Err(Error::Transport {
                    detail: format!(
                        "{} did not come back within 60 s of loading its saved state",
                        self.serial
                    ),
                });
            }
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        }
    }
    async fn snapshot_delete(&self, name: &str) -> Result<()> {
        self.snapshot("delete", name).await.map(drop)
    }
    async fn sensor(&self, op: phonedriver_core::sensor::SensorOp) -> Result<()> {
        use phonedriver_core::sensor::SensorOp;
        match op {
            SensorOp::Location(fix) => {
                crate::sensor::set(&self.adb, &self.serial, &self.placed, fix).await
            }
            SensorOp::LocationClear => {
                crate::sensor::clear(&self.adb, &self.serial, &self.placed).await
            }
            SensorOp::Network(link) => self.set_network(Some(link)).await,
            SensorOp::NetworkClear => self.set_network(None).await,
        }
    }
    async fn shell(&self, req: &ShellRequest) -> Result<ShellReply> {
        if let Some(command) = req.command.trim_start().strip_prefix("emu ") {
            console::check(command.trim(), phonedriver_core::device::host_shell())
                .map_err(|detail| Error::Refused { detail })?;
            let (stream, token) = self
                .console(
                    Op::Shell,
                    "`emu` commands go to an Android emulator's console, and a phone has none",
                )
                .await?;
            let said = console::command_on(stream, token.as_deref(), command.trim()).await;
            return Ok(ShellReply {
                exit: i32::from(said.is_err()),
                stdout: said.clone().unwrap_or_default(),
                stderr: said.err().unwrap_or_default(),
                timed_out: false,
            });
        }
        let reply = self
            .control
            .request(
                Op::Shell,
                json!({"op": "shell", "command": req.command, "timeout_ms": req.timeout.as_millis() as u64}),
                req.timeout,
            )
            .await?;
        Ok(ShellReply {
            exit: reply["exit"].as_i64().unwrap_or(-1) as i32,
            stdout: reply["stdout"].as_str().unwrap_or_default().to_string(),
            stderr: reply["stderr"].as_str().unwrap_or_default().to_string(),
            timed_out: reply["timed_out"].as_bool().unwrap_or(false),
        })
    }
}

#[async_trait]
impl DeviceFiles for AndroidDevice {
    /// Observed with a debug build on a loaded host: the reader was 1.0 s behind the stream, so a recording held
    /// 1.0 s from before its start and its steps file ran that much ahead of the picture. Both ends wait for the
    /// stream to catch up first.
    async fn record_start(&self, path: &std::path::Path, fps: Option<u32>) -> Result<()> {
        if self.video.recording() {
            return Err(Error::Refused {
                detail: "a recording is already running".into(),
            });
        }
        let started = self.full_size_recording(path, fps).await;
        if started.is_err() {
            let _ = self
                .simple(Op::Record, video_size_request(false, None))
                .await;
        }
        started
    }
    async fn record_stop(&self) -> Result<Option<Recorded>> {
        let behind = self.video.recording() && self.video_caught_up(Op::Record).await.is_err();
        let stopped = self.video.record_stop().map_err(|e| Error::Transport {
            detail: format!("cannot finish the recording: {e}"),
        });
        let _ = self
            .simple(Op::Record, video_size_request(false, None))
            .await;
        let stopped = stopped?;
        Ok(stopped.map(|s| Recorded {
            path: s.recorded.path,
            width: s.recorded.width,
            height: s.recorded.height,
            frames: s.recorded.frames,
            ms: s.recorded.ms,
            early: s.early.map(str::to_string).or_else(|| {
                behind.then(|| "the device stopped answering before its last frames arrived".into())
            }),
        }))
    }
    async fn file_push(&self, to: Shelf, name: &str, bytes: &[u8]) -> Result<String> {
        self.main_user_only("`files push`")?;
        let name =
            phonedriver_core::files::name(name).map_err(|detail| Error::Refused { detail })?;
        let path = format!("/sdcard/{}/{name}", to.folder());
        let there = self
            .adb
            .shell(&self.serial, &format!("[ -e '{path}' ] && echo there"))
            .await?;
        if there.stdout_text().trim() == "there" {
            return Err(Error::Refused {
                detail: format!("{path} is already on the device and was not replaced"),
            });
        }
        self.adb.push_new(&self.serial, bytes, &path, 0o644).await?;
        let uri: String = path
            .bytes()
            .map(|b| match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'.' | b'-' | b'_' => {
                    (b as char).to_string()
                }
                other => format!("%{other:02X}"),
            })
            .collect();
        let scan = format!(
            "am broadcast -a android.intent.action.MEDIA_SCANNER_SCAN_FILE -d 'file://{uri}'"
        );
        let scanned = self.adb.shell(&self.serial, &scan).await?;
        if scanned.exit_code != 0 {
            return Err(Error::Refused {
                detail: format!(
                    "{path} was written, and the media index was not told: {}",
                    scanned.stdout_text().trim()
                ),
            });
        }
        Ok(path)
    }
    async fn file_pull(&self, path: &str, limit: u64) -> Result<Vec<u8>> {
        self.main_user_only("`files pull`")?;
        let path =
            phonedriver_core::files::shared(path).map_err(|detail| Error::Refused { detail })?;
        self.adb.pull(&self.serial, &path, limit).await
    }
    async fn file_list(&self, folder: Option<&str>) -> Result<phonedriver_core::files::Listing> {
        self.main_user_only("`files ls`")?;
        let out = self
            .adb
            .shell(&self.serial, &crate::shelves::command(folder))
            .await?;
        crate::shelves::parse(&out.stdout_text()).ok_or_else(|| Error::Transport {
            detail: "the device did not print its clock before its files".into(),
        })
    }
}

/// Why `pm grant` or `pm revoke` did not do what it was asked, read from the `granted=` lines of `dumpsys package`.
/// On API 37 `pm grant` exits 0 and prints nothing for a permission the app's manifest does not request. The lines
/// of a `User N:` block are that user's, and those before the first block are everyone's.
fn unapplied(dump: &str, verb: &str, permission: &str, user: u32) -> Option<&'static str> {
    let mine = format!("User {user}:");
    let mut others = false;
    let state = dump
        .lines()
        .filter(|l| {
            let l = l.trim();
            if l.starts_with("User ") {
                others = !l.starts_with(&mine);
            }
            !others
        })
        .filter_map(|l| {
            l.trim()
                .strip_prefix(permission)?
                .strip_prefix(": granted=")
        })
        .map(|rest| rest.starts_with("true"))
        .reduce(|a, b| a || b);
    match (verb, state) {
        ("grant", None) => Some("the app's manifest does not request that permission"),
        ("grant", Some(false)) => Some("the permission is still not granted"),
        ("revoke", Some(true)) => Some("the permission is still granted"),
        _ => None,
    }
}

/// ` --user N`, or nothing for a command that names no user.
fn user_flag(user: Option<u32>) -> String {
    user.map(|u| format!(" --user {u}")).unwrap_or_default()
}

/// Whether `ps -A -o UID,NAME` lists a process `name` of `user`: Android gives each user 100000 uids.
fn runs_as(listing: &str, user: u32, name: &str) -> bool {
    listing.lines().any(|l| {
        let mut words = l.split_whitespace();
        words
            .next()
            .and_then(|uid| uid.parse::<u32>().ok())
            .is_some_and(|uid| uid / 100_000 == user)
            && words.next() == Some(name)
    })
}

/// One shell command on `serial`, as what it printed on either stream.
fn shell_of(
    adb: &Adb,
    serial: &str,
) -> impl Fn(String) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<String>> + Send>>
+ Send
+ Sync {
    let (adb, serial) = (adb.clone(), serial.to_string());
    move |command| {
        let (adb, serial) = (adb.clone(), serial.clone());
        Box::pin(async move {
            let out = adb.shell(&serial, &command).await?;
            Ok(format!(
                "{}{}",
                out.stdout_text(),
                String::from_utf8_lossy(&out.stderr)
            ))
        })
    }
}

/// `versionName (versionCode)` from `dumpsys package`, whose `versionCode=437001 minSdk=26 targetSdk=36` line comes
/// before `versionName=4.37.1`. The first of each is the installed package; an updated system app lists its
/// factory version after it.
fn version(dump: &str) -> Option<String> {
    let field = |name: &str| {
        dump.split_whitespace()
            .find_map(|w| w.strip_prefix(name))
            .map(str::to_string)
    };
    match (field("versionName="), field("versionCode=")) {
        (Some(name), Some(code)) => Some(format!("{name} ({code})")),
        (name, code) => name.or(code),
    }
}

fn first_install_time(dump: &str) -> Option<String> {
    dumped(dump, "firstInstallTime=")
}

fn dumped(dump: &str, key: &str) -> Option<String> {
    dump.lines()
        .find_map(|l| l.trim().strip_prefix(key))
        .map(|t| t.trim().to_string())
}

const LOGS_LIMIT: std::time::Duration = std::time::Duration::from_secs(10);
/// `dumpsys connectivity` took 6 s to 10 s for a minute after a VPN app was force-stopped (API 37 emulator).
/// How long one `dumpsys notification` is waited for.
const DUMP_LIMIT: std::time::Duration = std::time::Duration::from_secs(10);
const NETWORK_LIMIT: std::time::Duration = std::time::Duration::from_secs(20);

/// An app id goes into shell commands, so it must look like a package name.
pub(crate) fn package_name(app: &AppId) -> Result<()> {
    let ok = !app.0.is_empty()
        && app
            .0
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_');
    if ok {
        Ok(())
    } else {
        Err(Error::Transport {
            detail: format!("{:?} is not a package name", app.0),
        })
    }
}

/// `notifications`, `camera`, `location`... become `android.permission.POST_NOTIFICATIONS` and so on; a name with a
/// dot is taken as written.
fn permission_name(name: &str) -> Result<String> {
    let full = match name {
        "notifications" => "android.permission.POST_NOTIFICATIONS".to_string(),
        "location" => "android.permission.ACCESS_FINE_LOCATION".to_string(),
        n if n.contains('.') => n.to_string(),
        n => format!("android.permission.{}", n.to_ascii_uppercase()),
    };
    if full
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_')
    {
        Ok(full)
    } else {
        Err(Error::Refused {
            detail: format!(
                "{name:?} is not a permission name: use notifications, location, a word such as camera or record_audio, or a full android.permission name"
            ),
        })
    }
}

/// The number goes under its own name: `Control::request` stamps every request with an `id`, which once overwrote
/// it (decision D74).
pub(crate) fn barrier_request(number: u64) -> Value {
    json!({"op": "video_barrier", "barrier": number})
}

/// What `record` asks the agent for: the stream at the size it was asked for, without the cap a software encoder
/// streams under, for the recording, and capped again after it (D320). With `fps`, the encoder is also let take that
/// many frames a second instead of the stream's own (D1127).
fn video_size_request(full: bool, fps: Option<u32>) -> Value {
    let mut request = json!({"op": "video_size", "full": full});
    if let Some(fps) = fps {
        request["fps"] = json!(fps);
    }
    request
}

/// Asks the agent for the full-size stream and waits until a picture of the size it answered has come, so a
/// recording started after it is that size from its first frame (D320). The agent answers once the stream's new
/// encoder runs, or at once when the stream is already that size. Answers the size.
async fn full_size<F>(
    video: &VideoStream,
    limit: std::time::Duration,
    fps: Option<u32>,
    ask: impl FnOnce(Value) -> F,
) -> Result<(u32, u32)>
where
    F: std::future::Future<Output = Result<Value>>,
{
    let reply = ask(video_size_request(true, fps)).await?;
    let (Some(w), Some(h)) = (reply["width"].as_u64(), reply["height"].as_u64()) else {
        return Err(Error::Transport {
            detail: format!("the agent's answer to video_size has no size: {reply}"),
        });
    };
    let size = (w as u32, h as u32);
    stream_shows(video, size, limit).await?;
    Ok(size)
}

/// Waits for a picture of `size` under the stream's newest header. A new frame rate restarts the encoder at the same
/// size, so it is waited for again once the stream has caught up past the old encoder's last picture.
async fn stream_shows(
    video: &VideoStream,
    (w, h): (u32, u32),
    limit: std::time::Duration,
) -> Result<()> {
    match tokio::time::timeout(limit, video.showing(w, h)).await {
        Ok(true) => Ok(()),
        Ok(false) => Err(Error::Transport {
            detail: "the video stream ended".into(),
        }),
        Err(_) => Err(Error::Timeout {
            waited_ms: limit.as_millis() as u32,
            condition: format!("the first {w}x{h} frame of the recording's stream"),
        }),
    }
}

/// The newest frame as PNG once `barrier` has passed. The frame on hand is encoded while the barrier travels, and
/// encoded again only when a newer one arrived meanwhile, so a screenshot costs the slower of the two, not both.
/// The app whose web view a screen read shows, if one does.
fn web_view_app(tree: &RawTree) -> Option<String> {
    let node = tree
        .nodes
        .iter()
        .find(|n| n.class == "android.webkit.WebView")?;
    tree.windows
        .iter()
        .find(|w| w.id == node.window)?
        .package
        .clone()
}

async fn newest_png(
    store: &FrameStore,
    barrier: impl std::future::Future<Output = Result<()>>,
) -> Result<(u32, u32, Vec<u8>)> {
    let latest = || {
        store.latest().ok_or_else(|| Error::Transport {
            detail: "no video frame".into(),
        })
    };
    let encode = |frame: std::sync::Arc<phonedriver_video::frame_store::Frame>| {
        let scale = 1.0 / store.pixels_per_point(&frame);
        let (width, height) = scaled_size(frame.width, frame.height, scale);
        async move {
            let bytes = tokio::task::spawn_blocking(move || encode_png(&frame, scale))
                .await
                .map_err(|e| Error::Transport {
                    detail: format!("the screenshot task failed: {e}"),
                })?
                .map_err(|e| Error::Transport {
                    detail: e.to_string(),
                })?;
            Ok::<_, Error>((width, height, bytes))
        }
    };
    let early = latest()?;
    let seq = early.seq;
    let (passed, encoded) = tokio::join!(barrier, encode(early));
    passed?;
    let now = latest()?;
    if now.seq == seq {
        encoded
    } else {
        encode(now).await
    }
}

/// Whether there is a picture to serve: the stream is open and has given a frame, waiting up to `limit` for the first.
async fn watchable(video: &VideoStream, device: &str, limit: std::time::Duration) -> Result<()> {
    if video.store.latest().is_none() {
        let mut rx = video.store.subscribe();
        let first = async {
            tokio::select! {
                _ = rx.wait_for(|f| f.seq > 0) => {}
                () = video.finished() => {}
            }
        };
        if tokio::time::timeout(limit, first).await.is_err() {
            return Err(Error::Timeout {
                waited_ms: limit.as_millis() as u32,
                condition: "the first video frame".into(),
            });
        }
    }
    if video.ended() {
        return Err(Error::DeviceGone { id: device.into() });
    }
    Ok(())
}

/// Asks the agent to write barrier `id` into the video stream and waits for it to arrive, so the frame a screenshot
/// serves is the newest the agent has produced. Observed on API 26 through an adb tunnel: after the agent was
/// killed (which is what a second daemon does), neither socket reported it for 5 to 21 s, the stream looked open,
/// a screenshot answered with the last frame and tree reads hung. An agent that does not answer within `limit`, or
/// whose barrier never comes, means the device is gone as far as this connection is concerned, so the caller
/// reconnects. The agent holds the barrier until its encoder has given out what the screen showed when it was asked,
/// and says in `wait_ms` how far behind the encoder is; an answered barrier is waited for [`BEHIND_WAIT`] longer.
async fn caught_up<F>(
    video: &VideoStream,
    device: &str,
    limit: std::time::Duration,
    ask: impl FnOnce(u64) -> F,
) -> Result<Value>
where
    F: std::future::Future<Output = Result<Value>>,
{
    let gone = || Error::DeviceGone { id: device.into() };
    let id = video.next_barrier();
    let reply = tokio::time::timeout(limit, ask(id))
        .await
        .map_err(|_| gone())??;
    let behind = std::time::Duration::from_millis(reply["wait_ms"].as_u64().unwrap_or(0));
    if video.wait_barrier(id, BEHIND_WAIT + behind).await {
        Ok(reply)
    } else {
        Err(gone())
    }
}

/// The package in `cmd package resolve-activity --brief` for the HOME intent. `android` is the platform's chooser,
/// which answers when several launchers are installed and none is the default.
fn resolved_home(out: &str) -> Option<AppId> {
    let line = out.lines().rev().find(|l| !l.trim().is_empty())?;
    let (package, _) = line.trim().split_once('/')?;
    (package != "android").then(|| AppId(package.to_string()))
}

/// The first picture of a stream just opened (D562). A stream that closes without one fails the connection, and so
/// does a lit screen of the phone's own that gives none in `soon` and `late` together. Where `may_be_blank` says that
/// nothing may be drawn, a stream that stays open and quiet is taken after `soon`.
async fn first_picture(
    video: &VideoStream,
    id: &str,
    soon: std::time::Duration,
    late: std::time::Duration,
    may_be_blank: impl std::future::Future<Output = Result<bool>>,
) -> Result<()> {
    let failed = |why: String| Error::Transport {
        detail: format!("the screen stream of {id} did not start: {why}"),
    };
    let closed = || failed("it closed before a picture came".into());
    match picture_within(video, soon).await {
        Some(true) => return Ok(()),
        Some(false) => return Err(closed()),
        None => {}
    }
    if may_be_blank.await? {
        return Ok(());
    }
    match picture_within(video, late).await {
        Some(true) => Ok(()),
        Some(false) => Err(closed()),
        None => Err(failed(format!(
            "no picture came in {} s with the screen on",
            (soon + late).as_secs()
        ))),
    }
}

/// Whether a picture came within `limit`: `Some(false)` when the stream closed without one, `None` while it is open
/// and quiet.
async fn picture_within(video: &VideoStream, limit: std::time::Duration) -> Option<bool> {
    let mut frames = video.store.subscribe();
    let first = async { frames.wait_for(|f| f.seq > 0).await.is_ok() };
    tokio::time::timeout(limit, async {
        tokio::select! {
            _ = first => {}
            () = video.finished() => {}
        }
        video.store.latest().is_some()
    })
    .await
    .ok()
}

/// The agent's own lines about its video stream and encoder. Its other lines stay out of the daemon's log.
fn video_lines(log: &[String]) -> Vec<&str> {
    log.iter()
        .map(String::as_str)
        .filter(|l| {
            l.starts_with("stream V ") || l.starts_with("video") || l.starts_with("encoder ")
        })
        .collect()
}

/// Android loads a label for every app: 26 s on an API 33 emulator a few minutes after its boot, and past 30 s the
/// link was taken for dead (D583).
const APPS_RUNS_FOR: std::time::Duration = std::time::Duration::from_secs(90);

async fn app_list(control: &Control) -> Result<Value> {
    control
        .request(Op::Apps, json!({"op": "apps"}), APPS_RUNS_FOR)
        .await
}

async fn compose_changes(adb: &Adb, serial: &str) -> Option<String> {
    if !crate::native::COMPOSE_LINES {
        return None;
    }
    crate::compose::changes(adb, serial).await
}

#[cfg(test)]
mod home_tests {
    use super::resolved_home;
    use phonedriver_core::device::AppId;

    #[test]
    fn the_home_screen_is_the_package_the_resolver_names_and_its_own_chooser_is_none() {
        let api37 = "priority=0 preferredOrder=0 match=0x108000 specificIndex=-1 isDefault=false\r\n\
                     com.google.android.apps.nexuslauncher/.NexusLauncherActivity\r\n";
        assert_eq!(
            resolved_home(api37),
            Some(AppId("com.google.android.apps.nexuslauncher".into()))
        );
        let chooser = "priority=0 preferredOrder=0 match=0x0 specificIndex=-1 isDefault=false\n\
                       android/com.android.internal.app.ResolverActivity\n";
        assert_eq!(resolved_home(chooser), None);
        assert_eq!(resolved_home("No activity found\n"), None);
        assert_eq!(resolved_home(""), None);
    }
}

#[cfg(test)]
mod barrier_tests {
    use std::time::Duration;

    use phonedriver_core::error::Error;
    use phonedriver_video::frame_store::FrameStore;
    use phonedriver_video::stream::VideoStream;
    use serde_json::json;
    use tokio::io::{AsyncWriteExt, DuplexStream};

    use super::{caught_up, newest_png, watchable};

    const LIMIT: Duration = Duration::from_millis(300);
    fn open_stream() -> (DuplexStream, VideoStream) {
        let (agent, host) = tokio::io::duplex(1 << 16);
        (agent, VideoStream::spawn(host, FrameStore::new(2.0)))
    }

    fn barrier_packet(id: u64) -> Vec<u8> {
        let mut b = 0u64.to_be_bytes().to_vec();
        b.push(4);
        b.extend_from_slice(&8u32.to_be_bytes());
        b.extend_from_slice(&id.to_be_bytes());
        b
    }

    fn header() -> Vec<u8> {
        let mut h = b"h264".to_vec();
        h.extend_from_slice(&64u32.to_be_bytes());
        h.extend_from_slice(&64u32.to_be_bytes());
        h
    }

    /// Observed on the API 37 emulator under four busy loops (2026-12-02): the agent dropped a new connection's video
    /// stream, and every screenshot after it said the first frame was late, so the daemon never reconnected.
    #[tokio::test]
    async fn a_stream_that_ended_before_its_first_frame_is_gone_not_late() {
        let (agent, video) = open_stream();
        drop(agent);
        video.finished().await;
        let e = watchable(&video, "android:x", LIMIT).await.unwrap_err();
        assert_eq!(
            e,
            Error::DeviceGone {
                id: "android:x".into()
            }
        );
    }

    /// Measured on a loaded API 37 emulator: the agent answered every barrier within 323 ms, and 13 of 37 came back
    /// more than 1.5 s past what it said it was behind, the latest 13.1 s past. Every one came.
    #[tokio::test]
    async fn a_barrier_later_than_the_agent_guessed_is_waited_for_once_the_agent_has_answered() {
        let (mut agent, video) = open_stream();
        agent.write_all(&header()).await.unwrap();
        let late = tokio::spawn(async move {
            tokio::time::sleep(LIMIT * 3).await;
            agent.write_all(&barrier_packet(1)).await.unwrap();
            agent
        });
        caught_up(&video, "android:x", LIMIT, |_| async { Ok(json!({})) })
            .await
            .unwrap();
        late.await.unwrap();
    }

    fn frame(shade: u8) -> phonedriver_video::frame_store::Frame {
        phonedriver_video::frame_store::Frame::from_i420(
            8,
            8,
            vec![shade; 64],
            vec![128; 16],
            vec![128; 16],
        )
    }

    #[tokio::test]
    async fn a_frame_that_arrives_while_the_barrier_travels_is_the_one_served() {
        let store = std::sync::Arc::new(FrameStore::new(1.0));
        store.publish(frame(0));
        let later = store.clone();
        let (_, _, served) = newest_png(&store, async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            later.publish(frame(255));
            Ok(())
        })
        .await
        .unwrap();
        let (_, _, newest) = newest_png(&store, async { Ok(()) }).await.unwrap();
        assert_eq!(served, newest);
    }
}

#[cfg(test)]
mod permission_tests {
    use super::{permission_name, runs_as, unapplied};

    #[test]
    fn a_users_grant_is_read_from_its_own_block_and_its_process_from_its_own_uids() {
        let dump = "  User 0: ceDataInode=1 installed=true\n      android.permission.CAMERA: granted=true\n  User 10: ceDataInode=2 installed=true\n      android.permission.CAMERA: granted=false\n";
        let camera = "android.permission.CAMERA";
        assert_eq!(unapplied(dump, "grant", camera, 0), None);
        assert!(unapplied(dump, "grant", camera, 10).is_some());
        assert_eq!(unapplied(dump, "revoke", camera, 10), None);
        assert!(unapplied(dump, "revoke", camera, 0).is_some());

        let ps = "  UID NAME\n10241 com.example.chat\n1010241 com.example.other\n";
        assert!(runs_as(ps, 0, "com.example.chat"));
        assert!(!runs_as(ps, 10, "com.example.chat"));
        assert!(runs_as(ps, 10, "com.example.other"));
    }

    #[test]
    fn short_names_expand_and_full_names_pass() {
        assert_eq!(
            permission_name("notifications").unwrap(),
            "android.permission.POST_NOTIFICATIONS"
        );
        assert_eq!(
            permission_name("camera").unwrap(),
            "android.permission.CAMERA"
        );
        assert_eq!(
            permission_name("android.permission.READ_CONTACTS").unwrap(),
            "android.permission.READ_CONTACTS"
        );
        assert!(permission_name("camera; rm -rf /").is_err());
        let e = permission_name("bogus-permission").unwrap_err();
        assert!(
            matches!(&e, phonedriver_core::error::Error::Refused { detail }
                if detail == "\"bogus-permission\" is not a permission name: use notifications, location, a word such as camera or record_audio, or a full android.permission name"),
            "{e:?}"
        );
    }
}

#[cfg(test)]
mod stream_size_tests {
    use std::time::Duration;

    use phonedriver_video::frame_store::FrameStore;
    use phonedriver_video::stream::VideoStream;
    use serde_json::json;
    use tokio::io::AsyncWriteExt;

    use super::{full_size, video_size_request};

    const FIXTURE: &[u8] = include_bytes!("../../video/tests/fixtures/settings_scroll.h264");

    fn after(packets: usize) -> usize {
        let mut at = 12;
        for _ in 0..packets {
            let len = u32::from_be_bytes(FIXTURE[at + 9..at + 13].try_into().unwrap()) as usize;
            at += 13 + len;
        }
        at
    }

    fn capped() -> Vec<u8> {
        let mut out = b"h264".to_vec();
        out.extend_from_slice(&570u32.to_be_bytes());
        out.extend_from_slice(&1280u32.to_be_bytes());
        out.extend_from_slice(&FIXTURE[12..after(10)]);
        out
    }

    fn switched() -> Vec<u8> {
        let mut out = u64::MAX.to_be_bytes().to_vec();
        out.push(0);
        out.extend_from_slice(&0u32.to_be_bytes());
        out.extend_from_slice(&FIXTURE[..after(10)]);
        out
    }

    #[tokio::test]
    async fn the_switch_returns_once_a_picture_of_the_size_the_agent_answered_came() {
        let (mut agent, host) = tokio::io::duplex(1 << 22);
        let video = VideoStream::spawn(host, FrameStore::fitted(923.0));
        agent.write_all(&capped()).await.unwrap();
        tokio::time::timeout(Duration::from_secs(30), video.showing(570, 1280))
            .await
            .unwrap();
        let asked = std::sync::Mutex::new(None);
        let seen = &asked;
        full_size(&video, Duration::from_secs(30), None, move |req| {
            *seen.lock().unwrap() = Some(req);
            async move {
                agent.write_all(&switched()).await.unwrap();
                Ok(json!({"ok": true, "width": 1080, "height": 2424}))
            }
        })
        .await
        .unwrap();
        assert_eq!(
            asked.into_inner().unwrap(),
            Some(video_size_request(true, None))
        );
        tokio::time::timeout(Duration::from_millis(50), video.showing(1080, 2424))
            .await
            .expect("the full-size picture is already in");
    }
}

#[cfg(test)]
mod tests {
    use phonedriver_core::element::Ref;
    use phonedriver_core::prune::prune;
    use phonedriver_core::refs::{RefTable, Unmapped};
    use phonedriver_core::render::{Header, Rendered};

    use super::*;

    #[test]
    fn portrait_and_landscape_turn_from_the_panels_natural_orientation() {
        use crate::agent::DisplaySize;
        let phone = DisplaySize {
            w: 1080,
            h: 2424,
            rotation: 0,
        };
        assert_eq!(user_rotation(phone, false), 0);
        assert_eq!(user_rotation(phone, true), 1);
        let tablet = DisplaySize {
            w: 2560,
            h: 1600,
            rotation: 0,
        };
        assert_eq!(user_rotation(tablet, true), 0);
        assert_eq!(user_rotation(tablet, false), 1);
        let tablet_held_upright = DisplaySize {
            w: 1600,
            h: 2560,
            rotation: 1,
        };
        assert_eq!(user_rotation(tablet_held_upright, true), 0);
        assert_eq!(user_rotation(tablet_held_upright, false), 1);
        let phone_on_its_side = DisplaySize {
            w: 2424,
            h: 1080,
            rotation: 3,
        };
        assert_eq!(user_rotation(phone_on_its_side, false), 0);
        assert_eq!(user_rotation(phone_on_its_side, true), 1);
    }

    /// The testbed's `hold` tab as the agent reads it: one row that advertises a long click, one that does not.
    fn hold_tab_over(over: Option<Value>) -> RawTree {
        let mut windows = vec![
            json!({"id": 1, "type": "application", "package": "dev.phonedriver.testbed", "layer": 1, "bounds": [0, 0, 1080, 2000]}),
        ];
        windows.extend(over);
        let wire = json!({
            "windows": windows,
            "nodes": [
                {"p": -1, "w": 1, "cls": "android.widget.FrameLayout", "b": [0, 0, 1080, 2000], "f": "vV", "n": "1"},
                {"p": 0, "w": 1, "cls": "android.widget.Button", "text": "Hold row", "b": [0, 268, 1080, 386], "f": "vVe", "a": ["tap", "long_tap"], "n": "2"},
                {"p": 0, "w": 1, "cls": "android.widget.Button", "text": "Quiet row", "b": [0, 386, 1080, 504], "f": "vVe", "a": ["tap"], "n": "3"},
            ],
        });
        map::raw_tree(&wire, 2.0).unwrap()
    }

    fn testbed() -> AppId {
        AppId("dev.phonedriver.testbed".into())
    }

    /// The screen the daemon draws for a read, with the table its refs were assigned on: the pair
    /// `actor::ops::rendered` writes on one read, which is what a ref is resolved against (decision D1328).
    fn drawn(tree: &RawTree) -> (RefTable, Rendered) {
        let nodes = prune(tree);
        let mut table = RefTable::default();
        let refs = table.assign(tree, &nodes);
        (table, Rendered::build(nodes, &refs, Header::default()))
    }

    fn at(screen: &Rendered, label: &str) -> Ref {
        screen
            .elements
            .iter()
            .find(|e| e.label.as_deref() == Some(label))
            .unwrap_or_else(|| panic!("no {label:?} on {screen:?}"))
            .r#ref
    }

    /// D1328's integration: the ref an agent was shown is named back to the node of the read it was drawn from, by
    /// that read's own identity, and the request asks the platform for that node. One node, one request, no finger.
    #[test]
    fn a_ref_names_the_node_of_its_own_read_and_the_request_asks_for_that_node() {
        let tree = hold_tab_over(None);
        let (table, screen) = drawn(&tree);
        let row = at(&screen, "Hold row");
        let named = table.raw_node(&screen, &tree, row).unwrap();
        assert!(
            std::ptr::eq(named, &tree.nodes[1]),
            "the node of the read, not one that looks like it"
        );
        assert_eq!(named.source_id.as_deref(), Some("2"));
        let request = long_click_request(&tree, &testbed(), named).unwrap();
        assert_eq!(request["op"], "long_click");
        assert_eq!(request["node"], "2");
        assert_eq!(request["window"], named.window);
        assert!(
            request.get("pointers").is_none(),
            "a node action sends no finger: {request}"
        );
    }

    /// A read that moved on after the ref was drawn names nothing: another control at that place, or the row in
    /// another window. Nothing is asked for, and a caller that kept the old node cannot ask for it either.
    #[test]
    fn a_read_that_moved_on_names_nothing_and_asks_the_platform_for_nothing() {
        let tree = hold_tab_over(None);
        let (table, screen) = drawn(&tree);
        let row = at(&screen, "Hold row");
        let named = table.raw_node(&screen, &tree, row).unwrap();

        let mut renamed = tree.clone();
        renamed.nodes[1].source_id = Some("-4294967200".into());
        assert_eq!(
            table.raw_node(&screen, &renamed, row),
            Err(Unmapped::Changed)
        );
        assert_eq!(
            long_click_request(&renamed, &testbed(), named),
            Err(Refusal::Gone)
        );

        let mut another_window = tree.clone();
        another_window.nodes[1].window = 42;
        assert_eq!(
            table.raw_node(&screen, &another_window, row),
            Err(Unmapped::Changed)
        );
        assert_eq!(
            long_click_request(&another_window, &testbed(), named),
            Err(Refusal::Window)
        );
    }

    /// One identity on one read is one node to press. A second control that took the row's identity names itself,
    /// the row's ref names nothing, and the platform is refused rather than asked which of the two to press.
    #[test]
    fn a_second_control_that_took_the_rows_identity_is_not_pressed_by_the_rows_ref() {
        let tree = hold_tab_over(None);
        assert_eq!(
            tree.nodes
                .iter()
                .filter(|n| n.source_id.as_deref() == Some("2"))
                .count(),
            1,
            "one node carries the row's identity"
        );
        let (_, screen) = drawn(&tree);
        let row = at(&screen, "Hold row");

        let mut aliased = tree.clone();
        let mut twin = tree.nodes[1].clone();
        twin.bounds.y = 600.0;
        aliased.nodes.push(twin);
        let (twins, aliased_screen) = drawn(&aliased);
        assert_eq!(
            twins.raw_node(&aliased_screen, &aliased, row),
            Err(Unmapped::Changed),
            "the ref the row had before the second control is not pressed"
        );
        let second = aliased_screen
            .elements
            .iter()
            .filter(|e| e.label.as_deref() == Some("Hold row"))
            .nth(1)
            .expect("the second control")
            .r#ref;
        let named = twins.raw_node(&aliased_screen, &aliased, second).unwrap();
        assert!(std::ptr::eq(named, &aliased.nodes[3]));
        assert_eq!(
            long_click_request(&aliased, &testbed(), named),
            Err(Refusal::Ambiguous)
        );
    }

    #[test]
    fn a_long_click_names_the_node_it_asks_the_platform_and_no_point_on_the_glass() {
        let tree = hold_tab_over(None);
        let request = long_click_request(&tree, &testbed(), &tree.nodes[1]).unwrap();
        assert_eq!(request["op"], "long_click");
        assert_eq!(request["node"], "2");
        assert_eq!(request["window"], 1);
        assert_eq!(request["package"], "dev.phonedriver.testbed");
        assert_eq!(request["class"], "android.widget.Button");
        assert_eq!(request["area"], json!([0.0, 134.0, 540.0, 193.0]));
        assert!(request.get("pointers").is_none());
    }

    #[test]
    fn a_node_that_left_the_screen_or_moved_is_refused_rather_than_sent() {
        let tree = hold_tab_over(None);
        let mut gone = tree.nodes[1].clone();
        gone.source_id = Some("99".into());
        assert_eq!(
            long_click_request(&tree, &testbed(), &gone),
            Err(Refusal::Gone)
        );
        let mut moved = tree.nodes[1].clone();
        moved.bounds.y += 4.0;
        assert_eq!(
            long_click_request(&tree, &testbed(), &moved),
            Err(Refusal::Moved)
        );
        let other_app = AppId("com.google.android.apps.messaging".into());
        assert_eq!(
            long_click_request(&tree, &other_app, &tree.nodes[1]),
            Err(Refusal::App)
        );
    }

    #[test]
    fn a_node_without_the_action_or_with_a_twin_is_refused_rather_than_guessed() {
        let tree = hold_tab_over(None);
        assert_eq!(
            long_click_request(&tree, &testbed(), &tree.nodes[2]),
            Err(Refusal::Unsupported)
        );
        let mut twins = tree.clone();
        let mut twin = tree.nodes[1].clone();
        twin.bounds.y = 600.0;
        twins.nodes.push(twin);
        assert_eq!(
            long_click_request(&twins, &testbed(), &tree.nodes[1]),
            Err(Refusal::Ambiguous)
        );
    }

    #[test]
    fn a_node_behind_another_window_is_refused_rather_than_sent() {
        let over = json!({"id": 2, "type": "system", "package": "com.android.systemui", "layer": 2, "bounds": [0, 0, 1080, 1200]});
        let tree = hold_tab_over(Some(over));
        assert_eq!(
            long_click_request(&tree, &testbed(), &tree.nodes[1]),
            Err(Refusal::Covered)
        );
    }

    #[test]
    fn every_answer_the_agent_gives_to_a_long_click_is_read_and_none_is_asked_again() {
        let tree = hold_tab_over(None);
        let asked = &tree.nodes[1];
        assert!(long_click_reply(&testbed(), asked, &json!({"dispatched": true})).is_ok());
        assert!(matches!(
            long_click_reply(&testbed(), asked, &json!({"dispatched": false})),
            Err(Error::Refused { .. })
        ));
        for key in [
            "identity",
            "none",
            "ambiguous",
            "window",
            "package",
            "class",
            "moved",
            "hidden",
            "disabled",
            "area",
            "covered",
            "unsupported",
            "limit",
        ] {
            assert!(
                matches!(
                    long_click_reply(&testbed(), asked, &json!({ "refused": key })),
                    Err(Error::Refused { .. })
                ),
                "{key}"
            );
        }
        assert!(matches!(
            long_click_reply(&testbed(), asked, &json!({"aim_changed": true})),
            Err(Error::Refused { detail }) if detail == phonedriver_core::device::AIM_CHANGED
        ));
        assert!(matches!(
            long_click_reply(&testbed(), asked, &json!({"refused": "elsewhere"})),
            Err(Error::Transport { .. })
        ));
        assert!(matches!(
            long_click_reply(&testbed(), asked, &json!({})),
            Err(Error::Transport { .. })
        ));
    }

    /// D1357: one request carries every field, each named by its own node, window, class and area, with its text, and
    /// keeps its text in the request alone: nothing names a point and nothing is focused.
    #[test]
    fn a_fill_names_every_field_it_asks_for_and_no_point_on_the_glass() {
        let tree = hold_tab_over(None);
        let fields: Vec<FillField> = tree.nodes[1..3]
            .iter()
            .map(|node| FillField {
                node: node.clone(),
                text: format!("for {}", node.label.clone().unwrap_or_default()),
                sensitive: false,
            })
            .collect();
        let request = fill_request(&testbed(), &fields);
        assert_eq!(request["op"], "fill");
        assert!(request.get("pointers").is_none(), "{request}");
        let asked = request["fields"].as_array().unwrap();
        assert_eq!(asked.len(), 2);
        for (asked, field) in asked.iter().zip(&fields) {
            assert_eq!(asked["package"], "dev.phonedriver.testbed");
            assert_eq!(asked["node"], field.node.source_id.clone().unwrap());
            assert_eq!(asked["window"], field.node.window);
            assert_eq!(asked["class"], field.node.class);
            assert_eq!(asked["text"], field.text);
            assert_eq!(asked["sensitive"], false);
            let b = field.node.bounds;
            assert_eq!(
                asked["area"],
                json!([b.x, b.y, b.x + b.w, b.y + b.h]),
                "{asked}"
            );
        }
    }

    /// D1357: a fill answers how many fields it set, and every reason it can give for stopping is read, while one this
    /// daemon does not know is a transport error. Nothing is asked again.
    #[test]
    fn every_answer_the_agent_gives_to_a_fill_is_read_and_none_is_asked_again() {
        assert_eq!(fill_reply(&json!({"set": 2})), Ok(Filled { set: 2 }));
        assert_eq!(
            fill_reply(&json!({"set": 1, "refused": "covered"})),
            Ok(Filled { set: 1 })
        );
        for key in FILL_REFUSALS {
            assert_eq!(
                fill_reply(&json!({"set": 0, "refused": key})),
                Ok(Filled { set: 0 }),
                "{key}"
            );
        }
        assert!(matches!(
            fill_reply(&json!({"set": 1, "refused": "elsewhere"})),
            Err(Error::Transport { .. })
        ));
        assert!(matches!(
            fill_reply(&json!({})),
            Err(Error::Transport { .. })
        ));
    }
}
