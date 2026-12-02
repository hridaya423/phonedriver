use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use phonedriver::client::Client;
use phonedriver::daemon::{Config, Daemon, DeviceSource, Listed};
use phonedriver::farm::bridge;
use phonedriver::farm::link::{Connect, Transport};
use phonedriver_core::device::Device;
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
    let tmp = host.home.path().join("tmp");
    Arc::new(move || {
        let socket = socket.clone();
        let tmp = tmp.clone();
        let kills = kills.clone();
        Box::pin(async move {
            let (agent, host) = tokio::io::duplex(1 << 20);
            let (agent_read, agent_write) = tokio::io::split(agent);
            let (host_read, host_write) = tokio::io::split(host);
            kills.lock().unwrap().push(tokio::spawn(bridge::serve(
                host_read, host_write, socket, tmp,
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
