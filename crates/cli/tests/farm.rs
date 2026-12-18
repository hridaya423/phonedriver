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

/// Every method the daemon hands to a device's actor is also one the farm sends to a host (D556).
#[test]
fn every_method_that_runs_on_a_device_is_routed_to_a_host() {
    for method in phonedriver::daemon::ACTOR_METHODS {
        assert!(phonedriver::daemon::routed_to_a_host(method), "{method}");
    }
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
