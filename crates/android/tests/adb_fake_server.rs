use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use phonedriver_android::adb::{Adb, DeviceState, ShellPacket};
use phonedriver_android::install::install;
use phonedriver_core::device::{AppId, Installed};
use phonedriver_core::error::Error;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::broadcast;

const DEVICES: &str = "emulator-5554          device product:sdk_gphone64_x86_64 model:sdk_gphone64_x86_64 device:emu64xa transport_id:5\nR5CT1234               unauthorized transport_id:7\n";

#[derive(Default)]
struct Recorded {
    pushes: Vec<(String, Vec<usize>, Vec<u8>)>,
    requests: Vec<String>,
    scripts: HashMap<String, VecDeque<Answer>>,
    /// How long a command works before its scripted answer.
    thinks: HashMap<String, Duration>,
    /// For a command, which asking of it (from 1) finds tokio's clock moved on before it is answered, and by how much.
    late: HashMap<String, (usize, Duration)>,
}

struct FakeAdb {
    addr: String,
    recorded: Arc<Mutex<Recorded>>,
    updates: broadcast::Sender<String>,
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

async fn serve(
    mut s: TcpStream,
    recorded: Arc<Mutex<Recorded>>,
    updates: broadcast::Sender<String>,
) {
    let mut sub = updates.subscribe();
    while let Some(req) = read_request(&mut s).await {
        recorded.lock().unwrap().requests.push(req.clone());
        let scripted = req
            .strip_prefix("shell,v2,raw:")
            .and_then(|cmd| recorded.lock().unwrap().answer(cmd));
        if let Some((exit, stdout, stderr)) = scripted {
            let late = recorded.lock().unwrap().late_by(&req);
            if let Some(by) = late {
                // A clock left paused runs ahead while loopback still holds a frame, as macOS's does, up to the
                // exchange's own limit. It is paused only for the jump, while the host waits for this answer.
                tokio::time::pause();
                tokio::time::advance(by).await;
                tokio::time::resume();
            }
            s.write_all(b"OKAY").await.unwrap();
            let thinks = req
                .strip_prefix("shell,v2,raw:")
                .and_then(|cmd| recorded.lock().unwrap().thinks.get(cmd).copied());
            if let Some(time) = thinks {
                tokio::time::sleep(time).await;
            }
            send_packet(&mut s, 1, stdout.as_bytes()).await;
            send_packet(&mut s, 2, stderr.as_bytes()).await;
            if let Some(code) = exit {
                send_packet(&mut s, 3, &[code]).await;
            }
            return;
        }
        match req.as_str() {
            "host:version" => {
                s.write_all(b"OKAY").await.unwrap();
                s.write_all(b"00040029").await.unwrap();
            }
            "host:devices-l" => send_text(&mut s, DEVICES).await,
            "host:track-devices-l" => {
                send_text(&mut s, DEVICES).await;
                while let Ok(next) = sub.recv().await {
                    if s.write_all(format!("{:04x}{next}", next.len()).as_bytes())
                        .await
                        .is_err()
                    {
                        return;
                    }
                }
                return;
            }
            "host:transport:nope" => {
                let msg = "device 'nope' not found";
                s.write_all(format!("FAIL{:04x}{msg}", msg.len()).as_bytes())
                    .await
                    .unwrap();
                return;
            }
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
            "host:mdns:check" => {
                send_text(&mut s, "mdns daemon version [adb discovery 0.0.0]").await
            }
            "host:mdns:services" => {
                send_text(
                    &mut s,
                    "phonedriver-4F9K2M\t_adb-tls-pairing\t192.168.1.20:37099\n",
                )
                .await
            }
            "host:pair:7QX3NB0HT5WA:192.168.1.20:37099" => {
                let line =
                    "Successfully paired to 192.168.1.20:37099 [guid=adb-R5CW30ABCDE-xYz12a]";
                send_text(&mut s, line).await;
                return;
            }
            "host:pair:123456:127.0.0.1:9" => {
                let msg = "Failed: Unable to start pairing client.";
                s.write_all(format!("OKAYFAIL{:04x}{msg}", msg.len()).as_bytes())
                    .await
                    .unwrap();
                return;
            }
            "host:connect:192.168.1.20:41233" => {
                send_text(&mut s, "connected to 192.168.1.20:41233").await;
                return;
            }
            "tcpip:5555" => {
                s.write_all(b"OKAYrestarting in TCP mode port: 5555\n")
                    .await
                    .unwrap();
                return;
            }
            "shell,v2,raw:echo hi" => {
                s.write_all(b"OKAY").await.unwrap();
                send_packet(&mut s, 1, b"hi\n").await;
                send_packet(&mut s, 2, b"warn\n").await;
                send_packet(&mut s, 3, &[7]).await;
                return;
            }
            "shell,v2,raw:cat" => {
                s.write_all(b"OKAY").await.unwrap();
                loop {
                    let mut head = [0u8; 5];
                    if s.read_exact(&mut head).await.is_err() {
                        return;
                    }
                    let n = u32::from_le_bytes(head[1..5].try_into().unwrap()) as usize;
                    let mut body = vec![0u8; n];
                    s.read_exact(&mut body).await.unwrap();
                    if head[0] == 4 {
                        send_packet(&mut s, 3, &[0]).await;
                        return;
                    }
                    send_packet(&mut s, 1, &body).await;
                }
            }
            r if r.starts_with("localabstract:") => {
                s.write_all(b"OKAY").await.unwrap();
                let mut buf = [0u8; 256];
                loop {
                    match s.read(&mut buf).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => s.write_all(&buf[..n]).await.unwrap(),
                    }
                }
            }
            other => panic!("fake adb: unexpected request {other}"),
        }
    }
}

/// A scripted shell answer: the exit code (`None` ends the stream without one), stdout and stderr.
type Answer = (Option<u8>, &'static str, &'static str);

impl Recorded {
    fn late_by(&self, request: &str) -> Option<Duration> {
        let &(nth, by) = self.late.get(request.strip_prefix("shell,v2,raw:")?)?;
        (self.asked(request) == nth).then_some(by)
    }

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
        let (updates, _) = broadcast::channel(8);
        let (r, u) = (recorded.clone(), updates.clone());
        tokio::spawn(async move {
            loop {
                let (s, _) = listener.accept().await.unwrap();
                tokio::spawn(serve(s, r.clone(), u.clone()));
            }
        });
        FakeAdb {
            addr,
            recorded,
            updates,
        }
    }

    fn adb(&self) -> Adb {
        Adb::with_addr(&self.addr)
    }
}

#[tokio::test]
async fn closed_port_is_a_transport_error_naming_the_address_and_starts_nothing() {
    let dir = std::env::temp_dir().join(format!("pu-adb-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let marker = dir.join("started");
    let script = if cfg!(windows) {
        let script = dir.join("adb.cmd");
        std::fs::write(
            &script,
            format!("@echo off\r\ntype nul > \"{}\"\r\n", marker.display()),
        )
        .unwrap();
        script
    } else {
        let script = dir.join("adb");
        std::fs::write(&script, format!("#!/bin/sh\ntouch {}\n", marker.display())).unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
        script
    };

    let addr = {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        l.local_addr().unwrap().to_string()
    };

    let err = Adb::with_addr(&addr).version().await.unwrap_err();
    let Error::Transport { detail } = err else {
        panic!("expected Transport, got {err:?}");
    };
    assert!(detail.contains(&addr), "{detail}");
    assert!(
        !marker.exists(),
        "adb start-server ran for an explicit address"
    );

    let err = Adb::local(&addr, script.to_str().unwrap())
        .version()
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Transport { .. }));
    assert!(marker.exists(), "the default local server is started once");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn no_adb_on_the_path_and_no_server_names_the_platform_tools() {
    let addr = {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        l.local_addr().unwrap().to_string()
    };
    let missing = std::env::temp_dir()
        .join("phonedriver-no-such-dir")
        .join("adb");
    let err = Adb::local(&addr, missing.to_str().unwrap())
        .version()
        .await
        .unwrap_err();
    let Error::Transport { detail } = err else {
        panic!("expected Transport, got {err:?}");
    };
    assert!(detail.contains("platform-tools"), "{detail}");
    assert!(detail.contains("phonedriver doctor"), "{detail}");
}

#[tokio::test]
async fn version_reads_the_hex_payload() {
    let fake = FakeAdb::start().await;
    assert_eq!(fake.adb().version().await.unwrap(), "0029");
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
async fn track_devices_yields_each_pushed_list() {
    let fake = FakeAdb::start().await;
    let mut tracker = fake.adb().track_devices().await.unwrap();
    assert_eq!(tracker.next().await.unwrap().len(), 2);
    let _keep = fake.updates.subscribe();
    fake.updates
        .send("emulator-5556          device model:Pixel transport_id:9\n".into())
        .unwrap();
    let next = tracker.next().await.unwrap();
    assert_eq!(next.len(), 1);
    assert_eq!(next[0].serial, "emulator-5556");
}

#[tokio::test]
async fn shell_returns_stdout_stderr_and_exit_code() {
    let fake = FakeAdb::start().await;
    let out = fake.adb().shell("emulator-5554", "echo hi").await.unwrap();
    assert_eq!(out.stdout, b"hi\n");
    assert_eq!(out.stderr, b"warn\n");
    assert_eq!(out.exit_code, 7);
    assert!(
        fake.recorded
            .lock()
            .unwrap()
            .requests
            .contains(&"host:transport:emulator-5554".to_string())
    );
}

#[tokio::test]
async fn shell_stream_writes_stdin_without_closing_it() {
    let fake = FakeAdb::start().await;
    let mut sh = fake
        .adb()
        .shell_stream("emulator-5554", "cat")
        .await
        .unwrap();
    sh.write_stdin(b"token-abc\n").await.unwrap();
    assert_eq!(
        sh.next().await.unwrap(),
        Some(ShellPacket::Stdout(b"token-abc\n".to_vec()))
    );
    sh.close_stdin().await.unwrap();
    assert_eq!(sh.next().await.unwrap(), Some(ShellPacket::Exit(0)));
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
async fn a_push_onto_full_storage_is_refused_with_the_reason_and_is_no_lost_connection() {
    let fake = FakeAdb::start().await;
    let err = fake
        .adb()
        .push("emulator-5554", b"x", "/sdcard/Pictures/full.png", 0o644)
        .await
        .unwrap_err();
    let Error::Refused { detail } = &err else {
        panic!("expected Refused, got {err:?}");
    };
    assert!(
        detail.contains("storage is full") && detail.contains("No space left on device"),
        "{detail}"
    );
    assert!(!err.hint().contains("doctor"), "{}", err.hint());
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

#[tokio::test]
async fn open_abstract_returns_a_duplex_stream() {
    let fake = FakeAdb::start().await;
    let mut s = fake
        .adb()
        .open_abstract("emulator-5554", "phonedriver-test")
        .await
        .unwrap();
    s.write_all(b"ping").await.unwrap();
    let mut back = [0u8; 4];
    s.read_exact(&mut back).await.unwrap();
    assert_eq!(&back, b"ping");
}

#[tokio::test]
async fn fail_reply_becomes_transport_with_the_servers_message() {
    let fake = FakeAdb::start().await;
    let err = fake.adb().shell("nope", "echo hi").await.unwrap_err();
    let Error::Transport { detail } = err else {
        panic!("expected Transport, got {err:?}");
    };
    assert!(detail.contains("device 'nope' not found"), "{detail}");
}

#[tokio::test]
async fn pair_sends_the_code_then_the_address_and_returns_the_success_line() {
    let fake = FakeAdb::start().await;
    let line = fake
        .adb()
        .pair("192.168.1.20:37099", "7QX3NB0HT5WA")
        .await
        .unwrap();
    assert_eq!(
        line,
        "Successfully paired to 192.168.1.20:37099 [guid=adb-R5CW30ABCDE-xYz12a]"
    );
}

#[tokio::test]
async fn pair_failure_arrives_after_okay_as_fail_with_a_length_as_adb_services_cpp_sends_it() {
    let fake = FakeAdb::start().await;
    let err = fake.adb().pair("127.0.0.1:9", "123456").await.unwrap_err();
    assert!(
        err.to_string()
            .contains("Failed: Unable to start pairing client."),
        "{err}"
    );
}

#[tokio::test]
async fn mdns_check_services_and_connect_return_the_servers_text() {
    let fake = FakeAdb::start().await;
    let adb = fake.adb();
    assert_eq!(
        adb.mdns_check().await.unwrap(),
        "mdns daemon version [adb discovery 0.0.0]"
    );
    assert_eq!(
        adb.mdns_services().await.unwrap(),
        "phonedriver-4F9K2M\t_adb-tls-pairing\t192.168.1.20:37099\n"
    );
    assert_eq!(
        adb.connect_device("192.168.1.20:41233").await.unwrap(),
        "connected to 192.168.1.20:41233"
    );
}

#[tokio::test]
async fn tcpip_asks_the_device_to_listen_and_returns_its_answer() {
    let fake = FakeAdb::start().await;
    let answer = fake.adb().tcpip("emulator-5554", 5555).await.unwrap();
    assert_eq!(answer.trim(), "restarting in TCP mode port: 5555");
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

async fn installing(
    lists: &[Answer],
    late: Option<(usize, Duration)>,
    pm: Answer,
) -> (FakeAdb, Result<Installed, Error>) {
    let fake = FakeAdb::start().await;
    fake.script(LIST, lists);
    if let Some(late) = late {
        fake.recorded.lock().unwrap().late.insert(LIST.into(), late);
    }
    fake.script(PM, &[pm]);
    fake.script(RM, &[listing("")]);
    let done = install(&fake.adb(), "emulator-5554", b"apk").await;
    (fake, done)
}

fn listings_asked(fake: &FakeAdb) -> usize {
    let asked = format!("shell,v2,raw:{LIST}");
    fake.recorded.lock().unwrap().asked(&asked)
}

#[tokio::test]
async fn an_install_the_connection_dropped_out_of_is_looked_up_and_found_installed() {
    let (_fake, done) = installing(
        &[listing(OLD), DROPPED, listing(OLD), listing(NEW)],
        None,
        DROPPED,
    )
    .await;
    let done = done.unwrap();
    assert_eq!(done.cut, Some(vec![AppId("com.example".into())]));
    assert!(done.new.is_empty(), "it replaced one: {done:?}");
}

#[tokio::test]
async fn an_install_the_connection_dropped_out_of_that_changed_nothing_says_so() {
    let eleven_s_on = Some((3, Duration::from_secs(11)));
    let (fake, done) = installing(&[listing(OLD)], eleven_s_on, DROPPED).await;
    assert_eq!(listings_asked(&fake), 3);
    let e = done.unwrap_err();
    let said = e.to_string();
    assert!(
        said.starts_with("the connection to the device dropped during the install")
            && said.ends_with(
                "no package had been installed or replaced 10 s after the device answered again"
            ),
        "{said}"
    );
    assert!(
        !e.hint().contains("doctor") && e.hint().contains("again"),
        "{}",
        e.hint()
    );
}

#[tokio::test]
async fn an_install_the_device_never_came_back_from_says_it_is_not_known() {
    let past_the_wait = Some((3, Duration::from_secs(31)));
    let (fake, done) = installing(&[listing(OLD), DROPPED], past_the_wait, DROPPED).await;
    assert_eq!(listings_asked(&fake), 3, "asked again after the first drop");
    let said = done.unwrap_err().to_string();
    assert!(
        said.ends_with("the device has not answered for 30 s: whether it installed is not known"),
        "{said}"
    );
}

#[tokio::test]
async fn an_install_the_device_refuses_gives_its_reason_from_either_stream() {
    let broken = (
        Some(255),
        "",
        "\nException occurred while executing 'install':\njava.lang.IllegalArgumentException: Error: Failed to parse APK file: x.apk\n\tat com.android.server.pm.A.b(A.java:1)\n",
    );
    let older = (Some(1), "Failure [INSTALL_FAILED_VERSION_DOWNGRADE]\n", "");
    for (pm, reason) in [
        (broken, "Failed to parse APK file: x.apk"),
        (older, "Failure [INSTALL_FAILED_VERSION_DOWNGRADE]"),
    ] {
        let (_fake, done) = installing(&[listing(OLD)], None, pm).await;
        let e = done.unwrap_err();
        assert_eq!(
            e.to_string(),
            format!("the device refused the install, so nothing was installed: {reason}")
        );
        assert!(!e.hint().contains("doctor"), "{}", e.hint());
    }
}

#[tokio::test]
async fn an_install_that_could_not_begin_says_nothing_was_installed() {
    let (fake, done) = installing(&[DROPPED], None, listing("Success\n")).await;
    let e = done.unwrap_err();
    assert!(
        e.to_string()
            .starts_with("nothing was installed: the install did not begin: "),
        "{e}"
    );
    assert!(!e.hint().contains("doctor"), "{}", e.hint());
    assert!(
        !fake
            .recorded
            .lock()
            .unwrap()
            .requests
            .iter()
            .any(|r| r.contains("pm install"))
    );
}

const LIMIT: Duration = Duration::from_millis(300);

/// A server that accepts the first `heard` requests of each connection and then reads on without ever answering,
/// except a shell command `answers` knows: that one is answered, a packet every 100 ms, and ended.
async fn quiet_after(heard: usize, answers: &'static [(&'static str, usize)]) -> Adb {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    tokio::spawn(async move {
        loop {
            let (mut s, _) = listener.accept().await.unwrap();
            tokio::spawn(async move {
                for _ in 0..heard {
                    let Some(request) = read_request(&mut s).await else {
                        return;
                    };
                    s.write_all(b"OKAY").await.unwrap();
                    let known = answers
                        .iter()
                        .find(|(cmd, _)| request == format!("shell,v2,raw:{cmd}"));
                    if let Some(&(_, packets)) = known {
                        for _ in 0..packets {
                            tokio::time::sleep(Duration::from_millis(100)).await;
                            send_packet(&mut s, 1, b".").await;
                        }
                        send_packet(&mut s, 3, &[0]).await;
                        return;
                    }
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
async fn a_command_a_device_never_answers_fails_naming_it_and_the_next_one_is_answered() {
    let adb = quiet_after(2, &[("echo up", 0)]).await;
    let detail =
        given_up(adb.shell("emulator-5554", "am force-stop dev.phonedriver.testbed")).await;
    for said in [
        "`am force-stop dev.phonedriver.testbed`",
        "emulator-5554",
        "0.3 s",
        "may be stalled",
    ] {
        assert!(detail.contains(said), "{said}: {detail}");
    }
    assert_eq!(
        adb.shell("emulator-5554", "echo up")
            .await
            .unwrap()
            .exit_code,
        0
    );
}

#[tokio::test]
async fn every_exchange_with_an_adb_that_goes_quiet_ends() {
    let silent = quiet_after(0, &[]).await;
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

    let paired = quiet_after(1, &[]).await;
    let detail = given_up(paired.pair("10.0.0.2:4000", "493817")).await;
    assert!(
        detail.contains("10.0.0.2:4000") && !detail.contains("493817"),
        "{detail}"
    );

    for heard in [1, 2] {
        let adb = quiet_after(heard, &[]).await;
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
    let unopened = quiet_after(1, &[]).await;
    assert!(
        given_up(async { unopened.open_tcp("e", 80).await.map(|_| ()) })
            .await
            .contains("tcp:80")
    );
}

#[tokio::test]
async fn a_command_that_keeps_talking_is_not_cut_off() {
    let adb = quiet_after(2, &[("tar -cf - .", 8)]).await;
    let out = adb.shell("e", "tar -cf - .").await.unwrap();
    assert_eq!(out.stdout, b"........");
}

#[tokio::test]
async fn an_install_may_stay_quiet_longer_than_other_commands() {
    let fake = FakeAdb::start().await;
    fake.script(LIST, &[listing(OLD), listing(NEW)]);
    fake.script(PM, &[(Some(0), "Success\n", "")]);
    fake.script(RM, &[listing("")]);
    fake.recorded
        .lock()
        .unwrap()
        .thinks
        .insert(PM.into(), LIMIT * 3);
    let done = install(&fake.adb().answering_within(LIMIT), "emulator-5554", b"apk").await;
    assert!(done.is_ok(), "{done:?}");
}
