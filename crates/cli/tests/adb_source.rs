#![cfg(feature = "android")]

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use phonedriver::daemon::DeviceSource;
use phonedriver::daemon::android::AdbSource;
use phonedriver::daemon::policy::{Gated, Policy};
use phonedriver_android::adb::Adb;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

async fn send_packet(s: &mut TcpStream, id: u8, data: &[u8]) {
    let mut m = vec![id];
    m.extend_from_slice(&(data.len() as u32).to_le_bytes());
    m.extend_from_slice(data);
    s.write_all(&m).await.unwrap();
}

/// The one device here that accepts a shell command and never answers it, as an emulator that is going away does.
const SILENT: &str = "emulator-5566";

const ONE_SILENT: &str = "emulator-5554          device product:sdk model:sdk_gphone64 device:emu64xa transport_id:5\nemulator-5566          device product:sdk model:sdk_gphone64 device:emu64xa transport_id:6\n";

/// When the server first saw a `host:transport:` request, which is the first thing a connect sends to a device.
type FirstTransport = Arc<Mutex<Option<Instant>>>;

/// Answers `getprop ro.serialno` with a serial for an emulator, and with nothing and exit code 1 for any other device.
/// Each request is answered `latency` after it arrives, which is one round trip of a server that is not on this
/// computer: a part of a connect that is measured in them is measured in these.
async fn serve_devices(
    mut s: TcpStream,
    requests: Arc<Mutex<Vec<String>>>,
    first: FirstTransport,
    latency: Duration,
    devices: &str,
) {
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
        requests.lock().unwrap().push(req.clone());
        if req.starts_with("host:transport:") {
            first.lock().unwrap().get_or_insert_with(Instant::now);
        }
        if !latency.is_zero() {
            tokio::time::sleep(latency).await;
        }
        match req.as_str() {
            "host:devices-l" => s
                .write_all(format!("OKAY{:04x}{devices}", devices.len()).as_bytes())
                .await
                .unwrap(),
            "host:track-devices-l" => {
                s.write_all(b"OKAY").await.unwrap();
                s.write_all(format!("{:04x}{devices}", devices.len()).as_bytes())
                    .await
                    .unwrap();
                let _ = s.read_u8().await;
                return;
            }
            r if r.starts_with("host:transport:") => {
                target = r.trim_start_matches("host:transport:").to_string();
                s.write_all(b"OKAY").await.unwrap();
            }
            r if target == SILENT && r.starts_with("shell") => {
                s.write_all(b"OKAY").await.unwrap();
                let _ = s.read_u8().await;
                return;
            }
            "shell,v2,raw:getprop ro.boot.qemu.avd_name" => {
                s.write_all(b"OKAY").await.unwrap();
                send_packet(&mut s, 1, b"Other\n").await;
                send_packet(&mut s, 3, &[0]).await;
                return;
            }
            "shell,v2,raw:getprop ro.serialno" => {
                s.write_all(b"OKAY").await.unwrap();
                if target.starts_with("emulator-") {
                    send_packet(&mut s, 1, b"EMULATOR37X2X13X0\n").await;
                    send_packet(&mut s, 3, &[0]).await;
                } else {
                    send_packet(&mut s, 3, &[1]).await;
                }
                return;
            }
            _ => return,
        }
    }
}

#[tokio::test]
async fn an_empty_serial_answer_is_a_failed_read_that_a_deny_list_hides_and_that_is_asked_again() {
    const WIFI: &str =
        "192.168.1.20:5555      device product:p model:Phone device:d transport_id:9\n";
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let log = requests.clone();
    tokio::spawn(async move {
        loop {
            let (s, _) = listener.accept().await.unwrap();
            tokio::spawn(serve_devices(
                s,
                log.clone(),
                Arc::default(),
                Duration::ZERO,
                WIFI,
            ));
        }
    });
    let source = Arc::new(AdbSource::new(Adb::from_socket_spec(Some(&addr))));
    let read = source.hardware_serial("android:192.168.1.20:5555").await;
    assert!(read.is_err(), "an empty answer with exit 1: {read:?}");
    let gated = Gated::new(source.clone(), Policy::new("", "R5CT123", None));
    let listed = gated.list().await.unwrap();
    assert!(
        listed.is_empty(),
        "{:?}",
        listed.iter().map(|l| &l.id).collect::<Vec<_>>()
    );
    let asked = requests
        .lock()
        .unwrap()
        .iter()
        .filter(|r| *r == "shell,v2,raw:getprop ro.serialno")
        .count();
    assert_eq!(asked, 2, "a failed read is not kept");
}

#[tokio::test]
async fn listing_through_a_deny_list_never_asks_a_device_it_names_by_id() {
    const BOTH: &str = "emulator-5554          device product:sdk model:sdk_gphone64 device:emu64xa transport_id:5\nR5CTDENIED             device product:p model:Phone device:d transport_id:6\n";
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let log = requests.clone();
    tokio::spawn(async move {
        loop {
            let (s, _) = listener.accept().await.unwrap();
            tokio::spawn(serve_devices(
                s,
                log.clone(),
                Arc::default(),
                Duration::ZERO,
                BOTH,
            ));
        }
    });
    let source = Arc::new(AdbSource::new(Adb::from_socket_spec(Some(&addr))));
    let gated = Gated::new(source, Policy::new("", "android:R5CTDENIED", None));
    let listed: Vec<String> = gated
        .list()
        .await
        .unwrap()
        .into_iter()
        .map(|l| l.id)
        .collect();
    assert_eq!(listed, ["android:emulator-5554"]);
    let seen = requests.lock().unwrap().clone();
    assert!(!seen.iter().any(|r| r.contains("R5CTDENIED")), "{seen:?}");
}

async fn silent_server() -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let log = requests.clone();
    tokio::spawn(async move {
        loop {
            let (s, _) = listener.accept().await.unwrap();
            tokio::spawn(serve_devices(
                s,
                log.clone(),
                Arc::default(),
                Duration::ZERO,
                ONE_SILENT,
            ));
        }
    });
    (addr, requests)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_command_naming_no_such_device_ends_while_another_device_answers_nothing() {
    let (addr, _) = silent_server().await;
    let (out, took, stopped) = tokio::task::spawn_blocking(move || {
        let home = tempfile::tempdir().unwrap();
        let socket = crate::dx::test_socket(home.path(), "s.sock");
        let command = |args: &[&str]| {
            let mut c = assert_cmd::Command::cargo_bin("phonedriver").unwrap();
            c.env("PHONEDRIVER_HOME", home.path())
                .env("PHONEDRIVER_SOCKET", &socket)
                .env("ADB_SERVER_SOCKET", format!("tcp:{addr}"))
                .env("USBMUXD_SOCKET_ADDRESS", "127.0.0.1:1")
                .env_remove("PHONEDRIVER_DEVICE")
                .args(args)
                .timeout(Duration::from_secs(40));
            c.output().unwrap()
        };
        let began = Instant::now();
        let out = command(&["scroll", "down", "--in", "@e1", "--device", "nope"]);
        let took = began.elapsed();
        (out, took, command(&["daemon", "stop"]))
    })
    .await
    .unwrap();
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(took < Duration::from_secs(30), "{took:?}: {said}");
    assert_eq!(out.status.code(), Some(4), "{said}");
    assert!(
        said.contains("nope") && said.contains("android:emulator-5566"),
        "{said}"
    );
    assert!(stopped.status.success(), "{stopped:?}");
}

/// One request to the server below is answered this long after it arrives, as one to a server off this computer is.
const LATENCY: Duration = Duration::from_millis(1000);

/// The first use of an emulator: nothing is known about it, adb lists it, and the agent is already on it. The connect
/// reaches the device before a round trip it does not need, and reaches it over the connection it was named by.
#[tokio::test(flavor = "multi_thread")]
async fn a_first_connect_reaches_the_device_without_a_listing_of_the_server_first() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let first: FirstTransport = Arc::default();
    let seen = first.clone();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let log = requests.clone();
    tokio::spawn(async move {
        loop {
            let (s, _) = listener.accept().await.unwrap();
            tokio::spawn(serve_devices(
                s,
                log.clone(),
                seen.clone(),
                LATENCY,
                ONE_SILENT,
            ));
        }
    });
    let source = AdbSource::new(Adb::from_socket_spec(Some(&addr)));
    let began = Instant::now();
    let _ = tokio::time::timeout(
        Duration::from_millis(2500),
        source.connect("android:emulator-5554"),
    )
    .await;
    let reached = first
        .lock()
        .unwrap()
        .expect("a connect to a device adb lists reaches it");
    let waited = reached.duration_since(began);
    assert!(
        waited < LATENCY / 2,
        "the connect waited {waited:?} before it reached the device, which is a listing that cannot change which \
         connection it opens"
    );
    let sent = requests.lock().unwrap().clone();
    let named = sent.iter().find(|r| r.starts_with("host:transport:"));
    assert_eq!(
        named.map(String::as_str),
        Some("host:transport:emulator-5554"),
        "a device no connection of which is proven is opened over the name the caller gave"
    );
}
