#![cfg(feature = "android")]

use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, Mutex};

use phonedriver::daemon::DeviceSource;
use phonedriver::daemon::android::AdbSource;
use phonedriver::daemon::policy::{Gated, Policy};
use phonedriver_android::adb::Adb;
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
        let kernel = {
            let mut w = self.world.lock().unwrap();
            w.asked.push((name.to_string(), command.to_string()));
            w.connections[name].0
        };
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
