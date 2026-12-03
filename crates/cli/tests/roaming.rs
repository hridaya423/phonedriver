#![cfg(feature = "android")]

use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use phonedriver::daemon::android::AdbSource;
use phonedriver::daemon::policy::{Gated, Policy};
use phonedriver::daemon::rpc::RpcError;
use phonedriver::daemon::{Config, Daemon, DeviceSource, Listed};
use phonedriver_android::adb::Adb;
use phonedriver_core::device::{Device, DeviceEvent, DisplayMode};
use phonedriver_core::error::Error;
use phonedriver_core::geometry::Scale;
use phonedriver_core::raw::RawTree;
use phonedriver_core::testing::{Call, FakeDevice};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;

#[derive(Default)]
struct Kernel {
    serial: String,
    boot: String,
    running: HashSet<String>,
}

#[derive(Default)]
struct World {
    kernels: Vec<Kernel>,
    connections: BTreeMap<String, (usize, u32)>,
    asked: Vec<(String, String)>,
    silent: HashSet<String>,
    next_transport: u32,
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
        });
        w.kernels.len() - 1
    }

    fn connect(&self, name: &str, kernel: usize) {
        {
            let mut w = self.world.lock().unwrap();
            w.next_transport += 1;
            let id = w.next_transport;
            w.connections.insert(name.into(), (kernel, id));
        }
        self.changed.send_modify(|n| *n += 1);
    }

    /// Shells on `name` are taken and never answered, as over a connection that stalled without closing.
    fn silence(&self, name: &str) {
        self.world.lock().unwrap().silent.insert(name.into());
    }

    fn disconnect(&self, name: &str) {
        self.world.lock().unwrap().connections.remove(name);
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
            let Some(command) = req.strip_prefix("shell,v2,raw:") else {
                return;
            };
            s.write_all(b"OKAY").await.unwrap();
            self.shell(s, &target, command).await;
            return;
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

async fn packet(s: &mut TcpStream, id: u8, data: &[u8]) {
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
