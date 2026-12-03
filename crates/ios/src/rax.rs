//! The element tree of an iPhone or iPad that has nothing of phonedriver's installed (decision D143), read from
//! `com.apple.accessibility.axAuditDaemon.remoteAXService`, the service Xcode 27's Device Hub reads a mirrored
//! device through.
//!
//! The handshake, the request types, the attribute numbers, the limits and every waiting time here are the ones
//! DIYgod/pinky (Apache-2.0, commit `f7b64a5e`, `rax.go` and `observe_rax.go`) found on an iPhone 13 mini on
//! iOS 27.0.1. An answer names no request, so there is one request at a time, and a request that got no answer in
//! time ends the session: its late answer would be read as the next one's.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use phonedriver_core::geometry::Size;
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::axp::{self, Ax, Element, Plain, Response};
use crate::dtx::{self, Message};

pub const SERVICE: &str = "com.apple.accessibility.axAuditDaemon.remoteAXService";

const FIRST_ANSWER_WITHIN: Duration = Duration::from_secs(5);
/// The device answers nothing while it builds a pushed tree. Pinky's 2 s failed every read of an iPhone 13 Pro Max's
/// App Library (iOS 27.0.1, 2026-11-29), whose pushed tree with its icons is 2.7 MB; Pinky saw such stalls last 1 to
/// 4 s.
const ANSWER_WITHIN: Duration = Duration::from_secs(5);
/// What Xcode answers when the device asks for the host's version.
const HOST_API_VERSION: u64 = 7;
const MOST_ELEMENTS: usize = 400;
const DEEPEST: usize = 40;

const FRONT_APP: u64 = 4;
/// The notification the device sends when an app comes in front, about that app: SpringBoard, 1.1 s after each of 11
/// home presses on the test iPhone (iOS 27.0.1), ahead of the app going quiet (decision D274).
const APP_ARRIVED: u64 = 3;
/// How often the app in front is asked for while the one an action sent away is still named.
const FRONT_EVERY: Duration = Duration::from_millis(50);
const ATTRIBUTES: u64 = 5;
const APPLICATION_OF: u64 = 1;
const ATTRIBUTE: u64 = 2;
const FOCUSED_ELEMENT: u64 = 19;
const VALUE_NUMBER: u64 = 53;

const CHILDREN: &str = "8";
const CHILDREN_IN_ORDER: &str = "9";
const FRAME: &str = "21";
const IDENTIFIER: &str = "25";
const ENABLED: &str = "27";
const FOCUSED: &str = "28";
const SELECTED: &str = "30";
const VISIBLE: &str = "32";
const LABEL: &str = "33";
const PLACEHOLDER: &str = "42";
const ROLE: &str = "45";
const VALUE: &str = "53";
const AUTOMATION_TYPE: &str = "61";
const VALUE_DESCRIPTION: &str = "64";
const TRAITS: &str = "77";
/// Where the element is activated, in screen points: for a SwiftUI toggle, whose element is its whole row, the
/// switch itself (the test iPhone, iOS 27.0.1: 329.5, 211.7 on a row from x 16 to 359).
const ACTIVATION: &str = "1";
/// A request for all 131 attributes got no answer; this is the list Pinky's walk asks for, in its order.
const WALKED: [u64; 19] = [
    8, 9, 21, 33, 53, 26, 25, 61, 77, 27, 30, 28, 42, 64, 32, 66, 69, 45, 1,
];

const TRAIT_HEADER: u64 = 1 << 16;
const TRAIT_STATUS_BAR: u64 = 1 << 23;
const TRAIT_SECURE: u64 = 1 << 24;
/// Marks a view that hosts another process's elements; those come with frames relative to it.
const TRAIT_HOST: u64 = 1 << 34;
/// A process with this many one-character labels is the keyboard.
const KEYBOARD_KEYS: usize = 8;

static LOGGED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Writes every message to and from the service to the daemon's log, with its time: `PHONEDRIVER_TRACE_FULL=1`.
pub fn log_exchanges(on: bool) {
    LOGGED.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// Turns the exchange log on or off as `PHONEDRIVER_TRACE_FULL` says, for a device that is connecting.
pub(crate) fn log_exchanges_if_asked() {
    log_exchanges(std::env::var("PHONEDRIVER_TRACE_FULL").is_ok_and(|v| v == "1"));
}

#[cfg(test)]
thread_local! {
    static WRITTEN: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Held by each test that switches the exchange log, which is one switch for the whole process.
#[cfg(test)]
pub(crate) static LOG_SWITCH: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[cfg(test)]
pub(crate) fn written() -> Vec<String> {
    WRITTEN.with(|w| w.borrow().clone())
}

pub(crate) fn log(line: std::fmt::Arguments) {
    if LOGGED.load(std::sync::atomic::Ordering::Relaxed) {
        let at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis());
        let line = format!("ax {at} {line}");
        #[cfg(test)]
        WRITTEN.with(|w| w.borrow_mut().push(line.clone()));
        eprintln!("{line}");
    }
}

/// What an answer holds, by kind and size only: a value can be text the screen shows, a secret among it.
fn summary(result: &Ax) -> String {
    match result {
        Ax::Element(e) => format!("element pid {} object {}", e.pid, e.object),
        Ax::List(items) => format!("list of {}", items.len()),
        Ax::Map(entries) => format!("map of {}", entries.len()),
        Ax::Text(_) => "text".into(),
        Ax::Data(d) => format!("data of {} bytes", d.len()),
        Ax::Null => "nothing".into(),
        Ax::Bool(_) => "a yes or no".into(),
        Ax::Int(_) | Ax::Real(_) => "a number".into(),
        Ax::Numbers(n) => format!("{} numbers", n.len()),
        Ax::Response(_) => "a response".into(),
        Ax::Other(_) => "an object".into(),
    }
}

/// One message from the device as the log shows it: its kind and selector, and for an answer what it answers, the
/// kind of what it answers with, and its size in bytes. Never what an element holds (decision D265).
fn said(message: &Message) -> String {
    let selector = message.selector().unwrap_or_default();
    let data = message.arguments.first().and_then(|a| axp::read(a));
    let about = match &data {
        Some(Ax::Data(bytes)) => match axp::read(bytes) {
            Some(Ax::Response(r)) => format!(
                " request {} attribute {} notification {} error {} about {:?} tree dump {} result {} bytes {}",
                r.request,
                r.attribute,
                r.notification,
                r.error,
                r.about.map(|e| (e.pid, e.object)),
                r.result.get("treeDump").is_some(),
                summary(&r.result),
                bytes.len()
            ),
            _ => format!(" data of {} bytes", bytes.len()),
        },
        _ => String::new(),
    };
    format!(
        "<- kind {} id {} {selector}{about}",
        message.kind, message.identifier
    )
}

fn silent(what: &str) -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::TimedOut,
        format!("the accessibility service {what}"),
    )
}

/// One element of a walk with the attributes the device gave for it.
#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    pub parent: Option<usize>,
    pub element: Element,
    pub attributes: Ax,
}

/// The elements under one root, in the order a reader meets them. `partial` when a limit ended the walk.
#[derive(Debug, Clone, PartialEq)]
pub struct Walked {
    pub root: Element,
    pub nodes: Vec<Node>,
    pub partial: bool,
}

pub struct Session<S> {
    stream: S,
    sent: u32,
    /// The type of the request whose answer is still to be read.
    waiting: Option<u64>,
    broken: bool,
    /// What came in and is not yet a whole message.
    inbox: Vec<u8>,
    /// What is still to be written: replies owed to the device go out before the next read.
    outbox: Vec<u8>,
    /// The app the device last said came in front.
    arrived: Option<u64>,
}

impl<S: AsyncRead + AsyncWrite + Unpin> Session<S> {
    /// Greets the service and turns the device's accessibility runtime on for this connection, without which no
    /// request is answered. Nothing on the device shows it.
    pub async fn open(stream: S) -> std::io::Result<Session<S>> {
        let mut session = Session {
            stream,
            sent: 0,
            waiting: None,
            broken: false,
            inbox: Vec::new(),
            outbox: Vec::new(),
            arrived: None,
        };
        let capabilities = Plain::Dictionary(vec![
            ("com.apple.private.DTXBlockCompression", Plain::Int(2)),
            ("com.apple.private.DTXConnection", Plain::Int(1)),
        ]);
        session
            .call(
                "_notifyOfPublishedCapabilities:",
                vec![axp::archive(&capabilities)],
                false,
            )
            .await?;
        let asked = session.call("deviceAPIVersion", Vec::new(), true).await?;
        let answered = async {
            loop {
                let message = session.next().await?;
                if message.kind == dtx::REPLY && message.identifier == asked {
                    return Ok::<_, std::io::Error>(());
                }
            }
        };
        tokio::time::timeout(FIRST_ANSWER_WITHIN, answered)
            .await
            .map_err(|_| silent("did not answer its first request"))??;
        session.needs_accessibility(true).await?;
        Ok(session)
    }

    async fn needs_accessibility(&mut self, on: bool) -> std::io::Result<()> {
        self.call(
            "clientNeedsAccessibility:",
            vec![axp::archive(&Plain::Bool(on))],
            false,
        )
        .await
        .map(|_| ())
    }

    /// Tells the device this client is done, which makes it close the connection and put its accessibility runtime
    /// down again: left on, an idle phone turned sluggish (Pinky, issue 96).
    pub async fn close(mut self) {
        let _ = self.needs_accessibility(false).await;
        let _ = self.stream.shutdown().await;
    }

    async fn call(
        &mut self,
        selector: &str,
        arguments: Vec<Vec<u8>>,
        expects_reply: bool,
    ) -> std::io::Result<u32> {
        self.sent += 1;
        self.outbox
            .extend(dtx::call(self.sent, selector, arguments, expects_reply));
        self.send().await?;
        Ok(self.sent)
    }

    /// Writes what waits in the outbox. A write given up partway leaves the rest there for the next one, so the
    /// device never reads half a message.
    async fn send(&mut self) -> std::io::Result<()> {
        while !self.outbox.is_empty() {
            let written = self.stream.write(&self.outbox).await?;
            if written == 0 {
                return Err(std::io::ErrorKind::WriteZero.into());
            }
            self.outbox.drain(..written);
        }
        self.stream.flush().await
    }

    /// The next message. What the device is owed for one it sent (the host's version when it asks, and an
    /// acknowledgement for every other call that wants one) goes out before the next read. A read given up partway
    /// keeps what came in, so the message is read whole the next time.
    async fn next(&mut self) -> std::io::Result<Message> {
        self.send().await?;
        loop {
            if let Some((message, used)) = dtx::parse(&self.inbox)? {
                self.inbox.drain(..used);
                log(format_args!("{}", said(&message)));
                if message.kind == dtx::CALL {
                    let version = (message.selector().as_deref() == Some("hostAPIVersion"))
                        .then(|| axp::archive(&Plain::Int(HOST_API_VERSION)));
                    if version.is_some() || message.expects_reply {
                        self.outbox.extend(dtx::reply(&message, version));
                    }
                }
                return Ok(message);
            }
            let mut chunk = vec![0; 1 << 16];
            let read = self.stream.read(&mut chunk).await?;
            if read == 0 {
                return Err(std::io::ErrorKind::UnexpectedEof.into());
            }
            self.inbox.extend_from_slice(&chunk[..read]);
        }
    }

    /// The answer to the request of type `kind` that is out, noting an app the device says came in front.
    async fn answer(&mut self, kind: u64) -> std::io::Result<Response> {
        loop {
            let message = self.next().await?;
            if message.selector().as_deref() != Some("processDataFromRemoteDevice:") {
                continue;
            }
            let sent = message.arguments.first().and_then(|a| axp::read(a));
            let Some(Ax::Data(bytes)) = sent else {
                continue;
            };
            let Some(Ax::Response(response)) = axp::read(&bytes) else {
                continue;
            };
            if response.notification == APP_ARRIVED
                && let Some(app) = response.noted
            {
                self.arrived = Some(app.pid);
            }
            if response.request == kind
                && response.notification == 0
                && response.result.get("treeDump").is_none()
            {
                self.waiting = None;
                self.send().await?;
                return Ok(*response);
            }
        }
    }

    async fn request(
        &mut self,
        kind: u64,
        attribute: u64,
        about: Option<Element>,
        parameters: Option<&Plain<'_>>,
    ) -> std::io::Result<Response> {
        if let Some(left) = self.waiting {
            log(format_args!(
                "reading the answer to request {left} a dropped read left"
            ));
            self.bounded(left).await?;
        }
        let request = axp::request(kind, attribute, about, parameters);
        log(format_args!(
            "-> request {kind} attribute {attribute} about {:?}",
            about.map(|e| (e.pid, e.object))
        ));
        self.waiting = Some(kind);
        self.call(
            "processDataFromHost:",
            vec![axp::archive(&Plain::Data(request))],
            false,
        )
        .await?;
        self.bounded(kind).await
    }

    async fn bounded(&mut self, kind: u64) -> std::io::Result<Response> {
        match tokio::time::timeout(ANSWER_WITHIN, self.answer(kind)).await {
            Ok(answer) => answer,
            Err(_) => {
                log(format_args!(
                    "no answer to request {kind} in {ANSWER_WITHIN:?}"
                ));
                self.broken = true;
                Err(silent("did not answer a request"))
            }
        }
    }

    /// Whether the session can no longer be used: a request went unanswered. A request whose read was dropped is not
    /// that: its answer is read before the next request is sent. Before,
    /// such a session was opened again; on the test iPhone (iOS 27.0.1) the device then answered each request
    /// 250 to 500 ms late while it built a pushed tree, which cost every `press home` about 1.8 s (decision D274).
    pub fn interrupted(&self) -> bool {
        self.broken
    }

    /// The element of the app in front.
    pub async fn front(&mut self) -> std::io::Result<Element> {
        match self.request(FRONT_APP, 0, None, None).await?.result {
            Ax::Element(app) => Ok(app),
            _ => Err(std::io::Error::other(
                "the accessibility service named no app in front",
            )),
        }
    }

    /// The element of the process `pid`. A process that draws nothing never answers, which ends the session.
    pub async fn application(&mut self, pid: u64) -> std::io::Result<Option<Element>> {
        let named = Plain::Dictionary(vec![("pid", Plain::Int(pid))]);
        Ok(
            match self
                .request(APPLICATION_OF, 0, None, Some(&named))
                .await?
                .result
            {
                Ax::Element(app) => Some(app),
                _ => None,
            },
        )
    }

    /// What the field with the keyboard's focus holds: `None` when the app in front has no such field.
    pub async fn focused_value(&mut self) -> std::io::Result<Option<String>> {
        let app = self.front().await?;
        let focused = self
            .request(ATTRIBUTE, FOCUSED_ELEMENT, Some(app), None)
            .await?;
        let Ax::Element(field) = focused.result else {
            return Ok(None);
        };
        let held = self
            .request(ATTRIBUTE, VALUE_NUMBER, Some(field), None)
            .await?;
        Ok(Some(text_of(Some(&held.result)).unwrap_or_default()))
    }

    /// The app in front once it is no longer `leaving`, which the caller's own action is sending to the background,
    /// or whatever is in front after `within`.
    pub async fn front_after(
        &mut self,
        leaving: u64,
        within: Duration,
    ) -> std::io::Result<Element> {
        let until = tokio::time::Instant::now() + within;
        loop {
            let front = self.front().await?;
            if front.pid != leaving || tokio::time::Instant::now() >= until {
                return Ok(front);
            }
            tokio::time::sleep(FRONT_EVERY).await;
        }
    }

    /// Reads `root` and everything under it, one request an element, until `until`. Stops with `Interrupted` when the
    /// device says another app came in front: the app read is on its way to the background, and a request it never
    /// answers leaves the service answering no client (decision D274).
    pub async fn walk(&mut self, root: Element, until: Instant) -> std::io::Result<Walked> {
        let wanted = Plain::Dictionary(vec![(
            "attributes",
            Plain::Array(WALKED.iter().map(|n| Plain::Int(*n)).collect()),
        )]);
        let mut nodes: Vec<Node> = Vec::new();
        let mut met = HashSet::new();
        let mut partial = false;
        let mut waiting = vec![(root, None, 0)];
        self.arrived = None;
        while let Some((element, parent, depth)) = waiting.pop() {
            if let Some(pid) = self.arrived.filter(|pid| *pid != root.pid) {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::Interrupted,
                    format!("pid {pid} came in front during the read"),
                ));
            }
            if !met.insert((element.pid, element.object)) {
                continue;
            }
            if nodes.len() >= MOST_ELEMENTS || Instant::now() >= until {
                partial = true;
                break;
            }
            let attributes = self
                .request(ATTRIBUTES, 0, Some(element), Some(&wanted))
                .await?
                .result;
            let children = match attributes.get(CHILDREN_IN_ORDER) {
                Some(Ax::List(ordered)) if !ordered.is_empty() => ordered.as_slice(),
                _ => attributes.get(CHILDREN).map_or(&[][..], Ax::list),
            };
            let index = nodes.len();
            let below = children.iter().rev().filter_map(|child| match child {
                Ax::Element(child) => Some((*child, Some(index), depth + 1)),
                _ => None,
            });
            if depth < DEEPEST {
                waiting.extend(below);
            } else if below.count() > 0 {
                partial = true;
            }
            nodes.push(Node {
                parent,
                element,
                attributes,
            });
        }
        Ok(Walked {
            root,
            nodes,
            partial,
        })
    }
}

/// `XCUIElementType` by number, as the runner names it on its wire.
const TYPES: [&str; 83] = [
    "Any",
    "Other",
    "Application",
    "Group",
    "Window",
    "Sheet",
    "Drawer",
    "Alert",
    "Dialog",
    "Button",
    "RadioButton",
    "RadioGroup",
    "CheckBox",
    "DisclosureTriangle",
    "PopUpButton",
    "ComboBox",
    "MenuButton",
    "ToolbarButton",
    "Popover",
    "Keyboard",
    "Key",
    "NavigationBar",
    "TabBar",
    "TabGroup",
    "Toolbar",
    "StatusBar",
    "Table",
    "TableRow",
    "TableColumn",
    "Outline",
    "OutlineRow",
    "Browser",
    "CollectionView",
    "Slider",
    "PageIndicator",
    "ProgressIndicator",
    "ActivityIndicator",
    "SegmentedControl",
    "Picker",
    "PickerWheel",
    "Switch",
    "Toggle",
    "Link",
    "Image",
    "Icon",
    "SearchField",
    "ScrollView",
    "ScrollBar",
    "StaticText",
    "TextField",
    "SecureTextField",
    "DatePicker",
    "TextView",
    "Menu",
    "MenuItem",
    "MenuBar",
    "MenuBarItem",
    "Map",
    "WebView",
    "IncrementArrow",
    "DecrementArrow",
    "Timeline",
    "RatingIndicator",
    "ValueIndicator",
    "SplitGroup",
    "Splitter",
    "RelevanceIndicator",
    "ColorWell",
    "HelpTag",
    "Matte",
    "DockItem",
    "Ruler",
    "RulerMarker",
    "Grid",
    "LevelIndicator",
    "Cell",
    "LayoutArea",
    "LayoutItem",
    "Handle",
    "Stepper",
    "Tab",
    "TouchBar",
    "StatusItem",
];

/// The type of an element the device gave no automation type for, from the translator's own role, as Pinky saw
/// those roles on iOS 27.
fn type_of_role(role: u64) -> &'static str {
    match role {
        2 => "Button",
        3 => "Switch",
        7 => "Image",
        9 => "Tab",
        13 => "PickerWheel",
        6 | 14 => "StaticText",
        15 => "TextField",
        _ => "Other",
    }
}

fn text_of(value: Option<&Ax>) -> Option<String> {
    let text = match value? {
        Ax::Text(s) => s.clone(),
        Ax::Int(n) => n.to_string(),
        Ax::Real(n) => n.to_string(),
        Ax::Bool(b) => u8::from(*b).to_string(),
        _ => return None,
    };
    (!text.is_empty()).then_some(text)
}

fn flag(attributes: &Ax, key: &str, unsaid: bool) -> bool {
    attributes
        .get(key)
        .and_then(Ax::number)
        .map_or(unsaid, |n| n != 0.0)
}

struct Read<'a> {
    attributes: &'a Ax,
    kind: &'static str,
    frame: [f64; 4],
    label: Option<String>,
}

impl<'a> Read<'a> {
    fn of(node: &'a Node) -> Read<'a> {
        let a = &node.attributes;
        let traits = a.get(TRAITS).map_or(0, Ax::unsigned);
        let automation = a.get(AUTOMATION_TYPE).map_or(0, Ax::unsigned) as usize;
        let kind = match TYPES.get(automation) {
            Some(named) if automation != 0 => *named,
            _ if node.element.application => "Application",
            _ => type_of_role(a.get(ROLE).map_or(0, Ax::unsigned)),
        };
        let kind = match kind {
            "TextField" | "Other" if traits & TRAIT_SECURE != 0 => "SecureTextField",
            kind => kind,
        };
        let frame = match a.get(FRAME) {
            Some(Ax::Numbers(n)) if n.len() == 4 => [n[0], n[1], n[2], n[3]],
            _ => [0.0; 4],
        };
        Read {
            attributes: a,
            kind,
            frame,
            label: text_of(a.get(LABEL)),
        }
    }

    fn traits(&self) -> u64 {
        self.attributes.get(TRAITS).map_or(0, Ax::unsigned)
    }

    fn one_character(&self) -> bool {
        self.label
            .as_deref()
            .is_some_and(|l| l.chars().count() == 1)
    }
}

/// The keyboard as Settings showed it on an iPhone 13 Pro Max (iOS 27.0.1, 2026-11-29): its keys are the app's own
/// elements, typed as keys and framed in screen points, and the view that hosts them (trait bit 34) comes after them.
/// The walk is put in the order the runner gives: that view first, as the keyboard, holding the keys and whatever else
/// lies on it. Returns the new walk and the keyboard's place in it.
fn keyboard_after_keys(walked: &Walked) -> Option<(Walked, usize)> {
    let read: Vec<Read> = walked.nodes.iter().map(Read::of).collect();
    let home = walked.root.pid;
    let siblings_on = |host: usize| -> Vec<usize> {
        let [x, y, w, h] = read[host].frame;
        let parent = walked.nodes[host].parent;
        (0..read.len())
            .filter(|&j| j != host && walked.nodes[j].parent == parent)
            .filter(|&j| {
                let [jx, jy, jw, jh] = read[j].frame;
                let (cx, cy) = (jx + jw / 2.0, jy + jh / 2.0);
                cx >= x && cx <= x + w && cy >= y && cy <= y + h
            })
            .collect()
    };
    let (host, on_it) = (0..read.len())
        .filter(|&i| walked.nodes[i].element.pid == home && read[i].traits() & TRAIT_HOST != 0)
        .map(|i| (i, siblings_on(i)))
        .find(|(_, on_it)| {
            on_it.iter().filter(|&&j| read[j].kind == "Key").count() >= KEYBOARD_KEYS
        })?;
    let mut order: Vec<usize> = (0..read.len()).filter(|&j| j != host).collect();
    let at = order
        .iter()
        .position(|&j| j == on_it[0] || j > host)
        .unwrap_or(order.len());
    order.insert(at, host);
    let mut moved = vec![0; read.len()];
    for (new, &old) in order.iter().enumerate() {
        moved[old] = new;
    }
    let nodes = order
        .iter()
        .map(|&old| {
            let node = &walked.nodes[old];
            Node {
                parent: if on_it.contains(&old) {
                    Some(moved[host])
                } else {
                    node.parent.map(|p| moved[p])
                },
                element: node.element,
                attributes: node.attributes.clone(),
            }
        })
        .collect();
    let walk = Walked {
        root: walked.root,
        nodes,
        partial: walked.partial,
    };
    Some((walk, moved[host]))
}

/// The app's walked elements as a runner snapshot, marked `cut` when a limit ended the walk.
pub fn snapshot(walked: &Walked, screen: Size) -> Value {
    let mut reply = serde_json::json!({ "nodes": nodes(walked, screen, false) });
    if walked.partial {
        reply["cut"] = true.into();
    }
    reply
}

/// The walked elements as the nodes of a runner snapshot (protocol section 3), so both tiers go through the same
/// mapping. Frames are upright screen points already. A status bar item (`skip_status_bar`, for SpringBoard read
/// beside an app) is left out with what is under it.
pub fn nodes(walked: &Walked, screen: Size, skip_status_bar: bool) -> Vec<Value> {
    let adopted = keyboard_after_keys(walked);
    let (walked, keyboard_at) = match &adopted {
        Some((walk, at)) => (walk, Some(*at)),
        None => (walked, None),
    };
    let read: Vec<Read> = walked.nodes.iter().map(Read::of).collect();
    let home = walked.root.pid;
    let mut keys: HashMap<u64, usize> = HashMap::new();
    for (node, r) in walked.nodes.iter().zip(&read) {
        if node.element.pid != home && r.one_character() {
            *keys.entry(node.element.pid).or_default() += 1;
        }
    }
    let keyboard = |pid: u64| keys.get(&pid).is_some_and(|n| *n >= KEYBOARD_KEYS);

    let mut host: Option<usize> = None;
    let mut hosted: Vec<Option<usize>> = vec![None; read.len()];
    let mut hosts_keyboard = vec![false; read.len()];
    for (i, node) in walked.nodes.iter().enumerate() {
        if node.element.pid == home {
            if read[i].traits() & TRAIT_HOST != 0 {
                host = Some(i);
            }
        } else if let Some(h) = host {
            hosted[i] = Some(h);
            hosts_keyboard[h] |= keyboard(node.element.pid);
        }
    }

    let mut out: Vec<Value> = Vec::new();
    let mut placed: Vec<Option<usize>> = vec![None; read.len()];
    for (i, (node, r)) in walked.nodes.iter().zip(&read).enumerate() {
        let parent = match (node.parent, hosted[i]) {
            (Some(p), Some(h)) if walked.nodes[p].element.pid == home => Some(h),
            (parent, _) => parent,
        };
        let under_skipped = parent.is_some_and(|p| placed[p].is_none());
        if under_skipped || (skip_status_bar && r.traits() & TRAIT_STATUS_BAR != 0) {
            continue;
        }
        let (dx, dy) = hosted[i].map_or((0.0, 0.0), |h| (read[h].frame[0], read[h].frame[1]));
        let [x, y, w, h] = r.frame;
        let (x, y) = (x + dx, y + dy);
        let (x, w) = match r.attributes.get(ACTIVATION) {
            Some(Ax::Numbers(at)) if matches!(r.kind, "Switch" | "Toggle") && at.len() == 2 => {
                drawn_around(x, w, at[0] + dx)
            }
            _ => (x, w),
        };
        let kind = match r.kind {
            _ if hosts_keyboard[i] || keyboard_at == Some(i) => "Keyboard",
            "StaticText" if keyboard(node.element.pid) && r.one_character() => "Key",
            kind => kind,
        };
        let a = r.attributes;
        let (id, value_in_id) = match text_of(a.get(IDENTIFIER)) {
            Some(id) => match id.split_once(";value:") {
                Some((id, value)) => (Some(id.to_string()), Some(value.to_string())),
                None => (Some(id), None),
            },
            None => (None, None),
        };
        let value = text_of(a.get(VALUE_DESCRIPTION))
            .or_else(|| text_of(a.get(VALUE)))
            .or(value_in_id);

        let on_screen = x < f64::from(screen.w)
            && y < f64::from(screen.h)
            && x + w > 0.0
            && y + h > 0.0
            && w > 0.0
            && h > 0.0;
        let text_entry = matches!(
            kind,
            "TextField" | "SecureTextField" | "SearchField" | "TextView"
        );
        let mut flags = String::new();
        if on_screen && flag(a, VISIBLE, true) {
            flags.push_str("vV");
        }
        for (letter, set) in [
            ('e', flag(a, ENABLED, true)),
            ('s', flag(a, SELECTED, false)),
            ('F', flag(a, FOCUSED, false)),
            ('c', matches!(kind, "Switch" | "Toggle" | "CheckBox")),
            ('E', text_entry),
            ('P', kind == "SecureTextField"),
            (
                'S',
                matches!(kind, "ScrollView" | "Table" | "CollectionView" | "WebView"),
            ),
            ('H', r.traits() & TRAIT_HEADER != 0),
        ] {
            if set {
                flags.push(letter);
            }
            if set && letter == 'c' && value.as_deref() == Some("1") {
                flags.push('C');
            }
        }
        let tappable = text_entry
            || matches!(
                kind,
                "Button"
                    | "Cell"
                    | "Link"
                    | "Switch"
                    | "Toggle"
                    | "CheckBox"
                    | "RadioButton"
                    | "Tab"
                    | "MenuItem"
                    | "Key"
                    | "Icon"
            );

        let mut n = json!({
            "p": parent.and_then(|p| placed[p]).map_or(-1, |p| p as i64),
            "cls": format!("XCUIElementType{kind}"),
            "b": [x, y, x + w, y + h],
            "f": flags,
        });
        let hint = text_of(a.get(PLACEHOLDER));
        let value = value.filter(|v| !(text_entry && hint.as_ref() == Some(v)));
        for (key, text) in [
            ("text", r.label.clone()),
            ("id", id),
            ("sd", value),
            ("hint", hint),
        ] {
            if let Some(text) = text {
                n[key] = text.into();
            }
        }
        if tappable {
            n["a"] = json!(["tap"]);
        }
        placed[i] = Some(out.len());
        out.push(n);
    }
    out
}

/// The part of a row from `x` that is `w` wide which is drawn around `at`: from `at` to the nearer end and as far
/// the other way. The runner's tree has the switch inside a toggle row as an element of its own, and the row takes
/// its frame (`map::tidy`); this tier has the row alone, and its activation point says which end holds the switch.
fn drawn_around(x: f64, w: f64, at: f64) -> (f64, f64) {
    let reach = (at - x).min(x + w - at);
    if reach <= 0.0 {
        return (x, w);
    }
    (at - reach, 2.0 * reach)
}

/// What SpringBoard draws over an app as alerts, from its own nodes (the first is SpringBoard itself): each thing
/// directly under it that holds an alert, as a node list of its own. A banner or the home bar is not one.
pub fn alerts(springboard: &[Value]) -> Vec<Vec<Value>> {
    let mut groups: Vec<(usize, Vec<Value>)> = Vec::new();
    for (i, node) in springboard.iter().enumerate().skip(1) {
        let parent = node["p"].as_i64().unwrap_or(-1);
        if parent == 0 {
            groups.push((i, Vec::new()));
        }
        let Some((start, group)) = groups.last_mut() else {
            continue;
        };
        let mut node = node.clone();
        node["p"] = (parent - *start as i64).max(-1).into();
        group.push(node);
    }
    groups
        .into_iter()
        .map(|(_, group)| group)
        .filter(|group| group.iter().any(|n| n["cls"] == "XCUIElementTypeAlert"))
        .collect()
}

/// The bundle id of the app whose executable is at `executable`, a file URL as the device's process list gives
/// it, among `apps` as pairs of an app's folder and its id.
pub fn bundle_of<'a>(executable: &str, apps: &'a [(String, String)]) -> Option<&'a str> {
    let path = executable.replace("%20", " ");
    apps.iter()
        .find(|(folder, _)| path.contains(&format!("{}/", folder.trim_end_matches('/'))))
        .map(|(_, id)| id.as_str())
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use plist::Value as Plist;
    use tokio::io::DuplexStream;

    use super::*;
    use crate::axp::fake::{self, Sent, SentResponse};

    const APP: Element = Element {
        pid: 400,
        object: 1,
        application: true,
    };

    const SPRINGBOARD: Element = Element {
        pid: 37,
        object: 1,
        application: true,
    };

    fn el(object: u64) -> Element {
        Element {
            pid: 400,
            object,
            application: false,
        }
    }

    fn rect(x: f64, y: f64, w: f64, h: f64) -> Sent {
        Sent::Rect([x, y, w, h])
    }

    fn text(s: &str) -> Sent {
        Sent::Text(s.into())
    }

    fn children(of: &[Element]) -> Sent {
        Sent::List(of.iter().map(|e| Sent::Element(*e)).collect())
    }

    #[derive(Default)]
    struct Phone {
        elements: HashMap<(u64, u64), Vec<(u64, Sent)>>,
        /// Sends a pushed tree before each answer, as the device does after a change.
        pushes: bool,
        /// Stops answering requests of this type.
        deaf_to: Option<u64>,
        /// Answers each request this long late, as the device does while it builds a pushed tree.
        building: Option<Duration>,
        /// Sends the app to the background at this request, as iOS does a while after the home button: notification 3
        /// names SpringBoard ahead of that request's answer, and from the next request on SpringBoard is in front and
        /// no request about the app is answered.
        leaves_at: Option<usize>,
        /// Sends each answer in two halves this far apart.
        halves: Option<Duration>,
        heard: Arc<Mutex<Vec<String>>>,
    }

    impl Phone {
        fn with(mut self, element: Element, attributes: Vec<(u64, Sent)>) -> Phone {
            self.elements
                .insert((element.pid, element.object), attributes);
            self
        }

        fn start(self) -> (DuplexStream, Arc<Mutex<Vec<String>>>) {
            let (host, phone) = tokio::io::duplex(1 << 16);
            let heard = self.heard.clone();
            tokio::spawn(self.serve(phone));
            (host, heard)
        }

        /// A phone whose side of the connection reads `width` bytes at a time, so a request goes out in pieces, while
        /// what it sends has room as before.
        fn start_narrow(
            self,
            width: usize,
        ) -> (impl AsyncRead + AsyncWrite + Unpin, Arc<Mutex<Vec<String>>>) {
            let (from_host, to_phone) = tokio::io::simplex(width);
            let (from_phone, to_host) = tokio::io::simplex(1 << 16);
            let heard = self.heard.clone();
            tokio::spawn(self.serve(tokio::io::join(from_host, to_host)));
            (tokio::io::join(from_phone, to_phone), heard)
        }

        async fn push(
            &self,
            stream: &mut (impl AsyncWrite + Unpin),
            id: u32,
            response: SentResponse,
        ) {
            let wrapped = axp::archive(&Plain::Data(fake::response(response)));
            let call = dtx::call(id, "processDataFromRemoteDevice:", vec![wrapped], true);
            let (first, rest) = call.split_at(self.halves.map_or(0, |_| call.len() / 2));
            stream.write_all(first).await.unwrap();
            if let Some(pause) = self.halves {
                tokio::time::sleep(pause).await;
            }
            stream.write_all(rest).await.unwrap();
        }

        async fn serve(self, mut stream: impl AsyncRead + AsyncWrite + Unpin) {
            let mut sent = 1000;
            let (mut requests, mut gone) = (0, false);
            let note = |line: String| self.heard.lock().unwrap().push(line);
            while let Ok(message) = dtx::read(&mut stream).await {
                let Some(selector) = message.selector() else {
                    note(format!(
                        "reply {} {:?}",
                        message.conversation,
                        axp::read(&message.payload)
                    ));
                    continue;
                };
                let argument = message.arguments.first().and_then(|a| axp::read(a));
                match selector.as_str() {
                    "deviceAPIVersion" => {
                        note(selector.clone());
                        let answer = dtx::reply(&message, Some(axp::archive(&Plain::Int(26))));
                        stream.write_all(&answer).await.unwrap();
                    }
                    "clientNeedsAccessibility:" => {
                        note(format!("{selector} {argument:?}"));
                        sent += 1;
                        let ask = dtx::call(sent, "hostAPIVersion", Vec::new(), true);
                        let _ = stream.write_all(&ask).await;
                    }
                    "processDataFromHost:" => {
                        let Some(Ax::Data(request)) = argument else {
                            panic!("a request that is no data");
                        };
                        let (kind, attribute, about, parameters) = asked(&request);
                        let named = match attribute {
                            0 => kind.to_string(),
                            attribute => format!("{kind}/{attribute}"),
                        };
                        note(format!("request {named} {about:?} {parameters}"));
                        requests += 1;
                        if self.deaf_to == Some(kind)
                            || gone && about.is_some_and(|(pid, _)| pid == APP.pid)
                        {
                            continue;
                        }
                        let leaves = !gone && self.leaves_at == Some(requests);
                        if leaves {
                            note("left".into());
                            sent += 1;
                            let notified =
                                axp::archive(&Plain::Data(fake::notification(3, SPRINGBOARD)));
                            let call = dtx::call(
                                sent,
                                "processDataFromRemoteDevice:",
                                vec![notified],
                                true,
                            );
                            stream.write_all(&call).await.unwrap();
                        }
                        if let Some(building) = self.building {
                            tokio::time::sleep(building).await;
                        }
                        if self.pushes {
                            sent += 1;
                            let dump = SentResponse {
                                request: 11,
                                about: None,
                                result: Sent::Named(vec![
                                    ("treeDumpType".into(), text("AXPTreeDumpTypeInitialDump")),
                                    ("treeDump".into(), Sent::List(Vec::new())),
                                ]),
                            };
                            self.push(&mut stream, sent, dump).await;
                        }
                        let result = match (kind, about) {
                            (ATTRIBUTE, Some((_, 1))) => Sent::Element(el(3)),
                            (ATTRIBUTE, Some(_)) => text("wifi"),
                            (FRONT_APP, _) if gone => Sent::Element(SPRINGBOARD),
                            (FRONT_APP, _) => Sent::Element(APP),
                            (APPLICATION_OF, _) => Sent::Element(Element {
                                pid: 60,
                                object: 1,
                                application: true,
                            }),
                            (_, Some(about)) => Sent::Attributes(
                                self.elements.get(&about).cloned().unwrap_or_default(),
                            ),
                            _ => Sent::Null,
                        };
                        let about = about.map(|(pid, object)| Element {
                            pid,
                            object,
                            application: false,
                        });
                        sent += 1;
                        let answer = SentResponse {
                            request: kind,
                            about,
                            result,
                        };
                        self.push(&mut stream, sent, answer).await;
                        gone |= leaves;
                    }
                    other => note(format!("{other} {argument:?}")),
                }
            }
            note("closed".into());
        }
    }

    /// The type of a request, the element it is about and its parameters, read from the archive itself.
    fn asked(request: &[u8]) -> (u64, u64, Option<(u64, u64)>, String) {
        let top = Plist::from_reader(std::io::Cursor::new(request)).unwrap();
        let objects = top.as_dictionary().unwrap()["$objects"].as_array().unwrap();
        let at = |v: &Plist| &objects[v.as_uid().unwrap().get() as usize];
        let root = objects[1].as_dictionary().unwrap();
        let about = at(&root["translation"]).as_dictionary().map(|t| {
            (
                t["pid"].as_unsigned_integer().unwrap(),
                at(&t["objectID"]).as_unsigned_integer().unwrap(),
            )
        });
        let parameters = match at(&root["parameters"]).as_dictionary() {
            Some(p) => {
                let key = at(&p["NS.keys"].as_array().unwrap()[0])
                    .as_string()
                    .unwrap();
                let value = at(&p["NS.objects"].as_array().unwrap()[0]);
                match value.as_dictionary() {
                    Some(list) => format!(
                        "{key}={:?}",
                        list["NS.objects"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .map(|n| at(n).as_unsigned_integer().unwrap())
                            .collect::<Vec<_>>()
                    ),
                    None => format!("{key}={}", value.as_unsigned_integer().unwrap()),
                }
            }
            None => String::new(),
        };
        (
            root["requestType"].as_unsigned_integer().unwrap(),
            root["attributeType"].as_unsigned_integer().unwrap(),
            about,
            parameters,
        )
    }

    fn settings() -> Phone {
        Phone::default()
            .with(
                APP,
                vec![
                    (21, rect(0.0, 0.0, 393.0, 852.0)),
                    (33, text("Settings")),
                    (61, Sent::Int(2)),
                    (8, children(&[el(9), el(2)])),
                    (9, children(&[el(2), el(3)])),
                ],
            )
            .with(
                el(2),
                vec![
                    (21, rect(0.0, 100.0, 393.0, 600.0)),
                    (61, Sent::Int(26)),
                    (9, Sent::List(Vec::new())),
                    (8, children(&[el(4), el(2)])),
                ],
            )
            .with(
                el(3),
                vec![
                    (21, rect(16.0, 720.0, 361.0, 44.0)),
                    (33, text("Search")),
                    (61, Sent::Int(45)),
                    (42, text("Search")),
                    (28, Sent::Bool(true)),
                ],
            )
            .with(
                el(4),
                vec![
                    (21, rect(16.0, 200.0, 361.0, 44.0)),
                    (33, text("Airplane Mode")),
                    (53, text("1")),
                    (61, Sent::Int(40)),
                    (25, text("airplane")),
                ],
            )
    }

    async fn settle() {
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
    }

    fn far() -> Instant {
        Instant::now() + Duration::from_secs(60)
    }

    #[tokio::test]
    async fn opening_greets_asks_the_version_and_turns_accessibility_on() {
        let (stream, heard) = settings().start();
        let mut session = Session::open(stream).await.unwrap();
        assert_eq!(session.front().await.unwrap(), APP);
        settle().await;
        let heard = heard.lock().unwrap().clone();
        assert!(
            heard[0].starts_with("_notifyOfPublishedCapabilities: Some(Map(")
                && heard[0].contains("DTXBlockCompression\"), Int(2)")
                && heard[0].contains("DTXConnection\"), Int(1)"),
            "{heard:?}"
        );
        assert_eq!(
            heard[1..],
            [
                "deviceAPIVersion",
                "clientNeedsAccessibility: Some(Bool(true))",
                "request 4 None ",
                "reply 1 Some(Int(7))",
                "reply 1 None",
            ]
        );
    }

    #[tokio::test]
    async fn a_walk_lists_the_elements_in_reading_order_each_once() {
        let (stream, heard) = settings().start();
        let mut session = Session::open(stream).await.unwrap();
        let app = session.front().await.unwrap();
        let walked = session.walk(app, far()).await.unwrap();
        let order: Vec<(u64, Option<usize>)> = walked
            .nodes
            .iter()
            .map(|n| (n.element.object, n.parent))
            .collect();
        assert_eq!(order, [(1, None), (2, Some(0)), (4, Some(1)), (3, Some(0))]);
        assert!(!walked.partial);
        let requests: Vec<String> = heard
            .lock()
            .unwrap()
            .iter()
            .filter(|l| l.starts_with("request 5"))
            .cloned()
            .collect();
        assert_eq!(requests.len(), 4);
        assert_eq!(
            requests[0],
            "request 5 Some((400, 1)) attributes=[8, 9, 21, 33, 53, 26, 25, 61, 77, 27, 30, 28, 42, 64, 32, 66, 69, 45, 1]"
        );
    }

    #[tokio::test]
    async fn a_tree_the_device_sends_unasked_is_acknowledged_and_is_not_the_answer() {
        let mut phone = settings();
        phone.pushes = true;
        let (stream, heard) = phone.start();
        let mut session = Session::open(stream).await.unwrap();
        let app = session.front().await.unwrap();
        let walked = session.walk(app, far()).await.unwrap();
        assert_eq!(walked.nodes.len(), 4);
        session.close().await;
        settle().await;
        let heard = heard.lock().unwrap().clone();
        let acknowledged = heard.iter().filter(|l| *l == "reply 1 None").count();
        assert_eq!(acknowledged, 10, "{heard:?}");
    }

    #[tokio::test]
    async fn closing_says_accessibility_is_no_longer_needed() {
        let (stream, heard) = settings().start();
        let session = Session::open(stream).await.unwrap();
        session.close().await;
        settle().await;
        let heard = heard.lock().unwrap().clone();
        assert_eq!(
            heard[heard.len() - 2..],
            ["clientNeedsAccessibility: Some(Bool(false))", "closed"],
            "{heard:?}"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_request_answered_late_while_the_device_builds_a_pushed_tree_is_read() {
        let mut phone = settings();
        phone.building = Some(Duration::from_secs(3));
        let (stream, _) = phone.start();
        let mut session = Session::open(stream).await.unwrap();
        let app = session.front().await.unwrap();
        let walked = session.walk(app, far()).await.unwrap();
        assert_eq!(walked.nodes.len(), 4);
    }

    #[tokio::test(start_paused = true)]
    async fn a_read_dropped_before_its_answer_is_read_whole_on_the_same_session() {
        for halves in [false, true] {
            let mut phone = settings();
            match halves {
                true => phone.halves = Some(Duration::from_secs(1)),
                false => phone.building = Some(Duration::from_secs(1)),
            }
            let (stream, _) = phone.start();
            let mut session = Session::open(stream).await.unwrap();
            let dropped =
                tokio::time::timeout(Duration::from_millis(100), session.walk(APP, far())).await;
            assert!(dropped.is_err());
            assert!(
                !session.interrupted(),
                "halves {halves}: the session is kept, not opened again"
            );
            let walked = session.walk(el(4), far()).await.unwrap();
            assert_eq!(
                text_of(walked.nodes[0].attributes.get(LABEL)).as_deref(),
                Some("Airplane Mode"),
                "halves {halves}: the next request reads its own answer"
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_request_dropped_partway_through_its_write_is_sent_whole_on_the_same_session() {
        let (stream, heard) = settings().start_narrow(32);
        let mut session = Session::open(stream).await.unwrap();
        assert_eq!(session.front().await.unwrap(), APP);
        let dropped = tokio::time::timeout(Duration::ZERO, session.walk(APP, far())).await;
        assert!(dropped.is_err());
        assert!(
            !session.interrupted(),
            "the session is kept, not opened again"
        );
        let walked = session.walk(el(4), far()).await.unwrap();
        assert_eq!(
            text_of(walked.nodes[0].attributes.get(LABEL)).as_deref(),
            Some("Airplane Mode")
        );
        let heard = heard.lock().unwrap().clone();
        assert!(!heard.iter().any(|l| l == "closed"), "{heard:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn a_request_with_no_answer_in_five_seconds_fails() {
        let mut phone = settings();
        phone.deaf_to = Some(ATTRIBUTES);
        let (stream, _) = phone.start();
        let mut session = Session::open(stream).await.unwrap();
        let app = session.front().await.unwrap();
        let asked = tokio::time::Instant::now();
        let failed = session.walk(app, far()).await.unwrap_err();
        assert_eq!(failed.kind(), std::io::ErrorKind::TimedOut);
        assert_eq!(asked.elapsed(), ANSWER_WITHIN);
    }

    #[tokio::test(start_paused = true)]
    async fn a_service_that_never_answers_the_first_request_fails_after_five_seconds() {
        let (stream, _phone) = tokio::io::duplex(1 << 16);
        let asked = tokio::time::Instant::now();
        let failed = Session::open(stream).await.err().unwrap();
        assert_eq!(failed.kind(), std::io::ErrorKind::TimedOut);
        assert_eq!(asked.elapsed(), FIRST_ANSWER_WITHIN);
    }

    /// What was asked about the app after it left for the background: on the test iPhone, one such request went
    /// unanswered and the service then answered no client until the app came back or ended (decision D274).
    fn asked_after_it_left(heard: &[String]) -> Vec<String> {
        let left = heard
            .iter()
            .position(|l| l == "left")
            .expect("the app left");
        heard[left..]
            .iter()
            .filter(|l| l.starts_with("request") && l.contains(&format!("Some(({}, ", APP.pid)))
            .cloned()
            .collect()
    }

    #[tokio::test(start_paused = true)]
    async fn a_read_after_an_action_that_sends_the_app_away_asks_nothing_of_it() {
        let mut phone = settings();
        phone.leaves_at = Some(2);
        let (stream, heard) = phone.start();
        let mut session = Session::open(stream).await.unwrap();
        let front = session
            .front_after(APP.pid, Duration::from_secs(3))
            .await
            .unwrap();
        let walked = session.walk(front, far()).await;
        let heard = heard.lock().unwrap().clone();
        assert_eq!(
            asked_after_it_left(&heard),
            Vec::<String>::new(),
            "{heard:?}"
        );
        assert_eq!(front, SPRINGBOARD);
        assert_eq!(walked.unwrap().nodes.len(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_walk_stops_when_the_service_says_another_app_came_in_front() {
        let mut phone = settings();
        phone.leaves_at = Some(3);
        let (stream, heard) = phone.start();
        let mut session = Session::open(stream).await.unwrap();
        let front = session.front().await.unwrap();
        let asked = tokio::time::Instant::now();
        let stopped = session.walk(front, far()).await.unwrap_err();
        assert_eq!(stopped.kind(), std::io::ErrorKind::Interrupted, "{stopped}");
        assert!(asked.elapsed() < ANSWER_WITHIN);
        assert_eq!(session.front().await.unwrap(), SPRINGBOARD);
        let heard = heard.lock().unwrap().clone();
        assert_eq!(
            asked_after_it_left(&heard),
            Vec::<String>::new(),
            "{heard:?}"
        );
    }

    #[tokio::test]
    async fn the_exchange_log_holds_nothing_a_screen_shows() {
        use base64::Engine as _;
        const SECRET: &str = "4111 1111 1111 1111";
        let phone = Phone::default().with(
            APP,
            vec![
                (21, rect(12.5, 34.5, 300.0, 44.0)),
                (33, text(SECRET)),
                (53, text(SECRET)),
                (8, children(&[el(2)])),
            ],
        );
        let (stream, _) = phone.with(el(2), vec![(33, text(SECRET))]).start();
        let _switch = LOG_SWITCH.lock().await;
        log_exchanges(true);
        let mut session = Session::open(stream).await.unwrap();
        let front = session.front().await.unwrap();
        session.walk(front, far()).await.unwrap();
        log_exchanges(false);
        let written = WRITTEN.with(|w| w.borrow().join("\n"));
        assert!(written.contains("-> request 5"), "{written}");
        let hex: String = SECRET.bytes().map(|b| format!("{b:02x}")).collect();
        let base64 = base64::engine::general_purpose::STANDARD.encode(SECRET);
        for (form, held) in [
            ("clear", SECRET.to_string()),
            ("hex", hex.clone()),
            ("hex upper case", hex.to_uppercase()),
            ("base64", base64),
            ("the frame", "34.5".into()),
        ] {
            assert!(
                !written.contains(&held),
                "the log holds the text in {form}: {written}"
            );
        }
    }

    #[tokio::test]
    async fn a_walk_stops_at_four_hundred_elements_and_says_it_is_partial() {
        let rows: Vec<Element> = (2..500).map(el).collect();
        let phone = Phone::default().with(APP, vec![(8, children(&rows))]);
        let (stream, _) = phone.start();
        let mut session = Session::open(stream).await.unwrap();
        let walked = session.walk(APP, far()).await.unwrap();
        assert_eq!((walked.nodes.len(), walked.partial), (MOST_ELEMENTS, true));

        let (stream, _) = settings().start();
        let mut session = Session::open(stream).await.unwrap();
        let late = session.walk(APP, Instant::now()).await.unwrap();
        assert_eq!((late.nodes.len(), late.partial), (0, true));
    }

    #[tokio::test]
    async fn a_walk_that_leaves_elements_below_its_deepest_level_says_it_is_partial() {
        let chain = |links: u64| {
            let phone = (0..links).fold(Phone::default(), |phone, i| {
                let from = if i == 0 { APP } else { el(i + 1) };
                phone.with(from, vec![(8, children(&[el(i + 2)]))])
            });
            phone.with(el(links + 1), Vec::new())
        };
        let (stream, _) = chain(DEEPEST as u64).start();
        let mut session = Session::open(stream).await.unwrap();
        let whole = session.walk(APP, far()).await.unwrap();
        assert_eq!((whole.nodes.len(), whole.partial), (DEEPEST + 1, false));

        let (stream, _) = chain(DEEPEST as u64 + 1).start();
        let mut session = Session::open(stream).await.unwrap();
        let cut = session.walk(APP, far()).await.unwrap();
        assert_eq!((cut.nodes.len(), cut.partial), (DEEPEST + 1, true));
        assert_eq!(snapshot(&cut, SCREEN)["cut"], true);
        assert!(snapshot(&whole, SCREEN).get("cut").is_none());
    }

    #[tokio::test]
    async fn the_focused_field_s_value_is_asked_of_the_app_then_of_the_field() {
        let (stream, heard) = settings().start();
        let mut session = Session::open(stream).await.unwrap();
        assert_eq!(
            session.focused_value().await.unwrap().as_deref(),
            Some("wifi")
        );
        let asked: Vec<String> = heard
            .lock()
            .unwrap()
            .iter()
            .filter(|l| l.starts_with("request"))
            .cloned()
            .collect();
        assert_eq!(
            asked,
            [
                "request 4 None ",
                "request 2/19 Some((400, 1)) ",
                "request 2/53 Some((400, 3)) "
            ]
        );
    }

    #[tokio::test]
    async fn the_element_of_a_process_is_asked_for_by_its_pid() {
        let (stream, heard) = settings().start();
        let mut session = Session::open(stream).await.unwrap();
        let springboard = session.application(60).await.unwrap().unwrap();
        assert_eq!((springboard.pid, springboard.application), (60, true));
        assert!(
            heard
                .lock()
                .unwrap()
                .contains(&"request 1 None pid=60".to_string())
        );
    }

    const SCREEN: Size = Size { w: 393.0, h: 852.0 };

    type Given = (Element, Option<usize>, Vec<(u64, Sent)>);

    fn walked(nodes: Vec<Given>) -> Walked {
        let nodes = nodes
            .into_iter()
            .map(|(element, parent, attributes)| {
                let sent = fake::response(SentResponse {
                    request: 5,
                    about: None,
                    result: Sent::Attributes(attributes),
                });
                let Some(Ax::Response(response)) = axp::read(&sent) else {
                    panic!("not a response");
                };
                Node {
                    parent,
                    element,
                    attributes: response.result,
                }
            })
            .collect();
        Walked {
            root: APP,
            nodes,
            partial: false,
        }
    }

    #[tokio::test]
    async fn a_walk_becomes_the_nodes_the_runner_sends() {
        let (stream, _) = settings().start();
        let mut session = Session::open(stream).await.unwrap();
        let walked = session.walk(APP, far()).await.unwrap();
        assert_eq!(
            nodes(&walked, SCREEN, false),
            [
                json!({"p": -1, "cls": "XCUIElementTypeApplication", "b": [0.0, 0.0, 393.0, 852.0], "f": "vVe", "text": "Settings"}),
                json!({"p": 0, "cls": "XCUIElementTypeTable", "b": [0.0, 100.0, 393.0, 700.0], "f": "vVeS"}),
                json!({"p": 1, "cls": "XCUIElementTypeSwitch", "b": [16.0, 200.0, 377.0, 244.0], "f": "vVecC", "text": "Airplane Mode", "id": "airplane", "sd": "1", "a": ["tap"]}),
                json!({"p": 0, "cls": "XCUIElementTypeSearchField", "b": [16.0, 720.0, 377.0, 764.0], "f": "vVeFE", "text": "Search", "hint": "Search", "a": ["tap"]}),
            ]
        );
    }

    #[test]
    fn a_switch_whose_frame_is_its_row_takes_its_bounds_from_where_it_is_activated() {
        let row = |at: Option<[f64; 2]>| {
            let mut attributes = vec![
                (21, rect(16.0, 197.6666717529297, 343.0, 28.0)),
                (61, Sent::Int(40)),
                (33, text("Dark theme")),
                (53, text("0")),
                (25, text("taps.dark")),
                (77, Sent::Int(9007207844675585)),
            ];
            attributes.extend(at.map(|at| (1, Sent::Point(at))));
            nodes(
                &walked(vec![
                    (APP, None, vec![(61, Sent::Int(2))]),
                    (el(2), Some(0), attributes),
                ]),
                SCREEN,
                false,
            )[1]["b"]
                .clone()
        };
        assert_eq!(
            row(Some([329.5, 211.66666666666666])),
            json!([300.0, 197.6666717529297, 359.0, 225.6666717529297]),
            "the Testbed's Dark theme row on the test iPhone: drawn at its trailing end"
        );
        assert_eq!(
            row(Some([45.5, 211.66666666666666])),
            json!([16.0, 197.6666717529297, 75.0, 225.6666717529297]),
            "the same row drawn right to left"
        );
        let whole = json!([16.0, 197.6666717529297, 359.0, 225.6666717529297]);
        assert_eq!(
            row(Some([187.5, 211.66666666666666])),
            whole,
            "activated at its middle"
        );
        assert_eq!(row(None), whole, "no activation point given");
    }

    #[test]
    fn a_value_comes_from_its_description_then_itself_then_the_identifier_and_a_placeholder_is_none()
     {
        let made = nodes(
            &walked(vec![
                (APP, None, vec![(61, Sent::Int(2))]),
                (
                    el(2),
                    Some(0),
                    vec![
                        (61, Sent::Int(39)),
                        (53, text("5003")),
                        (64, text("12 o’clock")),
                    ],
                ),
                (
                    el(3),
                    Some(0),
                    vec![
                        (61, Sent::Int(48)),
                        (25, text("StandardInputView;value:144")),
                    ],
                ),
                (
                    el(4),
                    Some(0),
                    vec![(61, Sent::Int(33)), (53, Sent::Int(1))],
                ),
                (
                    el(5),
                    Some(0),
                    vec![
                        (61, Sent::Int(45)),
                        (53, text("Search")),
                        (42, text("Search")),
                    ],
                ),
            ]),
            SCREEN,
            false,
        );
        assert_eq!(made[1]["sd"], "12 o’clock");
        assert_eq!(
            (&made[2]["id"], &made[2]["sd"]),
            (&json!("StandardInputView"), &json!("144"))
        );
        assert_eq!(made[3]["sd"], "1");
        assert_eq!(
            (made[4].get("sd"), &made[4]["hint"]),
            (None, &json!("Search")),
            "an empty field reports its placeholder as its value too (Settings' search, iOS 27)"
        );
    }

    #[test]
    fn what_the_device_marks_or_leaves_unsaid_becomes_the_flags() {
        let made = nodes(
            &walked(vec![
                (
                    APP,
                    None,
                    vec![(61, Sent::Int(2)), (21, rect(0.0, 0.0, 393.0, 852.0))],
                ),
                (
                    el(2),
                    Some(0),
                    vec![
                        (45, Sent::Int(15)),
                        (77, Sent::Int(1 << 24)),
                        (21, rect(10.0, 10.0, 100.0, 40.0)),
                    ],
                ),
                (
                    el(3),
                    Some(0),
                    vec![
                        (61, Sent::Int(9)),
                        (27, Sent::Bool(false)),
                        (30, Sent::Int(1)),
                        (21, rect(10.0, 900.0, 100.0, 40.0)),
                    ],
                ),
                (
                    el(4),
                    Some(0),
                    vec![
                        (45, Sent::Int(14)),
                        (77, Sent::Int(1 << 16)),
                        (32, Sent::Bool(false)),
                        (21, rect(10.0, 60.0, 100.0, 40.0)),
                    ],
                ),
                (
                    el(5),
                    Some(0),
                    vec![(45, Sent::Int(2)), (21, rect(10.0, 110.0, 100.0, 40.0))],
                ),
            ]),
            SCREEN,
            false,
        );
        assert_eq!(
            (&made[1]["cls"], &made[1]["f"]),
            (&json!("XCUIElementTypeSecureTextField"), &json!("vVeEP"))
        );
        assert_eq!(
            (&made[2]["f"], &made[2]["a"]),
            (&json!("s"), &json!(["tap"]))
        );
        assert_eq!(
            (&made[3]["cls"], &made[3]["f"]),
            (&json!("XCUIElementTypeStaticText"), &json!("eH"))
        );
        assert_eq!(
            (&made[4]["cls"], &made[4]["a"]),
            (&json!("XCUIElementTypeButton"), &json!(["tap"]))
        );
    }

    #[test]
    fn the_keyboard_s_keys_are_placed_by_the_view_that_hosts_them() {
        let key = |object: u64| Element {
            pid: 77,
            object,
            application: false,
        };
        let mut tree = vec![
            (
                APP,
                None,
                vec![(61, Sent::Int(2)), (21, rect(0.0, 0.0, 393.0, 852.0))],
            ),
            (
                el(2),
                Some(0),
                vec![
                    (61, Sent::Int(1)),
                    (77, Sent::Int(1 << 34)),
                    (21, rect(0.0, 560.0, 393.0, 292.0)),
                ],
            ),
        ];
        for (n, letter) in "qwertyuiop".chars().enumerate() {
            tree.push((
                key(n as u64),
                Some(0),
                vec![
                    (61, Sent::Int(48)),
                    (33, Sent::Text(letter.to_string())),
                    (21, rect(4.0 + 39.0 * n as f64, 10.0, 35.0, 42.0)),
                ],
            ));
        }
        let made = nodes(&walked(tree), SCREEN, false);
        assert_eq!(made[1]["cls"], "XCUIElementTypeKeyboard");
        assert_eq!(
            made[3],
            json!({"p": 1, "cls": "XCUIElementTypeKey", "b": [43.0, 570.0, 78.0, 612.0], "f": "vVe", "text": "w", "a": ["tap"]})
        );
        assert_eq!(made.len(), 12);
    }

    #[test]
    fn keys_of_the_app_s_own_with_their_host_after_them_read_as_one_keyboard() {
        let mut tree = vec![
            (
                APP,
                None,
                vec![(61, Sent::Int(1)), (21, rect(0.0, 0.0, 375.0, 812.0))],
            ),
            (
                el(2),
                Some(0),
                vec![
                    (61, Sent::Int(45)),
                    (33, text("Search")),
                    (21, rect(8.0, 463.0, 299.0, 28.0)),
                ],
            ),
        ];
        for (n, letter) in "QWERTYUIOP".chars().enumerate() {
            tree.push((
                el(10 + n as u64),
                Some(0),
                vec![
                    (61, Sent::Int(20)),
                    (77, Sent::Int(8_589_934_640)),
                    (33, Sent::Text(letter.to_string())),
                    (21, rect(5.0 + 37.0 * n as f64, 535.0, 36.0, 54.0)),
                ],
            ));
        }
        tree.push((
            el(30),
            Some(0),
            vec![
                (61, Sent::Int(0)),
                (45, Sent::Int(4)),
                (77, Sent::Int(25_769_803_776)),
                (21, rect(0.0, 528.0, 375.0, 284.0)),
            ],
        ));
        tree.push((
            el(31),
            Some(0),
            vec![
                (61, Sent::Int(9)),
                (33, text("Dictate")),
                (21, rect(308.2, 748.9, 59.4, 60.0)),
            ],
        ));
        let made = nodes(&walked(tree), Size { w: 375.0, h: 812.0 }, false);
        let classes: Vec<&str> = made.iter().map(|n| n["cls"].as_str().unwrap()).collect();
        assert_eq!(classes[2], "XCUIElementTypeKeyboard", "{classes:?}");
        assert_eq!(made[2]["b"], json!([0.0, 528.0, 375.0, 812.0]));
        assert_eq!(made[3]["cls"], "XCUIElementTypeKey");
        assert_eq!(made[3]["p"], 2, "the keys are the keyboard's");
        assert_eq!(
            made[3]["b"],
            json!([5.0, 535.0, 41.0, 589.0]),
            "framed as they came"
        );
        assert_eq!(made.last().unwrap()["p"], 2, "and so is Dictate, inside it");
        assert_eq!(made[1]["p"], 0, "the search field is not");

        let tree =
            crate::map::raw_tree(&json!({"nodes": made}), Size { w: 375.0, h: 812.0 }).unwrap();
        assert!(tree.windows.iter().any(|w| w.kind == "input_method"));
        assert!(tree.nodes.iter().all(|n| n.class != "XCUIElementTypeKey"));
    }

    #[test]
    fn another_process_with_no_host_keeps_its_frames_and_a_host_of_few_letters_is_no_keyboard() {
        let web = |object: u64| Element {
            pid: 90,
            object,
            application: false,
        };
        let made = nodes(
            &walked(vec![
                (APP, None, vec![(61, Sent::Int(2))]),
                (
                    web(1),
                    Some(0),
                    vec![
                        (61, Sent::Int(42)),
                        (33, text("x")),
                        (21, rect(20.0, 300.0, 80.0, 20.0)),
                    ],
                ),
                (
                    el(2),
                    Some(0),
                    vec![
                        (61, Sent::Int(1)),
                        (77, Sent::Int(1 << 34)),
                        (21, rect(0.0, 500.0, 393.0, 100.0)),
                    ],
                ),
                (
                    web(2),
                    Some(0),
                    vec![
                        (61, Sent::Int(48)),
                        (33, text("y")),
                        (21, rect(5.0, 5.0, 50.0, 20.0)),
                    ],
                ),
            ]),
            SCREEN,
            false,
        );
        assert_eq!(made[1]["b"], json!([20.0, 300.0, 100.0, 320.0]));
        assert_eq!(made[2]["cls"], "XCUIElementTypeOther");
        assert_eq!(
            (&made[3]["cls"], &made[3]["b"], &made[3]["p"]),
            (
                &json!("XCUIElementTypeStaticText"),
                &json!([5.0, 505.0, 55.0, 525.0]),
                &json!(2)
            )
        );
    }

    #[test]
    fn only_what_holds_an_alert_over_the_app_is_one_and_each_is_a_list_of_its_own() {
        let node = |p: i64, kind: &str, label: &str| json!({"p": p, "cls": format!("XCUIElementType{kind}"), "text": label});
        let springboard = [
            node(-1, "Application", "SpringBoard"),
            node(0, "Other", "banner"),
            node(1, "StaticText", "New message"),
            node(0, "Other", "scrim"),
            node(3, "Alert", "Allow Paste"),
            node(4, "Button", "Allow"),
            node(4, "Button", "Don’t Allow"),
            node(0, "Other", "home bar"),
        ];
        assert_eq!(
            alerts(&springboard),
            [vec![
                node(-1, "Other", "scrim"),
                node(0, "Alert", "Allow Paste"),
                node(1, "Button", "Allow"),
                node(1, "Button", "Don’t Allow"),
            ]]
        );
        assert!(alerts(&springboard[..1]).is_empty());
    }

    #[test]
    fn a_process_is_the_app_whose_folder_holds_its_executable() {
        let apps = [
            (
                "/Applications/Preferences.app".to_string(),
                "com.apple.Preferences".to_string(),
            ),
            (
                "/private/var/containers/Bundle/Application/1F/My App.app/".to_string(),
                "dev.example.mine".to_string(),
            ),
        ];
        assert_eq!(
            bundle_of("file:///Applications/Preferences.app/Preferences", &apps),
            Some("com.apple.Preferences")
        );
        assert_eq!(
            bundle_of(
                "file:///private/var/containers/Bundle/Application/1F/My%20App.app/My%20App",
                &apps
            ),
            Some("dev.example.mine")
        );
        assert_eq!(bundle_of("file:///usr/libexec/backboardd", &apps), None);
    }

    #[test]
    fn status_bar_items_and_what_is_under_them_are_left_out_when_asked() {
        let tree = walked(vec![
            (APP, None, vec![(61, Sent::Int(2))]),
            (
                el(2),
                Some(0),
                vec![
                    (45, Sent::Int(4)),
                    (77, Sent::Int(1 << 23)),
                    (33, text("9:41")),
                ],
            ),
            (
                el(3),
                Some(1),
                vec![(61, Sent::Int(48)), (33, text("9:41"))],
            ),
            (
                el(4),
                Some(0),
                vec![(61, Sent::Int(7)), (33, text("Allow Paste"))],
            ),
            (
                el(5),
                Some(3),
                vec![(61, Sent::Int(9)), (33, text("Allow"))],
            ),
        ]);
        let made = nodes(&tree, SCREEN, true);
        let labels: Vec<&str> = made.iter().filter_map(|n| n["text"].as_str()).collect();
        assert_eq!(labels, ["Allow Paste", "Allow"]);
        assert_eq!((&made[1]["p"], &made[2]["p"]), (&json!(0), &json!(1)));
        assert_eq!(nodes(&tree, SCREEN, false).len(), 5);
    }
}
