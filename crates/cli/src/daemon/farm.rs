//! The daemon's part of the farm: hosts reached over links, devices addressed as `host/device`, and calls on a host's
//! device relayed to that host's own daemon (decisions D405 to D412).
//!
//! A call for a device on a host is not interpreted here. The line goes over a channel of the host's link, to a
//! connection on the host's daemon that stands for this client's connection, and what comes back goes to the client
//! as it is, apart from the device's id gaining its host. So every verb, `screenshot`, `record`, `why` and a saved
//! run, works through a host the way it works locally, and the host's daemon keeps its own leases and journals.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use phonedriver_core::device::lane_of;
use phonedriver_core::error::{DeviceSummary, Error};
use serde_json::{Value, json};
use tokio::sync::mpsc;

use super::rpc::RpcError;
use super::{Daemon, DeviceSource, named, progress};
use crate::farm::config::Host;
use crate::farm::link::{self, Chan, Incoming, Link, State};
use crate::wire::VERSION;

pub const HOST_DOWN: i32 = -32040;
const FLEET_WAIT: Duration = Duration::from_secs(8);
const NOTES_KEPT: usize = 200;

type Events = mpsc::UnboundedReceiver<(String, Incoming)>;

#[derive(Default)]
pub struct Farm {
    members: Mutex<BTreeMap<String, Arc<Member>>>,
    fleet: Mutex<Vec<Remote>>,
    config: Mutex<String>,
}

pub struct Member {
    link: Link,
    service: tokio::sync::Mutex<Option<Service>>,
}

struct Service {
    chan: Chan,
    events: Events,
    next: u64,
}

#[derive(Clone)]
struct Remote {
    host: String,
    id: String,
    model: String,
    os: String,
}

impl Remote {
    fn qualified(&self) -> String {
        format!("{}/{}", self.host, self.id)
    }

    fn summary(&self) -> DeviceSummary {
        DeviceSummary {
            id: self.qualified(),
            model: self.model.clone(),
            os: self.os.clone(),
        }
    }
}

impl Farm {
    pub fn is_up(&self) -> bool {
        !self.lock_members().is_empty()
    }

    fn lock_members(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, Arc<Member>>> {
        self.members.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn member(&self, host: &str) -> Result<Arc<Member>, RpcError> {
        self.lock_members().get(host).cloned().ok_or_else(|| {
            let known: Vec<String> = self.lock_members().keys().cloned().collect();
            RpcError::new(
                HOST_DOWN,
                format!("no host {host} in the farm; hosts: {}", known.join(", ")),
                json!({"code_name": "no_host", "hint": "Name a host from phonedriver.toml, then run `phonedriver up`."}),
            )
        })
    }

    /// `host/device` split, when `host` is one of the farm's.
    fn split<'a>(&self, requested: &'a str) -> Option<(String, &'a str)> {
        let (host, rest) = requested.split_once('/')?;
        self.lock_members()
            .contains_key(host)
            .then(|| (host.to_string(), rest))
    }

    fn any_up(&self) -> bool {
        self.lock_members()
            .values()
            .any(|m| matches!(m.link.state(), State::Up { .. }))
    }

    fn remotes(&self) -> Vec<Remote> {
        self.fleet.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn close(&self) -> usize {
        let members = std::mem::take(&mut *self.lock_members());
        self.fleet.lock().unwrap_or_else(|e| e.into_inner()).clear();
        for member in members.values() {
            member.link.close();
        }
        members.len()
    }

    /// Adds a host whose link is made by `connect`: what `up` does with ssh, and a test does with a pipe.
    pub async fn add(
        &self,
        name: &str,
        dest: &str,
        connect: link::Connect,
    ) -> Result<String, String> {
        let link = Link::new(name, dest, connect);
        let started = link.start().await;
        self.lock_members().insert(
            name.to_string(),
            Arc::new(Member {
                link,
                service: tokio::sync::Mutex::new(None),
            }),
        );
        started
    }
}

fn dropped(host: &str, why: &str) -> RpcError {
    RpcError::new(
        HOST_DOWN,
        format!(
            "host {host} dropped during this call: {why}; the action may or may not have happened on the device"
        ),
        json!({"code_name": "host_dropped",
               "hint": format!("phonedriver reconnects to {host} by itself: run the call again once `phonedriver status` shows it up; if it stays down, the line above says what ssh reported")}),
    )
}

fn unreachable(host: &str, message: String) -> RpcError {
    RpcError::new(
        HOST_DOWN,
        message,
        json!({"code_name": "host_down",
               "hint": format!("`phonedriver status` shows each host and why it is down; devices on {host} are not reachable until it is up")}),
    )
}

fn reply_of(v: &Value) -> Result<Value, RpcError> {
    match v.get("error") {
        Some(e) => Err(RpcError::new(
            e["code"].as_i64().unwrap_or(-32603) as i32,
            e["message"].as_str().unwrap_or("error").to_string(),
            e["data"].clone(),
        )),
        None => Ok(v["result"].clone()),
    }
}

/// Reads `events` until the reply to request `id`, or the failure of the `hello` that came before it. Lines with a
/// method and no id are notifications, handed to `note`.
async fn await_reply(
    host: &str,
    events: &mut Events,
    id: &Value,
    mut note: impl FnMut(Value),
) -> Result<Value, RpcError> {
    loop {
        let Some((_, incoming)) = events.recv().await else {
            return Err(dropped(host, "the link closed"));
        };
        match incoming {
            Incoming::Closed(why) => return Err(dropped(host, &why)),
            Incoming::Line(line) => {
                let Ok(v) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                if v.get("id").is_none() && v.get("method").is_some() {
                    note(v);
                } else if v["id"] == *id || (v["id"] == json!(0) && v.get("error").is_some()) {
                    return reply_of(&v);
                }
            }
        }
    }
}

fn request(id: &Value, method: &str, params: &Value) -> String {
    json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string()
}

fn hello(carried: Option<&Value>) -> String {
    let params = carried
        .cloned()
        .unwrap_or_else(|| json!({"version": VERSION, "client": "farm", "progress": false}));
    request(&json!(0), "hello", &params)
}

/// A request of the daemon's own to a host, over a channel it keeps: the device lists, `release`.
async fn service(
    member: Arc<Member>,
    host: &str,
    method: &str,
    params: Value,
) -> Result<Value, RpcError> {
    let mut slot = member.service.lock().await;
    if slot.is_none() {
        let (tx, events) = mpsc::unbounded_channel();
        let chan = member
            .link
            .open(host, tx)
            .await
            .map_err(|m| unreachable(host, m))?;
        chan.send(hello(None)).map_err(|m| unreachable(host, m))?;
        *slot = Some(Service {
            chan,
            events,
            next: 1,
        });
    }
    let svc = slot.as_mut().expect("opened above");
    let id = json!(svc.next);
    svc.next += 1;
    if let Err(m) = svc.chan.send(request(&id, method, &params)) {
        *slot = None;
        return Err(unreachable(host, m));
    }
    let answer = await_reply(host, &mut svc.events, &id, |_| {}).await;
    if answer.as_ref().is_err_and(|e| e.code == HOST_DOWN) {
        *slot = None;
    }
    answer
}

/// One client connection's channels to hosts, and what the hosts said between calls.
pub struct Legs {
    tx: mpsc::UnboundedSender<(String, Incoming)>,
    rx: Events,
    chans: HashMap<String, Chan>,
    hello: Option<Value>,
    notes: VecDeque<String>,
}

impl Default for Legs {
    fn default() -> Legs {
        let (tx, rx) = mpsc::unbounded_channel();
        Legs {
            tx,
            rx,
            chans: HashMap::new(),
            hello: None,
            notes: VecDeque::new(),
        }
    }
}

impl Legs {
    pub fn remember_hello(&mut self, params: &Value) {
        self.hello = Some(params.clone());
    }

    pub fn any(&self) -> bool {
        !self.chans.is_empty()
    }

    /// What the hosts said that is not an answer: video frames and watch events, for the client as they came.
    pub fn take_notes(&mut self) -> Vec<String> {
        self.notes.drain(..).collect()
    }

    /// The next line a host pushed while no call waited on it.
    pub async fn pushed(&mut self) -> Option<String> {
        loop {
            let (host, incoming) = self.rx.recv().await?;
            match incoming {
                Incoming::Closed(_) => {
                    self.chans.remove(&host);
                }
                Incoming::Line(line) => {
                    if let Ok(v) = serde_json::from_str::<Value>(&line)
                        && v.get("id").is_none()
                        && v["method"] != "progress"
                    {
                        return Some(qualified_note(&host, v));
                    }
                }
            }
        }
    }
}

fn qualified_note(host: &str, mut v: Value) -> String {
    qualify(host, &mut v["params"]);
    v.to_string()
}

/// Gives the `device` of an object the host it is on.
fn qualify(host: &str, v: &mut Value) {
    if let Some(device) = v.get("device").and_then(Value::as_str) {
        v["device"] = json!(format!("{host}/{device}"));
    }
}

pub enum Target {
    Local,
    Host { host: String, params: Value },
}

const DEVICE_METHODS: &[&str] = &[
    "release",
    "snapshot",
    "screenshot",
    "act",
    "wait",
    "check",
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
    "files",
    "checkpoint",
    "teach",
    "demo",
    "video",
    "why",
    "device",
    "stop",
    "resume",
    "takeover",
    "person",
    "approval_answer",
    "fork",
    "fork_rm",
    "boot",
    "hidden",
    "approval_ask",
];

fn takes_a_device(method: &str) -> bool {
    DEVICE_METHODS.contains(&method)
}

fn with_device(params: &Value, device: &str) -> Value {
    let mut params = params.clone();
    params["device"] = json!(device);
    params
}

impl Daemon {
    /// Adds a host reached through `connect`, and reads its devices: what `up` does with ssh, and a test with a pipe.
    pub async fn farm_add(
        &self,
        name: &str,
        dest: &str,
        connect: link::Connect,
    ) -> Result<String, String> {
        let started = self.farm.add(name, dest, connect).await;
        self.refresh_fleet().await;
        started
    }

    /// Where a call goes: this daemon, or the host that has its device (decision D407).
    pub(super) async fn target(&self, method: &str, params: &Value) -> Result<Target, RpcError> {
        if !self.farm.is_up() || !takes_a_device(method) {
            return Ok(Target::Local);
        }
        let requested = params["device"].as_str();
        if let Some(r) = requested
            && let Some((host, rest)) = self.farm.split(r)
        {
            return Ok(Target::Host {
                host,
                params: with_device(params, rest),
            });
        }
        let base = requested.map(|r| lane_of(r).0).filter(|d| !d.is_empty());
        let mut refreshed = false;
        loop {
            let local = self.source.list().await.unwrap_or_default();
            let remote = self.farm.remotes();
            let (here, there): (usize, Vec<&Remote>) = match base {
                Some(b) => (
                    local.iter().filter(|l| named(b, &l.id, &l.model)).count(),
                    remote
                        .iter()
                        .filter(|r| named(b, &r.id, &r.model))
                        .collect(),
                ),
                None => (local.len(), remote.iter().collect()),
            };
            let everything = || {
                let mut all: Vec<DeviceSummary> = local
                    .iter()
                    .map(|l| DeviceSummary {
                        id: l.id.clone(),
                        model: l.model.clone(),
                        os: l.os.clone().unwrap_or_default(),
                    })
                    .collect();
                all.extend(remote.iter().map(Remote::summary));
                all
            };
            if there.is_empty() {
                let unmatched = base.is_some() && here == 0;
                if unmatched && !refreshed && self.farm.any_up() {
                } else if unmatched && !remote.is_empty() {
                    return Err(RpcError::from(Error::NoDevice {
                        requested: requested.map(str::to_string),
                        connected: everything(),
                        unasked: vec![],
                        off: vec![],
                    }));
                } else {
                    return Ok(Target::Local);
                }
            } else if here == 0 && there.len() == 1 {
                let one = there[0];
                let device = match requested {
                    Some(r) => with_lane(&one.id, r),
                    None => one.id.clone(),
                };
                return Ok(Target::Host {
                    host: one.host.clone(),
                    params: with_device(params, &device),
                });
            } else if refreshed {
                return Err(RpcError::from(Error::AmbiguousDevice {
                    connected: everything(),
                }));
            }
            self.refresh_fleet().await;
            refreshed = true;
        }
    }

    /// Reads each host's devices again, all at once.
    pub(super) async fn refresh_fleet(&self) -> Vec<(String, Result<Vec<Value>, RpcError>)> {
        let members: Vec<(String, Arc<Member>)> = self
            .farm
            .lock_members()
            .iter()
            .map(|(n, m)| (n.clone(), m.clone()))
            .collect();
        let mut set = tokio::task::JoinSet::new();
        for (name, member) in members {
            set.spawn(async move {
                let answer = tokio::time::timeout(
                    FLEET_WAIT,
                    service(member, &name, "devices", json!({"session": "farm"})),
                )
                .await
                .unwrap_or_else(|_| {
                    Err(unreachable(
                        &name,
                        format!(
                            "host {name} did not list its devices within {} s",
                            FLEET_WAIT.as_secs()
                        ),
                    ))
                });
                let listed = answer.map(|v| v.as_array().cloned().unwrap_or_default());
                (name, listed)
            });
        }
        let mut done = Vec::new();
        while let Some(Ok(one)) = set.join_next().await {
            done.push(one);
        }
        done.sort_by(|a, b| a.0.cmp(&b.0));
        let mut fleet = Vec::new();
        for (host, listed) in &done {
            for d in listed.iter().flatten() {
                let id = d["id"].as_str().unwrap_or_default();
                if lane_of(id).1.is_none() {
                    fleet.push(Remote {
                        host: host.clone(),
                        id: id.to_string(),
                        model: d["model"].as_str().unwrap_or_default().to_string(),
                        os: d["os"].as_str().unwrap_or_default().to_string(),
                    });
                }
            }
        }
        *self.farm.fleet.lock().unwrap_or_else(|e| e.into_inner()) = fleet;
        done
    }

    /// The devices of this machine and of every host, hosts' ids as `host/device`. A host that cannot be reached is
    /// said once, so a missing device is not taken for an absent one.
    pub(super) async fn devices_of_the_farm(&self, tell: bool) -> Result<Value, Error> {
        let mut all = self.devices().await?;
        if !self.farm.is_up() {
            return Ok(all);
        }
        let mut merged = Vec::new();
        for (host, listed) in self.refresh_fleet().await {
            match listed {
                Ok(devices) => {
                    for mut d in devices {
                        if let Some(id) = d["id"].as_str() {
                            d["id"] = json!(format!("{host}/{id}"));
                        }
                        merged.push(d);
                    }
                }
                Err(e) if tell => {
                    progress::say(format!("{} (its devices are not listed)", e.message));
                }
                Err(_) => {}
            }
        }
        if let Some(rows) = all.as_array_mut() {
            rows.extend(merged);
        }
        Ok(all)
    }

    /// Sends a call on to `host` and brings its reply back.
    pub(super) async fn relay(
        &self,
        legs: &mut Legs,
        host: &str,
        id: &Value,
        method: &str,
        params: &Value,
    ) -> Result<Value, RpcError> {
        let member = self.farm.member(host)?;
        if !legs.chans.contains_key(host) {
            let chan = member
                .link
                .open(host, legs.tx.clone())
                .await
                .map_err(|m| unreachable(host, m))?;
            chan.send(hello(legs.hello.as_ref()))
                .map_err(|m| unreachable(host, m))?;
            legs.chans.insert(host.to_string(), chan);
        }
        let sent = legs.chans[host].send(request(id, method, params));
        if let Err(m) = sent {
            legs.chans.remove(host);
            return Err(unreachable(host, m));
        }
        let sink = progress::sink();
        let Legs { rx, notes, .. } = legs;
        let answer = await_reply(host, rx, id, |v| {
            if v["method"] == "progress" {
                if let (Some(sink), Some(message)) = (&sink, v["params"]["message"].as_str()) {
                    let _ = sink.send(message.to_string());
                }
            } else {
                if notes.len() == NOTES_KEPT {
                    notes.pop_front();
                }
                notes.push_back(qualified_note(host, v));
            }
        })
        .await;
        match answer {
            Err(e) if e.code == HOST_DOWN => {
                legs.chans.remove(host);
                Err(e)
            }
            Err(e) => Err(e),
            Ok(mut result) => {
                qualify(host, &mut result);
                Ok(result)
            }
        }
    }

    /// `release` with no device, on every host: the session's leases there end too.
    pub(super) async fn release_on_hosts(&self, session: &str) {
        let members: Vec<(String, Arc<Member>)> = self
            .farm
            .lock_members()
            .iter()
            .map(|(n, m)| (n.clone(), m.clone()))
            .collect();
        let mut set = tokio::task::JoinSet::new();
        for (name, member) in members {
            let session = session.to_string();
            set.spawn(async move {
                let _ = service(member, &name, "release", json!({"session": session})).await;
            });
        }
        while set.join_next().await.is_some() {}
    }

    /// `farm_up`: connects every host of the file, at once, and says how each went.
    pub(super) async fn farm_up(&self, params: &Value) -> Result<Value, RpcError> {
        let hosts: BTreeMap<String, Host> = serde_json::from_value(params["hosts"].clone())
            .map_err(|e| RpcError::invalid_params(format!("hosts: {e}")))?;
        self.farm.close();
        *self.farm.config.lock().unwrap_or_else(|e| e.into_inner()) =
            params["config"].as_str().unwrap_or_default().to_string();
        let started = Instant::now();
        let mut set = tokio::task::JoinSet::new();
        let mut links = Vec::new();
        for (name, host) in &hosts {
            let link = Link::new(name, &host.ssh, link::ssh(host));
            links.push((name.clone(), link.clone()));
            let name = name.clone();
            set.spawn(async move { (name, link.start().await) });
        }
        let mut started_ok = HashMap::new();
        while let Some(Ok((name, result))) = set.join_next().await {
            started_ok.insert(name, result);
        }
        {
            let mut members = self.farm.lock_members();
            for (name, link) in links {
                members.insert(
                    name,
                    Arc::new(Member {
                        link,
                        service: tokio::sync::Mutex::new(None),
                    }),
                );
            }
        }
        let listed: HashMap<String, Result<Vec<Value>, RpcError>> =
            self.refresh_fleet().await.into_iter().collect();
        let rows: Vec<Value> = started_ok
            .into_iter()
            .map(|(name, result)| {
                let devices = listed.get(&name).and_then(|l| l.as_ref().ok()).map(|d| {
                    d.iter()
                        .filter(|d| lane_of(d["id"].as_str().unwrap_or_default()).1.is_none())
                        .count()
                });
                match result {
                    Ok(version) => {
                        json!({"host": name, "state": "up", "version": version, "devices": devices})
                    }
                    Err(why) => json!({"host": name, "state": "down", "why": why}),
                }
            })
            .collect();
        Ok(json!({"hosts": rows, "ms": started.elapsed().as_millis() as u64}))
    }

    pub(super) fn farm_down(&self) -> Value {
        json!({"closed": self.farm.close()})
    }

    pub(super) fn farm_status(&self) -> Value {
        let config = self
            .farm
            .config
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let remotes = self.farm.remotes();
        let hosts: Vec<Value> = self
            .farm
            .lock_members()
            .iter()
            .map(|(name, member)| {
                let status = member.link.status();
                let mine = remotes.iter().filter(|r| r.host == *name).count();
                let mut row = json!({"host": name, "ssh": member.link.dest(),
                    "channels": status.channels, "reconnects": status.reconnects, "devices": mine});
                match status.state {
                    State::Up { version, since } => {
                        row["state"] = json!("up");
                        row["version"] = json!(version);
                        row["for_s"] = json!(since.elapsed().as_secs());
                    }
                    State::Down { why, since } => {
                        row["state"] = json!("down");
                        row["why"] = json!(why);
                        row["for_s"] = json!(since.elapsed().as_secs());
                    }
                    State::Idle | State::Closed => row["state"] = json!("closed"),
                }
                row
            })
            .collect();
        json!({"config": config, "hosts": hosts})
    }
}

/// `+a` of a lane request, on the id the host listed.
fn with_lane(id: &str, requested: &str) -> String {
    match lane_of(requested).1 {
        Some(lane) => format!("{id}+{lane}"),
        None => id.to_string(),
    }
}
