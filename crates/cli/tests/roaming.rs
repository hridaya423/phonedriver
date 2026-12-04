#![cfg(feature = "android")]

use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use phonedriver::daemon::android::AdbSource;
use phonedriver::daemon::policy::{Gated, Policy};
use phonedriver::daemon::rpc::RpcError;
use phonedriver::daemon::{Config, Daemon, DeviceSource, Listed};
use phonedriver_android::adb::Adb;
use phonedriver_android::agent::Agent;
use phonedriver_core::device::{Device, DeviceCore, DeviceEvent, DisplayMode};
use phonedriver_core::error::Error;
use phonedriver_core::geometry::Scale;
use phonedriver_core::raw::RawTree;
use phonedriver_core::testing::{Call, FakeDevice};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{oneshot, watch};
use tokio::task::JoinHandle;

#[derive(Default)]
struct Kernel {
    serial: String,
    boot: String,
    running: HashSet<String>,
    agent: Option<String>,
}

#[derive(Default)]
struct World {
    kernels: Vec<Kernel>,
    connections: BTreeMap<String, (usize, u32)>,
    asked: Vec<(String, String)>,
    silent: HashSet<String>,
    next_transport: u32,
    /// How often each connection was taken up or lost: what was open over it before ends.
    taken_up: BTreeMap<String, u64>,
    started: Vec<String>,
    cut_on_agent_open: Option<String>,
    /// The next stream to the agent over it is closed and its shells go unanswered, while it stays listed.
    dies_on_agent_open: Option<String>,
    /// The next stream to the agent over it says it was reached, waits to be let go, and closes.
    held_on_agent_open: Option<(String, oneshot::Sender<()>, oneshot::Receiver<()>)>,
    /// Agents that run and close every stream to them.
    deaf: HashSet<String>,
    /// Shells that said who they reach and answer nothing after.
    muted: HashSet<String>,
    /// The connection is taken up again, reaching this kernel, once a witness has been looked for over it.
    taken_up_after_witness: Option<(String, usize)>,
}

#[derive(Clone)]
struct Fake {
    world: Arc<Mutex<World>>,
    changed: Arc<watch::Sender<u64>>,
    addr: String,
}

impl Fake {
    async fn new() -> Fake {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let fake = Fake {
            world: Arc::default(),
            changed: Arc::new(watch::channel(0).0),
            addr: listener.local_addr().unwrap().to_string(),
        };
        let serving = fake.clone();
        tokio::spawn(async move {
            loop {
                let (s, _) = listener.accept().await.unwrap();
                tokio::spawn(serving.clone().serve(s));
            }
        });
        fake
    }

    fn android(&self, serial: &str, boot: &str) -> usize {
        let mut w = self.world.lock().unwrap();
        w.kernels.push(Kernel {
            serial: serial.into(),
            boot: boot.into(),
            running: HashSet::new(),
            agent: None,
        });
        w.kernels.len() - 1
    }

    fn connect(&self, name: &str, kernel: usize) {
        {
            let mut w = self.world.lock().unwrap();
            w.next_transport += 1;
            let id = w.next_transport;
            w.connections.insert(name.into(), (kernel, id));
            *w.taken_up.entry(name.into()).or_default() += 1;
        }
        self.changed.send_modify(|n| *n += 1);
    }

    /// adb takes `name` up again under the transport id it had, as it does with an address after the TCP connection
    /// to it goes, whatever answers there now.
    fn take_up_again(&self, name: &str, kernel: usize) {
        {
            let mut w = self.world.lock().unwrap();
            let id = w.connections[name].1;
            w.connections.insert(name.into(), (kernel, id));
            *w.taken_up.entry(name.into()).or_default() += 1;
        }
        self.changed.send_modify(|n| *n += 1);
    }

    fn hold_agent_open(&self, name: &str) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (reached, at) = oneshot::channel();
        let (go, wait) = oneshot::channel();
        self.world.lock().unwrap().held_on_agent_open = Some((name.into(), reached, wait));
        (at, go)
    }

    fn started(&self) -> Vec<String> {
        self.world.lock().unwrap().started.clone()
    }

    /// Returns once `name` is not the connection it was `then` times taken up.
    async fn ended(&self, name: &str, then: u64) {
        let mut changed = self.changed.subscribe();
        loop {
            changed.borrow_and_update();
            if self.world.lock().unwrap().taken_up.get(name) != Some(&then) {
                return;
            }
            if changed.changed().await.is_err() {
                return;
            }
        }
    }

    fn times(&self, name: &str) -> u64 {
        self.world.lock().unwrap().taken_up[name]
    }

    /// Shells on `name` are taken and never answered, as over a connection that stalled without closing.
    fn silence(&self, name: &str) {
        self.world.lock().unwrap().silent.insert(name.into());
    }

    fn disconnect(&self, name: &str) {
        {
            let mut w = self.world.lock().unwrap();
            w.connections.remove(name);
            *w.taken_up.entry(name.into()).or_default() += 1;
        }
        self.changed.send_modify(|n| *n += 1);
    }

    fn asked(&self, name: &str) -> Vec<String> {
        let w = self.world.lock().unwrap();
        w.asked
            .iter()
            .filter(|(n, _)| n == name)
            .map(|(_, c)| c.clone())
            .collect()
    }

    fn listing(&self) -> String {
        let w = self.world.lock().unwrap();
        w.connections
            .iter()
            .map(|(name, (_, id))| {
                format!("{name}          device product:p model:Phone device:d transport_id:{id}\n")
            })
            .collect()
    }

    fn source(&self) -> AdbSource {
        AdbSource::new(Adb::from_socket_spec(Some(&self.addr)))
    }

    async fn serve(self, mut s: TcpStream) {
        let mut target = String::new();
        loop {
            let mut len = [0u8; 4];
            if s.read_exact(&mut len).await.is_err() {
                return;
            }
            let n = usize::from_str_radix(std::str::from_utf8(&len).unwrap(), 16).unwrap();
            let mut buf = vec![0u8; n];
            s.read_exact(&mut buf).await.unwrap();
            let req = String::from_utf8(buf).unwrap();
            if req == "host:devices-l" {
                let list = self.listing();
                let _ = s
                    .write_all(format!("OKAY{:04x}{list}", list.len()).as_bytes())
                    .await;
                return;
            }
            if req == "host:track-devices-l" {
                let mut changed = self.changed.subscribe();
                s.write_all(b"OKAY").await.unwrap();
                loop {
                    changed.borrow_and_update();
                    let list = self.listing();
                    if s.write_all(format!("{:04x}{list}", list.len()).as_bytes())
                        .await
                        .is_err()
                        || changed.changed().await.is_err()
                    {
                        return;
                    }
                }
            }
            if let Some(name) = req.strip_prefix("host:transport:") {
                if !self.world.lock().unwrap().connections.contains_key(name) {
                    let why = format!("device '{name}' not found");
                    let _ = s
                        .write_all(format!("FAIL{:04x}{why}", why.len()).as_bytes())
                        .await;
                    return;
                }
                target = name.to_string();
                s.write_all(b"OKAY").await.unwrap();
                continue;
            }
            if let Some(agent) = req.strip_prefix("localabstract:") {
                return self.agent(s, &target, agent).await;
            }
            let Some(command) = req.strip_prefix("shell,v2,raw:") else {
                return;
            };
            s.write_all(b"OKAY").await.unwrap();
            self.shell(s, &target, command).await;
            return;
        }
    }

    /// A stream to the agent: it answers `hello` on a control stream and stays open as long as the connection does.
    async fn agent(&self, mut s: TcpStream, name: &str, agent: &str) {
        let held = self
            .world
            .lock()
            .unwrap()
            .held_on_agent_open
            .take_if(|h| h.0 == name);
        if let Some((_, reached, go)) = held {
            let _ = reached.send(());
            let _ = go.await;
            return;
        }
        let cut = self
            .world
            .lock()
            .unwrap()
            .cut_on_agent_open
            .take_if(|c| c == name);
        if cut.is_some() {
            self.disconnect(name);
            return;
        }
        let dies = self
            .world
            .lock()
            .unwrap()
            .dies_on_agent_open
            .take_if(|c| c == name);
        if dies.is_some() {
            self.silence(name);
            let _ = s.write_all(b"FAIL0006closed").await;
            return;
        }
        let runs = {
            let w = self.world.lock().unwrap();
            let kernel = w.connections[name].0;
            w.kernels[kernel].agent.as_deref() == Some(agent) && !w.deaf.contains(agent)
        };
        if !runs {
            let _ = s.write_all(b"FAIL0006closed").await;
            return;
        }
        let then = self.times(name);
        s.write_all(b"OKAY").await.unwrap();
        let Ok(kind) = s.read_u8().await else { return };
        let Ok(n) = s.read_u32().await else { return };
        let mut first = vec![0u8; n as usize];
        if s.read_exact(&mut first).await.is_err() {
            return;
        }
        if kind == b'C' {
            let hello = json!({"id": 0, "ok": true, "api": 37, "model": "Phone", "density": 1.0,
                "display": {"w": 360, "h": 800, "rotation": 0}})
            .to_string();
            let _ = s.write_u32(hello.len() as u32).await;
            let _ = s.write_all(hello.as_bytes()).await;
        }
        let control = kind == b'C';
        let rest = async move {
            if !control {
                let _ = tokio::io::copy(&mut s, &mut tokio::io::sink()).await;
                return;
            }
            while let Ok(n) = s.read_u32().await {
                let mut body = vec![0u8; n as usize];
                if s.read_exact(&mut body).await.is_err() {
                    return;
                }
                let asked: Value = serde_json::from_slice(&body).unwrap_or_default();
                let reply = json!({"id": asked["id"], "ok": true, "screen_on": false}).to_string();
                let _ = s.write_u32(reply.len() as u32).await;
                let _ = s.write_all(reply.as_bytes()).await;
            }
        };
        tokio::select! {
            () = self.ended(name, then) => {}
            () = rest => {}
        }
    }

    async fn shell(&self, mut s: TcpStream, name: &str, command: &str) {
        let (kernel, silent) = {
            let mut w = self.world.lock().unwrap();
            w.asked.push((name.to_string(), command.to_string()));
            (w.connections[name].0, w.silent.contains(name))
        };
        if silent {
            return std::future::pending().await;
        }
        let (serial, boot) = {
            let w = self.world.lock().unwrap();
            (
                w.kernels[kernel].serial.clone(),
                w.kernels[kernel].boot.clone(),
            )
        };
        let then = self.times(name);
        if command.contains("app_process") {
            let wanted = command.split("boot_id)\" = '").nth(1);
            if wanted.is_some_and(|w| !w.starts_with(&format!("{boot}'"))) {
                packet(&mut s, 3, &[97]).await;
                let _ = tokio::io::copy(&mut s, &mut tokio::io::sink()).await;
                return;
            }
            let agent = command
                .split_whitespace()
                .find(|w| {
                    w.strip_prefix("phonedriver-")
                        .is_some_and(|v| v.starts_with(|c: char| c.is_ascii_digit()))
                })
                .unwrap()
                .to_string();
            {
                let mut w = self.world.lock().unwrap();
                w.kernels[kernel].agent = Some(agent);
                w.started.push(name.to_string());
            }
            packet(&mut s, 1, b"ready\n").await;
            return self.ended(name, then).await;
        }
        if let Some(agent) = command.split("phonedrive[r]-").nth(1) {
            let agent = format!("phonedriver-{}", agent.split('\'').next().unwrap());
            let runs = self.world.lock().unwrap().kernels[kernel].agent == Some(agent);
            packet(&mut s, 1, format!("{boot}\n").as_bytes()).await;
            packet(&mut s, 3, &[u8::from(!runs)]).await;
            return;
        }
        if command.contains("echo here") {
            packet(
                &mut s,
                1,
                format!("{serial}\n{serial}\n{boot}\nheld\n").as_bytes(),
            )
            .await;
            let (mut from, mut to) = s.into_split();
            let answering = async {
                let mut head = [0u8; 5];
                while from.read_exact(&mut head).await.is_ok() {
                    let n = u32::from_le_bytes(head[1..].try_into().unwrap());
                    let mut body = vec![0u8; n as usize];
                    if from.read_exact(&mut body).await.is_err() {
                        return;
                    }
                    if !self.world.lock().unwrap().muted.contains(name) {
                        packet(&mut to, 1, b"here\n").await;
                    }
                }
            };
            tokio::select! {
                () = answering => {}
                () = self.ended(name, then) => {}
            }
            return;
        }
        if let Some(mark) = command
            .split("phonedriver-witness-")
            .nth(1)
            .filter(|_| command.starts_with("echo held"))
        {
            let mark: String = mark.chars().take_while(char::is_ascii_hexdigit).collect();
            self.world.lock().unwrap().kernels[kernel]
                .running
                .insert(mark.clone());
            packet(&mut s, 1, b"held\n").await;
            let _ = s.read_u8().await;
            self.world.lock().unwrap().kernels[kernel]
                .running
                .remove(&mark);
            return;
        }
        if command.starts_with("pgrep") {
            let found = {
                let w = self.world.lock().unwrap();
                w.kernels[kernel]
                    .running
                    .iter()
                    .any(|mark| command.contains(mark.as_str()))
            };
            let after = self
                .world
                .lock()
                .unwrap()
                .taken_up_after_witness
                .take_if(|t| t.0 == name);
            if let Some((name, kernel)) = after {
                self.take_up_again(&name, kernel);
            }
            packet(&mut s, 3, &[u8::from(!found)]).await;
            return;
        }
        let out = match command {
            c if c.contains("boot_id") => format!("{serial}\n{serial}\n{boot}\n"),
            "getprop ro.serialno" => format!("{serial}\n"),
            c if c.contains("ro.build.version") => "17\n37\n".into(),
            _ => String::new(),
        };
        packet(&mut s, 1, out.as_bytes()).await;
        packet(&mut s, 3, &[0]).await;
    }
}

async fn packet<W: AsyncWriteExt + Unpin>(s: &mut W, id: u8, data: &[u8]) {
    let mut m = vec![id];
    m.extend_from_slice(&(data.len() as u32).to_le_bytes());
    m.extend_from_slice(data);
    let _ = s.write_all(&m).await;
}

async fn ids(source: &dyn DeviceSource) -> Vec<String> {
    source
        .list()
        .await
        .unwrap()
        .into_iter()
        .map(|l| l.id)
        .collect()
}

async fn heard() {
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
}

const EMULATOR: &str = "EMULATOR37X2X13X0";

#[tokio::test]
async fn an_emulator_reached_by_its_name_and_by_adb_connect_is_one_device() {
    let fake = Fake::new().await;
    let one = fake.android(EMULATOR, "boot-a");
    fake.connect("emulator-5558", one);
    fake.connect("127.0.0.1:5559", one);
    let source = fake.source();
    assert_eq!(ids(&source).await, ["android:emulator-5558"]);
}

#[tokio::test]
async fn two_emulators_with_one_serial_reached_by_address_stay_two() {
    let fake = Fake::new().await;
    let one = fake.android(EMULATOR, "boot-a");
    let other = fake.android(EMULATOR, "boot-b");
    fake.connect("127.0.0.1:5555", one);
    fake.connect("127.0.0.1:5557", other);
    let source = fake.source();
    assert_eq!(
        ids(&source).await,
        ["android:127.0.0.1:5555", "android:127.0.0.1:5557"]
    );
}

#[tokio::test]
async fn two_copies_of_one_saved_state_are_two_devices() {
    let fake = Fake::new().await;
    let one = fake.android(EMULATOR, "boot-a");
    let copy = fake.android(EMULATOR, "boot-a");
    fake.connect("emulator-5554", one);
    fake.connect("127.0.0.1:5557", copy);
    let source = fake.source();
    assert_eq!(
        ids(&source).await,
        ["android:127.0.0.1:5557", "android:emulator-5554"]
    );
}

#[tokio::test]
async fn a_device_keeps_its_id_when_the_connection_it_is_named_after_goes() {
    let fake = Fake::new().await;
    let one = fake.android(EMULATOR, "boot-a");
    fake.connect("emulator-5558", one);
    fake.connect("127.0.0.1:5559", one);
    let source = fake.source();
    assert_eq!(ids(&source).await, ["android:emulator-5558"]);
    fake.disconnect("emulator-5558");
    heard().await;
    assert_eq!(ids(&source).await, ["android:emulator-5558"]);
    fake.connect("emulator-5558", one);
    fake.disconnect("127.0.0.1:5559");
    heard().await;
    assert_eq!(ids(&source).await, ["android:emulator-5558"]);
}

#[tokio::test]
async fn either_name_of_a_device_names_it_also_after_one_is_gone() {
    let fake = Fake::new().await;
    let one = fake.android(EMULATOR, "boot-a");
    fake.connect("emulator-5558", one);
    fake.connect("127.0.0.1:5559", one);
    let source = fake.source();
    for named in ["android:127.0.0.1:5559", "127.0.0.1:5559", "emulator-5558"] {
        let listed = source.list_for(Some(named)).await.unwrap();
        assert!(
            listed.iter().any(|l| l.id == "android:emulator-5558"),
            "{named}"
        );
    }
    assert_eq!(
        source.same_as("127.0.0.1:5559").as_deref(),
        Some("android:emulator-5558")
    );
    fake.disconnect("127.0.0.1:5559");
    heard().await;
    assert_eq!(
        source.same_as("android:127.0.0.1:5559").as_deref(),
        Some("android:emulator-5558")
    );
}

#[tokio::test]
async fn a_device_that_came_back_after_a_restart_is_not_the_one_it_was() {
    let fake = Fake::new().await;
    let one = fake.android("R5CT123", "boot-a");
    fake.connect("R5CT123", one);
    fake.connect("192.168.1.20:5555", one);
    let source = fake.source();
    assert_eq!(ids(&source).await, ["android:R5CT123"]);
    let rebooted = fake.android("R5CT123", "boot-b");
    fake.disconnect("R5CT123");
    fake.connect("R5CT123", rebooted);
    heard().await;
    assert_eq!(
        ids(&source).await,
        ["android:192.168.1.20:5555", "android:R5CT123"]
    );
}

#[tokio::test]
async fn devices_with_no_network_connection_are_asked_nothing_new() {
    let fake = Fake::new().await;
    let one = fake.android(EMULATOR, "boot-a");
    let other = fake.android(EMULATOR, "boot-b");
    fake.connect("emulator-5554", one);
    fake.connect("emulator-5556", other);
    let source = fake.source();
    assert_eq!(
        ids(&source).await,
        ["android:emulator-5554", "android:emulator-5556"]
    );
    for name in ["emulator-5554", "emulator-5556"] {
        let asked = fake.asked(name);
        assert!(
            asked.iter().all(|c| c.contains("ro.build.version")),
            "{asked:?}"
        );
    }
}

#[tokio::test]
async fn a_connection_the_list_hides_is_asked_nothing_and_joins_nothing() {
    let fake = Fake::new().await;
    let one = fake.android("R5CT123", "boot-a");
    fake.connect("R5CT123", one);
    fake.connect("192.168.1.20:5555", one);
    let source = Arc::new(fake.source());
    let gated = Gated::new(
        source.clone(),
        Policy::new("", "android:192.168.1.20:5555", None),
    );
    assert_eq!(ids(&gated).await, ["android:R5CT123"]);
    let listed = gated.list_for(Some("R5CT123")).await.unwrap();
    assert_eq!(listed.len(), 1);
    assert!(fake.asked("192.168.1.20:5555").is_empty());
    assert_eq!(source.same_as("192.168.1.20:5555"), None);
}

const PHONE: &str = "android:cable";
const NAMES: [&str; 2] = ["cable", "wifi"];

#[derive(Default)]
struct Ways {
    up: [bool; 2],
    over: Option<usize>,
    opened: Vec<usize>,
    quiet: bool,
    /// What its connections reach now is not shown to be the running device that was open.
    another: bool,
    tending: usize,
}

struct Tending<'a>(&'a Mutex<Ways>);

impl Drop for Tending<'_> {
    fn drop(&mut self) {
        self.0.lock().unwrap().tending -= 1;
    }
}

/// A device with two connections, each a fake of its own so that what went over which can be told.
pub(crate) struct TwoWays {
    ways: Mutex<Ways>,
    pub(crate) fakes: [Arc<FakeDevice>; 2],
}

pub(crate) fn button(text: &str) -> RawTree {
    RawTree::from_android_json(
        &r#"{"windows":[{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}],"nodes":[
        {"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"},
        {"p":0,"w":1,"cls":"android.widget.Button","text":"LABEL","b":[0,100,360,160],"f":"vVe","a":["tap"]}]}"#
            .replace("LABEL", text),
        Scale { density: 1.0 },
    )
    .unwrap()
}

const A1: &str = "127.0.0.1:15621";
const A2: &str = "127.0.0.1:15622";

#[tokio::test]
async fn a_connection_taken_up_again_under_its_transport_id_is_proven_again() {
    let fake = Fake::new().await;
    let one = fake.android(EMULATOR, "boot-a");
    let other = fake.android(EMULATOR, "boot-b");
    fake.connect(A1, one);
    fake.connect(A2, one);
    let source = fake.source();
    assert_eq!(ids(&source).await, [format!("android:{A1}")]);
    fake.take_up_again(A2, other);
    heard().await;
    assert_eq!(
        ids(&source).await,
        [format!("android:{A1}"), format!("android:{A2}")]
    );
    assert_eq!(source.same_as(A2), None);
}

#[tokio::test]
async fn after_a_restart_a_device_with_two_connections_is_still_one() {
    let fake = Fake::new().await;
    let before = fake.android(EMULATOR, "boot-a");
    fake.connect("emulator-5570", before);
    fake.connect("127.0.0.1:5571", before);
    let source = fake.source();
    assert_eq!(ids(&source).await, ["android:emulator-5570"]);
    let after = fake.android(EMULATOR, "boot-b");
    fake.disconnect("emulator-5570");
    fake.connect("emulator-5570", after);
    fake.take_up_again("127.0.0.1:5571", after);
    heard().await;
    assert_eq!(ids(&source).await, ["android:emulator-5570"]);
}

#[tokio::test]
async fn a_device_is_not_moved_to_a_connection_that_came_back_reaching_another() {
    let fake = Fake::new().await;
    let one = fake.android(EMULATOR, "boot-a");
    let other = fake.android(EMULATOR, "boot-b");
    fake.connect(A1, one);
    fake.connect(A2, one);
    let source = fake.source();
    assert_eq!(ids(&source).await, [format!("android:{A1}")]);
    fake.take_up_again(A2, other);
    fake.disconnect(A1);
    let connected = tokio::time::timeout(
        std::time::Duration::from_secs(30),
        source.connect_on(&format!("android:{A1}"), DisplayMode::Main),
    )
    .await
    .expect("the connect gave an answer");
    let why = connected.map(|_| ()).unwrap_err().to_string();
    assert!(why.contains(A1), "{why}");
    assert_eq!(fake.started(), Vec::<String>::new(), "nothing went to {A2}");
}

/// Two connections of one device, and a connect to it stopped at its first stream to the agent over the first one.
async fn a_connect_held_over_the_first_of_two() -> (
    Fake,
    Arc<AdbSource>,
    usize,
    usize,
    JoinHandle<Result<(), String>>,
    oneshot::Sender<()>,
) {
    let fake = Fake::new().await;
    let one = fake.android(EMULATOR, "boot-a");
    let other = fake.android(EMULATOR, "boot-b");
    fake.connect(A1, one);
    fake.connect(A2, one);
    let source = Arc::new(fake.source());
    assert_eq!(ids(&*source).await, [format!("android:{A1}")]);
    let (reached, go) = fake.hold_agent_open(A1);
    let connecting = {
        let source = source.clone();
        tokio::spawn(async move {
            let id = format!("android:{A1}");
            let connected = source.connect_on(&id, DisplayMode::Main).await;
            connected.map(|_| ()).map_err(|e| e.to_string())
        })
    };
    reached.await.unwrap();
    (fake, source, one, other, connecting, go)
}

async fn gave(connecting: JoinHandle<Result<(), String>>) -> Result<(), String> {
    let limit = std::time::Duration::from_secs(30);
    let over = tokio::time::timeout(limit, connecting).await;
    over.expect("the connect gave an answer").unwrap()
}

async fn another_call_names_the_device(source: &AdbSource) {
    heard().await;
    source
        .list_for(Some(&format!("android:{A1}")))
        .await
        .unwrap();
}

#[tokio::test]
async fn a_connection_that_comes_to_reach_another_device_during_a_connect_is_not_opened() {
    let (fake, source, _, other, connecting, go) = a_connect_held_over_the_first_of_two().await;
    fake.take_up_again(A2, other);
    another_call_names_the_device(&source).await;
    fake.disconnect(A1);
    drop(go);
    let why = gave(connecting).await.unwrap_err();
    assert_eq!(fake.started(), [A1], "nothing went to {A2}: {why}");
}

#[tokio::test]
async fn the_connect_goes_back_to_the_device_it_began_on_when_its_connection_returns() {
    let (fake, source, one, other, connecting, go) = a_connect_held_over_the_first_of_two().await;
    fake.take_up_again(A2, other);
    another_call_names_the_device(&source).await;
    fake.disconnect(A1);
    drop(go);
    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
    fake.connect(A1, one);
    gave(connecting).await.unwrap();
    assert_eq!(source.over(&format!("android:{A1}")).as_deref(), Some(A1));
    assert!(
        !fake.started().contains(&A2.to_string()),
        "{:?}",
        fake.started()
    );
}

#[tokio::test]
async fn the_name_a_device_goes_by_is_not_opened_once_it_reaches_another_during_a_connect() {
    let (fake, source, _, other, connecting, go) = a_connect_held_over_the_first_of_two().await;
    fake.take_up_again(A1, other);
    another_call_names_the_device(&source).await;
    drop(go);
    let why = gave(connecting).await.unwrap_err();
    assert_eq!(
        fake.started(),
        [A1],
        "one start, before the name changed: {why}"
    );
}

#[tokio::test]
async fn a_device_opened_again_for_the_same_call_is_the_one_it_was() {
    let fake = Fake::new().await;
    let one = fake.android(EMULATOR, "boot-a");
    let other = fake.android(EMULATOR, "boot-b");
    fake.connect(A1, one);
    fake.connect(A2, one);
    let source = fake.source();
    assert_eq!(ids(&source).await, [format!("android:{A1}")]);
    let id = format!("android:{A1}");
    drop(source.connect_on(&id, DisplayMode::Main).await.unwrap());
    fake.take_up_again(A1, other);
    another_call_names_the_device(&source).await;
    let before = fake.started();
    let again = tokio::time::timeout(
        std::time::Duration::from_secs(30),
        source.connect_again(&id, DisplayMode::Main),
    );
    assert!(again.await.expect("an answer").is_err());
    assert_eq!(
        fake.started(),
        before,
        "nothing was started on the other device"
    );
}

#[tokio::test]
async fn a_second_connection_taken_up_again_is_proven_again_while_nothing_asks() {
    let fake = Fake::new().await;
    let one = fake.android(EMULATOR, "boot-a");
    fake.connect(A1, one);
    fake.connect(A2, one);
    let source = Arc::new(fake.source());
    let id = format!("android:{A1}");
    assert_eq!(ids(&*source).await, std::slice::from_ref(&id));
    fake.take_up_again(A2, one);
    heard().await;
    assert_eq!(source.same_as(A1), None);
    assert_eq!(source.also(&id), Vec::<String>::new());
    let tending = {
        let (source, id) = (source.clone(), id.clone());
        tokio::spawn(async move { source.tend(&id).await })
    };
    let proven = async {
        while source.also(&id) != [A2] {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(20), proven)
        .await
        .expect("the connection that came back was proven again");
    tending.abort();
}

#[tokio::test]
async fn an_agent_that_runs_and_never_answers_is_replaced_once_it_has_been_waited_for() {
    let fake = Fake::new().await;
    let one = fake.android(EMULATOR, "boot-a");
    fake.connect(A1, one);
    let source = fake.source();
    let id = format!("android:{A1}");
    drop(source.connect_on(&id, DisplayMode::Main).await.map(|_| ()));
    {
        let mut w = fake.world.lock().unwrap();
        let running = w.kernels[one].agent.clone().expect("an agent was started");
        w.deaf.insert(running);
    }
    let began = std::time::Instant::now();
    let again = source.connect_on(&id, DisplayMode::Main).await;
    again.map(|_| ()).expect("the silent agent was replaced");
    assert!(began.elapsed().as_secs() >= 5, "{:?}", began.elapsed());
    assert_eq!(fake.started(), [A1, A1]);
}

#[tokio::test]
async fn an_agent_is_started_only_on_the_boot_it_is_asked_for() {
    let fake = Fake::new().await;
    let one = fake.android(EMULATOR, "boot-b");
    fake.connect(A1, one);
    let adb = Adb::from_socket_spec(Some(&fake.addr));
    let main = DisplayMode::Main;
    let started = Agent::start_as(&adb, A1, A1, main, None, Some("boot-a")).await;
    let why = started.map(|_| ()).unwrap_err();
    assert!(matches!(why, Error::DeviceGone { .. }), "{why}");
    assert_eq!(fake.started(), Vec::<String>::new());
}

#[tokio::test]
async fn a_witness_seen_just_before_a_connection_was_taken_up_proves_nothing() {
    let fake = Fake::new().await;
    let one = fake.android(EMULATOR, "boot-a");
    let other = fake.android(EMULATOR, "boot-b");
    fake.connect(A1, one);
    fake.connect(A2, one);
    fake.world.lock().unwrap().taken_up_after_witness = Some((A2.into(), other));
    let source = fake.source();
    assert_eq!(
        ids(&source).await,
        [format!("android:{A1}"), format!("android:{A2}")]
    );
}

#[tokio::test]
async fn nothing_is_opened_over_a_connection_whose_shell_ended() {
    let fake = Fake::new().await;
    let one = fake.android(EMULATOR, "boot-a");
    let other = fake.android(EMULATOR, "boot-b");
    fake.connect(A1, one);
    let adb = Adb::from_socket_spec(Some(&fake.addr));
    let tether = Arc::new(adb.tether(A1).await.unwrap());
    let adb = adb.while_tethered(A1, tether.clone());
    fake.take_up_again(A1, other);
    while !tether.lost() {
        heard().await;
    }
    let ran = adb.shell(A1, "true").await.map(|_| ());
    assert!(matches!(ran, Err(Error::DeviceGone { .. })), "{ran:?}");
}

#[tokio::test]
async fn connections_that_come_back_during_a_connect_are_proven_and_one_is_opened() {
    const A3: &str = "127.0.0.1:15623";
    let fake = Fake::new().await;
    let one = fake.android(EMULATOR, "boot-a");
    for name in [A1, A2, A3] {
        fake.connect(name, one);
    }
    let source = Arc::new(fake.source());
    let listed = ids(&*source).await;
    let [id] = &listed[..] else {
        panic!("one device: {listed:?}")
    };
    let (id, back): (String, Vec<_>) = (
        id.clone(),
        [A1, A2, A3]
            .into_iter()
            .filter(|name| !id.ends_with(name))
            .collect(),
    );
    for name in [A1, A2, A3] {
        fake.disconnect(name);
    }
    heard().await;
    let connecting = {
        let source = source.clone();
        tokio::spawn(async move {
            let connected = source.connect_on(&id, DisplayMode::Main).await;
            connected.map(|_| ()).map_err(|e| e.to_string())
        })
    };
    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
    for name in back {
        fake.connect(name, one);
    }
    gave(connecting)
        .await
        .expect("a connection that came back was opened");
}

#[tokio::test]
async fn a_second_connection_whose_shell_stopped_answering_is_not_opened() {
    let fake = Fake::new().await;
    let one = fake.android(EMULATOR, "boot-a");
    fake.connect(A1, one);
    fake.connect(A2, one);
    let source = fake.source();
    let id = format!("android:{A1}");
    assert_eq!(ids(&source).await, std::slice::from_ref(&id));
    fake.world.lock().unwrap().muted.insert(A2.into());
    fake.disconnect(A1);
    heard().await;
    let connected = source.connect_on(&id, DisplayMode::Main).await.map(|_| ());
    connected.unwrap_err();
    assert_eq!(fake.started(), Vec::<String>::new());
}

#[tokio::test]
async fn a_second_drop_during_a_reattach_leaves_the_agent_to_come_back_to() {
    let fake = Fake::new().await;
    let one = fake.android(EMULATOR, "boot-a");
    fake.connect(A1, one);
    fake.connect(A2, one);
    let adb = Adb::from_socket_spec(Some(&fake.addr));
    let start = |way: &'static str| {
        let adb = adb.clone();
        async move { Agent::start_as(&adb, way, A1, DisplayMode::Main, None, None).await }
    };
    let mut first = start(A1).await.unwrap();
    first.farewell.unsaid();
    fake.world.lock().unwrap().cut_on_agent_open = Some(A2.into());
    fake.disconnect(A1);
    drop(first);
    assert!(start(A2).await.is_err());
    fake.connect(A1, one);
    start(A1).await.unwrap();
    assert_eq!(fake.started(), [A1], "one agent, started once");
}

async fn quickly(source: &AdbSource, named: &str) -> Vec<String> {
    let listed = tokio::time::timeout(
        std::time::Duration::from_millis(700),
        source.list_for(Some(named)),
    );
    let listed = listed.await.expect("the silent device was waited for");
    listed.unwrap().into_iter().map(|l| l.id).collect()
}

#[tokio::test]
async fn a_silent_unrelated_device_never_delays_a_named_call() {
    let fake = Fake::new().await;
    let one = fake.android(EMULATOR, "boot-a");
    let other = fake.android(EMULATOR, "boot-b");
    fake.connect("emulator-5558", one);
    fake.connect("127.0.0.1:5571", other);
    fake.silence("127.0.0.1:5571");
    let source = fake.source();
    assert!(
        quickly(&source, "emulator-5558")
            .await
            .contains(&"android:emulator-5558".to_string())
    );

    fake.connect("127.0.0.1:5559", one);
    heard().await;
    source.list_for(Some("127.0.0.1:5559")).await.unwrap();
    assert_eq!(
        source.same_as("127.0.0.1:5559").as_deref(),
        Some("android:emulator-5558")
    );
    fake.connect("emulator-5570", other);
    fake.silence("emulator-5570");
    fake.connect("127.0.0.1:5571", other);
    heard().await;
    quickly(&source, "emulator-5558").await;
}

#[tokio::test]
async fn an_agent_stream_closed_by_a_dying_connection_is_waited_for_like_a_drop() {
    let fake = Fake::new().await;
    let one = fake.android(EMULATOR, "boot-a");
    fake.connect(A1, one);
    let adb = Adb::from_socket_spec(Some(&fake.addr));
    let start = || Agent::start_as(&adb, A1, A1, DisplayMode::Main, None, None);
    let mut first = start().await.unwrap();
    first.farewell.unsaid();
    drop(first);
    fake.world.lock().unwrap().dies_on_agent_open = Some(A1.into());
    let died = start().await.map(|_| ()).unwrap_err();
    assert!(matches!(died, Error::DeviceGone { .. }), "{died:?}");
    assert_eq!(fake.started().len(), 1);
}

fn field(value: &str) -> RawTree {
    RawTree::from_android_json(
        &r#"{"windows":[{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}],"nodes":[
        {"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"},
        {"p":0,"w":1,"cls":"android.widget.EditText","text":"VALUE","desc":"Field","b":[0,100,360,160],"f":"vVeEF","a":["tap","set_text"]}]}"#
            .replace("VALUE", value),
        Scale { density: 1.0 },
    )
    .unwrap()
}

fn type_hello() -> Value {
    json!({"action": {"kind": "type", "text": "hello", "into": {"text": "Field"}}})
}

pub(crate) fn dropped() -> Error {
    Error::DeviceGone { id: PHONE.into() }
}

impl TwoWays {
    fn new() -> Arc<TwoWays> {
        TwoWays::showing([button("One"), button("One")])
    }

    pub(crate) fn showing(trees: [RawTree; 2]) -> Arc<TwoWays> {
        Arc::new(TwoWays {
            ways: Mutex::new(Ways {
                up: [true, true],
                ..Ways::default()
            }),
            fakes: trees.map(|tree| Arc::new(FakeDevice::new(vec![tree]))),
        })
    }

    pub(crate) fn lose(&self, way: usize) {
        self.ways.lock().unwrap().up[way] = false;
    }

    fn opened(&self) -> Vec<usize> {
        self.ways.lock().unwrap().opened.clone()
    }

    pub(crate) fn touches(&self, way: usize) -> usize {
        self.fakes[way]
            .calls()
            .iter()
            .filter(|c| matches!(c, Call::Gesture(_)))
            .count()
    }
}

#[async_trait]
impl DeviceSource for TwoWays {
    async fn list(&self) -> Result<Vec<Listed>, Error> {
        let up = self.ways.lock().unwrap().up;
        Ok(up
            .contains(&true)
            .then(|| Listed {
                id: PHONE.into(),
                model: "Phone".into(),
                os: Some("Android".into()),
                tier: "fake".into(),
                capabilities: self.fakes[0].info().capabilities,
            })
            .into_iter()
            .collect())
    }

    async fn connect(&self, _id: &str) -> Result<Arc<dyn Device>, Error> {
        let mut ways = self.ways.lock().unwrap();
        let held = ways.over.unwrap_or(0);
        let way = [held, 1 - held]
            .into_iter()
            .find(|w| ways.up[*w])
            .ok_or_else(dropped)?;
        ways.over = Some(way);
        ways.opened.push(way);
        Ok(self.fakes[way].clone())
    }

    async fn connect_again(
        &self,
        id: &str,
        _display: DisplayMode,
    ) -> Result<Arc<dyn Device>, Error> {
        if self.ways.lock().unwrap().another {
            return Err(dropped());
        }
        self.connect(id).await
    }

    async fn tend(&self, _id: &str) {
        self.ways.lock().unwrap().tending += 1;
        let _tending = Tending(&self.ways);
        std::future::pending().await
    }

    fn over(&self, _id: &str) -> Option<String> {
        self.ways.lock().unwrap().over.map(|w| NAMES[w].to_string())
    }

    async fn can_move(&self, _id: &str) -> bool {
        let ways = self.ways.lock().unwrap();
        ways.over.is_some_and(|held| ways.up[1 - held])
    }

    async fn stalled(&self, _id: &str) {
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
            let mut ways = self.ways.lock().unwrap();
            if ways.quiet && ways.over == Some(0) {
                ways.up[0] = false;
                return;
            }
        }
    }

    async fn is_gone(&self, _id: &str) -> bool {
        let ways = self.ways.lock().unwrap();
        ways.over.is_some_and(|held| !ways.up[held])
    }
}

pub(crate) fn daemon(source: Arc<TwoWays>) -> (Arc<Daemon>, tempfile::TempDir) {
    let home = tempfile::tempdir().unwrap();
    let config = Config {
        home: home.path().to_path_buf(),
    };
    (Daemon::new(source, config), home)
}

async fn ok(d: &Daemon, method: &str, params: Value) -> Value {
    d.call("s", method, params)
        .await
        .unwrap_or_else(|e| panic!("{method} failed: {e:?}"))
}

fn tap_one() -> Value {
    json!({"action": {"kind": "tap", "target": {"ref": "@e1"}}})
}

const MOVED: &str = "moved from cable to wifi";

#[tokio::test(start_paused = true)]
async fn a_read_whose_connection_goes_is_run_over_the_other_and_says_it_moved() {
    let source = TwoWays::new();
    let (d, _home) = daemon(source.clone());
    ok(&d, "snapshot", json!({})).await;
    source.lose(0);
    source.fakes[0].fail_trees(vec![dropped()]);
    let r = ok(&d, "snapshot", json!({})).await;
    assert_eq!(r["moved"], MOVED, "{r}");
    assert_eq!(source.opened(), [0, 1]);
    let again = ok(&d, "snapshot", json!({})).await;
    assert!(again.get("moved").is_none(), "{again}");
}

#[tokio::test(start_paused = true)]
async fn a_tap_that_had_sent_nothing_is_tapped_over_the_other_with_the_ref_it_had() {
    let source = TwoWays::new();
    let (d, _home) = daemon(source.clone());
    ok(&d, "snapshot", json!({})).await;
    source.lose(0);
    source.fakes[0].fail_trees(vec![dropped()]);
    let r = ok(&d, "act", tap_one()).await;
    assert!(r["summary"].as_str().unwrap().ends_with(MOVED), "{r}");
    assert_eq!((source.touches(0), source.touches(1)), (0, 1));
    let e = d.call("another", "snapshot", json!({})).await.unwrap_err();
    assert_eq!(e.data["code_name"], "device_busy", "{e:?}");
}

#[tokio::test(start_paused = true)]
async fn a_tap_that_was_sent_is_not_sent_again_and_the_error_says_where_the_device_went() {
    let source = TwoWays::new();
    let (d, _home) = daemon(source.clone());
    ok(&d, "snapshot", json!({})).await;
    source.lose(0);
    source.fakes[0].fail_gestures(vec![dropped()]);
    let e = d.call("s", "act", tap_one()).await.unwrap_err();
    assert_eq!(e.data["code_name"], "interrupted", "{e:?}");
    assert!(
        e.message.contains(MOVED) && e.message.contains("may or may not have landed"),
        "{}",
        e.message
    );
    assert_eq!((source.touches(0), source.touches(1)), (1, 0));
    ok(&d, "act", tap_one()).await;
    assert_eq!((source.touches(0), source.touches(1)), (1, 1));
}

#[tokio::test(start_paused = true)]
async fn a_tap_whose_connection_blinked_says_it_may_have_landed() {
    let source = TwoWays::new();
    let (d, _home) = daemon(source.clone());
    ok(&d, "snapshot", json!({})).await;
    source.fakes[0].fail_gestures(vec![dropped()]);
    let e = d.call("s", "act", tap_one()).await.unwrap_err();
    assert!(
        e.message.contains("opened again") && e.message.contains("may or may not have landed"),
        "{}",
        e.message
    );
    assert_eq!((source.touches(0), source.touches(1)), (1, 0));
}

#[tokio::test(start_paused = true)]
async fn a_type_whose_text_landed_before_the_connection_went_is_read_back_over_the_other() {
    let source = TwoWays::showing([field(""), field("hello")]);
    let (d, _home) = daemon(source.clone());
    ok(&d, "snapshot", json!({})).await;
    source.lose(0);
    source.fakes[0].drop_after_text(vec![dropped()]);
    let r = ok(&d, "act", type_hello()).await;
    let summary = r["summary"].as_str().unwrap();
    assert!(
        summary.contains("the field already held the text") && summary.ends_with(MOVED),
        "{r}"
    );
    assert!(
        !source.fakes[1]
            .calls()
            .iter()
            .any(|c| matches!(c, Call::Text(_))),
        "{:?}",
        source.fakes[1].calls()
    );
}

#[tokio::test(start_paused = true)]
async fn a_type_that_cannot_be_told_after_a_move_keeps_the_connection_it_read_the_field_over() {
    let source = TwoWays::showing([field(""), field("something else")]);
    let (d, _home) = daemon(source.clone());
    ok(&d, "snapshot", json!({})).await;
    source.lose(0);
    source.fakes[0].drop_after_text(vec![dropped()]);
    let e = d.call("s", "act", type_hello()).await.unwrap_err();
    assert_eq!(e.data["code_name"], "interrupted", "{e:?}");
    assert!(e.message.contains(MOVED), "{}", e.message);
    assert_eq!(source.opened(), [0, 1]);
}

#[tokio::test(start_paused = true)]
async fn a_wait_whose_connection_goes_while_nothing_moves_moves_at_once() {
    let source = TwoWays::showing([button("One"), button("Two")]);
    let (d, _home) = daemon(source.clone());
    ok(&d, "snapshot", json!({})).await;
    let began = tokio::time::Instant::now();
    let waiting = {
        let d = d.clone();
        let wait = json!({"condition": {"appears": {"text": "Two"}}, "timeout_ms": 30000});
        tokio::spawn(async move { ok(&d, "wait", wait).await })
    };
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    source.lose(0);
    source.fakes[0].fail_trees(vec![dropped()]);
    source.fakes[0].emit(DeviceEvent::Gone);
    let r = waiting.await.unwrap();
    assert_eq!(r["moved"], MOVED, "{r}");
    assert!(began.elapsed().as_secs() < 5, "{:?}", began.elapsed());
}

/// Waits for a text that never comes, loses the connection in use 6 s in, and gives the wait's error and length.
async fn a_wait_of_ten_seconds_cut_at_six(source: Arc<TwoWays>) -> (RpcError, u64) {
    let (d, _home) = daemon(source.clone());
    ok(&d, "snapshot", json!({})).await;
    let began = tokio::time::Instant::now();
    let waiting = {
        let d = d.clone();
        let wait = json!({"condition": {"appears": {"text": "Two"}}, "timeout_ms": 10000});
        tokio::spawn(async move { d.call("s", "wait", wait).await })
    };
    tokio::time::sleep(std::time::Duration::from_secs(6)).await;
    let other_there = source.ways.lock().unwrap().up[1];
    if other_there {
        source.lose(0);
    }
    source.fakes[0].fail_trees(vec![dropped()]);
    source.fakes[0].emit(DeviceEvent::Gone);
    let e = waiting.await.unwrap().unwrap_err();
    (e, began.elapsed().as_secs())
}

#[tokio::test(start_paused = true)]
async fn a_wait_run_again_over_the_other_connection_ends_when_it_was_asked_to() {
    let (e, secs) = a_wait_of_ten_seconds_cut_at_six(TwoWays::new()).await;
    assert!(e.message.starts_with("timed out after 10"), "{e:?}");
    assert!((10..12).contains(&secs), "{secs} s");
}

#[tokio::test(start_paused = true)]
async fn a_wait_run_again_after_a_drop_ends_when_it_was_asked_to() {
    let source = TwoWays::new();
    source.lose(1);
    let (e, secs) = a_wait_of_ten_seconds_cut_at_six(source).await;
    assert!(e.message.starts_with("timed out after 10"), "{e:?}");
    assert!((10..12).contains(&secs), "{secs} s");
}

#[tokio::test(start_paused = true)]
async fn a_call_over_a_connection_that_stops_answering_is_carried_over_the_other() {
    let source = TwoWays::new();
    let (d, _home) = daemon(source.clone());
    ok(&d, "snapshot", json!({})).await;
    source.ways.lock().unwrap().quiet = true;
    source.fakes[0].stall_trees(std::time::Duration::from_secs(3600));
    let began = tokio::time::Instant::now();
    let r = ok(&d, "snapshot", json!({})).await;
    assert_eq!(r["moved"], MOVED, "{r}");
    assert!(began.elapsed().as_secs() < 10, "{:?}", began.elapsed());
}

#[tokio::test(start_paused = true)]
async fn a_held_device_is_opened_again_as_soon_as_its_connection_goes() {
    let source = TwoWays::new();
    let (d, _home) = daemon(source.clone());
    ok(&d, "snapshot", json!({})).await;
    source.lose(0);
    source.fakes[0].emit(DeviceEvent::Gone);
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    assert_eq!(source.opened(), [0, 1]);
    let r = ok(&d, "act", tap_one()).await;
    assert!(r["summary"].as_str().unwrap().ends_with(MOVED), "{r}");
    assert_eq!((source.touches(0), source.touches(1)), (0, 1));
}

fn answered(held: &RpcError) -> Value {
    let shown = |field: &str| held.data[field].clone();
    json!({"action": {"kind": "tap", "target": {"ref": "@e1"}}, "approval": "once",
        "approved": {"label": shown("label"), "app": shown("app"), "details": shown("details")}})
}

async fn asked_to_pay_then_dropped(agents: [&str; 2]) -> (Arc<TwoWays>, Result<Value, RpcError>) {
    let source = TwoWays::showing([button("Pay $12"), button("Pay $12")]);
    for (fake, agent) in source.fakes.iter().zip(agents) {
        fake.set_agent(agent);
    }
    let (d, home) = daemon(source.clone());
    ok(&d, "snapshot", json!({})).await;
    let held = d.call("s", "act", tap_one()).await.unwrap_err();
    source.lose(0);
    source.fakes[0].emit(DeviceEvent::Gone);
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    let allowed = d.call("s", "act", answered(&held)).await;
    drop(home);
    (source, allowed)
}

#[tokio::test(start_paused = true)]
async fn an_answer_given_for_one_agent_is_not_acted_on_by_another() {
    let (source, allowed) = asked_to_pay_then_dropped(["first", "second"]).await;
    let refused = allowed.unwrap_err();
    assert!(
        refused.message.contains("its agent replaced"),
        "{refused:?}"
    );
    assert_eq!((source.touches(0), source.touches(1)), (0, 0));
}

#[tokio::test(start_paused = true)]
async fn an_answer_holds_when_the_same_agent_is_reached_over_another_connection() {
    let (source, allowed) = asked_to_pay_then_dropped(["first", "first"]).await;
    allowed.unwrap();
    assert_eq!((source.touches(0), source.touches(1)), (0, 1));
}

#[tokio::test(start_paused = true)]
async fn an_agent_replaced_over_the_same_connection_is_said() {
    let source = TwoWays::new();
    source.fakes[0].set_agent("first");
    let (d, _home) = daemon(source.clone());
    ok(&d, "snapshot", json!({})).await;
    source.fakes[0].set_agent("second");
    source.fakes[0].emit(DeviceEvent::Gone);
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    let r = ok(&d, "snapshot", json!({})).await;
    assert_eq!(r["moved"], "the agent on cable was replaced", "{r}");
    ok(&d, "release", json!({})).await;
    source.fakes[0].set_agent("third");
    let r = ok(&d, "snapshot", json!({})).await;
    assert_eq!(r["moved"], Value::Null, "{r}");
}

#[tokio::test(start_paused = true)]
async fn a_push_over_a_connection_that_stops_answering_fails_at_once_and_says_what_to_look_at() {
    let source = TwoWays::new();
    let (d, _home) = daemon(source.clone());
    ok(&d, "snapshot", json!({})).await;
    let folder = tempfile::tempdir().unwrap();
    std::fs::write(folder.path().join("a.txt"), "a").unwrap();
    source.ways.lock().unwrap().quiet = true;
    source.fakes[0].stall_files(std::time::Duration::from_secs(3600));
    let began = tokio::time::Instant::now();
    let push = json!({"push": "a.txt", "folder": folder.path(), "approval": "autonomous"});
    let cut = d.call("s", "files", push).await.unwrap_err();
    assert!(began.elapsed().as_secs() < 10, "{:?}", began.elapsed());
    assert!(cut.message.contains(MOVED), "{cut:?}");
    assert!(cut.message.contains("`files list` before"), "{cut:?}");
}

#[tokio::test(start_paused = true)]
async fn a_call_is_not_carried_to_what_is_not_shown_to_be_the_running_device_it_was_on() {
    let source = TwoWays::new();
    let (d, _home) = daemon(source.clone());
    ok(&d, "snapshot", json!({})).await;
    source.ways.lock().unwrap().another = true;
    source.lose(0);
    source.fakes[0].fail_trees(vec![dropped()]);
    d.call("s", "act", tap_one()).await.unwrap_err();
    assert_eq!((source.touches(0), source.touches(1)), (0, 0));
}

#[tokio::test(start_paused = true)]
async fn a_device_is_tended_while_it_is_held() {
    let source = TwoWays::new();
    let (d, _home) = daemon(source.clone());
    let tending = || source.ways.lock().unwrap().tending;
    ok(&d, "snapshot", json!({})).await;
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    assert_eq!(tending(), 1);
    ok(&d, "release", json!({})).await;
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    assert_eq!(tending(), 0);
}

#[tokio::test(start_paused = true)]
async fn a_pull_over_a_connection_that_stops_answering_is_run_again_over_the_other() {
    let source = TwoWays::new();
    source.fakes[1].with_file("/sdcard/Download/a.txt", b"a");
    let (d, _home) = daemon(source.clone());
    ok(&d, "snapshot", json!({})).await;
    let folder = tempfile::tempdir().unwrap();
    source.ways.lock().unwrap().quiet = true;
    source.fakes[0].stall_files(std::time::Duration::from_secs(3600));
    let pull = json!({"pull": "Download/a.txt", "folder": folder.path(), "approval": "autonomous"});
    let began = tokio::time::Instant::now();
    let r = ok(&d, "files", pull).await;
    assert!(began.elapsed().as_secs() < 10, "{:?}", began.elapsed());
    assert_eq!(r["moved"], MOVED, "{r}");
    assert_eq!(std::fs::read(folder.path().join("a.txt")).unwrap(), b"a");
}

#[tokio::test(start_paused = true)]
async fn a_push_cut_on_the_only_connection_says_what_to_look_at() {
    let source = TwoWays::new();
    source.lose(1);
    let (d, _home) = daemon(source.clone());
    ok(&d, "snapshot", json!({})).await;
    let folder = tempfile::tempdir().unwrap();
    std::fs::write(folder.path().join("a.txt"), "a").unwrap();
    source.ways.lock().unwrap().quiet = true;
    source.fakes[0].stall_files(std::time::Duration::from_secs(3600));
    let push = json!({"push": "a.txt", "folder": folder.path(), "approval": "autonomous"});
    let cut = d.call("s", "files", push).await.unwrap_err();
    assert_eq!(cut.data["code_name"], "interrupted", "{cut:?}");
    assert!(cut.message.contains("`files list` before"), "{cut:?}");
    let hint = cut.data["hint"].as_str().unwrap();
    assert!(!hint.contains("run the call again"), "{hint}");
}

/// A batch of a tap and a wait for what never comes, whose connection goes during the wait.
async fn batch_cut_in_its_second_step(other: bool) -> String {
    let source = TwoWays::new();
    let (d, _home) = daemon(source.clone());
    ok(&d, "snapshot", json!({})).await;
    if !other {
        source.lose(1);
    }
    let batch = json!({"steps": [
        {"kind": "tap", "target": {"ref": "@e1"}},
        {"kind": "wait", "condition": {"appears": {"text": "Never"}}, "timeout_ms": 30000},
    ]});
    let running = {
        let d = d.clone();
        tokio::spawn(async move { d.call("s", "batch", batch).await })
    };
    tokio::time::sleep(std::time::Duration::from_secs(3)).await;
    source.lose(0);
    source.fakes[0].fail_trees(vec![dropped(); 8]);
    source.fakes[0].emit(DeviceEvent::Gone);
    running.await.unwrap().unwrap_err().message
}

#[tokio::test(start_paused = true)]
async fn a_cut_batch_does_not_repeat_a_secret_its_steps_typed() {
    const SECRET: &str = "Zq9mW4zR8nB3c";
    let source = TwoWays::showing([field(SECRET), field(SECRET)]);
    let (d, _home) = daemon(source.clone());
    ok(&d, "snapshot", json!({})).await;
    source.lose(1);
    let batch = json!({"steps": [
        {"kind": "type", "text": SECRET, "secret": true, "into": {"text": "Field"}},
        {"kind": "wait", "condition": {"appears": {"text": "Never"}}, "timeout_ms": 30000},
    ]});
    let running = {
        let d = d.clone();
        tokio::spawn(async move { d.call("s", "batch", batch).await })
    };
    tokio::time::sleep(std::time::Duration::from_secs(8)).await;
    source.lose(0);
    source.fakes[0].fail_trees(vec![dropped(); 8]);
    source.fakes[0].emit(DeviceEvent::Gone);
    let cut = running.await.unwrap().unwrap_err();
    let said = format!(
        "{} {}",
        cut.message,
        serde_json::to_string(&cut.data).unwrap()
    );
    assert!(
        said.contains("step 2 (wait)") && said.contains("ran: 1."),
        "{said}"
    );
    assert!(!said.contains(SECRET), "{said}");
}

#[tokio::test(start_paused = true)]
async fn a_batch_whose_connection_goes_says_which_steps_ran() {
    for other in [true, false] {
        let said = batch_cut_in_its_second_step(other).await;
        for part in [
            "step 2 (wait)",
            "1. tapped @e1 \"One\"",
            "`snapshot` before",
        ] {
            assert!(said.contains(part), "{part}: {said}");
        }
        assert_eq!(said.contains(MOVED), other, "{said}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_released_device_is_not_opened_again_when_its_connection_goes() {
    let source = TwoWays::new();
    let (d, _home) = daemon(source.clone());
    ok(&d, "snapshot", json!({})).await;
    ok(&d, "release", json!({})).await;
    source.lose(0);
    source.fakes[0].emit(DeviceEvent::Gone);
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    assert_eq!(source.opened(), [0]);
}

#[tokio::test]
async fn a_connect_gives_up_a_connection_that_stopped_answering_for_one_that_answers() {
    let fake = Fake::new().await;
    let one = fake.android(EMULATOR, "boot-a");
    fake.connect("emulator-5558", one);
    fake.connect("127.0.0.1:5559", one);
    let source = fake.source();
    assert_eq!(ids(&source).await, ["android:emulator-5558"]);
    fake.silence("emulator-5558");
    let before = fake.asked("127.0.0.1:5559").len();
    let tried = tokio::time::timeout(
        std::time::Duration::from_secs(60),
        source.connect_on("android:emulator-5558", DisplayMode::Main),
    );
    let began = tokio::time::Instant::now();
    let other_tried = async {
        while !fake.asked("127.0.0.1:5559")[before..]
            .iter()
            .any(|c| c.contains("app_process"))
        {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        began.elapsed()
    };
    let took = tokio::select! {
        took = other_tried => took,
        _ = tried => panic!("the connect never tried the connection that answers"),
    };
    assert!(took.as_secs() < 8, "{took:?}");
}
