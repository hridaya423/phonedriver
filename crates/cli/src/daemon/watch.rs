//! The watch subscription behind `phonedriver live` (decision D167): what happens on the daemon's devices, pushed to
//! the connections that asked.
//!
//! Nothing here waits for a watcher. Events go into a bounded broadcast channel; a watcher that reads too slowly is
//! told how many it missed and is sent the device list again, and the call that caused an event never knows whether
//! anyone was watching.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use tokio::sync::{broadcast, oneshot};

use super::rpc::RpcError;

const EVENTS: usize = 256;
/// How many ended calls of each device a page opened later is shown (decision D174).
pub const KEPT: usize = 30;
/// How long a question on the page stays open before it counts as unanswered.
const ASK_LIMIT: Duration = Duration::from_secs(10 * 60);
const GONE_CHECK: Duration = Duration::from_millis(500);
pub const DEVICE_POLL: Duration = Duration::from_millis(500);

pub struct Watchers {
    events: broadcast::Sender<Arc<Value>>,
    actions: AtomicU64,
    asked: Mutex<HashMap<String, Asked>>,
    /// Which published screen each device's watchers were last sent for the inspector.
    inspected: Mutex<HashMap<String, std::sync::Weak<phonedriver_core::render::Rendered>>>,
    /// The last `KEPT` ended calls of each device, as a watcher was or would have been told them.
    kept: Mutex<HashMap<String, std::collections::VecDeque<Value>>>,
}

struct Asked {
    event: Value,
    answer: oneshot::Sender<bool>,
}

impl Default for Watchers {
    fn default() -> Watchers {
        Watchers {
            events: broadcast::channel(EVENTS).0,
            actions: AtomicU64::new(0),
            asked: Mutex::default(),
            inspected: Mutex::default(),
            kept: Mutex::default(),
        }
    }
}

/// What came of a question put to the page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Allow,
    Decline,
    /// No page was open, every page closed, or nobody answered in ten minutes.
    Nobody,
}

impl Watchers {
    pub fn subscribe(&self) -> broadcast::Receiver<Arc<Value>> {
        self.events.subscribe()
    }

    pub fn watching(&self) -> bool {
        self.events.receiver_count() > 0
    }

    pub fn tell(&self, mut event: Value) {
        if self.watching() {
            event["t"] = json!(now_ms());
            let _ = self.events.send(Arc::new(event));
        }
    }

    /// Whether `shown` is another screen than the one `device`'s watchers were last sent; remembers it.
    pub fn inspect_changed(
        &self,
        device: &str,
        shown: &Arc<phonedriver_core::render::Rendered>,
    ) -> bool {
        let before = self
            .inspected
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(device.to_string(), Arc::downgrade(shown));
        !before.is_some_and(|b| std::ptr::eq(b.as_ptr(), Arc::as_ptr(shown)))
    }

    /// Keeps an ended call for watchers that arrive later, whether or not one watches now.
    pub fn keep(&self, end: &Value) {
        let device = end["device"].as_str().unwrap_or_default().to_string();
        let mut end = end.clone();
        end["t"] = json!(now_ms());
        let mut kept = self.kept.lock().unwrap_or_else(|e| e.into_inner());
        let calls = kept.entry(device).or_default();
        if calls.len() == KEPT {
            calls.pop_front();
        }
        calls.push_back(end);
    }

    /// The kept calls of every device, oldest first.
    pub fn recent(&self) -> Value {
        let kept = self.kept.lock().unwrap_or_else(|e| e.into_inner());
        let mut all: Vec<&Value> = kept.values().flatten().collect();
        all.sort_by_key(|e| e["t"].as_u64().unwrap_or(0));
        json!(all)
    }

    pub fn next_action(&self) -> u64 {
        self.actions.fetch_add(1, Ordering::Relaxed) + 1
    }

    /// The questions waiting for an answer, for a watcher that just arrived.
    pub fn open(&self) -> Vec<Value> {
        self.asked
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .map(|a| a.event.clone())
            .collect()
    }

    /// Shows `question` on every page and waits for a person's answer (decision D170). Its id is random and goes only
    /// to watchers: nothing but a page that was told it can answer it. It ends when it is answered, when `pages`
    /// (the open connections that may answer) falls to none, after ten minutes, or when the call that asked is dropped.
    /// A watcher that is not a page keeps nothing open.
    pub async fn ask(&self, device: &str, mut question: Value, pages: &AtomicUsize) -> Answer {
        let gone = || !self.watching() || pages.load(Ordering::SeqCst) == 0;
        if gone() {
            return Answer::Nobody;
        }
        let id = crate::live::random_hex();
        question["kind"] = json!("approval");
        question["id"] = json!(id);
        question["device"] = json!(device);
        let (tx, mut rx) = oneshot::channel();
        self.asked.lock().unwrap_or_else(|e| e.into_inner()).insert(
            id.clone(),
            Asked {
                event: question.clone(),
                answer: tx,
            },
        );
        let open = Open {
            watchers: self,
            id: &id,
        };
        self.tell(question);
        let limit = tokio::time::sleep(ASK_LIMIT);
        tokio::pin!(limit);
        let answer = loop {
            tokio::select! {
                got = &mut rx => break got.map_or(Answer::Nobody, |allow| if allow { Answer::Allow } else { Answer::Decline }),
                () = &mut limit => break Answer::Nobody,
                () = tokio::time::sleep(GONE_CHECK) => if gone() { break Answer::Nobody },
            }
        };
        drop(open);
        answer
    }

    /// A person's answer from a page. False when no such question is open.
    pub fn answer(&self, id: &str, allow: bool) -> bool {
        let asked = self
            .asked
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(id);
        asked.is_some_and(|a| a.answer.send(allow).is_ok())
    }
}

/// A question on the page, taken down when its call ends however it ends.
struct Open<'a> {
    watchers: &'a Watchers,
    id: &'a str,
}

impl Drop for Open<'_> {
    fn drop(&mut self) {
        self.watchers
            .asked
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(self.id);
        self.watchers
            .tell(json!({"kind": "approval_closed", "id": self.id}));
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// One call being watched, kept in the task that runs it.
pub struct Seen {
    pub n: u64,
    pub started: Instant,
    pub device: Option<String>,
    pub told: bool,
    /// What was learned about the device during the call (D641).
    pub remarks: Vec<String>,
}

impl Seen {
    pub fn new(n: u64) -> Seen {
        Seen {
            n,
            started: Instant::now(),
            device: None,
            told: false,
            remarks: Vec::new(),
        }
    }
}

/// The calls that act on a device, which a watcher is told about.
pub fn on_a_device(method: &str) -> bool {
    matches!(
        method,
        "release"
            | "snapshot"
            | "screenshot"
            | "act"
            | "wait"
            | "check"
            | "assert"
            | "heal"
            | "batch"
            | "find"
            | "where"
            | "apps"
            | "app"
            | "clipboard"
            | "health"
            | "shell"
            | "setting"
            | "logs"
            | "network"
            | "perf"
            | "memory"
            | "storage"
            | "drain"
            | "routes"
            | "notifications"
            | "page"
            | "record"
            | "demo"
            | "env"
            | "mark"
            | "journal"
            | "build"
            | "files"
            | "camera"
            | "location"
            | "resume"
    )
}

/// What a call is about to do, in a few words, from its params as a trace keeps them (typed text is only a length).
pub fn what(method: &str, params: &Value) -> String {
    let words = |v: &Value| -> Option<String> {
        if let Some(t) = v["text"].as_str() {
            return Some(format!("\"{t}\""));
        }
        if let Some(r) = v["ref"].as_str() {
            return Some(r.to_string());
        }
        if v["point"].is_object() {
            return Some(format!("({}, {})", v["point"]["x"], v["point"]["y"]));
        }
        v.as_str().map(str::to_string)
    };
    let one = |a: &Value| -> String {
        let kind = a["kind"].as_str().unwrap_or(method);
        let mut out = kind.to_string();
        if kind == "type" {
            let secret = a["text"]["secret_len"].is_number();
            let n = a["text"]["secret_len"]
                .as_u64()
                .or(a["text"]["text_len"].as_u64())
                .or_else(|| a["text"].as_str().map(|t| t.chars().count() as u64));
            out.push_str(&match (secret, n) {
                (true, _) => " a secret".to_string(),
                (_, Some(n)) => format!(" {n} characters"),
                _ => String::new(),
            });
        }
        for key in ["target", "into", "app", "key", "url", "direction"] {
            if let Some(w) = words(&a[key]) {
                out.push_str(if key == "into" { " into " } else { " " });
                out.push_str(&w);
                break;
            }
        }
        if kind == "drag" {
            for key in ["from", "to"] {
                if let Some(w) = words(&a[key]) {
                    out.push(' ');
                    out.push_str(&w);
                }
            }
        }
        out
    };
    match method {
        "act" => one(&params["action"]),
        "batch" => {
            let steps = params["steps"].as_array().map_or(0, Vec::len);
            format!("batch of {steps}")
        }
        "wait" => "wait".to_string(),
        other => other.to_string(),
    }
}

/// The lines a watcher shows for a call's reply: an action's summary, a batch's steps, or the error.
pub fn lines_of(method: &str, result: &Result<Value, RpcError>) -> Vec<String> {
    match result {
        Err(e) => {
            let mut lines = vec![format!("error: {}", e.message)];
            if let Some(h) = e.data["hint"].as_str() {
                lines.push(format!("hint: {h}"));
            }
            lines
        }
        Ok(v) => {
            if let Some(steps) = v["steps"].as_array() {
                let mut lines: Vec<String> = steps
                    .iter()
                    .filter_map(|s| s["summary"].as_str().map(str::to_string))
                    .collect();
                if let Some(m) = v["failed"]["error"]["message"].as_str() {
                    lines.push(format!("error: {m}"));
                }
                return lines;
            }
            if method == "act"
                && let Ok(text) = crate::commands::show_action(v, false)
                && let Some(head) = text.lines().next()
            {
                return vec![head.strip_prefix("ok ").unwrap_or(head).to_string()];
            }
            vec![v["summary"].as_str().unwrap_or(method).to_string()]
        }
    }
}

/// The device list as a watcher sees it: without the idle time, which changes every second.
pub fn shown(devices: &Value) -> Value {
    let mut devices = devices.clone();
    for d in devices.as_array_mut().into_iter().flatten() {
        if let Some(o) = d.as_object_mut() {
            o.remove("lease_idle_s");
        }
    }
    devices
}

/// A connection that asked to watch: the events to send it, and the device list it was last sent.
pub struct Watching {
    rx: broadcast::Receiver<Arc<Value>>,
    tick: tokio::time::Interval,
    last: Value,
}

impl Watching {
    pub fn new(rx: broadcast::Receiver<Arc<Value>>, devices: &Value) -> Watching {
        let mut tick = tokio::time::interval(DEVICE_POLL);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        Watching {
            rx,
            tick,
            last: shown(devices),
        }
    }

    /// The next events for this watcher: one the daemon told, or the device list when it changed. `devices` reads
    /// the list, and `None` from it (a source that failed) leaves the list as it was.
    pub async fn next<F: Future<Output = Option<Value>>>(
        &mut self,
        devices: impl Fn() -> F,
    ) -> Vec<Value> {
        loop {
            tokio::select! {
                got = self.rx.recv() => match got {
                    Ok(event) => return vec![(*event).clone()],
                    Err(broadcast::error::RecvError::Lagged(missed)) => {
                        let mut out = vec![json!({"kind": "lagged", "missed": missed, "t": now_ms()})];
                        if let Some(now) = devices().await {
                            self.last = shown(&now);
                        }
                        out.push(json!({"kind": "devices", "devices": self.last, "t": now_ms()}));
                        return out;
                    }
                    Err(broadcast::error::RecvError::Closed) => std::future::pending::<()>().await,
                },
                _ = self.tick.tick() => {
                    if let Some(now) = devices().await {
                        let now = shown(&now);
                        if now != self.last {
                            self.last = now.clone();
                            return vec![json!({"kind": "devices", "devices": now, "t": now_ms()})];
                        }
                    }
                }
            }
        }
    }
}
