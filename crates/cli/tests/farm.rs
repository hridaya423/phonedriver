use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use phonedriver::client::Client;
use phonedriver::daemon::{Config, Daemon, DeviceSource, Listed};
use phonedriver::farm::bridge;
use phonedriver::farm::link::{Connect, Transport};
use phonedriver_core::device::{Device, DeviceCore};
use phonedriver_core::error::Error;
use phonedriver_core::testing::{Call, FakeDevice};
use serde_json::{Value, json};
use tokio::task::JoinHandle;

use crate::fakes;

struct One {
    id: String,
    model: String,
    device: Arc<FakeDevice>,
    shows: Arc<dyn Device>,
}

#[async_trait]
impl DeviceSource for One {
    async fn list(&self) -> Result<Vec<Listed>, Error> {
        Ok(vec![Listed {
            id: self.id.clone(),
            model: self.model.clone(),
            os: Some("FakeOS 1".into()),
            tier: "fake".into(),
            capabilities: self.device.info().capabilities,
        }])
    }

    async fn connect(&self, _id: &str) -> Result<Arc<dyn Device>, Error> {
        Ok(self.shows.clone())
    }
}

fn local_socket(home: &Path, name: &str) -> PathBuf {
    if cfg!(windows) {
        let scope = home.file_name().unwrap().to_string_lossy();
        PathBuf::from(format!(
            r"\\.\pipe\phonedriver-test-{}-{scope}-{name}",
            std::process::id()
        ))
    } else {
        home.join(name)
    }
}

struct Machine {
    daemon: Arc<Daemon>,
    device: Arc<FakeDevice>,
    socket: PathBuf,
    home: tempfile::TempDir,
    _serving: JoinHandle<std::io::Result<()>>,
}

async fn machine(id: &str, model: &str, labels: &[&str]) -> Machine {
    machine_showing(id, model, vec![fakes::tree(labels)]).await
}

async fn machine_showing(
    id: &str,
    model: &str,
    trees: Vec<phonedriver_core::raw::RawTree>,
) -> Machine {
    let device = Arc::new(FakeDevice::new(trees).with_id(id).with_screenshot(
        phonedriver_core::device::Image {
            width: 360,
            height: 800,
            format: phonedriver_core::device::ImageFormat::Png,
            bytes: fakes::PNG.to_vec(),
        },
    ));
    device.with_recorder();
    let home = tempfile::tempdir().unwrap();
    let daemon = Daemon::new(
        Arc::new(One {
            id: id.into(),
            model: model.into(),
            device: device.clone(),
            shows: device.clone(),
        }),
        Config {
            home: home.path().to_path_buf(),
        },
    );
    let socket = local_socket(home.path(), "d.sock");
    let serving = tokio::spawn(daemon.clone().serve(socket.clone()));
    for _ in 0..200 {
        if phonedriver::daemon::socket::connect(&socket).await.is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    Machine {
        daemon,
        device,
        socket,
        home,
        _serving: serving,
    }
}

type Kills = Arc<Mutex<Vec<JoinHandle<std::io::Result<()>>>>>;

fn pipe_to(host: &Machine, kills: Kills) -> Connect {
    let socket = host.socket.clone();
    let home = host.home.path().to_path_buf();
    Arc::new(move || {
        let socket = socket.clone();
        let home = home.clone();
        let kills = kills.clone();
        Box::pin(async move {
            let (agent, host) = tokio::io::duplex(1 << 20);
            let (agent_read, agent_write) = tokio::io::split(agent);
            let (host_read, host_write) = tokio::io::split(host);
            kills.lock().unwrap().push(tokio::spawn(bridge::serve(
                host_read, host_write, socket, home,
            )));
            Ok(Transport {
                read: Box::new(agent_read),
                write: Box::new(agent_write),
                stderr: Default::default(),
                keep: Box::new(()),
            })
        })
    })
}

fn saying(output: &'static str, stderr: &'static str) -> Connect {
    Arc::new(move || {
        Box::pin(async move {
            Ok(Transport {
                read: Box::new(output.as_bytes()),
                write: Box::new(tokio::io::sink()),
                stderr: Arc::new(Mutex::new(vec![stderr.to_string()])),
                keep: Box::new(()),
            })
        })
    })
}

struct Farm {
    local: Machine,
    hosts: Vec<Machine>,
    kills: Kills,
    client: Client,
}

async fn farm(local: (&str, &str), hosts: &[(&str, &str, &str)]) -> Farm {
    let local = machine(local.0, local.1, &["Local"]).await;
    let kills: Kills = Default::default();
    let mut machines = Vec::new();
    for (name, id, model) in hosts {
        let host = machine(id, model, &["Remote one", "Remote two"]).await;
        local
            .daemon
            .farm_add(name, name, pipe_to(&host, kills.clone()))
            .await
            .unwrap();
        machines.push(host);
    }
    let client = Client::connect_to(&local.socket, "farm-test")
        .await
        .unwrap();
    Farm {
        local,
        hosts: machines,
        kills,
        client,
    }
}

fn taps(device: &FakeDevice) -> usize {
    device
        .calls()
        .iter()
        .filter(|c| matches!(c, Call::Gesture(_)))
        .count()
}

fn ids(devices: &Value) -> Vec<String> {
    devices
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["id"].as_str().unwrap().to_string())
        .collect()
}

#[tokio::test]
async fn devices_lists_this_machine_and_each_host_with_the_host_before_the_id() {
    let mut f = farm(
        ("fake:local", "Local phone"),
        &[
            ("winbox", "android:emu-1", "Pixel"),
            ("minibox", "sim:ABC", "iPhone"),
        ],
    )
    .await;
    let devices = f.client.call("devices", json!({})).await.unwrap();
    assert_eq!(
        ids(&devices),
        ["fake:local", "minibox/sim:ABC", "winbox/android:emu-1"]
    );
}

#[tokio::test]
async fn a_call_for_a_host_device_is_done_by_that_host_and_not_by_this_machine() {
    let mut f = farm(
        ("fake:local", "Local phone"),
        &[("winbox", "android:emu-1", "Pixel")],
    )
    .await;
    let seen = f
        .client
        .call("snapshot", json!({"device": "winbox/android:emu-1"}))
        .await
        .unwrap();
    assert!(
        seen["text"].as_str().unwrap().contains("Remote one"),
        "{seen}"
    );
    f.client
        .call(
            "act",
            json!({"device": "winbox/android:emu-1", "action": {"kind": "tap", "target": {"ref": "e2"}}}),
        )
        .await
        .unwrap();
    assert_eq!(taps(&f.hosts[0].device), 1);
    assert_eq!(taps(&f.local.device), 0);
}

#[tokio::test]
async fn a_bare_id_that_one_host_has_goes_to_it_and_a_local_one_stays_local() {
    let mut f = farm(
        ("fake:local", "Local phone"),
        &[("winbox", "android:emu-1", "Pixel")],
    )
    .await;
    let tapped = json!({"action": {"kind": "tap", "target": {"ref": "e2"}}});
    f.client
        .call("snapshot", json!({"device": "android:emu-1"}))
        .await
        .unwrap();
    f.client
        .call(
            "act",
            json!({"device": "android:emu-1", "action": tapped["action"]}),
        )
        .await
        .unwrap();
    assert_eq!((taps(&f.hosts[0].device), taps(&f.local.device)), (1, 0));
    f.client
        .call("snapshot", json!({"device": "fake:local"}))
        .await
        .unwrap();
    f.client
        .call(
            "act",
            json!({"device": "fake:local", "action": {"kind": "tap", "target": {"ref": "e1"}}}),
        )
        .await
        .unwrap();
    assert_eq!((taps(&f.hosts[0].device), taps(&f.local.device)), (1, 1));
}

#[tokio::test]
async fn with_no_device_named_two_machines_are_refused_listing_each_as_host_slash_id() {
    let mut f = farm(
        ("fake:local", "Local phone"),
        &[("winbox", "android:emu-1", "Pixel")],
    )
    .await;
    let e = f.client.call("snapshot", json!({})).await.unwrap_err();
    assert_eq!(e.exit_code(), 1);
    let said = format!("{} {}", e.message(), e.hint().unwrap_or_default());
    assert!(
        said.contains("2 devices")
            && said.contains("winbox/android:emu-1")
            && said.contains("fake:local"),
        "{said}"
    );
}

#[tokio::test]
async fn with_no_local_device_the_one_host_device_is_the_default() {
    let host = machine("android:emu-1", "Pixel", &["Remote one"]).await;
    let home = tempfile::tempdir().unwrap();
    let bare = Daemon::new(
        Arc::new(NoDevices),
        Config {
            home: home.path().to_path_buf(),
        },
    );
    bare.farm_add("winbox", "winbox", pipe_to(&host, Default::default()))
        .await
        .unwrap();
    let socket = local_socket(home.path(), "bare.sock");
    tokio::spawn(bare.clone().serve(socket.clone()));
    let mut client = loop {
        match Client::connect_to(&socket, "farm-test").await {
            Ok(c) => break c,
            Err(_) => tokio::time::sleep(Duration::from_millis(10)).await,
        }
    };
    let seen = client.call("snapshot", json!({})).await.unwrap();
    assert!(
        seen["text"].as_str().unwrap().contains("Remote one"),
        "{seen}"
    );
}

struct NoDevices;

#[async_trait]
impl DeviceSource for NoDevices {
    async fn list(&self) -> Result<Vec<Listed>, Error> {
        Ok(vec![])
    }

    async fn connect(&self, id: &str) -> Result<Arc<dyn Device>, Error> {
        Err(Error::DeviceGone { id: id.into() })
    }
}

#[tokio::test]
async fn a_host_whose_link_dropped_says_so_and_the_next_call_reconnects() {
    let mut f = farm(
        ("fake:local", "Local phone"),
        &[("winbox", "android:emu-1", "Pixel")],
    )
    .await;
    f.client
        .call("snapshot", json!({"device": "winbox/android:emu-1"}))
        .await
        .unwrap();
    for kill in f.kills.lock().unwrap().drain(..) {
        kill.abort();
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    let first = f
        .client
        .call("snapshot", json!({"device": "winbox/android:emu-1"}))
        .await;
    match first {
        Ok(_) => {}
        Err(e) => {
            assert!(e.message().contains("winbox"), "{}", e.message());
            assert_eq!(e.exit_code(), 4);
            let next = f
                .client
                .call("snapshot", json!({"device": "winbox/android:emu-1"}))
                .await;
            next.unwrap();
        }
    }
}

#[tokio::test]
async fn a_host_on_another_version_is_refused_naming_both_versions() {
    let local = machine("fake:local", "x", &["Local"]).await;
    let why = local
        .daemon
        .farm_add(
            "winbox",
            "winbox",
            saying("{\"farm\":1,\"version\":\"0.1.9\"}\n", ""),
        )
        .await
        .unwrap_err();
    assert!(
        why.contains("0.1.9") && why.contains(phonedriver::wire::VERSION) && why.contains("winbox"),
        "{why}"
    );
}

#[tokio::test]
async fn a_host_whose_phonedriver_has_no_stdio_flag_is_told_to_update() {
    let local = machine("fake:local", "x", &["Local"]).await;
    let why = local
        .daemon
        .farm_add(
            "winbox",
            "winbox",
            saying("", "error: unexpected argument '--stdio' found"),
        )
        .await
        .unwrap_err();
    assert!(
        why.contains("too old for the farm") && why.contains("winbox"),
        "{why}"
    );
}

#[tokio::test]
async fn text_typed_for_a_host_device_stays_off_this_machines_disk() {
    let mut f = farm(
        ("fake:local", "Local phone"),
        &[("winbox", "android:emu-1", "Pixel")],
    )
    .await;
    f.client
        .call("snapshot", json!({"device": "winbox/android:emu-1"}))
        .await
        .unwrap();
    let typed = f
        .client
        .call(
            "act",
            json!({"device": "winbox/android:emu-1", "secret": true,
                   "action": {"kind": "type", "text": "hunter2-needle", "target": {"ref": "e2"}}}),
        )
        .await;
    let _ = typed;
    let mut found = Vec::new();
    let mut stack = vec![f.local.home.path().to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if std::fs::read(&path)
                .is_ok_and(|b| String::from_utf8_lossy(&b).contains("hunter2-needle"))
            {
                found.push(path);
            }
        }
    }
    assert!(found.is_empty(), "{found:?}");
}

fn under(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            if entry.path().is_dir() {
                stack.push(entry.path());
            } else {
                found.push(entry.path());
            }
        }
    }
    found
}

#[tokio::test]
async fn a_screenshot_through_a_host_names_a_file_on_this_machine_with_the_picture_in_it() {
    let mut f = farm(
        ("fake:local", "Local phone"),
        &[("winbox", "android:emu-1", "Pixel")],
    )
    .await;
    f.client
        .call("snapshot", json!({"device": "winbox/android:emu-1"}))
        .await
        .unwrap();
    let shot = f
        .client
        .call("screenshot", json!({"device": "winbox/android:emu-1"}))
        .await
        .unwrap();
    let path = PathBuf::from(shot["path"].as_str().unwrap());
    assert!(path.starts_with(f.local.home.path()), "{path:?}");
    assert_eq!(std::fs::read(&path).unwrap(), fakes::PNG);
}

#[tokio::test]
async fn a_recording_through_a_host_lands_where_the_person_said_and_its_reply_says_so() {
    let mut f = farm(
        ("fake:local", "Local phone"),
        &[("winbox", "android:emu-1", "Pixel")],
    )
    .await;
    let out = tempfile::tempdir().unwrap();
    let wanted = out.path().join("mine.mp4");
    let started = f
        .client
        .call(
            "record",
            json!({"device": "winbox/android:emu-1", "action": "start", "path": wanted}),
        )
        .await
        .unwrap();
    assert_eq!(started["path"], json!(wanted.display().to_string()));
    let stopped = f
        .client
        .call(
            "record",
            json!({"device": "winbox/android:emu-1", "action": "stop"}),
        )
        .await
        .unwrap();
    assert_eq!(stopped["path"], json!(wanted.display().to_string()));
    assert_eq!(std::fs::read(&wanted).unwrap(), b"video");
    assert!(
        !under(f.hosts[0].home.path()).iter().any(|p| p == &wanted),
        "the host did not write at a path of this machine"
    );
}

#[tokio::test]
async fn files_cross_the_link_both_ways_and_the_host_keeps_nothing() {
    let mut f = farm(
        ("fake:local", "Local phone"),
        &[("winbox", "android:emu-1", "Pixel")],
    )
    .await;
    let folder = tempfile::tempdir().unwrap();
    std::fs::write(folder.path().join("cat.png"), b"abc").unwrap();
    f.hosts[0]
        .device
        .with_file("/sdcard/Download/report.pdf", b"from the phone");
    let pushed = f
        .client
        .call(
            "files",
            json!({"device": "winbox/android:emu-1", "folder": folder.path(), "push": "cat.png", "approval": "autonomous"}),
        )
        .await
        .unwrap();
    assert_eq!(pushed["pushed"], "cat.png");
    assert_eq!(
        f.hosts[0].device.file("/sdcard/Pictures/cat.png").unwrap(),
        b"abc"
    );
    let pulled = f
        .client
        .call(
            "files",
            json!({"device": "winbox/android:emu-1", "folder": folder.path(), "pull": "Download/report.pdf", "approval": "autonomous"}),
        )
        .await
        .unwrap();
    assert_eq!(pulled["file"], "report.pdf");
    assert_eq!(
        std::fs::read(folder.path().join("report.pdf")).unwrap(),
        b"from the phone"
    );
    tokio::time::sleep(Duration::from_millis(200)).await;
    let left: Vec<PathBuf> = under(&f.hosts[0].home.path().join("tmp"))
        .into_iter()
        .filter(|p| p.to_string_lossy().contains("farm-"))
        .collect();
    assert!(left.is_empty(), "{left:?}");
}

#[tokio::test]
async fn the_link_serves_only_files_under_the_hosts_tmp_folder() {
    let host = machine("android:emu-1", "Pixel", &["Remote one"]).await;
    let link =
        phonedriver::farm::link::Link::new("winbox", "winbox", pipe_to(&host, Default::default()));
    link.start().await.unwrap();
    std::fs::create_dir_all(host.home.path().join("tmp")).unwrap();
    let secret = host.home.path().join("policy.toml");
    std::fs::write(&secret, b"not for the link").unwrap();
    let dest = tempfile::tempdir().unwrap();
    for asked in [
        secret.clone(),
        host.home.path().join("tmp").join("..").join("policy.toml"),
    ] {
        let refused = link
            .get(&asked.display().to_string(), &dest.path().join("out"))
            .await
            .unwrap_err();
        assert!(
            refused.contains("outside the host's tmp folder"),
            "{refused}"
        );
    }
    assert!(!dest.path().join("out").exists());
    let inside = host.home.path().join("tmp").join("ok.txt");
    std::fs::write(&inside, b"fine").unwrap();
    link.get(&inside.display().to_string(), &dest.path().join("out"))
        .await
        .unwrap();
    assert_eq!(std::fs::read(dest.path().join("out")).unwrap(), b"fine");
}

#[tokio::test]
async fn a_live_page_sees_a_hosts_device_and_what_an_agent_does_on_it() {
    let f = farm(
        ("fake:local", "Local phone"),
        &[("winbox", "android:emu-1", "Pixel")],
    )
    .await;
    let mut page = Client::connect_to_as(&f.local.socket, "live-page", "live")
        .await
        .unwrap();
    let state = page.call("watch", json!({})).await.unwrap();
    assert!(
        ids(&state["devices"]).contains(&"winbox/android:emu-1".to_string()),
        "{state}"
    );
    let mut agent = Client::connect_to(&f.local.socket, "agent").await.unwrap();
    let device = json!("winbox/android:emu-1");
    agent
        .call("snapshot", json!({"device": device}))
        .await
        .unwrap();
    agent
        .call(
            "act",
            json!({"device": device, "action": {"kind": "tap", "target": {"ref": "e2"}}}),
        )
        .await
        .unwrap();
    let mut seen = Vec::new();
    for _ in 0..20 {
        let event = tokio::time::timeout(Duration::from_secs(5), page.event())
            .await
            .expect("an event within 5 s")
            .unwrap();
        seen.push(event.clone());
        if event["device"] == device {
            return;
        }
    }
    panic!("no event named the host's device: {seen:?}");
}

#[tokio::test]
async fn the_calls_that_name_no_device_still_answer_when_two_machines_have_one() {
    let mut f = farm(
        ("fake:local", "Local phone"),
        &[("winbox", "android:emu-1", "Pixel")],
    )
    .await;
    f.client.call("hidden", json!({})).await.unwrap();
    f.client.call("release", json!({})).await.unwrap();
    f.client.call("watch", json!({})).await.unwrap();
}

#[tokio::test]
async fn a_live_pages_screen_of_a_host_device_arrives_as_the_host_makes_it() {
    let f = farm(
        ("fake:local", "Local phone"),
        &[("winbox", "android:emu-1", "Pixel")],
    )
    .await;
    let mut agent = Client::connect_to(&f.local.socket, "agent").await.unwrap();
    agent
        .call("snapshot", json!({"device": "winbox/android:emu-1"}))
        .await
        .unwrap();
    let mut page = Client::connect_to_as(&f.local.socket, "live-screen", "live")
        .await
        .unwrap();
    let started = page
        .call("video", json!({"device": "winbox/android:emu-1"}))
        .await
        .unwrap();
    assert_eq!(started["device"], "winbox/android:emu-1", "{started}");
    let mut frames = 0;
    for _ in 0..3 {
        let (method, p) = tokio::time::timeout(Duration::from_secs(5), page.notification())
            .await
            .expect("a frame within 5 s")
            .unwrap();
        if method == "video" {
            assert_eq!(p["w"], 360, "{p}");
            frames += 1;
        }
    }
    assert!(frames >= 1);
}

fn list_tree(labels: &[&str]) -> phonedriver_core::raw::RawTree {
    let mut nodes = vec![
        r#"{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}"#
            .to_string(),
        r#"{"p":0,"w":1,"cls":"androidx.recyclerview.widget.RecyclerView","b":[0,100,360,700],"f":"vVeS","a":["scroll_down"],"coll":{"rows":1000,"cols":1}}"#
            .to_string(),
    ];
    for (i, l) in labels.iter().enumerate() {
        let top = 100 + 50 * i as i32;
        nodes.push(format!(
            r#"{{"p":1,"w":1,"cls":"android.widget.TextView","text":"{l}","b":[0,{top},360,{}],"f":"vVe"}}"#,
            top + 50
        ));
    }
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}}],"nodes":[{}]}}"#,
        nodes.join(",")
    );
    phonedriver_core::raw::RawTree::from_android_json(
        &json,
        phonedriver_core::geometry::Scale { density: 1.0 },
    )
    .unwrap()
}

fn drags(device: &FakeDevice) -> usize {
    device
        .calls()
        .iter()
        .filter(|c| matches!(c, Call::Gesture(_)))
        .count()
}

#[tokio::test]
async fn a_scroll_stops_on_the_host_between_drags_when_its_client_goes_away() {
    let rows: Vec<String> = (0..60).map(|i| format!("Row {i}")).collect();
    let trees = (0..60)
        .map(|i| {
            list_tree(&[
                rows[i].as_str(),
                rows[i + 1 - usize::from(i == 59)].as_str(),
            ])
        })
        .collect();
    let local = machine("fake:local", "Local phone", &["Local"]).await;
    let host = machine_showing("android:emu-1", "Pixel", trees).await;
    let kills: Kills = Default::default();
    local
        .daemon
        .farm_add("winbox", "winbox", pipe_to(&host, kills))
        .await
        .unwrap();
    let device = "winbox/android:emu-1";
    let mut agent = Client::connect_to(&local.socket, "s").await.unwrap();
    agent
        .call("snapshot", json!({"device": device}))
        .await
        .unwrap();
    let stream = phonedriver::daemon::socket::connect(&local.socket)
        .await
        .unwrap();
    let (read, mut write) = tokio::io::split(stream);
    let hello = json!({"jsonrpc": "2.0", "id": 0, "method": "hello", "params": {"version": phonedriver::wire::VERSION, "client": "cli", "progress": false, "session": "s"}});
    let scroll = json!({"jsonrpc": "2.0", "id": 1, "method": "act", "params": {"session": "s", "device": device, "action": {"kind": "scroll", "direction": "down", "until": {"text": "Never appears"}, "max": 50}}});
    use tokio::io::AsyncWriteExt;
    write
        .write_all(format!("{hello}\n{scroll}\n").as_bytes())
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(600)).await;
    let before = drags(&host.device);
    assert!(before >= 1, "the scroll had not begun on the host");
    drop(write);
    drop(read);
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let stopped = drags(&host.device);
    tokio::time::sleep(Duration::from_millis(2000)).await;
    let later = drags(&host.device);
    assert!(
        stopped == later && later < 15,
        "{before} drags had gone out when the client left; {stopped} after 1.5 s and {later} after 3.5 s: the host kept scrolling"
    );
}

/// `env` and `shot` (`mark`) reach a host's device, and a replay's pin made through a host is put back there when the
/// agent machine's client goes away (D556, D533).
#[tokio::test]
async fn env_and_shot_reach_a_hosts_device_and_a_dropped_replay_pin_is_put_back_there() {
    let mut f = farm(
        ("fake:local", "Local phone"),
        &[("winbox", "android:emulator-5554", "Pixel")],
    )
    .await;
    let host = f.hosts[0].device.clone();
    host.with_env(&[("theme", Some("light"))]);
    let theme = || host.env_values().unwrap()["theme"].clone();
    let device = "winbox/android:emulator-5554";
    f.client
        .call("mark", json!({"device": device, "name": "home"}))
        .await
        .unwrap();
    f.client
        .call(
            "env",
            json!({"device": device, "action": "set", "values": {"theme": "dark"}, "scoped": true}),
        )
        .await
        .unwrap();
    assert_eq!(theme().as_deref(), Some("dark"));
    drop(f.client);
    for _ in 0..200 {
        if theme().as_deref() == Some("light") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(theme().as_deref(), Some("light"));
}

/// Every method the daemon hands to a device's actor is also one the farm sends to a host (D556).
#[test]
fn every_method_that_runs_on_a_device_is_routed_to_a_host() {
    for method in phonedriver::daemon::ACTOR_METHODS {
        assert!(phonedriver::daemon::routed_to_a_host(method), "{method}");
    }
}

/// Every command the CLI has, run for a host's device: it is either sent to the host or refused with where to run it
/// (D557). A new command fails here until it is listed.
#[tokio::test(flavor = "multi_thread")]
async fn every_command_either_reaches_a_hosts_device_or_says_to_run_it_on_the_host() {
    let f = farm(
        ("fake:local", "Local phone"),
        &[("winbox", "android:emulator-5554", "Pixel")],
    )
    .await;
    f.hosts[0].device.with_env(&[("theme", Some("light"))]);
    let help = std::process::Command::new(assert_cmd::cargo::cargo_bin("phonedriver"))
        .arg("--help")
        .output()
        .unwrap();
    let help = String::from_utf8(help.stdout).unwrap();
    let commands: Vec<&str> = help
        .lines()
        .skip_while(|l| *l != "Commands:")
        .skip(1)
        .take_while(|l| !l.is_empty())
        .filter_map(|l| l.split_whitespace().next())
        .filter(|w| *w != "help")
        .collect();
    assert!(commands.len() > 50, "{commands:?}");
    let scratch = tempfile::tempdir().unwrap();
    std::fs::write(
        scratch.path().join("r.steps"),
        "{\"method\":\"shot\",\"params\":{\"name\":\"home\"}}\n",
    )
    .unwrap();
    const REFUSED: &[&str] = &[
        "boot",
        "fork",
        "doctor",
        "wifi",
        "init",
        "start",
        "ios",
        "diff-builds",
    ];
    const NAMES_NO_DEVICE: &[&str] = &["devices", "daemon", "farm", "live", "skill", "version"];
    let runs: &[(&str, &[&str])] = &[
        ("checkpoint", &["list"]),
        ("snapshot", &[]),
        ("screenshot", &["s.png"]),
        ("tap", &["Remote one"]),
        ("drag", &["1,1", "2,2"]),
        ("pinch", &["out"]),
        ("launch", &["Shop"]),
        ("open", &["https://example.com"]),
        ("apps", &[]),
        ("swipe", &["up"]),
        ("scroll", &["down", "--max", "1"]),
        ("where", &["Remote one"]),
        ("find", &["Remote"]),
        ("type", &["hello"]),
        ("set", &["Remote one=on"]),
        ("clear", &["Remote one"]),
        ("shell", &["echo hi"]),
        ("save", &["saved.steps"]),
        ("replay", &["r.steps"]),
        ("assert", &["text", "Remote one"]),
        ("dev", &["absent.apk", "--once"]),
        ("teach", &["--stop"]),
        ("record", &["stop"]),
        ("demo", &[]),
        ("env", &[]),
        (
            "diff-builds",
            &["r.steps", "--old", "a.apk", "--new", "b.apk"],
        ),
        ("matrix", &["r.steps", "--theme", "dark"]),
        (
            "store-shots",
            &["run", "r.steps", "--sizes", "android-phone"],
        ),
        ("logs", &[]),
        ("sensor", &["network"]),
        ("notifications", &[]),
        ("page", &[]),
        ("setting", &["get", "dark"]),
        ("files", &["list"]),
        ("clipboard", &[]),
        ("press", &["home"]),
        ("back", &[]),
        ("home", &[]),
        ("wait", &["Remote one"]),
        ("check", &["Remote one"]),
        ("batch", &["snapshot"]),
        ("expect", &[]),
        ("release", &[]),
        ("resume", &[]),
        ("bug", &["--md"]),
        ("mcp", &[]),
        ("expose", &["com.example", "--list"]),
        ("perf", &[]),
        ("profile", &["rm"]),
        ("storage", &["com.example"]),
        ("drain", &["com.example", "--begin"]),
        ("routes", &["com.example"]),
    ];
    let more: &[(&str, &[&str])] = &[
        ("checkpoint", &["rewind", "home"]),
        ("sensor", &["camera", "clear"]),
        ("sensor", &["location", "-33.86,151.20"]),
        ("store-shots", &["mark", "home"]),
        ("bug", &["--html"]),
    ];
    let mut wrong = Vec::new();
    let listed = commands.iter().map(|c| (*c, None));
    let again = more.iter().map(|(c, a)| (*c, Some(*a)));
    for (command, given) in listed.chain(again) {
        let command = &command;
        let refused = REFUSED.contains(command);
        let args: &[&str] =
            match given.or_else(|| runs.iter().find(|(n, _)| n == command).map(|(_, a)| *a)) {
                Some(a) => a,
                None if refused => match *command {
                    "ios" => &["setup"],
                    "wifi" => &["on"],
                    _ => &[],
                },
                None if NAMES_NO_DEVICE.contains(command) => continue,
                None => {
                    wrong.push(format!(
                        "{command}: not listed; say whether it reaches a host"
                    ));
                    continue;
                }
            };
        let mut c = std::process::Command::new(assert_cmd::cargo::cargo_bin("phonedriver"));
        c.current_dir(scratch.path())
            .env("HOME", scratch.path())
            .env("USERPROFILE", scratch.path())
            .env("CODEX_HOME", scratch.path().join(".codex"))
            .env("APPDATA", scratch.path().join("AppData"))
            .env("XDG_CONFIG_HOME", scratch.path().join(".config"))
            .env("PHONEDRIVER_HOME", f.local.home.path())
            .env("PHONEDRIVER_SOCKET", &f.local.socket)
            .env("PHONEDRIVER_FILES", scratch.path())
            .env_remove("PHONEDRIVER_SESSION")
            .env_remove("PHONEDRIVER_DEVICE")
            .stdin(std::process::Stdio::null())
            .args(["--device", "winbox/android:emulator-5554", command])
            .args(args);
        let out = tokio::task::spawn_blocking(move || c.output().unwrap())
            .await
            .unwrap();
        let said = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let told_where = said.contains("run it on `winbox` itself");
        if refused && (out.status.success() || !told_where) {
            wrong.push(format!(
                "{command}: should be refused for a host's device: {said}"
            ));
        }
        if !refused && (told_where || said.contains("no device \"winbox/")) {
            wrong.push(format!("{command}: did not reach the host: {said}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A session's standing orders go with its actions to a host's device, as they do to a local one (D557).
#[tokio::test]
async fn a_sessions_standing_orders_go_with_its_taps_to_a_host() {
    let mut f = farm(
        ("fake:local", "Local phone"),
        &[("winbox", "android:emulator-5554", "Pixel")],
    )
    .await;
    f.client
        .call("expect", json!({"set": ["dismiss:\"No thanks\""]}))
        .await
        .unwrap();
    f.client
        .call(
            "act",
            json!({"device": "winbox/android:emulator-5554", "action": {"kind": "tap", "target": {"ref": "e2"}}}),
        )
        .await
        .ok();
    f.client
        .call(
            "snapshot",
            json!({"device": "winbox/android:emulator-5554"}),
        )
        .await
        .unwrap();
    f.client
        .call(
            "act",
            json!({"device": "winbox/android:emulator-5554", "action": {"kind": "tap", "target": {"ref": "e2"}}}),
        )
        .await
        .unwrap();
    let traced: String = under(&f.hosts[0].home.path().join("traces"))
        .iter()
        .map(|p| std::fs::read_to_string(p).unwrap_or_default())
        .collect();
    assert!(traced.contains("No thanks"), "{traced}");
}

/// A link that drops under a read says the host dropped; only a call that may have touched the device says it may
/// have happened (D558).
#[tokio::test]
async fn a_link_that_drops_under_a_read_does_not_say_the_action_may_have_happened() {
    for (method, params, touched) in [
        ("snapshot", json!({}), false),
        (
            "act",
            json!({"action": {"kind": "press", "key": "home"}}),
            true,
        ),
    ] {
        let mut f = farm(
            ("fake:local", "Local phone"),
            &[("winbox", "android:emu-1", "Pixel")],
        )
        .await;
        f.hosts[0].device.stall_trees(Duration::from_secs(5));
        let mut params = params;
        params["device"] = json!("winbox/android:emu-1");
        let kills = f.kills.clone();
        let cut = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(500)).await;
            for kill in kills.lock().unwrap().drain(..) {
                kill.abort();
            }
        });
        let said = f
            .client
            .call(method, params)
            .await
            .expect_err("the link was cut under the call")
            .message();
        cut.await.unwrap();
        assert!(
            said.contains("dropped during this call"),
            "{method}: {said}"
        );
        assert_eq!(said.contains("may or may not"), touched, "{method}: {said}");
    }
}

#[tokio::test]
async fn a_binary_screen_of_a_host_device_arrives_as_raw_frames() {
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    let f = farm(
        ("fake:local", "Local phone"),
        &[("winbox", "android:emu-1", "Pixel")],
    )
    .await;
    let mut agent = Client::connect_to(&f.local.socket, "agent").await.unwrap();
    agent
        .call("snapshot", json!({"device": "winbox/android:emu-1"}))
        .await
        .unwrap();
    let stream = phonedriver::daemon::socket::connect(&f.local.socket)
        .await
        .unwrap();
    let (read, mut write) = tokio::io::split(stream);
    let mut read = BufReader::new(read);
    let mut reply = String::new();
    for line in [
        json!({"jsonrpc": "2.0", "id": 1, "method": "hello", "params": {"version": env!("CARGO_PKG_VERSION"), "client": "live"}}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "video", "params": {"device": "winbox/android:emu-1", "binary": true}}),
    ] {
        write
            .write_all(format!("{line}\n").as_bytes())
            .await
            .unwrap();
        reply.clear();
        tokio::time::timeout(Duration::from_secs(10), read.read_line(&mut reply))
            .await
            .unwrap()
            .unwrap();
    }
    let reply: serde_json::Value = serde_json::from_str(&reply).unwrap();
    assert_eq!(reply["result"]["binary"], true, "{reply}");
    assert_eq!(reply["result"]["device"], "winbox/android:emu-1", "{reply}");
    for _ in 0..2 {
        let (flags, png) = tokio::time::timeout(Duration::from_secs(5), async {
            let len = read.read_u32().await.unwrap() as usize;
            assert!((9..1 << 20).contains(&len), "a frame of {len} bytes");
            let flags = read.read_u8().await.unwrap();
            read.read_u64().await.unwrap();
            let mut data = vec![0; len - 9];
            read.read_exact(&mut data).await.unwrap();
            (flags, data)
        })
        .await
        .expect("a raw frame within 5 s");
        assert!(flags == 8 || flags == 16, "{flags}");
        assert!(!png.is_empty());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn store_shots_on_a_hosts_android_emulator_takes_the_android_sizes() {
    let f = farm(
        ("fake:local", "Local phone"),
        &[("winbox", "android:emulator-5554", "Pixel")],
    )
    .await;
    f.hosts[0].device.with_env(&[("locale", Some("en-US"))]);
    f.hosts[0].device.with_demo(&[]);
    let steps = f.local.home.path().join("r.steps");
    std::fs::write(
        &steps,
        "{\"method\":\"shot\",\"params\":{\"name\":\"home\"}}\n",
    )
    .unwrap();
    let out = f.local.home.path().join("out");
    let mut c = std::process::Command::new(assert_cmd::cargo::cargo_bin("phonedriver"));
    c.env("PHONEDRIVER_HOME", f.local.home.path())
        .env("PHONEDRIVER_SOCKET", &f.local.socket)
        .env_remove("PHONEDRIVER_SESSION")
        .env_remove("PHONEDRIVER_DEVICE")
        .args([
            "--device",
            "winbox/android:emulator-5554",
            "store-shots",
            "run",
        ])
        .arg(&steps)
        .args(["--sizes", "android-phone", "--out"])
        .arg(&out);
    let ran = tokio::task::spawn_blocking(move || c.output().unwrap())
        .await
        .unwrap();
    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&ran.stdout),
        String::from_utf8_lossy(&ran.stderr)
    );
    let pinned = f.hosts[0].device.calls().iter().any(|c| {
        matches!(c, Call::Env(phonedriver_core::env::EnvStep::Put(v)) if v.iter().any(|(k, _)| k == "size"))
    });
    assert!(pinned && !said.contains("iPhone or iPad"), "{said}");
}

/// A network a run put a host's device on is cleared there when the agent machine's client goes: its leg to the host
/// closes, and the host puts back what that connection left, as for an `env` pin (decisions D1143, D1164).
#[tokio::test]
async fn a_scoped_network_set_through_a_host_is_cleared_there_when_the_client_goes() {
    let f = farm(
        ("fake:local", "Local phone"),
        &[("winbox", "android:emulator-5554", "Pixel")],
    )
    .await;
    let host = f.hosts[0].device.clone();
    let shaped = || {
        host.calls()
            .into_iter()
            .filter(|c| matches!(c, Call::Sensor(_)))
            .count()
    };
    let mut client = f.client;
    client
        .call(
            "network",
            json!({"device": "winbox/android:emulator-5554", "profile": "lossy", "scoped": true}),
        )
        .await
        .unwrap();
    assert_eq!(shaped(), 1);
    drop(client);
    for _ in 0..200 {
        if shaped() == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(
        matches!(
            host.calls()
                .into_iter()
                .filter(|c| matches!(c, Call::Sensor(_)))
                .nth(1),
            Some(Call::Sensor(
                phonedriver_core::sensor::SensorOp::NetworkClear
            ))
        ),
        "{:?}",
        host.calls()
    );
}

/// A link to `host` that carries what the agent machine sends at about 6 MB/s, as a slow ssh does.
fn slow_pipe_to(host: &Machine) -> Connect {
    let socket = host.socket.clone();
    let home = host.home.path().to_path_buf();
    Arc::new(move || {
        let (socket, home) = (socket.clone(), home.clone());
        Box::pin(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let (agent, far) = tokio::io::duplex(64 * 1024);
            let (agent_read, agent_write) = tokio::io::split(agent);
            let (mut far_read, far_write) = tokio::io::split(far);
            let (mut into_bridge, bridge_input) = tokio::io::duplex(64 * 1024);
            tokio::spawn(async move {
                let mut buf = vec![0u8; 64 * 1024];
                while let Ok(n) = far_read.read(&mut buf).await {
                    if n == 0 || into_bridge.write_all(&buf[..n]).await.is_err() {
                        return;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            });
            tokio::spawn(bridge::serve(bridge_input, far_write, socket, home));
            Ok(Transport {
                read: Box::new(agent_read),
                write: Box::new(agent_write),
                stderr: Default::default(),
                keep: Box::new(()),
            })
        })
    })
}

#[tokio::test]
async fn a_call_goes_through_while_a_large_file_fills_the_link() {
    use phonedriver::farm::link::{Incoming, Link};
    let host = machine("android:emu-1", "Pixel", &["Remote one"]).await;
    let link = Link::new("winbox", "winbox", slow_pipe_to(&host));
    link.start().await.unwrap();
    std::fs::create_dir_all(host.home.path().join("tmp")).unwrap();
    let dir = link.stage().await.unwrap();
    let here = tempfile::tempdir().unwrap();
    let big = here.path().join("big.bin");
    std::fs::write(&big, vec![7u8; 16 * 1024 * 1024]).unwrap();
    let to = format!("{dir}/big.bin");
    let putting = tokio::spawn({
        let (link, big, to) = (link.clone(), big.clone(), to.clone());
        async move { link.put(&big, &to).await }
    });
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!putting.is_finished(), "the file must still be crossing");
    let (events, mut told) = tokio::sync::mpsc::unbounded_channel();
    let chan = link.open("call", events).await.unwrap();
    for id in 1..=100 {
        let hello = json!({"jsonrpc": "2.0", "id": id, "method": "hello",
            "params": {"version": env!("CARGO_PKG_VERSION"), "client": "farm-test"}});
        chan.send(hello.to_string())
            .unwrap_or_else(|e| panic!("line {id} failed while the file crossed: {e}"));
    }
    let reply = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match told.recv().await {
                Some((_, Incoming::Line(line))) => {
                    let v: Value = serde_json::from_str(&line).unwrap();
                    if v["id"] == 1 {
                        return v;
                    }
                }
                other => panic!("the channel ended: {other:?}"),
            }
        }
    })
    .await
    .expect("a reply while the file crosses");
    assert!(reply["error"].is_null(), "{reply}");
    assert!(
        !putting.is_finished(),
        "the reply came while the file was still crossing"
    );
    putting.await.unwrap().unwrap();
    assert_eq!(
        std::fs::metadata(&to).unwrap().len(),
        16 * 1024 * 1024,
        "the file arrived whole"
    );
}
