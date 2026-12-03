#![cfg(feature = "android")]

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use phonedriver::daemon::DeviceSource;
use phonedriver::daemon::android::AdbSource;
use phonedriver::daemon::policy::{Gated, Policy};
use phonedriver_android::adb::Adb;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const DEVICES: &str =
    "emulator-5554          device product:sdk model:sdk_gphone64 device:emu64xa transport_id:5\n";

async fn serve(s: TcpStream, requests: Arc<Mutex<Vec<String>>>) {
    serve_devices(s, requests, DEVICES).await
}

async fn send_packet(s: &mut TcpStream, id: u8, data: &[u8]) {
    let mut m = vec![id];
    m.extend_from_slice(&(data.len() as u32).to_le_bytes());
    m.extend_from_slice(data);
    s.write_all(&m).await.unwrap();
}

/// The one device here that accepts a shell command and never answers it, as an emulator that is going away does.
const SILENT: &str = "emulator-5566";

const ONE_SILENT: &str = "emulator-5554          device product:sdk model:sdk_gphone64 device:emu64xa transport_id:5\nemulator-5566          device product:sdk model:sdk_gphone64 device:emu64xa transport_id:6\n";

/// Answers `getprop ro.serialno` with a serial for an emulator, and with nothing and exit code 1 for any other device.
async fn serve_devices(mut s: TcpStream, requests: Arc<Mutex<Vec<String>>>, devices: &str) {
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
async fn once_tracking_listing_devices_does_not_ask_the_adb_server_again() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let log = requests.clone();
    tokio::spawn(async move {
        loop {
            let (s, _) = listener.accept().await.unwrap();
            tokio::spawn(serve(s, log.clone()));
        }
    });
    let source = AdbSource::new(Adb::from_socket_spec(Some(&addr)));
    assert_eq!(source.list().await.unwrap().len(), 1);
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let before = requests.lock().unwrap().len();
    for _ in 0..5 {
        let listed = source.list().await.unwrap();
        assert_eq!(listed[0].id, "android:emulator-5554");
    }
    let seen = requests.lock().unwrap().clone();
    assert_eq!(seen.len(), before, "{seen:?}");
    assert_eq!(
        seen.iter().filter(|r| *r == "host:track-devices-l").count(),
        1,
        "{seen:?}"
    );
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
            tokio::spawn(serve_devices(s, log.clone(), WIFI));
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
            tokio::spawn(serve_devices(s, log.clone(), BOTH));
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

/// A read that failed (a phone still booting, a dropped shell) was kept as "no serial" for as long as the phone stayed
/// connected, so the same phone over USB and Wi-Fi was listed twice from then on. A failure is asked again next time.
#[tokio::test]
async fn a_failed_serial_read_while_listing_is_asked_again_on_the_next_list() {
    const TWO: &str = "emulator-5554          device product:sdk model:sdk_gphone64 device:emu64xa transport_id:5\n192.168.1.20:5555      device product:p model:Phone device:d transport_id:9\n";
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let log = requests.clone();
    tokio::spawn(async move {
        loop {
            let (s, _) = listener.accept().await.unwrap();
            tokio::spawn(serve_devices(s, log.clone(), TWO));
        }
    });
    let source = AdbSource::new(Adb::from_socket_spec(Some(&addr)));
    let asked = || {
        requests
            .lock()
            .unwrap()
            .iter()
            .filter(|r| *r == "shell,v2,raw:getprop ro.serialno")
            .count()
    };
    source.list().await.unwrap();
    let first = asked();
    assert!(first >= 1, "{first}");
    source.list().await.unwrap();
    assert_eq!(asked(), first, "a list right after asks nothing again");
    tokio::time::sleep(std::time::Duration::from_millis(2100)).await;
    source.list().await.unwrap();
    assert!(
        asked() > first,
        "the failed read was kept: {first} then {}",
        asked()
    );
}

async fn silent_server() -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let log = requests.clone();
    tokio::spawn(async move {
        loop {
            let (s, _) = listener.accept().await.unwrap();
            tokio::spawn(serve_devices(s, log.clone(), ONE_SILENT));
        }
    });
    (addr, requests)
}

/// A `scroll --device nope` waited 24 minutes while one of the attached emulators was going away: the listing asks
/// every device for its serial and its system, and a device that answered nothing was waited for without end.
#[tokio::test]
async fn a_device_that_answers_no_shell_is_listed_without_its_system_and_not_waited_for_again_at_once()
 {
    let (addr, requests) = silent_server().await;
    let source = AdbSource::new(Adb::from_socket_spec(Some(&addr)));
    let began = Instant::now();
    let listed = tokio::time::timeout(Duration::from_secs(20), source.list())
        .await
        .expect("the listing waited on the device that answers nothing")
        .unwrap();
    assert!(
        began.elapsed() < Duration::from_secs(12),
        "{:?}",
        began.elapsed()
    );
    let ids: Vec<&str> = listed.iter().map(|l| l.id.as_str()).collect();
    assert_eq!(ids, ["android:emulator-5554", "android:emulator-5566"]);
    assert_eq!(listed[1].os, None);
    tokio::time::sleep(Duration::from_millis(2100)).await;
    let asked = requests.lock().unwrap().len();
    let again = Instant::now();
    source.list().await.unwrap();
    assert!(
        again.elapsed() < Duration::from_secs(2),
        "{:?}",
        again.elapsed()
    );
    let seen = requests.lock().unwrap()[asked..].to_vec();
    assert!(!seen.iter().any(|r| r.ends_with(SILENT)), "{seen:?}");
}

#[tokio::test]
async fn an_adb_server_that_never_lists_is_an_error_and_not_a_wait() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    tokio::spawn(async move {
        let mut held = Vec::new();
        loop {
            held.push(listener.accept().await.unwrap().0);
        }
    });
    let source = AdbSource::new(Adb::from_socket_spec(Some(&addr)));
    let got = tokio::time::timeout(Duration::from_secs(20), source.list())
        .await
        .expect("the listing waited on the adb server");
    let e = got.map(|l| l.len()).unwrap_err();
    assert!(e.to_string().contains("did not answer"), "{e}");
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

fn asked_of_the_silent(requests: &Arc<Mutex<Vec<String>>>) -> usize {
    requests
        .lock()
        .unwrap()
        .iter()
        .filter(|r| *r == &format!("host:transport:{SILENT}"))
        .count()
}

/// One emulator that had stopped answering held `--device <another> devices` for ten minutes on a shared machine, though
/// the caller's allow list did not name it.
#[tokio::test]
async fn a_device_the_allow_list_does_not_admit_is_asked_nothing() {
    let (addr, requests) = silent_server().await;
    let source = Arc::new(AdbSource::new(Adb::from_socket_spec(Some(&addr))));
    let gated = Gated::new(source, Policy::new("android:emulator-5554", "", None));
    let began = Instant::now();
    let listed = gated.list().await.unwrap();
    let ids: Vec<&str> = listed.iter().map(|l| l.id.as_str()).collect();
    assert_eq!(ids, ["android:emulator-5554"]);
    let hidden = gated.hidden(&[]).await.unwrap();
    assert_eq!(hidden.ids, ["android:emulator-5566"]);
    assert_eq!(hidden.count, 1);
    gated.list_for(Some("emulator-5554")).await.unwrap();
    assert!(
        began.elapsed() < Duration::from_secs(3),
        "{:?}",
        began.elapsed()
    );
    assert_eq!(asked_of_the_silent(&requests), 0, "{requests:?}");
}

#[tokio::test]
async fn a_device_that_answers_no_shell_says_so_and_why() {
    let (addr, _) = silent_server().await;
    let source = AdbSource::new(Adb::from_socket_spec(Some(&addr)));
    source.list().await.unwrap();
    let why = source.unanswered("android:emulator-5566").unwrap();
    assert!(why.contains("5 s"), "{why}");
    assert_eq!(source.unanswered("android:emulator-5554"), None);
}

/// A call on the command line, with a silent device attached, is back within this: one wait for it is 5 s, and the
/// rest is room for a loaded host to start the program. That the silent device is waited for once is shown by how
/// often it was asked, not by the clock.
const BACK: Duration = Duration::from_secs(20);

struct Cli {
    home: tempfile::TempDir,
    socket: std::path::PathBuf,
    addr: String,
}

impl Cli {
    fn new(addr: &str) -> Cli {
        let home = tempfile::tempdir().unwrap();
        let socket = crate::dx::test_socket(home.path(), "s.sock");
        Cli {
            home,
            socket,
            addr: addr.to_string(),
        }
    }

    /// Starts the daemon in a call that is not timed. It names the device that answers, so the silent one is not asked.
    fn started(addr: &str) -> Cli {
        let cli = Cli::new(addr);
        let (out, _) = cli.run(&["devices", "--device", "emulator-5554"]);
        assert!(out.status.success(), "{out:?}");
        cli
    }

    fn run(&self, args: &[&str]) -> (std::process::Output, Duration) {
        let mut c = assert_cmd::Command::cargo_bin("phonedriver").unwrap();
        c.env("PHONEDRIVER_HOME", self.home.path())
            .env("PHONEDRIVER_SOCKET", &self.socket)
            .env("ADB_SERVER_SOCKET", format!("tcp:{}", self.addr))
            .env("USBMUXD_SOCKET_ADDRESS", "127.0.0.1:1")
            // On a macOS CI runner Xcode's tools took up to 9 s of a call (runs 46999280128, 47004638951 and
            // 47021129570), more than the bounds below. With no developer folder `xcrun` fails at once.
            .env("DEVELOPER_DIR", self.home.path().join("no-xcode"))
            .env_remove("PHONEDRIVER_DEVICE")
            .env_remove("PHONEDRIVER_ALLOW_DEVICES")
            .env_remove("PHONEDRIVER_DENY_DEVICES")
            .args(args)
            .timeout(Duration::from_secs(40));
        let began = Instant::now();
        (c.output().unwrap(), began.elapsed())
    }
}

impl Drop for Cli {
    fn drop(&mut self) {
        self.run(&["daemon", "stop"]);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn devices_naming_one_device_asks_no_other_and_unnamed_marks_the_silent_one() {
    let (addr, requests) = silent_server().await;
    tokio::task::spawn_blocking(move || {
        let cli = Cli::started(&addr);
        let (out, took) = cli.run(&["devices", "--device", "emulator-5554"]);
        let said = String::from_utf8_lossy(&out.stdout).into_owned();
        assert!(out.status.success(), "{out:?}");
        assert!(said.contains("android:emulator-5566"), "{said}");
        assert!(took < BACK, "{took:?}: {said}");
        assert_eq!(asked_of_the_silent(&requests), 0, "{requests:?}");
        let (out, took) = cli.run(&["devices"]);
        let said = String::from_utf8_lossy(&out.stdout).into_owned();
        assert!(out.status.success(), "{out:?}");
        assert!(took < BACK, "{took:?}: {said}");
        assert_eq!(asked_of_the_silent(&requests), 1, "{requests:?}");
        println!("devices with a silent device attached took {took:?}");
        assert!(
            said.contains("android:emulator-5566 is not answering"),
            "{said}"
        );
        let (out, _) = cli.run(&["devices", "--json"]);
        let rows: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert!(rows[1]["not_answering"].is_string(), "{rows}");
        assert!(rows[0].get("not_answering").is_none(), "{rows}");
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_name_no_device_has_asks_none() {
    let (addr, requests) = silent_server().await;
    tokio::task::spawn_blocking(move || {
        let cli = Cli::started(&addr);
        let (out, took) = cli.run(&["snapshot", "--device", "nope"]);
        assert_eq!(out.status.code(), Some(4), "{out:?}");
        assert!(took < BACK, "{took:?}");
        assert_eq!(asked_of_the_silent(&requests), 0, "{requests:?}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn an_avd_s_name_costs_a_silent_emulator_one_wait_and_no_other_name_asks_it() {
    let (addr, requests) = silent_server().await;
    let avds = tempfile::tempdir().unwrap();
    std::fs::write(avds.path().join("Pixel_Off.ini"), "target=android-37\n").unwrap();
    let source = AdbSource::new(Adb::local(&addr, "adb-that-is-not-here"))
        .with_avd_home(avds.path().to_path_buf());
    assert!(source.off_named("nope").await.is_empty());
    assert_eq!(asked_of_the_silent(&requests), 0, "{requests:?}");
    let began = Instant::now();
    let off = tokio::time::timeout(Duration::from_secs(20), source.off_named("Pixel_Off"))
        .await
        .expect("the AVD name was waited for without end");
    assert_eq!(off[0].id, "avd:Pixel_Off");
    assert!(
        began.elapsed() < Duration::from_secs(9),
        "{:?}",
        began.elapsed()
    );
    let again = Instant::now();
    assert_eq!(source.off_named("Pixel_Off").await.len(), 1);
    assert!(
        again.elapsed() < Duration::from_secs(1),
        "{:?}",
        again.elapsed()
    );
    assert_eq!(asked_of_the_silent(&requests), 1, "{requests:?}");
    assert!(source.unanswered("android:emulator-5566").is_some());
}

/// An adb server that refuses the next `refusals` transports with `reason`.
#[derive(Clone)]
struct Dropping {
    refusals: Arc<Mutex<usize>>,
    reason: &'static str,
    transports: Arc<Mutex<usize>>,
}

impl Dropping {
    async fn start(refusals: usize, reason: &'static str) -> (Dropping, AdbSource) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let server = Dropping {
            refusals: Arc::new(Mutex::new(refusals)),
            reason,
            transports: Arc::default(),
        };
        let serving = server.clone();
        tokio::spawn(async move {
            loop {
                let (s, _) = listener.accept().await.unwrap();
                tokio::spawn(serving.clone().serve(s));
            }
        });
        let source = AdbSource::new(Adb::from_socket_spec(Some(&addr)));
        (server, source)
    }

    async fn serve(self, mut s: TcpStream) {
        let mut len = [0u8; 4];
        if s.read_exact(&mut len).await.is_err() {
            return;
        }
        let n = usize::from_str_radix(std::str::from_utf8(&len).unwrap(), 16).unwrap();
        let mut buf = vec![0u8; n];
        s.read_exact(&mut buf).await.unwrap();
        let req = String::from_utf8(buf).unwrap();
        let fail = |why: &str| format!("FAIL{:04x}{why}", why.len());
        let reply = if req.starts_with("host:transport:") {
            *self.transports.lock().unwrap() += 1;
            let mut left = self.refusals.lock().unwrap();
            if *left > 0 {
                *left -= 1;
                fail(self.reason)
            } else {
                "OKAY".into()
            }
        } else {
            fail("not served here")
        };
        let _ = s.write_all(reply.as_bytes()).await;
        if reply == "OKAY" {
            let mut rest = [0u8; 512];
            let _ = s.read(&mut rest).await;
        }
    }
}

async fn refused_connect(source: &AdbSource) -> (String, Duration) {
    let began = Instant::now();
    let connected = tokio::time::timeout(
        Duration::from_secs(30),
        source.connect("android:emulator-5554"),
    )
    .await
    .expect("the connect never ended");
    let why = connected.err().expect("this server runs no agent");
    (why.to_string(), began.elapsed())
}

#[tokio::test]
async fn a_connect_adb_refuses_as_offline_is_waited_for() {
    for reason in ["device offline", "device 'emulator-5554' not found"] {
        let (server, source) = Dropping::start(3, reason).await;
        let (why, _) = refused_connect(&source).await;
        assert!(!why.contains(reason), "{why}");
        assert!(*server.transports.lock().unwrap() > 3, "{why}");
    }
}

#[tokio::test]
async fn a_device_still_offline_after_ten_seconds_is_the_error() {
    let (_, source) = Dropping::start(usize::MAX, "device offline").await;
    let (why, took) = refused_connect(&source).await;
    assert!(why.contains("device offline"), "{why}");
    assert!(took > Duration::from_secs(9), "{took:?}");
    assert!(took < Duration::from_secs(14), "{took:?}");
}

#[tokio::test]
async fn a_connect_refused_for_another_reason_is_not_waited_for() {
    let (server, source) = Dropping::start(usize::MAX, "device unauthorized").await;
    let (why, _) = refused_connect(&source).await;
    assert!(why.contains("device unauthorized"), "{why}");
    assert_eq!(*server.transports.lock().unwrap(), 1);
}
