use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use phonedriver_android::adb::{Adb, DeviceState};
use phonedriver_android::install::install;
use phonedriver_core::device::{AppId, Installed};
use phonedriver_core::error::Error;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const DEVICES: &str = "emulator-5554          device product:sdk_gphone64_x86_64 model:sdk_gphone64_x86_64 device:emu64xa transport_id:5\nR5CT1234               unauthorized transport_id:7\n";

#[derive(Default)]
struct Recorded {
    pushes: Vec<(String, Vec<usize>, Vec<u8>)>,
    requests: Vec<String>,
    scripts: HashMap<String, VecDeque<Answer>>,
}

struct FakeAdb {
    addr: String,
    recorded: Arc<Mutex<Recorded>>,
}

async fn read_request(s: &mut TcpStream) -> Option<String> {
    let mut len = [0u8; 4];
    s.read_exact(&mut len).await.ok()?;
    let n = usize::from_str_radix(std::str::from_utf8(&len).ok()?, 16).ok()?;
    let mut buf = vec![0u8; n];
    s.read_exact(&mut buf).await.ok()?;
    String::from_utf8(buf).ok()
}

async fn send_text(s: &mut TcpStream, text: &str) {
    s.write_all(format!("OKAY{:04x}{text}", text.len()).as_bytes())
        .await
        .unwrap();
}

async fn send_packet(s: &mut TcpStream, id: u8, data: &[u8]) {
    let mut m = vec![id];
    m.extend_from_slice(&(data.len() as u32).to_le_bytes());
    m.extend_from_slice(data);
    s.write_all(&m).await.unwrap();
}

async fn serve_sync(s: &mut TcpStream, recorded: &Mutex<Recorded>) {
    let mut path = String::new();
    let mut chunks = Vec::new();
    let mut data = Vec::new();
    loop {
        let mut head = [0u8; 8];
        if s.read_exact(&mut head).await.is_err() {
            return;
        }
        let n = u32::from_le_bytes(head[4..8].try_into().unwrap()) as usize;
        match &head[..4] {
            b"SEND" => {
                let mut spec = vec![0u8; n];
                s.read_exact(&mut spec).await.unwrap();
                path = String::from_utf8(spec).unwrap();
            }
            b"DATA" => {
                let mut chunk = vec![0u8; n];
                s.read_exact(&mut chunk).await.unwrap();
                chunks.push(n);
                data.extend(chunk);
            }
            b"DONE" => {
                recorded
                    .lock()
                    .unwrap()
                    .pushes
                    .push((path.clone(), chunks.clone(), data.clone()));
                if path.contains("/full") {
                    let why = "write failed: No space left on device";
                    s.write_all(b"FAIL").await.unwrap();
                    s.write_all(&(why.len() as u32).to_le_bytes())
                        .await
                        .unwrap();
                    s.write_all(why.as_bytes()).await.unwrap();
                } else {
                    s.write_all(b"OKAY\0\0\0\0").await.unwrap();
                }
            }
            _ => return,
        }
    }
}

async fn serve(mut s: TcpStream, recorded: Arc<Mutex<Recorded>>) {
    while let Some(req) = read_request(&mut s).await {
        recorded.lock().unwrap().requests.push(req.clone());
        let scripted = req
            .strip_prefix("shell,v2,raw:")
            .and_then(|cmd| recorded.lock().unwrap().answer(cmd));
        if let Some((exit, stdout, stderr)) = scripted {
            s.write_all(b"OKAY").await.unwrap();
            send_packet(&mut s, 1, stdout.as_bytes()).await;
            send_packet(&mut s, 2, stderr.as_bytes()).await;
            if let Some(code) = exit {
                send_packet(&mut s, 3, &[code]).await;
            }
            return;
        }
        match req.as_str() {
            "host:devices-l" => send_text(&mut s, DEVICES).await,
            "sync:" => {
                s.write_all(b"OKAY").await.unwrap();
                serve_sync(&mut s, &recorded).await;
                return;
            }
            r if r.starts_with("host:transport:") => s.write_all(b"OKAY").await.unwrap(),
            r if r.starts_with("shell,v2,raw:[ ! -e ") || r.starts_with("shell,v2,raw:rm -f ") => {
                s.write_all(b"OKAY").await.unwrap();
                send_packet(&mut s, 3, &[0]).await;
                return;
            }
            other => panic!("fake adb: unexpected request {other}"),
        }
    }
}

/// A scripted shell answer: the exit code (`None` ends the stream without one), stdout and stderr.
type Answer = (Option<u8>, &'static str, &'static str);

impl Recorded {
    fn asked(&self, request: &str) -> usize {
        self.requests.iter().filter(|r| *r == request).count()
    }

    /// The next answer scripted for `cmd`; the last one stays.
    fn answer(&mut self, cmd: &str) -> Option<Answer> {
        let left = self.scripts.get_mut(cmd)?;
        if left.len() > 1 {
            left.pop_front()
        } else {
            left.front().copied()
        }
    }
}

impl FakeAdb {
    fn script(&self, cmd: &str, answers: &[Answer]) {
        self.recorded
            .lock()
            .unwrap()
            .scripts
            .insert(cmd.into(), answers.iter().copied().collect());
    }

    async fn start() -> FakeAdb {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let recorded = Arc::new(Mutex::new(Recorded::default()));
        let r = recorded.clone();
        tokio::spawn(async move {
            loop {
                let (s, _) = listener.accept().await.unwrap();
                tokio::spawn(serve(s, r.clone()));
            }
        });
        FakeAdb { addr, recorded }
    }

    fn adb(&self) -> Adb {
        Adb::with_addr(&self.addr)
    }
}

#[tokio::test]
async fn devices_parses_devices_l() {
    let fake = FakeAdb::start().await;
    let devices = fake.adb().devices().await.unwrap();
    assert_eq!(devices.len(), 2);
    assert_eq!(devices[0].serial, "emulator-5554");
    assert_eq!(devices[0].state, DeviceState::Device);
    assert_eq!(devices[0].model.as_deref(), Some("sdk_gphone64_x86_64"));
    assert_eq!(devices[0].transport_id, Some(5));
    assert_eq!(devices[1].serial, "R5CT1234");
    assert_eq!(devices[1].state, DeviceState::Unauthorized);
    assert_eq!(devices[1].model, None);
    assert_eq!(devices[1].transport_id, Some(7));
}

#[tokio::test]
async fn push_sends_chunks_of_at_most_64_kib() {
    let fake = FakeAdb::start().await;
    let bytes: Vec<u8> = (0..150_000u32).map(|i| (i % 251) as u8).collect();
    fake.adb()
        .push("emulator-5554", &bytes, "/data/local/tmp/x.jar", 0o444)
        .await
        .unwrap();
    let rec = fake.recorded.lock().unwrap();
    let (spec, chunks, data) = &rec.pushes[0];
    assert_eq!(spec, "/data/local/tmp/x.jar,33060");
    assert_eq!(chunks, &vec![65536, 65536, 18928]);
    assert_eq!(data, &bytes);
}

#[tokio::test]
async fn a_new_file_is_written_beside_its_name_and_moved_there_once_whole() {
    let fake = FakeAdb::start().await;
    fake.adb()
        .push_new("emulator-5554", b"x", "/sdcard/Pictures/a.png", 0o644)
        .await
        .unwrap();
    let rec = fake.recorded.lock().unwrap();
    let (spec, _, data) = &rec.pushes[0];
    let part = spec.strip_suffix(",33188").unwrap();
    assert!(
        part.starts_with("/sdcard/Pictures/.phonedriver-part-"),
        "{part}"
    );
    assert_eq!(data, b"x");
    let moved = format!(
        "shell,v2,raw:[ ! -e '/sdcard/Pictures/a.png' ] && mv '{part}' '/sdcard/Pictures/a.png'"
    );
    assert_eq!(rec.asked(&moved), 1, "{:?}", rec.requests);
}

#[tokio::test]
async fn a_new_file_that_was_not_written_is_never_at_its_name_and_its_part_is_removed() {
    let fake = FakeAdb::start().await;
    let err = fake
        .adb()
        .push_new("emulator-5554", b"x", "/sdcard/full/a.png", 0o644)
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("/sdcard/full/a.png was not written"), "{err}");
    let rec = fake.recorded.lock().unwrap();
    let part = rec.pushes[0].0.strip_suffix(",33188").unwrap().to_string();
    assert!(
        !rec.requests.iter().any(|r| r.contains(" mv ")),
        "{:?}",
        rec.requests
    );
    assert_eq!(
        rec.asked(&format!("shell,v2,raw:rm -f '{part}'")),
        1,
        "{:?}",
        rec.requests
    );
}

const LIST: &str = "pm list packages -f";
const PM: &str = "pm install -r /data/local/tmp/phonedriver-install.apk";
const RM: &str = "rm /data/local/tmp/phonedriver-install.apk";
const OLD: &str = "package:/data/app/~~a==/com.example-1==/base.apk=com.example\n";
const NEW: &str = "package:/data/app/~~b==/com.example-2==/base.apk=com.example\n";

fn listing(text: &'static str) -> Answer {
    (Some(0), text, "")
}

/// A stream that ends before the exit code, as when the connection to the device drops.
const DROPPED: Answer = (None, "", "");

async fn installing(lists: &[Answer], pm: Answer) -> (FakeAdb, Result<Installed, Error>) {
    let fake = FakeAdb::start().await;
    fake.script(LIST, lists);
    fake.script(PM, &[pm]);
    fake.script(RM, &[listing("")]);
    let done = install(&fake.adb(), "emulator-5554", b"apk").await;
    (fake, done)
}

#[tokio::test]
async fn an_install_the_connection_dropped_out_of_is_looked_up_and_found_installed() {
    let (_fake, done) = installing(
        &[listing(OLD), DROPPED, listing(OLD), listing(NEW)],
        DROPPED,
    )
    .await;
    let done = done.unwrap();
    assert_eq!(done.cut, Some(vec![AppId("com.example".into())]));
    assert!(done.new.is_empty(), "it replaced one: {done:?}");
}

const LIMIT: Duration = Duration::from_millis(300);

/// A server that accepts the first `heard` requests of each connection and then reads on without ever answering.
async fn quiet_after(heard: usize) -> Adb {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    tokio::spawn(async move {
        loop {
            let (mut s, _) = listener.accept().await.unwrap();
            tokio::spawn(async move {
                for _ in 0..heard {
                    if read_request(&mut s).await.is_none() {
                        return;
                    }
                    s.write_all(b"OKAY").await.unwrap();
                }
                let mut sink = [0u8; 4096];
                while s.read(&mut sink).await.is_ok_and(|n| n > 0) {}
            });
        }
    });
    Adb::with_addr(&addr).answering_within(LIMIT)
}

async fn given_up<T: std::fmt::Debug>(
    call: impl std::future::Future<Output = Result<T, Error>>,
) -> String {
    let ended = tokio::time::timeout(Duration::from_secs(5), call)
        .await
        .expect("still waiting for adb after 5 s");
    let Err(Error::Transport { detail }) = ended else {
        panic!("expected Transport, got {ended:?}");
    };
    detail
}

#[tokio::test]
async fn every_exchange_with_an_adb_that_goes_quiet_ends() {
    let silent = quiet_after(0).await;
    let detail = given_up(silent.devices()).await;
    assert!(detail.contains("`host:devices-l`"), "{detail}");
    assert!(detail.contains(silent.addr()), "{detail}");
    assert!(
        given_up(async { silent.track_devices().await.map(|_| ()) })
            .await
            .contains("`host:track-devices-l`")
    );
    assert!(
        given_up(silent.shell("e", "getprop a"))
            .await
            .contains("`getprop a`")
    );

    let paired = quiet_after(1).await;
    let detail = given_up(paired.pair("10.0.0.2:4000", "493817")).await;
    assert!(
        detail.contains("10.0.0.2:4000") && !detail.contains("493817"),
        "{detail}"
    );

    for heard in [1, 2] {
        let adb = quiet_after(heard).await;
        assert!(
            given_up(adb.shell("e", "getprop a"))
                .await
                .contains("`getprop a`")
        );
        assert!(
            given_up(adb.push("e", b"x", "/data/local/tmp/a", 0o644))
                .await
                .contains("/data/local/tmp/a")
        );
        assert!(
            given_up(adb.pull("e", "/sdcard/b", 10))
                .await
                .contains("/sdcard/b")
        );
        assert!(
            given_up(adb.reverse_ports("e"))
                .await
                .contains("reverse:list-forward")
        );
        assert!(given_up(adb.tcpip("e", 5555)).await.contains("tcpip:5555"));
    }
    let unopened = quiet_after(1).await;
    assert!(
        given_up(async { unopened.open_tcp("e", 80).await.map(|_| ()) })
            .await
            .contains("tcp:80")
    );
}
