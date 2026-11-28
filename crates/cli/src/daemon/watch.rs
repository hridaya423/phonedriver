//! The watch subscription behind `phonedriver live` (decision D167): what happens on the daemon's devices, pushed to
//! the connections that asked.
//!
//! Nothing here waits for a watcher. Events go into a bounded broadcast channel; a watcher that reads too slowly is
//! told how many it missed and is sent the device list again, and the call that caused an event never knows whether
//! anyone was watching.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use tokio::sync::broadcast;

use super::rpc::RpcError;

const EVENTS: usize = 256;
pub const DEVICE_POLL: Duration = Duration::from_millis(500);

pub struct Watchers {
    events: broadcast::Sender<Arc<Value>>,
    actions: AtomicU64,
}

impl Default for Watchers {
    fn default() -> Watchers {
        Watchers {
            events: broadcast::channel(EVENTS).0,
            actions: AtomicU64::new(0),
        }
    }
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

    pub fn next_action(&self) -> u64 {
        self.actions.fetch_add(1, Ordering::Relaxed) + 1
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
}

impl Seen {
    pub fn new(n: u64) -> Seen {
        Seen {
            n,
            started: Instant::now(),
            device: None,
            told: false,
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
            | "batch"
            | "find"
            | "apps"
            | "app"
            | "clipboard"
            | "health"
            | "shell"
            | "setting"
            | "logs"
            | "network"
            | "notifications"
            | "page"
            | "record"
            | "journal"
            | "build"
            | "files"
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
                out.push(' ');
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
