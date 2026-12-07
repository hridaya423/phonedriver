#![cfg(feature = "android")]

use std::sync::{Arc, Mutex};
use std::time::Duration;

use phonedriver::daemon::DeviceSource;
use phonedriver::daemon::android::AdbSource;
use phonedriver_android::adb::Adb;
use phonedriver_core::error::Error;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

type Serials = Arc<Mutex<Vec<String>>>;

/// The tests here start fake emulators on console ports that each test's own adb server and source think are free,
/// and some open consoles on them: two at once would choose the same port and one could not bind it.
static PORTS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn listing(serials: &Serials) -> String {
    serials
        .lock()
        .unwrap()
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let (serial, state) = s.split_once(' ').unwrap_or((s, "device"));
            format!(
                "{serial}          {state} product:sdk model:sdk_gphone64 device:emu64xa transport_id:{}\n",
                i + 5
            )
        })
        .collect()
}

async fn send_packet(s: &mut TcpStream, id: u8, data: &[u8]) {
    let mut m = vec![id];
    m.extend_from_slice(&(data.len() as u32).to_le_bytes());
    m.extend_from_slice(data);
    s.write_all(&m).await.unwrap();
}

/// An adb server whose emulators are `serials`, each of the AVD `Pixel_Fake` and booted; `track-devices` sends the list
/// again whenever it changes.
async fn adb_server(serials: Serials) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    tokio::spawn(async move {
        loop {
            let (s, _) = listener.accept().await.unwrap();
            tokio::spawn(serve(s, serials.clone()));
        }
    });
    addr
}

async fn serve(mut s: TcpStream, serials: Serials) {
    let mut serial = String::new();
    loop {
        let mut len = [0u8; 4];
        if s.read_exact(&mut len).await.is_err() {
            return;
        }
        let n = usize::from_str_radix(std::str::from_utf8(&len).unwrap(), 16).unwrap();
        let mut buf = vec![0u8; n];
        s.read_exact(&mut buf).await.unwrap();
        let req = String::from_utf8(buf).unwrap();
        match req.as_str() {
            "host:devices-l" => {
                let list = listing(&serials);
                let _ = s
                    .write_all(format!("OKAY{:04x}{list}", list.len()).as_bytes())
                    .await;
            }
            "host:track-devices-l" => {
                let _ = s.write_all(b"OKAY").await;
                let mut sent = None;
                loop {
                    let list = listing(&serials);
                    if sent.as_ref() != Some(&list) {
                        let framed = format!("{:04x}{list}", list.len());
                        if s.write_all(framed.as_bytes()).await.is_err() {
                            return;
                        }
                        sent = Some(list);
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            }
            r if r.starts_with("host:transport:") => {
                serial = r.trim_start_matches("host:transport:").to_string();
                let _ = s.write_all(b"OKAY").await;
            }
            r if r.starts_with("shell,v2,raw:") => {
                let boot = format!("boot-{serial}\n");
                let answer: &[u8] = match r.trim_start_matches("shell,v2,raw:") {
                    "getprop ro.boot.qemu.avd_name" => b"Pixel_Fake\n",
                    "getprop sys.boot_completed" => b"1\n",
                    "cat /proc/sys/kernel/random/boot_id" => boot.as_bytes(),
                    "getprop ro.serialno" => b"EMULATOR37X0\n",
                    _ => b"",
                };
                let _ = s.write_all(b"OKAY").await;
                if answer.is_empty() {
                    send_packet(&mut s, 3, &[1]).await;
                } else {
                    send_packet(&mut s, 1, answer).await;
                    send_packet(&mut s, 3, &[0]).await;
                }
                return;
            }
            _ => return,
        }
    }
}

/// An `emulator` program that writes the arguments of each start as a line of `args.txt` and stays up until the test
/// ends (the file `stop`, or its folder gone), or on Unix until a file `die-<its -port>` appears, when it says why and
/// exits 1.
fn fake_emulator(dir: &std::path::Path) -> std::path::PathBuf {
    let args = dir.join("args.txt");
    let stop = dir.join("stop");
    if cfg!(windows) {
        let program = dir.join("emulator.cmd");
        std::fs::write(
            &program,
            format!(
                "@echo %* >> \"{}\"\r\n:wait\r\n@if exist \"{}\" exit /b 0\r\n@if not exist \"{}\" exit /b 0\r\n@ping -n 2 127.0.0.1 > nul\r\n@goto wait\r\n",
                args.display(),
                stop.display(),
                dir.display()
            ),
        )
        .unwrap();
        program
    } else {
        let program = dir.join("emulator");
        std::fs::write(
            &program,
            format!(
                "#!/bin/sh\necho \"$@\" >> '{args}'\nport=$(echo \"$@\" | sed 's/.*-port \\([0-9]*\\).*/\\1/')\nwhile [ ! -e '{stop}' ] && [ -d '{dir}' ]; do\n  if [ -e '{dir}/die-'$port ]; then echo 'PANIC: told to stop'; exit 1; fi\n  sleep 0.05\ndone\n",
                args = args.display(),
                stop = stop.display(),
                dir = dir.display()
            ),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        program
    }
}

/// Ends every fake emulator of `dir` when a test is done, also when it failed.
struct Stops(std::path::PathBuf);

impl Drop for Stops {
    fn drop(&mut self) {
        let _ = std::fs::write(self.0.join("stop"), "");
    }
}

/// Each start the fake emulator logs comes up in adb as `emulator-<its -port>`, as a real one does once it booted.
fn boots(dir: &std::path::Path, serials: Serials) {
    let args = dir.join("args.txt");
    tokio::spawn(async move {
        let mut seen = 0;
        loop {
            let lines: Vec<String> = std::fs::read_to_string(&args)
                .unwrap_or_default()
                .lines()
                .map(str::to_string)
                .collect();
            for line in &lines[seen.min(lines.len())..] {
                let mut words = line.split_whitespace();
                if let Some(port) = words.by_ref().skip_while(|w| *w != "-port").nth(1) {
                    serials.lock().unwrap().push(format!("emulator-{port}"));
                }
            }
            seen = lines.len();
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    });
}

fn avd_home(dir: &std::path::Path, names: &[&str]) -> std::path::PathBuf {
    let home = dir.join("avd");
    std::fs::create_dir_all(&home).unwrap();
    for name in names {
        std::fs::write(
            home.join(format!("{name}.ini")),
            format!("path=/x/{name}.avd\ntarget=android-37.0\n"),
        )
        .unwrap();
    }
    home
}

/// A console on `port` of an emulator of `Pixel_Fake` that says its AVD to `avd name`, answers `kill` as an emulator
/// does and takes the emulator out of adb's list. It returns every line it was sent, over every connection.
async fn console(port: u16, serials: Serials) -> tokio::task::JoinHandle<Vec<String>> {
    console_on(
        TcpListener::bind(("127.0.0.1", port)).await.unwrap(),
        serials,
    )
}

/// A console on a port the system picks, so two test runs on one computer never want the same one; the emulator it
/// stands for is `emulator-<port>`.
async fn console_anywhere(serials: Serials) -> (u16, tokio::task::JoinHandle<Vec<String>>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    (port, console_on(listener, serials))
}

fn console_on(listener: TcpListener, serials: Serials) -> tokio::task::JoinHandle<Vec<String>> {
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let mut got = Vec::new();
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            let (read, mut write) = stream.into_split();
            write
                .write_all(b"Android Console: type 'help' for a list of commands\r\nOK\r\n")
                .await
                .unwrap();
            let mut lines = BufReader::new(read).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                got.push(line.clone());
                if line == "kill" {
                    let _ = write.write_all(b"OK: killing emulator, bye bye\r\n").await;
                    let me = format!("emulator-{port}");
                    serials
                        .lock()
                        .unwrap()
                        .retain(|s| s.split(' ').next() != Some(me.as_str()));
                    return got;
                }
                if line == "avd name" {
                    let _ = write.write_all(b"Pixel_Fake\r\n").await;
                }
                let _ = write.write_all(b"OK\r\n").await;
            }
        }
    })
}

/// A fork of an emulator is the same AVD started `-read-only` on a console port of its own, so it never writes the
/// AVD's disks or snapshots, and `unfork` stops it through its console (decision D1140).
#[tokio::test(flavor = "multi_thread")]
async fn a_fork_of_an_emulator_starts_its_avd_read_only_on_ports_of_its_own_and_unfork_stops_it() {
    let _one = PORTS.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let _stops = Stops(dir.path().into());
    let serials: Serials = Arc::new(Mutex::new(vec!["emulator-5554".into()]));
    let addr = adb_server(serials.clone()).await;
    boots(dir.path(), serials.clone());
    let source = AdbSource::new(Adb::local(&addr, "adb"))
        .with_avd_home(avd_home(dir.path(), &["Pixel_Fake"]))
        .with_emulator(fake_emulator(dir.path()));
    let names = [
        "Pixel_Fake (fork 1)".to_string(),
        "Pixel_Fake (fork 2)".to_string(),
    ];
    let made = source
        .fork("android:emulator-5554", &names, false)
        .await
        .unwrap();
    let args = std::fs::read_to_string(dir.path().join("args.txt")).unwrap();
    let lines: Vec<&str> = args.lines().collect();
    assert_eq!(lines.len(), 2, "{args}");
    let mut ports = Vec::new();
    for line in &lines {
        let words: Vec<&str> = line.split_whitespace().collect();
        let after = |flag: &str| words[words.iter().position(|w| *w == flag).unwrap() + 1];
        assert_eq!(after("-avd"), "Pixel_Fake", "{line}");
        assert!(words.contains(&"-read-only"), "{line}");
        assert!(words.contains(&"-no-snapshot-save"), "{line}");
        let port: u16 = after("-port").parse().unwrap();
        assert!(port.is_multiple_of(2) && port != 5554, "{line}");
        ports.push(port);
    }
    ports.sort();
    assert_ne!(ports[0], ports[1], "{args}");
    let ids: Vec<(String, String)> = made
        .devices
        .iter()
        .map(|d| (d.id.clone(), d.model.clone()))
        .collect();
    assert_eq!(
        ids,
        [
            (format!("android:emulator-{}", ports[0]), names[0].clone()),
            (format!("android:emulator-{}", ports[1]), names[1].clone()),
        ],
        "the copies come back in the order of their ports, each with its name"
    );
    assert_eq!(
        made.boot_ids,
        [
            Some(format!("boot-emulator-{}", ports[0])),
            Some(format!("boot-emulator-{}", ports[1])),
        ]
    );
    assert_eq!(
        source
            .boot_id(&format!("android:emulator-{}", ports[0]))
            .await
            .unwrap(),
        Some(format!("boot-emulator-{}", ports[0]))
    );
    for port in ports {
        let said = console(port, serials.clone()).await;
        source
            .unfork(&format!("android:emulator-{port}"))
            .await
            .unwrap();
        assert_eq!(said.await.unwrap().last().map(String::as_str), Some("kill"));
    }
    assert_eq!(*serials.lock().unwrap(), ["emulator-5554"]);
}

/// A phone is not copied, and an emulator whose AVD is not on this computer or an `emulator` program that is missing
/// is refused with what to do, before anything starts.
#[tokio::test(flavor = "multi_thread")]
async fn a_phone_an_unknown_avd_and_a_missing_emulator_program_are_refused_before_anything_starts()
{
    let _one = PORTS.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let _stops = Stops(dir.path().into());
    let serials: Serials = Arc::new(Mutex::new(vec![
        "emulator-5554".into(),
        "R5CT10ABCDE".into(),
    ]));
    let addr = adb_server(serials.clone()).await;
    let program = fake_emulator(dir.path());
    let refused = |e: Error| match e {
        Error::Refused { detail } => detail,
        other => panic!("{other:?}"),
    };
    let name = ["copy".to_string()];
    let source = AdbSource::new(Adb::local(&addr, "adb"))
        .with_avd_home(avd_home(dir.path(), &["Pixel_Fake"]))
        .with_emulator(program.clone());
    let said = refused(
        source
            .fork("android:R5CT10ABCDE", &name, false)
            .await
            .err()
            .expect("refused"),
    );
    assert!(said.contains("R5CT10ABCDE is a phone"), "{said}");
    let other = dir.path().join("other");
    std::fs::create_dir_all(&other).unwrap();
    let elsewhere = AdbSource::new(Adb::local(&addr, "adb"))
        .with_avd_home(other.clone())
        .with_emulator(program);
    let said = refused(
        elsewhere
            .fork("android:emulator-5554", &name, false)
            .await
            .err()
            .expect("refused"),
    );
    assert!(
        said.contains("Pixel_Fake") && said.contains(&other.display().to_string()),
        "{said}"
    );
    let missing = AdbSource::new(Adb::local(&addr, "adb"))
        .with_avd_home(avd_home(dir.path(), &["Pixel_Fake"]))
        .with_emulator(dir.path().join("no-emulator"));
    let said = refused(
        missing
            .fork("android:emulator-5554", &name, false)
            .await
            .err()
            .expect("refused"),
    );
    assert!(said.contains("the `emulator` program"), "{said}");
    assert!(!dir.path().join("args.txt").exists(), "nothing started");
    assert_eq!(*serials.lock().unwrap(), ["emulator-5554", "R5CT10ABCDE"]);
}

/// Two forks asked for at once get ports of their own each: a port is held from the moment it is chosen, before its
/// emulator has opened it or adb lists it (decision D1140).
#[tokio::test(flavor = "multi_thread")]
async fn forks_asked_for_at_once_never_share_a_port() {
    let _one = PORTS.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let _stops = Stops(dir.path().into());
    let serials: Serials = Arc::new(Mutex::new(vec!["emulator-5554".into()]));
    let addr = adb_server(serials.clone()).await;
    boots(dir.path(), serials.clone());
    let source = AdbSource::new(Adb::local(&addr, "adb"))
        .with_avd_home(avd_home(dir.path(), &["Pixel_Fake"]))
        .with_emulator(fake_emulator(dir.path()));
    let two = ["a".to_string(), "b".to_string()];
    let (first, second) = tokio::join!(
        source.fork("android:emulator-5554", &two, false),
        source.fork("android:emulator-5554", &two, false)
    );
    let mut ids: Vec<String> = first
        .unwrap()
        .devices
        .into_iter()
        .chain(second.unwrap().devices)
        .map(|d| d.id)
        .collect();
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), 4, "{ids:?}");
}

/// A running fork is not its AVD: `boot avd:X` starts the AVD instead of answering the read-only fork, and the AVD
/// is still off for another `fork avd:X` (decision D1140).
#[tokio::test(flavor = "multi_thread")]
async fn a_running_fork_is_not_its_avd_for_boot_and_off() {
    let _one = PORTS.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let _stops = Stops(dir.path().into());
    let serials: Serials = Arc::new(Mutex::new(vec!["emulator-5570".into()]));
    let addr = adb_server(serials.clone()).await;
    boots(dir.path(), serials.clone());
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let plain = AdbSource::new(Adb::local(&addr, "adb"))
        .with_avd_home(avd_home(dir.path(), &["Pixel_Fake"]))
        .with_emulator(fake_emulator(dir.path()));
    assert!(
        plain.off().await.is_empty(),
        "without forks.json the AVD runs"
    );
    std::fs::write(
        home.join("forks.json"),
        r#"[{"id":"android:emulator-5570","of":"avd:Pixel_Fake","name":"Pixel_Fake (fork 1)","number":1}]"#,
    )
    .unwrap();
    let source = AdbSource::new(Adb::local(&addr, "adb"))
        .with_avd_home(avd_home(dir.path(), &["Pixel_Fake"]))
        .with_emulator(fake_emulator(dir.path()))
        .with_home(home);
    let off: Vec<String> = source.off().await.into_iter().map(|d| d.id).collect();
    assert_eq!(off, ["avd:Pixel_Fake"]);
    let booted = source.boot("avd:Pixel_Fake").await.unwrap().unwrap();
    assert!(!booted.already);
    assert_ne!(booted.device.id, "android:emulator-5570");
    let args = std::fs::read_to_string(dir.path().join("args.txt")).unwrap();
    assert!(!args.contains("-read-only"), "{args}");
}

/// When one copy of several stops before it booted, the copies already up are stopped through their consoles, and
/// the one that stopped is not: its console port may be another emulator's by then (decision D1140).
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_fork_that_fails_stops_the_copies_it_started_and_never_the_port_of_one_that_exited() {
    let _one = PORTS.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let _stops = Stops(dir.path().into());
    let serials: Serials = Arc::new(Mutex::new(vec!["emulator-5554".into()]));
    let addr = adb_server(serials.clone()).await;
    let source = Arc::new(
        AdbSource::new(Adb::local(&addr, "adb"))
            .with_avd_home(avd_home(dir.path(), &["Pixel_Fake"]))
            .with_emulator(fake_emulator(dir.path())),
    );
    let forking = tokio::spawn({
        let source = source.clone();
        async move {
            let names = ["a".to_string(), "b".to_string()];
            source.fork("android:emulator-5554", &names, false).await
        }
    });
    let args = dir.path().join("args.txt");
    let ports: Vec<u16> = loop {
        let text = std::fs::read_to_string(&args).unwrap_or_default();
        let mut ports: Vec<u16> = text
            .lines()
            .filter_map(|l| {
                let words: Vec<&str> = l.split_whitespace().collect();
                let at = words.iter().position(|w| *w == "-port")?;
                words.get(at + 1)?.parse().ok()
            })
            .collect();
        if ports.len() == 2 {
            ports.sort();
            break ports;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    let (up, dead) = (ports[0], ports[1]);
    let killed = console(up, serials.clone()).await;
    let other = TcpListener::bind(("127.0.0.1", dead)).await.unwrap();
    serials.lock().unwrap().push(format!("emulator-{up}"));
    std::fs::write(dir.path().join(format!("die-{dead}")), "").unwrap();
    let e = forking.await.unwrap().err().expect("the fork failed");
    let said = format!("{e:?}");
    assert!(said.contains("PANIC: told to stop"), "{said}");
    assert!(!said.contains("fork the AVD while it is off"), "{said}");
    assert_eq!(
        killed.await.unwrap().last().map(String::as_str),
        Some("kill")
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(300), other.accept())
            .await
            .is_err(),
        "the port of the copy that exited was not touched"
    );
    assert_eq!(*serials.lock().unwrap(), ["emulator-5554"]);
}

/// `fork --stop` stops the AVD's own emulator through its console before the read-only copies start, as the emulator
/// refuses them beside one that writes the AVD, and never a running fork of it (decision D1163).
#[tokio::test(flavor = "multi_thread")]
async fn fork_with_stop_stops_the_avds_own_emulator_first_and_no_fork_of_it() {
    let _one = PORTS.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let _stops = Stops(dir.path().into());
    let serials: Serials = Arc::new(Mutex::new(vec!["emulator-5578".into()]));
    let (own, killed) = console_anywhere(serials.clone()).await;
    let own = format!("emulator-{own}");
    serials.lock().unwrap().insert(0, own.clone());
    let addr = adb_server(serials.clone()).await;
    boots(dir.path(), serials.clone());
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(
        home.join("forks.json"),
        r#"[{"id":"android:emulator-5578","of":"avd:Pixel_Fake","name":"Pixel_Fake (fork 1)","number":1}]"#,
    )
    .unwrap();
    let source = AdbSource::new(Adb::local(&addr, "adb"))
        .with_avd_home(avd_home(dir.path(), &["Pixel_Fake"]))
        .with_emulator(fake_emulator(dir.path()))
        .with_home(home);
    let made = source
        .fork(
            &format!("android:{own}"),
            &["Pixel_Fake (fork 2)".to_string()],
            true,
        )
        .await
        .unwrap();
    let said = tokio::time::timeout(Duration::from_secs(5), killed)
        .await
        .expect("the AVD's own emulator was never told to stop")
        .unwrap();
    assert_eq!(said.last().map(String::as_str), Some("kill"));
    assert_eq!(made.stopped, [format!("android:{own}")]);
    let args = std::fs::read_to_string(dir.path().join("args.txt")).unwrap();
    assert!(args.contains("-read-only"), "{args}");
    let left = serials.lock().unwrap().clone();
    assert!(!left.contains(&own), "{left:?}");
    assert!(left.contains(&"emulator-5578".to_string()), "{left:?}");
}

/// `fork --stop` also stops an emulator of the AVD that is still starting (adb lists it offline, so only its console
/// says its AVD), and starts no copy until the AVD's lock files are gone: the stopped emulator is still saving its
/// quickboot snapshot (decision D1163).
#[tokio::test(flavor = "multi_thread")]
async fn fork_with_stop_stops_a_starting_emulator_of_the_avd_and_waits_for_its_locks() {
    let _one = PORTS.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let _stops = Stops(dir.path().into());
    let serials: Serials = Arc::new(Mutex::new(vec![]));
    let (starting, killed) = console_anywhere(serials.clone()).await;
    serials
        .lock()
        .unwrap()
        .push(format!("emulator-{starting} offline"));
    let addr = adb_server(serials.clone()).await;
    boots(dir.path(), serials.clone());
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let avds = dir.path().join("avd");
    let avd_dir = dir.path().join("disks").join("Pixel_Fake.avd");
    std::fs::create_dir_all(&avds).unwrap();
    std::fs::create_dir_all(&avd_dir).unwrap();
    std::fs::write(
        avds.join("Pixel_Fake.ini"),
        format!("path={}\ntarget=android-37.0\n", avd_dir.display()),
    )
    .unwrap();
    let lock = avd_dir.join("multiinstance.lock");
    std::fs::write(&lock, "").unwrap();
    let source = AdbSource::new(Adb::local(&addr, "adb"))
        .with_avd_home(avds)
        .with_emulator(fake_emulator(dir.path()))
        .with_home(home);
    let forking = tokio::spawn(async move {
        source
            .fork("avd:Pixel_Fake", &["Pixel_Fake (fork 1)".to_string()], true)
            .await
    });
    let said = tokio::time::timeout(Duration::from_secs(5), killed)
        .await
        .expect("the starting emulator was never told to stop")
        .unwrap();
    assert!(said.contains(&"avd name".to_string()), "{said:?}");
    assert_eq!(said.last().map(String::as_str), Some("kill"));
    let held_until = std::time::Instant::now() + Duration::from_secs(5);
    while std::time::Instant::now() < held_until {
        assert!(
            !dir.path().join("args.txt").exists(),
            "a copy started while the AVD was locked"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    std::fs::remove_file(&lock).unwrap();
    let made = tokio::time::timeout(Duration::from_secs(30), forking)
        .await
        .expect("the fork never finished")
        .unwrap()
        .unwrap();
    assert_eq!(made.stopped, [format!("android:emulator-{starting}")]);
    let args = std::fs::read_to_string(dir.path().join("args.txt")).unwrap();
    assert!(args.contains("-read-only"), "{args}");
}
