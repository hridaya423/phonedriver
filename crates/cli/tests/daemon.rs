use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use phonedriver::daemon::rpc::RpcError;
use phonedriver::daemon::{Booted, Config, Daemon, DeviceSource, Listed, named};
use phonedriver_core::device::{
    AppId, Capabilities, Device, DeviceApps, DeviceCore, DeviceEnvironment, DeviceEvent,
    DeviceFiles, DeviceInput, DeviceObserve, DeviceScreen, FieldWindow, FrameRef, Key, TextInput,
    Url, WebPage,
};
use phonedriver_core::error::{DeviceSummary, Error};
use phonedriver_core::geometry::{Point, Rect, Scale};
use phonedriver_core::raw::{NodeFlags, RawTree};
use phonedriver_core::testing::{Call, FakeDevice};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

fn tree(labels: &[&str]) -> RawTree {
    let mut nodes = vec![
        r#"{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}"#
            .to_string(),
    ];
    for (i, l) in labels.iter().enumerate() {
        let top = 100 + 100 * i as i32;
        nodes.push(format!(
            r#"{{"p":0,"w":1,"cls":"android.widget.Button","text":"{l}","b":[0,{top},360,{}],"f":"vVe","a":["tap"]}}"#,
            top + 60
        ));
    }
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}}],"nodes":[{}]}}"#,
        nodes.join(",")
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

fn field_tree(value: &str, password: bool) -> RawTree {
    let flags = if password { "vVeEFP" } else { "vVeEF" };
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}}],"nodes":[
        {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},
        {{"p":0,"w":1,"cls":"android.widget.EditText","text":"{value}","desc":"Field","b":[0,100,360,160],"f":"{flags}","a":["tap","set_text"]}}]}}"#
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

struct FakeSource {
    devices: Mutex<Vec<(Listed, Arc<FakeDevice>)>>,
    off: Mutex<Vec<DeviceSummary>>,
    never_connects: std::sync::atomic::AtomicBool,
    connects: std::sync::atomic::AtomicUsize,
}

impl FakeSource {
    fn with(trees: Vec<RawTree>) -> (Arc<FakeSource>, Arc<FakeDevice>) {
        Self::of(FakeDevice::new(trees))
    }

    fn polled(trees: Vec<RawTree>) -> (Arc<FakeSource>, Arc<FakeDevice>) {
        Self::of(FakeDevice::new(trees).lacking(Capabilities::FRAMES))
    }

    fn of(fake: FakeDevice) -> (Arc<FakeSource>, Arc<FakeDevice>) {
        let fake = Arc::new(fake);
        let source = Arc::new(FakeSource {
            devices: Mutex::new(vec![(
                Listed {
                    id: "fake:1".into(),
                    model: "Fake".into(),
                    os: Some("FakeOS 1".into()),
                    tier: "fake".into(),
                    capabilities: fake.info().capabilities,
                },
                fake.clone(),
            )]),
            off: Mutex::new(vec![]),
            never_connects: Default::default(),
            connects: Default::default(),
        });
        (source, fake)
    }
}

#[async_trait]
impl DeviceSource for FakeSource {
    async fn list(&self) -> Result<Vec<Listed>, Error> {
        Ok(self
            .devices
            .lock()
            .unwrap()
            .iter()
            .map(|(l, _)| l.clone())
            .collect())
    }

    async fn connect(&self, id: &str) -> Result<Arc<dyn Device>, Error> {
        self.connects
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if self
            .never_connects
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            std::future::pending::<()>().await;
        }
        self.devices
            .lock()
            .unwrap()
            .iter()
            .find(|(l, _)| l.id == id)
            .map(|(_, d)| d.clone() as Arc<dyn Device>)
            .ok_or(Error::NoDevice {
                requested: None,
                connected: vec![],
                unasked: vec![],
                off: vec![],
            })
    }

    async fn off(&self) -> Vec<DeviceSummary> {
        self.off.lock().unwrap().clone()
    }

    async fn boot(&self, name: &str) -> Result<Option<Booted>, Error> {
        let mut off = self.off.lock().unwrap();
        let Some(at) = off.iter().position(|d| named(name, &d.id, &d.model)) else {
            return Ok(None);
        };
        let device = off.remove(at);
        let fake = Arc::new(FakeDevice::new(vec![]));
        self.devices.lock().unwrap().push((
            Listed {
                id: device.id.clone(),
                model: device.model.clone(),
                os: Some(device.os.clone()),
                tier: "fake".into(),
                capabilities: fake.info().capabilities,
            },
            fake,
        ));
        Ok(Some(Booted {
            device,
            already: false,
        }))
    }
}

fn off_phone(id: &str, model: &str, os: &str) -> DeviceSummary {
    DeviceSummary {
        id: id.into(),
        model: model.into(),
        os: os.into(),
    }
}

#[tokio::test]
async fn boot_lists_what_is_off_and_starts_one_by_name_or_id() {
    let (source, _fake) = FakeSource::with(vec![]);
    *source.off.lock().unwrap() = vec![
        off_phone("fake:new", "Phone", "FakeOS 2"),
        off_phone("fake:old", "Phone", "FakeOS 1"),
        off_phone("fake:pad", "Pad", "FakeOS 2"),
    ];
    let (d, _home) = daemon(source);
    let listed = ok(&d, "s", "boot", json!({})).await;
    assert_eq!(
        listed["off"][0],
        json!({"id": "fake:new", "model": "Phone", "os": "FakeOS 2"})
    );
    assert_eq!(listed["off"].as_array().unwrap().len(), 3);
    let booted = ok(&d, "s", "boot", json!({"name": "phone"})).await;
    assert_eq!(
        booted,
        json!({"id": "fake:new", "model": "Phone", "os": "FakeOS 2"})
    );
    let by_id = ok(&d, "s", "boot", json!({"name": "fake:old"})).await;
    assert_eq!(by_id["id"], "fake:old");
    let ids: Vec<String> = ok(&d, "s", "devices", json!({}))
        .await
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(ids, ["fake:1", "fake:new", "fake:old"]);
    let again = ok(&d, "s", "boot", json!({"name": "Phone"})).await;
    assert_eq!(
        again,
        json!({"id": "fake:new", "model": "Phone", "os": "FakeOS 2", "already": true})
    );
    let e = err(&d, "s", "boot", json!({"name": "Watch"})).await;
    assert_eq!(
        e.message,
        "no device named \"Watch\" is off; can be started: Pad (FakeOS 2)"
    );
    ok(&d, "s", "boot", json!({"name": "pad"})).await;
    let e = err(&d, "s", "boot", json!({"name": "Watch"})).await;
    assert_eq!(
        e.message,
        "no device named \"Watch\" is off; nothing can be started"
    );
}

#[tokio::test]
async fn with_nothing_connected_a_request_is_answered_with_what_can_be_started() {
    let (source, _fake) = FakeSource::with(vec![]);
    source.devices.lock().unwrap().clear();
    *source.off.lock().unwrap() = vec![off_phone("fake:new", "Phone", "FakeOS 2")];
    let (d, _home) = daemon(source);
    let e = err(&d, "s", "snapshot", json!({})).await;
    assert_eq!(
        e.message,
        "no device is connected; can be started: Phone (FakeOS 2)"
    );
}

fn daemon(source: Arc<FakeSource>) -> (Arc<Daemon>, tempfile::TempDir) {
    let home = tempfile::tempdir().unwrap();
    let d = Daemon::new(
        source,
        Config {
            home: home.path().to_path_buf(),
        },
    );
    (d, home)
}

async fn ok(d: &Daemon, session: &str, method: &str, params: Value) -> Value {
    d.call(session, method, params)
        .await
        .unwrap_or_else(|e| panic!("{method} failed: {e:?}"))
}

async fn err(d: &Daemon, session: &str, method: &str, params: Value) -> RpcError {
    d.call(session, method, params)
        .await
        .expect_err("expected an error")
}

fn tap_ref(r: &str) -> Value {
    json!({"action": {"kind": "tap", "target": {"ref": r}}})
}

fn tap_point(x: f32, y: f32) -> Value {
    json!({"action": {"kind": "tap", "target": {"point": {"x": x, "y": y}}}})
}

fn big_frame(seq: u64) -> FrameRef {
    FrameRef {
        seq,
        shown_by: None,
        device_us: None,
        changed_area_pt2: 10_000.0,
        changed_box: Some(Rect {
            x: 0.0,
            y: 100.0,
            w: 360.0,
            h: 300.0,
        }),
    }
}

#[tokio::test]
async fn hello_accepts_the_same_version_and_rejects_another_with_32010() {
    let (source, _) = FakeSource::with(vec![tree(&["One"])]);
    let (d, _home) = daemon(source);
    let r = ok(
        &d,
        "default",
        "hello",
        json!({"version": env!("CARGO_PKG_VERSION"), "client": "test"}),
    )
    .await;
    assert_eq!(r["version"], env!("CARGO_PKG_VERSION"));
    assert!(r["pid"].as_u64().unwrap() > 0);
    let e = err(
        &d,
        "default",
        "hello",
        json!({"version": "0.0.1", "client": "test"}),
    )
    .await;
    assert_eq!(e.code, -32010);
    assert_eq!(e.data["daemon_version"], env!("CARGO_PKG_VERSION"));
}

#[tokio::test]
async fn unknown_methods_return_32601() {
    let (source, _) = FakeSource::with(vec![]);
    let (d, _home) = daemon(source);
    assert_eq!(err(&d, "default", "nope", json!({})).await.code, -32601);
}

#[tokio::test]
async fn devices_lists_fake_devices_with_tier_and_capabilities() {
    let (source, fake) = FakeSource::with(vec![]);
    let (d, _home) = daemon(source);
    let r = ok(&d, "default", "devices", json!({})).await;
    let list = r.as_array().unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0]["id"], "fake:1");
    assert_eq!(list[0]["tier"], "fake");
    assert_eq!(list[0]["leased_by"], Value::Null);
    let caps: Capabilities = serde_json::from_value(list[0]["capabilities"].clone()).unwrap();
    assert_eq!(caps, fake.info().capabilities);
}

#[tokio::test]
async fn the_header_follows_a_device_that_reports_its_own_rotation() {
    let (source, fake) = FakeSource::with(vec![tree(&["One"])]);
    let (d, _home) = daemon(source);
    let before = ok(&d, "default", "snapshot", json!({})).await;
    assert!(
        before["text"]
            .as_str()
            .unwrap()
            .contains("360x800pt · portrait")
    );
    fake.rotate_to(phonedriver_core::geometry::Size { w: 800.0, h: 360.0 });
    let after = ok(&d, "default", "snapshot", json!({})).await;
    assert!(
        after["text"]
            .as_str()
            .unwrap()
            .contains("800x360pt · landscape"),
        "{after}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_rotation_reported_just_before_an_action_is_kept() {
    let (source, fake) = FakeSource::with(vec![tree(&["One"])]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    fake.emit_during_next_tree(phonedriver_core::device::DeviceEvent::DisplayChanged {
        screen: phonedriver_core::geometry::Size { w: 800.0, h: 360.0 },
        rotation: 1,
    });
    ok(&d, "default", "act", tap_ref("e1")).await;
    let r = ok(&d, "default", "act", tap_point(700.0, 100.0)).await;
    assert!(r["summary"].as_str().unwrap().contains("700,100"), "{r}");
}

/// In Maps on a Simulator `press landscape` answered with three changed lines, and nothing said the screen was now
/// 874x402.
#[tokio::test(start_paused = true)]
async fn a_screen_that_turned_is_told_in_full_with_its_new_size() {
    let (source, fake) = FakeSource::with(vec![tree(&["A", "B", "C", "D"])]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    fake.rotate_to(phonedriver_core::geometry::Size { w: 800.0, h: 360.0 });
    let turned = ok(&d, "default", "act", press_key("landscape")).await;
    assert_eq!(turned["observation"]["kind"], "full", "{turned}");
    assert_eq!(turned["changed"], true, "{turned}");
    let text = turned["observation"]["text"].as_str().unwrap();
    assert!(text.contains("800x360pt · landscape"), "{text}");
    let tapped = ok(&d, "default", "act", tap_ref("e1")).await;
    assert_eq!(tapped["observation"]["kind"], "diff", "{tapped}");
}

#[tokio::test]
async fn an_option_the_method_does_not_have_is_refused_by_name() {
    let (source, fake) = FakeSource::with(vec![tree(&["One"])]);
    let (d, _home) = daemon(source);
    let e = err(&d, "default", "screenshot", json!({"native": true})).await;
    assert_eq!(e.code, -32602, "{e:?}");
    assert!(e.message.contains("`native`"), "{}", e.message);
    let e = err(
        &d,
        "default",
        "act",
        json!({"action": {"kind": "tap", "target": {"ref": "e1"}, "twice": true}}),
    )
    .await;
    assert!(e.message.contains("`twice`"), "{}", e.message);
    assert_eq!(fake.tree_reads(), 0);
    ok(
        &d,
        "default",
        "snapshot",
        json!({"device": "fake:1", "share": true, "display": "main"}),
    )
    .await;
}

#[tokio::test]
async fn snapshot_returns_the_rendered_text_of_the_fake_tree() {
    let (source, _) = FakeSource::with(vec![tree(&["One", "Two", "Three"])]);
    let (d, _home) = daemon(source);
    let r = ok(&d, "default", "snapshot", json!({})).await;
    let text = r["text"].as_str().unwrap();
    assert!(
        text.starts_with("device fake:1 · Fake · FakeOS 1 · 360x800pt · portrait"),
        "{text}"
    );
    assert!(text.contains("app com.example"), "{text}");
    for (i, l) in ["One", "Two", "Three"].iter().enumerate() {
        assert!(
            text.contains(&format!("@e{} button \"{l}\"", i + 1)),
            "{text}"
        );
    }
    assert_eq!(r["kind"], "full");
}

#[tokio::test]
async fn a_screen_read_in_part_says_so_in_full_and_a_whole_one_pays_nothing() {
    const CUT: &str = "\nhint: this screen was read in part, so some elements are not listed; `phonedriver screenshot` shows them, and `tap x,y` taps a point on the picture";
    let (source, fake) = FakeSource::with(vec![tree(&["One", "Two"])]);
    let (d, _home) = daemon(source);
    let whole = ok(&d, "default", "snapshot", json!({})).await;
    assert!(!whole["text"].as_str().unwrap().contains("hint"), "{whole}");
    let mut cut = tree(&["One", "Two"]);
    cut.cut = true;
    fake.set_tree(cut);
    let tapped = ok(&d, "default", "act", tap_ref("e1")).await;
    assert_eq!(tapped["observation"]["kind"], "full", "{tapped}");
    assert!(
        tapped["observation"]["text"]
            .as_str()
            .unwrap()
            .ends_with(CUT),
        "{tapped}"
    );
    let again = ok(&d, "default", "snapshot", json!({})).await;
    assert!(again["text"].as_str().unwrap().ends_with(CUT), "{again}");
    assert_eq!(again["header"]["cut"], true, "{again}");
}

#[tokio::test]
async fn a_screen_with_more_nodes_than_a_tree_keeps_says_it_was_too_large_to_list_whole() {
    let limit = phonedriver_core::raw::MAX_NODES;
    let labels: Vec<String> = (0..limit).map(|n| format!("Row {n}")).collect();
    let refs: Vec<&str> = labels.iter().map(String::as_str).collect();
    let big = tree(&refs);
    assert!(big.cut && big.nodes.len() == limit);
    let (source, _fake) = FakeSource::with(vec![big]);
    let (d, _home) = daemon(source);
    let r = ok(&d, "default", "snapshot", json!({})).await;
    let text = r["text"].as_str().unwrap();
    assert!(
        text.ends_with(&format!(
            "\nhint: this screen has more than {limit} elements and only the first are listed; `phonedriver screenshot` shows the rest, and `tap x,y` taps a point on the picture"
        )),
        "{}",
        &text[text.len().saturating_sub(300)..]
    );
    assert_eq!(r["header"]["too_large"], true, "{}", r["header"]);
}

#[tokio::test]
async fn act_tap_resolves_the_ref_on_a_fresh_tree_and_taps_its_center_in_points() {
    let (source, fake) = FakeSource::with(vec![tree(&["One", "Two", "Three"])]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let r = ok(&d, "default", "act", tap_ref("e3")).await;
    assert_eq!(r["summary"], "tapped @e3 \"Three\"", "{r}");
    assert_eq!(r["at"], json!({"x": 180.0, "y": 330.0}), "{r}");
    let Call::Gesture(g) = fake.calls().pop().unwrap() else {
        panic!("no gesture")
    };
    assert_eq!(g.fingers.len(), 1);
    assert_eq!(g.fingers[0][0].at, Point { x: 180.0, y: 330.0 });
}

#[tokio::test]
async fn act_on_a_ref_the_screen_no_longer_has_is_stale_with_the_closest_element() {
    let (source, fake) = FakeSource::with(vec![
        tree(&["One", "Two", "Three"]),
        tree(&["One", "Two", "Four", "Three"]),
        tree(&["One", "Two"]),
    ]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let moved = ok(&d, "default", "act", tap_ref("e3")).await;
    assert_eq!(moved["summary"], "tapped @e3 \"Three\"", "{moved}");
    assert_eq!(moved["at"], json!({"x": 180.0, "y": 430.0}), "{moved}");
    let e = err(&d, "default", "act", tap_ref("e3")).await;
    assert_eq!(e.code, -32006);
    assert!(
        e.data["hint"]
            .as_str()
            .unwrap()
            .contains("as you last saw it")
    );
    assert_eq!(e.data["screen"], "", "{e:?}");
    assert_eq!(fake.calls().len(), 1);
}

#[tokio::test]
async fn sessions_outlive_connections() {
    let (source, fake) = FakeSource::with(vec![tree(&["One", "Two", "Three"])]);
    let (d, home) = daemon(source);
    let path = local_socket(home.path(), "d.sock");
    let serving = tokio::spawn(d.clone().serve(path.clone()));
    wait_for_socket(&path).await;
    let a = rpc(&path, "default", "snapshot", json!({})).await;
    assert!(a["result"]["text"].as_str().unwrap().contains("@e3"), "{a}");
    let b = rpc(&path, "default", "act", tap_ref("e3")).await;
    assert!(b["result"]["ok"].as_bool().unwrap(), "{b}");
    assert_eq!(fake.calls().len(), 1);
    d.shutdown();
    serving.await.unwrap().unwrap();
}

#[tokio::test(start_paused = true)]
async fn an_agent_takes_a_device_a_terminal_session_left_idle_for_30_seconds_and_not_before() {
    let (source, _) = FakeSource::with(vec![tree(&["One"])]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    tokio::time::sleep(Duration::from_secs(29)).await;
    let busy = err(&d, "agent", "snapshot", json!({})).await;
    assert_eq!(busy.code, -32004);
    assert!(busy.data["expires_s"].as_u64().unwrap() <= 1, "{busy:?}");
    tokio::time::sleep(Duration::from_secs(2)).await;
    ok(&d, "agent", "snapshot", json!({})).await;
    let listed = ok(&d, "default", "devices", json!({})).await;
    assert_eq!(listed[0]["leased_by"], "agent");
}

/// A session whose call is running, or has just ended, is not idle. Seen on an iOS Simulator: another session took
/// the device the moment a 35 s `wait` ended, and `devices` read the holder as 33 s idle while its call ran (D693).
#[tokio::test(start_paused = true)]
async fn a_call_longer_than_30_seconds_does_not_leave_its_session_idle() {
    let (source, _) = FakeSource::with(vec![tree(&["One"])]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let call = |session: &'static str, method: &'static str, params: Value| {
        let d = d.clone();
        tokio::spawn(async move { d.call(session, method, params).await })
    };
    let never = json!({"condition": {"appears": {"text": "Never"}}, "timeout_ms": 40_000});
    let waiting = call("default", "wait", never);
    tokio::time::sleep(Duration::from_secs(33)).await;
    let listed = ok(&d, "default", "devices", json!({})).await;
    assert_eq!(listed[0]["lease_idle_s"], 0, "{listed}");
    assert_eq!(listed[0]["lease_live"], true, "{listed}");
    let queued = call("agent", "snapshot", json!({}));
    waiting.await.unwrap().expect_err("the wait times out");
    let busy = queued.await.unwrap().expect_err("the holder just finished");
    assert_eq!(busy.code, -32004, "{busy:?}");
    assert!(busy.data["idle_s"].as_u64().unwrap() <= 1, "{busy:?}");
    tokio::time::sleep(Duration::from_secs(31)).await;
    ok(&d, "agent", "snapshot", json!({})).await;
}

#[tokio::test(start_paused = true)]
async fn an_mcp_session_keeps_its_device_for_the_whole_lease() {
    let (source, _) = FakeSource::with(vec![tree(&["One"])]);
    let (d, _home) = daemon(source);
    ok(
        &d,
        "x",
        "hello",
        json!({"client": "mcp", "version": env!("CARGO_PKG_VERSION")}),
    )
    .await;
    ok(&d, "x", "snapshot", json!({})).await;
    tokio::time::sleep(Duration::from_secs(3 * 60)).await;
    let busy = err(&d, "y", "snapshot", json!({})).await;
    assert_eq!(busy.code, -32004);
}

/// The real client, as `phonedriver mcp` uses it: the session named in `hello` is the one its later calls carry, so
/// the daemon treats the MCP server as an agent and its hold is the agent lease, not the 30 s terminal hold.
#[tokio::test]
async fn the_mcp_client_registers_the_session_its_calls_carry() {
    let (source, _) = FakeSource::with(vec![tree(&["One"])]);
    let (d, home) = daemon(source);
    let path = local_socket(home.path(), "d.sock");
    let serving = tokio::spawn(d.clone().serve(path.clone()));
    wait_for_socket(&path).await;
    let mut client = phonedriver::client::Client::connect_to_as(&path, "mcp-4242", "mcp")
        .await
        .unwrap();
    client.call("snapshot", json!({})).await.unwrap();
    let busy = err(&d, "y", "snapshot", json!({})).await;
    assert_eq!(busy.code, -32004);
    assert!(
        busy.data["expires_s"].as_u64().unwrap() > 30,
        "an MCP client got the terminal hold: {busy:?}"
    );
    drop(client);
    d.shutdown();
    serving.await.unwrap().unwrap();
}

/// An MCP server of one version and a CLI of another took turns stopping each other's daemon: each `hello` that did
/// not match replaced the daemon the other was using. A daemon another client is using says so instead.
#[tokio::test]
async fn a_client_of_another_version_is_told_when_the_daemon_serves_someone_else() {
    let (source, _) = FakeSource::with(vec![tree(&["One"])]);
    let (d, home) = daemon(source);
    let alone = err(&d, "y", "hello", json!({"version": "0.0.1"})).await;
    assert_eq!(alone.code, phonedriver::daemon::rpc::VERSION_MISMATCH);
    assert_eq!(alone.data["others"], 0, "{alone:?}");
    let path = local_socket(home.path(), "d.sock");
    let serving = tokio::spawn(d.clone().serve(path.clone()));
    wait_for_socket(&path).await;
    let client = phonedriver::client::Client::connect_to_as(&path, "mcp-4242", "mcp")
        .await
        .unwrap();
    let busy = err(&d, "y", "hello", json!({"version": "0.0.1"})).await;
    assert_eq!(busy.data["others"], 1, "{busy:?}");
    let hint = busy.data["hint"].as_str().unwrap();
    assert!(hint.contains("phonedriver daemon stop"), "{hint}");
    assert!(!hint.contains("restarts"), "{hint}");
    drop(client);
    d.shutdown();
    serving.await.unwrap().unwrap();
}

/// Seen 2026-11-20 on an iPhone on Wi-Fi: after the phone dropped off, a call's reconnect never returned, and
/// `devices` waited behind it for every client.
#[tokio::test]
async fn devices_answers_while_a_call_waits_on_a_device_that_never_connects() {
    let (source, _) = FakeSource::with(vec![tree(&["One"])]);
    source
        .never_connects
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let (d, _home) = daemon(source);
    let stuck = tokio::spawn({
        let d = d.clone();
        async move { d.call("x", "snapshot", json!({})).await }
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    let listed = tokio::time::timeout(Duration::from_secs(2), ok(&d, "y", "devices", json!({})))
        .await
        .expect("devices waited for the call that never connects");
    assert_eq!(listed[0]["leased_by"], "x");
    assert_eq!(listed[0]["lease_idle_s"], 0);
    stuck.abort();
}

#[tokio::test]
async fn a_second_session_gets_device_busy_until_release_or_share() {
    let (source, _) = FakeSource::with(vec![tree(&["One"])]);
    let (d, _home) = daemon(source);
    ok(&d, "x", "snapshot", json!({})).await;
    let busy = err(&d, "y", "snapshot", json!({})).await;
    assert_eq!(busy.code, -32004);
    assert_eq!(busy.data["held_by"], "x");
    let listed = ok(&d, "y", "devices", json!({})).await;
    assert_eq!(listed[0]["leased_by"], "x");
    ok(&d, "y", "snapshot", json!({"share": true})).await;
    ok(&d, "x", "release", json!({})).await;
    ok(&d, "y", "snapshot", json!({})).await;
}

#[tokio::test]
async fn a_second_session_is_told_device_busy_without_waiting_for_the_holder_s_running_call() {
    let (source, _) = FakeSource::with(vec![tree(&["One"])]);
    let (d, _home) = daemon(source);
    ok(&d, "x", "snapshot", json!({})).await;
    let holding = {
        let d = d.clone();
        tokio::spawn(async move {
            d.call(
                "x",
                "wait",
                json!({"condition": {"appears": {"text": "Never"}}, "timeout_ms": 3000}),
            )
            .await
        })
    };
    tokio::time::sleep(Duration::from_millis(300)).await;
    let started = std::time::Instant::now();
    let busy = err(&d, "y", "snapshot", json!({})).await;
    assert_eq!(busy.code, -32004, "{busy:?}");
    assert_eq!(busy.data["held_by"], "x");
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "the refusal waited {:?} for the holder's wait",
        started.elapsed()
    );
    ok(&d, "y", "snapshot", json!({"share": true})).await;
    let _ = holding.await;
}

#[tokio::test(start_paused = true)]
async fn device_busy_says_how_long_the_holder_has_been_idle_and_when_its_lease_ends() {
    let (source, _) = FakeSource::with(vec![tree(&["One"])]);
    let (d, _home) = daemon(source);
    ok(
        &d,
        "x",
        "hello",
        json!({"client": "mcp", "version": env!("CARGO_PKG_VERSION")}),
    )
    .await;
    ok(&d, "x", "snapshot", json!({})).await;
    tokio::time::sleep(Duration::from_secs(3 * 60)).await;
    let busy = err(&d, "y", "snapshot", json!({})).await;
    let hint = busy.data["hint"].as_str().unwrap();
    assert!(
        hint.contains("idle 3m") && hint.contains("expires in 7m"),
        "{hint}"
    );
    let listed = ok(&d, "y", "devices", json!({})).await;
    assert_eq!(listed[0]["lease_idle_s"], 180);
}

#[tokio::test(start_paused = true)]
async fn a_lease_expires_after_ten_minutes_without_calls() {
    let (source, _) = FakeSource::with(vec![tree(&["One"])]);
    let (d, _home) = daemon(source);
    ok(
        &d,
        "x",
        "hello",
        json!({"client": "mcp", "version": env!("CARGO_PKG_VERSION")}),
    )
    .await;
    ok(&d, "x", "snapshot", json!({})).await;
    tokio::time::sleep(Duration::from_secs(9 * 60)).await;
    assert_eq!(err(&d, "y", "snapshot", json!({})).await.code, -32004);
    ok(&d, "x", "snapshot", json!({})).await;
    tokio::time::sleep(Duration::from_secs(10 * 60 + 1)).await;
    ok(&d, "y", "snapshot", json!({})).await;
}

#[tokio::test]
async fn a_daemon_that_keeps_running_prunes_old_files_and_the_folders_they_leave_again() {
    let (source, _) = FakeSource::with(vec![tree(&["One"])]);
    let (d, home) = daemon(source);
    let old = std::time::SystemTime::now() - Duration::from_secs(3 * 24 * 3600);
    let made = |dir: &Path, file: Option<&str>| {
        std::fs::create_dir_all(dir).unwrap();
        if let Some(file) = file {
            let f = std::fs::File::create(dir.join(file)).unwrap();
            f.set_modified(old).unwrap();
        }
    };
    let stale = home.path().join("tmp/android_stale");
    let fresh = home.path().join("tmp/android_fresh");
    made(&stale, Some("a.png"));
    made(&fresh, None);
    d.prune_every(Duration::from_millis(50));
    let path = local_socket(home.path(), "d.sock");
    tokio::spawn(d.clone().serve(path.clone()));
    wait_for_socket(&path).await;
    for _ in 0..100 {
        if !stale.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(!stale.exists(), "the old file and its folder were kept");
    assert!(fresh.exists(), "a folder made a moment ago was removed");
}

#[tokio::test(start_paused = true)]
async fn an_idle_lease_does_not_end_a_recording_in_progress() {
    let (source, fake) = FakeSource::with(vec![tree(&["One"])]);
    fake.with_recorder();
    let (d, home) = daemon(source);
    ok(
        &d,
        "x",
        "hello",
        json!({"client": "mcp", "version": env!("CARGO_PKG_VERSION")}),
    )
    .await;
    let path = home.path().join("r.mp4");
    ok(&d, "x", "record", json!({"action": "start", "path": path})).await;
    tokio::time::sleep(Duration::from_secs(11 * 60)).await;
    assert_eq!(err(&d, "y", "snapshot", json!({})).await.code, -32004);
    let stopped = ok(&d, "x", "record", json!({"action": "stop"})).await;
    assert_eq!(stopped["path"], json!(path), "{stopped}");
    tokio::time::sleep(Duration::from_secs(10 * 60 + 1)).await;
    ok(&d, "y", "snapshot", json!({})).await;
}

#[tokio::test(start_paused = true)]
async fn a_recording_a_command_line_started_ends_with_its_lease_on_the_ordinary_clock() {
    let (source, fake) = FakeSource::with(vec![tree(&["One"])]);
    fake.with_recorder();
    let (d, home) = daemon(source);
    let path = home.path().join("r.mp4");
    ok(&d, "t", "record", json!({"action": "start", "path": path})).await;
    tokio::time::sleep(Duration::from_secs(9 * 60)).await;
    assert!(!fake.calls().contains(&Call::RecordStop));
    tokio::time::sleep(Duration::from_secs(2 * 60)).await;
    assert!(
        fake.calls().contains(&Call::RecordStop),
        "{:?}",
        fake.calls()
    );
    let stopped = ok(&d, "t", "record", json!({"action": "stop"})).await;
    assert_eq!(stopped["path"], json!(path), "{stopped}");
    tokio::time::sleep(Duration::from_secs(31)).await;
    ok(&d, "y", "snapshot", json!({})).await;
}

#[tokio::test]
async fn a_recording_an_mcp_server_started_ends_the_moment_its_connection_closes() {
    let (source, fake) = FakeSource::with(vec![tree(&["One"])]);
    fake.with_recorder();
    let (d, home) = daemon(source);
    let path = local_socket(home.path(), "d.sock");
    tokio::spawn(d.clone().serve(path.clone()));
    wait_for_socket(&path).await;
    let stream = phonedriver::daemon::socket::connect(&path).await.unwrap();
    let (read, mut write) = tokio::io::split(stream);
    let mut lines = BufReader::new(read);
    let file = home.path().join("r.mp4");
    for (id, method, params) in [
        (
            1,
            "hello",
            json!({"client": "mcp", "version": env!("CARGO_PKG_VERSION")}),
        ),
        (2, "record", json!({"action": "start", "path": file})),
    ] {
        let mut params = params;
        params["session"] = "mcp-1".into();
        let req = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        write
            .write_all(format!("{req}\n").as_bytes())
            .await
            .unwrap();
        let mut line = String::new();
        lines.read_line(&mut line).await.unwrap();
        assert!(line.contains("\"result\""), "{line}");
    }
    drop(write);
    drop(lines);
    for _ in 0..100 {
        if fake.calls().contains(&Call::RecordStop) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        fake.calls().contains(&Call::RecordStop),
        "{:?}",
        fake.calls()
    );
    ok(&d, "y", "snapshot", json!({})).await;
}

#[tokio::test]
async fn a_daemon_that_is_told_to_stop_ends_the_recording_it_holds() {
    let (source, fake) = FakeSource::with(vec![tree(&["One"])]);
    fake.with_recorder();
    let (d, home) = daemon(source);
    let path = home.path().join("r.mp4");
    ok(&d, "s", "record", json!({"action": "start", "path": path})).await;
    ok(&d, "s", "shutdown", json!({})).await;
    assert!(
        fake.calls().contains(&Call::RecordStop),
        "{:?}",
        fake.calls()
    );
}

/// A banner over a touch holds it back (decisions D357, D879). What the screen did meanwhile is not the app's answer:
/// the wait for that starts when the touch is made, or the reply reads the app in the middle of its answer (D882).
#[tokio::test(start_paused = true)]
async fn a_tap_the_device_held_back_is_settled_from_when_it_was_made() {
    let rows = |first: &str| tree(&[first, "Bread", "Milk", "Eggs", "Tea", "Rice"]);
    let (source, fake) = FakeSource::with(vec![rows("Open")]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    fake.hold_gestures(Duration::from_secs(2));
    fake.on_gesture(move |_| Some(vec![rows("Sliding")]));
    let feeder = fake.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(1)).await;
        feeder.push_frame(big_frame(1));
        tokio::time::sleep(Duration::from_millis(1300)).await;
        feeder.push_frame(big_frame(2));
        tokio::time::sleep(Duration::from_millis(100)).await;
        feeder.set_trees(vec![rows("Opened")]);
        feeder.push_frame(big_frame(3));
    });
    let r = ok(&d, "default", "act", tap_point(10.0, 10.0)).await;
    assert!(
        r["observation"]["text"]
            .as_str()
            .is_some_and(|t| t.contains("Opened") && !t.contains("Sliding")),
        "{r}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_settled_tap_reads_the_tree_while_the_screen_is_quiet_not_after_it() {
    let (source, fake) = FakeSource::with(vec![
        tree(&["One", "Two", "Three"]),
        tree(&["One", "Two", "Three!"]),
    ]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(100)).await;
        fake.push_frame(big_frame(1));
    });
    let t = tokio::time::Instant::now();
    let r = ok(&d, "default", "act", tap_point(10.0, 10.0)).await;
    let took = t.elapsed();
    assert_eq!(r["observation"]["kind"], "diff", "{r}");
    assert!(
        r["observation"]["text"]
            .as_str()
            .unwrap()
            .contains("Three!"),
        "{r}"
    );
    assert!(
        took <= Duration::from_millis(380),
        "the reply came {took:?} after the tap; the quiet period alone is 350 ms"
    );
}

/// The API 37 emulator's encoder fell behind a skeleton that a tap put up: its frames came after the 500 ms the
/// first change is waited for, and the reply said `no change` with the content still to come (3 of 10 taps).
#[tokio::test(start_paused = true)]
async fn a_tap_waits_for_frames_the_stream_has_not_delivered_yet() {
    let (source, fake) = FakeSource::with(vec![tree(&["Load"])]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    fake.hold_frames(vec![big_frame(1)]);
    let shown = fake.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(600)).await;
        for seq in 2..=12 {
            tokio::time::sleep(Duration::from_millis(100)).await;
            shown.push_frame(big_frame(seq));
        }
        shown.set_trees(vec![tree(&["Load", "Loaded content"])]);
        shown.push_frame(big_frame(13));
    });
    let r = ok(&d, "default", "act", tap_point(10.0, 10.0)).await;
    assert!(
        r["observation"]["text"]
            .as_str()
            .unwrap_or_default()
            .contains("Loaded content"),
        "{r}"
    );
}

/// A settle waits only for large changes after the first one, so a label that redraws late inside the quiet period
/// leaves the settle's time as it was. `drawn` asks when the screen last drew anything larger than a caret.
#[tokio::test(start_paused = true)]
async fn an_action_asked_when_the_screen_last_drew_says_when_a_small_late_change_came() {
    let (source, fake) = FakeSource::with(vec![tree(&["One"])]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    for asked in [true, false] {
        let shown = fake.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            shown.push_frame(big_frame(u64::from(asked) * 10 + 1));
            tokio::time::sleep(Duration::from_millis(190)).await;
            let mut label = big_frame(u64::from(asked) * 10 + 2);
            label.changed_area_pt2 = 900.0;
            shown.push_frame(label);
            tokio::time::sleep(Duration::from_millis(20)).await;
            let mut caret = big_frame(u64::from(asked) * 10 + 3);
            caret.changed_area_pt2 = 90.0;
            shown.push_frame(caret);
        });
        let mut params = tap_point(10.0, 10.0);
        if asked {
            params["drawn"] = json!(true);
        }
        let r = ok(&d, "default", "act", params).await;
        if asked {
            let drawn = r["drawn_ms"].as_u64().unwrap_or_default();
            assert!((230..=250).contains(&drawn), "{r}");
        } else {
            assert_eq!(r.get("drawn_ms"), None, "{r}");
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

#[tokio::test(start_paused = true)]
async fn a_tap_whose_frame_never_arrives_is_seen_changing_by_the_tree_before_the_500_ms_window_ends()
 {
    let (source, _) = FakeSource::with(vec![
        tree(&["One", "Two", "Three"]),
        tree(&["One", "Two", "Three"]),
        tree(&["One", "Two", "Three!"]),
    ]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let t = tokio::time::Instant::now();
    let r = ok(&d, "default", "act", tap_point(10.0, 10.0)).await;
    let took = t.elapsed();
    assert_eq!(r["changed"], true, "{r}");
    assert!(
        r["observation"]["text"]
            .as_str()
            .unwrap()
            .contains("Three!"),
        "{r}"
    );
    assert!(
        took < Duration::from_millis(450),
        "the reply came {took:?} after the tap"
    );
}

#[tokio::test(start_paused = true)]
async fn a_settled_tap_leaves_its_phases_in_the_trace() {
    let (source, fake) = FakeSource::with(vec![
        tree(&["One", "Two", "Three"]),
        tree(&["One", "Two", "Three!"]),
    ]);
    let (d, home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(100)).await;
        fake.push_frame(big_frame(1));
    });
    ok(&d, "default", "act", tap_point(10.0, 10.0)).await;
    let line = trace_text(home.path())
        .lines()
        .find(|l| l.contains("\"method\":\"act\""))
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .unwrap();
    let phases = line["phases"].as_object().unwrap();
    for name in ["prepare", "input", "settle", "tree", "render"] {
        assert!(phases.contains_key(name), "{name} missing in {phases:?}");
    }
    assert!(phases["settle"].as_f64().unwrap() >= 300.0, "{phases:?}");
    assert_eq!(line["changed"], true, "{line}");
}

#[tokio::test(start_paused = true)]
async fn a_trace_keeps_that_a_tap_changed_nothing() {
    let (source, _) = FakeSource::with(vec![tree(&["One"])]);
    let (d, home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let r = ok(&d, "default", "act", tap_point(10.0, 10.0)).await;
    assert_eq!(r["changed"], false, "{r}");
    let line = trace_text(home.path())
        .lines()
        .find(|l| l.contains("\"method\":\"act\""))
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .unwrap();
    assert_eq!(line["changed"], false, "{line}");
}

#[tokio::test(start_paused = true)]
async fn a_batch_trace_adds_up_the_phases_of_its_steps() {
    let (source, fake) = FakeSource::with(vec![
        tree(&["One", "Two", "Three"]),
        tree(&["One", "Two", "Three!"]),
        tree(&["One", "Two", "Three!!"]),
    ]);
    let (d, home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(100)).await;
        fake.push_frame(big_frame(1));
        tokio::time::sleep(Duration::from_millis(450)).await;
        fake.push_frame(big_frame(2));
    });
    let tap = json!({"kind": "tap", "target": {"point": {"x": 10.0, "y": 10.0}}});
    let r = ok(&d, "default", "batch", json!({"steps": [tap, tap]})).await;
    assert!(r["settle_ms"].as_u64().unwrap() < 600, "{r}");
    let line = trace_text(home.path())
        .lines()
        .find(|l| l.contains("\"method\":\"batch\""))
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .unwrap();
    assert!(
        line["phases"]["settle"].as_f64().unwrap() >= 600.0,
        "{line}"
    );
}

/// Decision D1191: a batch the daemon refuses before it runs says no step ran.
#[tokio::test(start_paused = true)]
async fn a_batch_refused_before_it_ran_says_no_step_ran() {
    let (source, _fake) = FakeSource::with(vec![tree(&["One"])]);
    let (d, _home) = daemon(source);
    let tap = json!({"kind": "tap", "target": {"point": {"x": 10.0, "y": 130.0}}});
    let e = err(
        &d,
        "default",
        "batch",
        json!({"steps": [tap, {"kind": "wait", "condition": 3}]}),
    )
    .await;
    assert_eq!(
        e.message,
        "step 2: the wait condition is malformed; no step ran"
    );
}

/// Decision D1190: a batch's `snapshot` step reads the screen where it stands. The batch's words stay the last
/// action's, and a whole screen read last is not printed a second time as the batch's new screen.
#[tokio::test(start_paused = true)]
async fn a_snapshot_step_reads_the_screen_where_it_stands_and_the_batch_keeps_its_actions_words() {
    let (source, fake) = FakeSource::with(vec![
        tree(&["One", "Two", "Three"]),
        tree_of("com.other", &["Alpha", "Beta"]),
    ]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(100)).await;
        fake.push_frame(big_frame(1));
    });
    let tap = json!({"kind": "tap", "target": {"point": {"x": 10.0, "y": 130.0}}});
    let r = ok(
        &d,
        "default",
        "batch",
        json!({"steps": [tap, {"kind": "snapshot", "find": "beta|Gone"}, {"kind": "snapshot"}]}),
    )
    .await;
    assert_eq!(r["settled"], true, "{r}");
    assert_eq!(r["changed"], true, "{r}");
    assert_eq!(r["steps"][1]["summary"], "read \"beta|Gone\"", "{r}");
    let found = r["steps"][1]["rows"].as_array().unwrap();
    assert_eq!(found.len(), 1, "{r}");
    assert!(
        found[0].as_str().unwrap().ends_with("button \"Beta\""),
        "{r}"
    );
    assert_eq!(r["steps"][2]["summary"], "read the screen", "{r}");
    let rows: Vec<&str> = r["steps"][2]["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l.as_str().unwrap())
        .collect();
    assert!(rows.iter().any(|l| l.starts_with("app com.other")), "{r}");
    assert!(rows.iter().any(|l| l.ends_with("button \"Alpha\"")), "{r}");
    assert!(!rows.iter().any(|l| l.starts_with("device ")), "{r}");
    assert_eq!(r["observation"]["kind"], "full", "{r}");
    assert_eq!(r["observation"]["text"], "", "{r}");
}

#[tokio::test(start_paused = true)]
async fn act_returns_a_diff_after_the_tree_changes_and_the_screen_goes_quiet() {
    let (source, fake) = FakeSource::with(vec![
        tree(&["One", "Two", "Three"]),
        tree(&["One", "Two", "Three!"]),
    ]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(100)).await;
        fake.push_frame(big_frame(1));
    });
    let r = ok(&d, "default", "act", tap_point(10.0, 10.0)).await;
    assert_eq!(r["settled"], true);
    assert_eq!(r["changed"], true);
    assert_eq!(r["observation"]["kind"], "diff");
    let ms = r["settle_ms"].as_u64().unwrap();
    assert!((340..=420).contains(&ms), "settle_ms {ms}");
    let text = r["observation"]["text"].as_str().unwrap();
    assert_eq!(
        text,
        "- @e3
+ @e4 button \"Three!\""
    );
}

#[tokio::test(start_paused = true)]
async fn a_reply_that_only_removes_lines_waits_up_to_two_seconds_for_the_new_window_to_show() {
    let mut trees = vec![tree(&["One", "Two"])];
    trees.extend(vec![tree(&["One"]); 12]);
    trees.push(tree(&["Select time", "OK"]));
    let (source, _fake) = FakeSource::with(trees);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let r = ok(&d, "default", "act", tap_point(10.0, 10.0)).await;
    let text = r["observation"]["text"].as_str().unwrap();
    assert!(text.contains("Select time"), "{text}");
}

#[tokio::test(start_paused = true)]
async fn a_screen_that_really_lost_lines_and_gained_none_is_reported_after_two_seconds() {
    let (source, _fake) = FakeSource::with(vec![tree(&["One", "Two"]), tree(&["One"])]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let started = tokio::time::Instant::now();
    let r = ok(&d, "default", "act", tap_point(10.0, 10.0)).await;
    assert_eq!(r["observation"]["text"], "- @e2");
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "{:?}",
        started.elapsed()
    );
}

fn progress_tree(labels: &[&str]) -> RawTree {
    let mut nodes = vec![
        r#"{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}"#
            .to_string(),
        r#"{"p":0,"w":1,"cls":"android.widget.ProgressBar","b":[0,0,360,10],"f":"vVe"}"#
            .to_string(),
    ];
    for (i, l) in labels.iter().enumerate() {
        let top = 100 + 100 * i as i32;
        nodes.push(format!(
            r#"{{"p":0,"w":1,"cls":"android.widget.Button","text":"{l}","b":[0,{top},360,{}],"f":"vVe","a":["tap"]}}"#,
            top + 60
        ));
    }
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}}],"nodes":[{}]}}"#,
        nodes.join(",")
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

#[tokio::test(start_paused = true)]
async fn a_point_outside_the_screen_is_refused_with_the_screen_in_points_and_nothing_is_sent() {
    let (source, fake) = FakeSource::with(vec![tree(&["One"])]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let e = err(&d, "default", "act", tap_point(540.0, 1200.0)).await;
    assert_eq!(e.data["code_name"], "point_off_screen", "{e:?}");
    assert!(e.message.contains("540,1200"), "{}", e.message);
    assert!(e.message.contains("360x800"), "{}", e.message);
    let hint = e.data["hint"].as_str().unwrap_or_default();
    assert!(hint.contains("points"), "{e:?}");
    let drag = json!({"action": {"kind": "drag", "from": {"point": {"x": 100.0, "y": 5.0}},
        "to": {"point": {"x": 100.0, "y": 1200.0}}}});
    let e = err(&d, "default", "act", drag).await;
    assert_eq!(e.data["code_name"], "point_off_screen", "{e:?}");
    assert!(
        !fake.calls().iter().any(|c| matches!(c, Call::Gesture(_))),
        "{:?}",
        fake.calls()
    );
    ok(&d, "default", "act", tap_point(360.0, 800.0)).await;
}

#[tokio::test(start_paused = true)]
async fn an_action_replies_with_the_tree_that_stopped_changing_not_the_one_caught_mid_transition() {
    let (source, fake) = FakeSource::with(vec![
        tree(&["One", "Two"]),
        tree(&["One"]),
        tree(&["Dialog", "Cancel", "OK"]),
    ]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(100)).await;
        fake.push_frame(big_frame(1));
    });
    let r = ok(&d, "default", "act", tap_point(10.0, 10.0)).await;
    let text = r["observation"]["text"].as_str().unwrap();
    assert!(text.contains("\"Dialog\""), "{text}");
    assert!(text.contains("\"OK\""), "{text}");
}

#[tokio::test(start_paused = true)]
async fn an_action_that_leaves_a_progress_bar_showing_waits_for_the_page_up_to_four_seconds() {
    let (source, fake) = FakeSource::with(vec![
        tree(&["Search"]),
        progress_tree(&["Loading"]),
        progress_tree(&["Loading"]),
        progress_tree(&["Loading"]),
        tree(&["Born December 9, 1906"]),
    ]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(100)).await;
        fake.push_frame(big_frame(1));
    });
    let r = ok(&d, "default", "act", tap_point(10.0, 10.0)).await;
    let text = r["observation"]["text"].as_str().unwrap();
    assert!(text.contains("Born December 9, 1906"), "{text}");
    assert_eq!(r["observation"]["loading"], false, "{r}");
}

#[tokio::test(start_paused = true)]
async fn a_progress_bar_that_never_goes_away_costs_at_most_eight_seconds_when_it_is_the_whole_screen()
 {
    let (source, fake) = FakeSource::with(vec![tree(&["Search"]), progress_tree(&["Spinning"])]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(100)).await;
        fake.push_frame(big_frame(1));
    });
    let started = tokio::time::Instant::now();
    let r = ok(&d, "default", "act", tap_point(10.0, 10.0)).await;
    assert_eq!(r["ok"], true);
    assert_eq!(r["observation"]["loading"], true, "{r}");
    assert!(
        started.elapsed() < Duration::from_secs(9),
        "{:?}",
        started.elapsed()
    );
}

#[tokio::test(start_paused = true)]
async fn act_on_a_screen_that_never_stops_changing_is_ok_unsettled_and_wait_settled_fails() {
    let (source, fake) = FakeSource::with(vec![tree(&["One"])]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let pusher = tokio::spawn(async move {
        for seq in 1..400 {
            tokio::time::sleep(Duration::from_millis(50)).await;
            fake.push_frame(big_frame(seq));
        }
    });
    let r = ok(&d, "default", "act", tap_point(10.0, 10.0)).await;
    assert_eq!(r["ok"], true);
    assert_eq!(r["settled"], false);
    assert!(r["observation"]["still_changing"].is_object(), "{r}");
    let e = err(
        &d,
        "default",
        "wait",
        json!({"condition": {"settled": true}, "timeout_ms": 2000}),
    )
    .await;
    assert_eq!(e.code, -32012);
    pusher.abort();
}

#[tokio::test(start_paused = true)]
async fn act_on_a_screen_that_never_changes_reports_no_change_after_500_ms() {
    let (source, _) = FakeSource::with(vec![tree(&["One"])]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let r = ok(&d, "default", "act", tap_point(10.0, 10.0)).await;
    assert_eq!(r["changed"], false);
    assert_eq!(r["settled"], true);
    let ms = r["settle_ms"].as_u64().unwrap();
    assert!((500..=520).contains(&ms), "settle_ms {ms}");
    assert_eq!(r["observation"]["text"], "");
}

#[tokio::test(start_paused = true)]
async fn the_third_identical_action_that_changes_nothing_says_so() {
    let (source, _) = FakeSource::with(vec![tree(&["One"])]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    for n in 1..=2 {
        let r = ok(&d, "default", "act", tap_point(10.0, 10.0)).await;
        assert_eq!(r["changed"], false, "tap {n}: {r}");
        assert!(r.get("unchanged_repeats").is_none(), "tap {n}: {r}");
    }
    let r = ok(&d, "default", "act", tap_point(10.0, 10.0)).await;
    assert_eq!(r["unchanged_repeats"], 3, "{r}");
    let r = ok(&d, "default", "act", tap_point(10.0, 10.0)).await;
    assert_eq!(r["unchanged_repeats"], 4, "{r}");
}

#[tokio::test(start_paused = true)]
async fn a_different_action_starts_the_count_of_unchanged_repeats_again() {
    let (source, _) = FakeSource::with(vec![tree(&["One"])]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    ok(&d, "default", "act", tap_point(10.0, 10.0)).await;
    ok(&d, "default", "act", tap_point(10.0, 10.0)).await;
    ok(&d, "default", "act", tap_point(50.0, 50.0)).await;
    let r = ok(&d, "default", "act", tap_point(10.0, 10.0)).await;
    assert!(r.get("unchanged_repeats").is_none(), "{r}");
    ok(&d, "default", "act", tap_point(10.0, 10.0)).await;
    let r = ok(&d, "default", "act", tap_point(10.0, 10.0)).await;
    assert_eq!(r["unchanged_repeats"], 3, "{r}");
}

#[tokio::test(start_paused = true)]
async fn an_action_that_changed_the_screen_starts_the_count_of_unchanged_repeats_again() {
    let (source, fake) = FakeSource::with(vec![tree(&["One"])]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    ok(&d, "default", "act", tap_point(10.0, 10.0)).await;
    ok(&d, "default", "act", tap_point(10.0, 10.0)).await;
    let emitter = fake.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(20)).await;
        emitter.set_tree(tree(&["Other"]));
        emitter.emit(DeviceEvent::WindowChanged { package: None });
    });
    let r = ok(&d, "default", "act", tap_point(10.0, 10.0)).await;
    assert_eq!(r["changed"], true, "{r}");
    let r = ok(&d, "default", "act", tap_point(10.0, 10.0)).await;
    assert!(r.get("unchanged_repeats").is_none(), "{r}");
}

#[tokio::test(start_paused = true)]
async fn a_window_change_event_counts_as_the_first_change() {
    let (source, fake) = FakeSource::with(vec![tree(&["One"]), tree(&["Other"])]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let emitter = fake.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(20)).await;
        emitter.emit(DeviceEvent::WindowChanged { package: None });
    });
    let r = ok(&d, "default", "act", tap_point(10.0, 10.0)).await;
    assert_eq!(r["changed"], true);
    assert_eq!(r["observation"]["kind"], "full");
}

#[tokio::test(start_paused = true)]
async fn a_new_screen_after_an_action_leaves_the_settle_time_to_the_action_line() {
    let (source, fake) = FakeSource::with(vec![tree(&["One"]), tree(&["Other"])]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let emitter = fake.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(20)).await;
        emitter.emit(DeviceEvent::WindowChanged { package: None });
    });
    let r = ok(&d, "default", "act", tap_point(10.0, 10.0)).await;
    assert_eq!(r["observation"]["kind"], "full");
    let text = r["observation"]["text"].as_str().unwrap();
    assert!(!text.contains("settled in"), "{text}");
    assert!(r["settle_ms"].as_u64().is_some(), "{r}");
}

#[cfg(unix)]
#[tokio::test]
async fn the_socket_file_is_0600_and_its_directory_0700() {
    use std::os::unix::fs::PermissionsExt;
    let (source, _) = FakeSource::with(vec![]);
    let (d, home) = daemon(source);
    let path = home.path().join("run").join("daemon.sock");
    let serving = tokio::spawn(d.clone().serve(path.clone()));
    wait_for_socket(&path).await;
    let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&path), 0o600);
    assert_eq!(mode(path.parent().unwrap()), 0o700);
    d.shutdown();
    serving.await.unwrap().unwrap();
}

#[tokio::test(start_paused = true)]
async fn the_daemon_exits_after_fifteen_idle_minutes_with_no_clients() {
    let (source, _) = FakeSource::with(vec![]);
    let (d, home) = daemon(source);
    let path = local_socket(home.path(), "d.sock");
    let serving = tokio::spawn(d.clone().serve(path));
    tokio::time::sleep(Duration::from_secs(14 * 60)).await;
    assert!(!serving.is_finished());
    tokio::time::sleep(Duration::from_secs(2 * 60)).await;
    serving.await.unwrap().unwrap();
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

async fn wait_for_socket(path: &Path) {
    for _ in 0..200 {
        if phonedriver::daemon::socket::connect(path).await.is_ok() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("no socket at {}", path.display());
}

async fn rpc(path: &Path, session: &str, method: &str, params: Value) -> Value {
    let stream = phonedriver::daemon::socket::connect(path).await.unwrap();
    let (read, mut write) = tokio::io::split(stream);
    let mut params = params;
    params["session"] = session.into();
    let req = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
    write
        .write_all(format!("{req}\n").as_bytes())
        .await
        .unwrap();
    let mut line = String::new();
    BufReader::new(read).read_line(&mut line).await.unwrap();
    serde_json::from_str(&line).unwrap()
}

fn type_params(text: &str, secret: bool) -> Value {
    json!({"action": {"kind": "type", "text": text, "into": {"ref": "e1"}, "secret": secret}})
}

fn trace_text(home: &Path) -> String {
    let mut all = String::new();
    for entry in std::fs::read_dir(home.join("traces")).unwrap() {
        all += &std::fs::read_to_string(entry.unwrap().path()).unwrap();
    }
    all
}

#[tokio::test(start_paused = true)]
async fn text_the_screen_shows_before_the_device_confirms_it_settles_from_when_it_showed() {
    let (source, fake) = FakeSource::of(
        FakeDevice::new(vec![
            field_tree("", false),
            field_tree("", false),
            field_tree("hello", false),
        ])
        .following_frames(),
    );
    fake.text_shows_before_it_returns(Duration::from_millis(40), Duration::from_millis(220));
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let t = tokio::time::Instant::now();
    let r = ok(&d, "default", "act", type_params("hello", false)).await;
    let took = t.elapsed();
    assert_eq!(r["verified"], true, "{r}");
    assert!(
        took < Duration::from_millis(350),
        "the reply came {took:?} after the call: {r}"
    );
}

#[tokio::test(start_paused = true)]
async fn type_taps_the_field_pastes_and_verifies_the_text_by_reading_it_back() {
    let (source, fake) = FakeSource::with(vec![
        field_tree("", false),
        field_tree("", false),
        field_tree("héllo 世界", false),
    ]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let r = ok(&d, "default", "act", type_params("héllo 世界", false)).await;
    assert_eq!(r["verified"], true, "{r}");
    assert_eq!(r["via"], "paste");
    let calls = fake.calls();
    assert!(matches!(calls[0], Call::Gesture(_)), "{calls:?}");
    assert_eq!(
        calls[1],
        Call::Text(phonedriver_core::device::TextInput::Paste(
            "héllo 世界".into()
        ))
    );
    let wrong = FakeSource::with(vec![
        field_tree("", false),
        field_tree("", false),
        field_tree("something else", false),
    ]);
    let (d2, _h) = daemon(wrong.0);
    ok(&d2, "default", "snapshot", json!({})).await;
    let r = ok(&d2, "default", "act", type_params("héllo", false)).await;
    assert_eq!(r["verified"], false);
}

fn page_tree() -> RawTree {
    let json = r#"{"windows":[{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}],"nodes":[
        {"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"},
        {"p":0,"w":1,"cls":"android.widget.TextView","text":"Grace Hopper - Wikipedia","b":[0,0,360,60],"f":"vVe"}]}"#;
    RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap()
}

fn two_fields_tree(email: &str, email_focused: bool) -> RawTree {
    let (email_flags, confirm_flags) = if email_focused {
        ("vVeEF", "vVeE")
    } else {
        ("vVeE", "vVeEF")
    };
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}}],"nodes":[
        {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},
        {{"p":0,"w":1,"cls":"android.widget.EditText","text":"{email}","desc":"Email","b":[0,100,360,160],"f":"{email_flags}","a":["tap","set_text"]}},
        {{"p":0,"w":1,"cls":"android.widget.EditText","text":"x","desc":"Confirm","b":[0,200,360,260],"f":"{confirm_flags}","a":["tap","set_text"]}}]}}"#
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

/// The app's window, number 1, with its fields, and over its foot a window of the same app, number `over`, with a
/// title and a field of its own that reads as focused too.
fn field_and_dialog_tree(over: Option<i32>) -> RawTree {
    let (window, nodes) = match over {
        Some(id) => (
            format!(
                r#",{{"id":{id},"type":"application","package":"com.example","layer":2,"bounds":[0,500,360,800]}}"#
            ),
            format!(
                r#",{{"p":-1,"w":{id},"cls":"android.widget.TextView","text":"Rename","b":[0,510,360,560],"f":"vVe"}},
                {{"p":-1,"w":{id},"cls":"android.widget.EditText","text":"y","desc":"Own","b":[0,600,360,660],"f":"vVeEF","a":["tap","set_text"]}}"#
            ),
        ),
        None => Default::default(),
    };
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","layer":1,"bounds":[0,0,360,800]}}{window}],"nodes":[
        {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,400],"f":"vVe"}},
        {{"p":0,"w":1,"cls":"android.widget.EditText","text":"old","desc":"Email","b":[0,100,360,160],"f":"vVeEF","a":["tap","set_text"]}}{nodes}]}}"#
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

/// A field whose window cannot take input focus, because another window of the app that was already up keeps it, gets
/// nothing, and neither does that window: the call names it (decision D948).
#[tokio::test(start_paused = true)]
async fn an_android_send_is_refused_while_another_window_of_the_app_keeps_input_focus() {
    for action in [
        json!({"kind": "type", "text": "mine", "into": {"text": "Email"}}),
        json!({"kind": "type", "text": "mine", "into": {"text": "Email"}, "append": true}),
        json!({"kind": "type", "text": "mine", "into": {"text": "Email"}, "mode": "keys", "submit": true}),
        json!({"kind": "clear", "target": {"text": "Email"}}),
    ] {
        let (source, fake) = FakeSource::of(
            FakeDevice::new(vec![field_and_dialog_tree(Some(2))])
                .with_id("android:emulator-5554")
                .moving_the_caret(),
        );
        let (d, _home) = daemon(source);
        ok(&d, "default", "snapshot", json!({})).await;
        fake.keys_stay_in_window(2);
        let e = err(&d, "default", "act", json!({"action": action})).await;
        assert!(
            e.message.contains(
                "input focus is in another window of com.example, the one showing \"Rename\""
            ) && e.message.contains("nothing more was sent"),
            "{action}: {e:?}"
        );
        assert!(
            !fake
                .calls()
                .iter()
                .any(|c| matches!(c, Call::Text(_) | Call::Key(_))),
            "{action}: {:?}",
            fake.calls()
        );
        assert_eq!(
            fake.keys_windows().first(),
            Some(&Some(FieldWindow {
                id: 1,
                beside: vec![2]
            })),
            "{action}"
        );
    }
}

/// A window's text is quoted whole or not at all: a part of it could hold part of a secret, which the reply's mask,
/// searching for whole secrets, would let through (decision D948).
#[tokio::test(start_paused = true)]
async fn an_android_refusal_never_quotes_a_part_of_the_other_windows_text() {
    let long = format!("Share the recovery phrase {} with care", "tulip ".repeat(8));
    let mut tree = field_and_dialog_tree(Some(2));
    for n in &mut tree.nodes {
        if n.label.as_deref() == Some("Rename") {
            n.label = Some(long.clone());
        }
    }
    let (source, fake) =
        FakeSource::of(FakeDevice::new(vec![tree]).with_id("android:emulator-5554"));
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    fake.keys_stay_in_window(2);
    let e = err(
        &d,
        "default",
        "act",
        json!({"action": {"kind": "type", "text": "mine", "into": {"text": "Email"}}}),
    )
    .await;
    assert!(
        e.message.contains(
            "input focus is in another window of com.example, so the field cannot get the keys"
        ),
        "{e:?}"
    );
}

/// A window the tap for a field brought up was not beside the field when the call aimed at it, so the keys may go
/// there, as to a search screen or a sheet; and a `type` with no target aims at no window.
#[tokio::test(start_paused = true)]
async fn an_android_field_is_not_held_to_a_window_its_own_tap_brought_up() {
    let (source, fake) = FakeSource::of(
        FakeDevice::new(vec![two_fields_tree("old", false)]).with_id("android:emulator-5554"),
    );
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    fake.on_gesture(|_| Some(vec![field_and_dialog_tree(Some(3))]));
    fake.keys_stay_in_window(3);
    ok(
        &d,
        "default",
        "act",
        json!({"action": {"kind": "type", "text": "mine", "into": {"text": "Email"}}}),
    )
    .await;
    assert_eq!(
        fake.keys_windows().first(),
        Some(&Some(FieldWindow {
            id: 1,
            beside: vec![]
        }))
    );
    let before = fake.keys_windows().len();
    ok(
        &d,
        "default",
        "act",
        json!({"action": {"kind": "type", "text": "free"}}),
    )
    .await;
    let untargeted = fake.keys_windows().split_off(before);
    assert!(!untargeted.is_empty() && untargeted.iter().all(Option::is_none));
}

/// The app's window, number 1, whose Email field holds "old", and over it a window of the same app, number 3, with
/// one focused field that holds `own`. `email_focused`: the first field keeps its focus mark too.
fn opened_window_tree(own: &str, email_focused: bool, password: bool) -> RawTree {
    let email = if email_focused { "vVeEF" } else { "vVeE" };
    let own_flags = if password { "vVeEFP" } else { "vVeEF" };
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","layer":1,"bounds":[0,0,360,800]}},{{"id":3,"type":"application","package":"com.example","layer":2,"bounds":[0,500,360,800]}}],"nodes":[
        {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,400],"f":"vVe"}},
        {{"p":0,"w":1,"cls":"android.widget.EditText","text":"old","desc":"Email","b":[0,100,360,160],"f":"{email}","a":["tap","set_text"]}},
        {{"p":-1,"w":3,"cls":"android.widget.EditText","text":"{own}","desc":"Own","b":[0,600,360,660],"f":"{own_flags}","a":["tap","set_text"]}}]}}"#
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

fn unfocused_email_tree() -> RawTree {
    let mut tree = two_fields_tree("old", false);
    for n in &mut tree.nodes {
        n.flags.remove(NodeFlags::FOCUSED);
    }
    tree
}

fn texts(fake: &FakeDevice) -> Vec<TextInput> {
    fake.calls()
        .into_iter()
        .filter_map(|c| match c {
            Call::Text(t) => Some(t),
            _ => None,
        })
        .collect()
}

/// A tap on a field can open a window of the app with a field of its own that takes the keys: the text, what is
/// checked and what a second send holds are then that field's (decision D950).
#[tokio::test(start_paused = true)]
async fn android_text_for_a_field_whose_tap_opened_a_window_goes_to_and_is_checked_on_the_field_there()
 {
    let paste = |t: &str| TextInput::Paste(t.into());
    let set = |t: &str| TextInput::SetValue(t.into());
    let into = json!({"kind": "type", "text": "mine", "into": {"text": "Email"}});
    let append = json!({"kind": "type", "text": "mine", "into": {"text": "Email"}, "append": true});
    let clear = json!({"kind": "clear", "target": {"text": "Email"}});
    for (action, paste_lands, wanted, end, carets) in [
        (&append, true, vec![paste("mine")], "ymine", 1),
        (
            &append,
            false,
            vec![paste("mine"), set("ymine")],
            "ymine",
            1,
        ),
        (&into, true, vec![set(""), paste("mine")], "mine", 0),
        (
            &into,
            false,
            vec![set(""), paste("mine"), set("mine")],
            "mine",
            0,
        ),
        (&clear, true, vec![set("")], "", 0),
    ] {
        let (source, fake) = FakeSource::of(
            FakeDevice::new(vec![unfocused_email_tree()])
                .with_id("android:emulator-5554")
                .moving_the_caret(),
        );
        let (d, _home) = daemon(source);
        ok(&d, "default", "snapshot", json!({})).await;
        fake.on_gesture(|_| Some(vec![opened_window_tree("y", false, false)]));
        let began = tokio::time::Instant::now();
        let first_sent = Arc::new(Mutex::new(None));
        let sent = first_sent.clone();
        fake.on_text(move |t| {
            sent.lock().unwrap().get_or_insert(began.elapsed());
            match t {
                TextInput::Paste(_) => {
                    paste_lands.then(|| vec![opened_window_tree(end, false, false)])
                }
                TextInput::SetValue(v) => Some(vec![opened_window_tree(v, false, false)]),
                _ => None,
            }
        });
        let r = ok(&d, "default", "act", json!({"action": action})).await;
        // The tapped field is still up, and the window over it may not have input focus yet.
        let first_sent = *first_sent.lock().unwrap();
        assert!(first_sent >= Some(Duration::from_secs(1)), "{first_sent:?}");
        assert_eq!(texts(&fake), wanted, "{action} {paste_lands}: {r}");
        assert_eq!(r["verified"], true, "{action} {paste_lands}: {r}");
        assert_eq!(fake.carets_moved().len(), carets, "{action} {paste_lands}");
    }
}

/// A second send goes into whatever has focus, so there is none while another field reads as focused (decision D950).
#[tokio::test(start_paused = true)]
async fn android_text_is_not_sent_again_while_another_field_reads_as_focused() {
    for (after_tap, what) in [
        (
            two_fields_tree("old", false),
            "focus went to the next field",
        ),
        (
            opened_window_tree("y", true, false),
            "both fields read as focused",
        ),
    ] {
        let (source, fake) = FakeSource::of(
            FakeDevice::new(vec![unfocused_email_tree()])
                .with_id("android:emulator-5554")
                .moving_the_caret(),
        );
        let (d, _home) = daemon(source);
        ok(&d, "default", "snapshot", json!({})).await;
        fake.on_gesture(move |_| Some(vec![after_tap.clone()]));
        let r = ok(
            &d,
            "default",
            "act",
            json!({"action": {"kind": "type", "text": "mine", "into": {"text": "Email"}, "append": true}}),
        )
        .await;
        assert_eq!(
            texts(&fake),
            vec![TextInput::Paste("mine".into())],
            "{what}: {r}"
        );
        assert_eq!(r["verified"], false, "{what}: {r}");
    }
}

/// The field a tap's window brought up is held to the same rules as the one aimed at: plain text stays out of a
/// password field (decision D950).
#[tokio::test(start_paused = true)]
async fn android_plain_text_stays_out_of_a_password_field_that_a_tap_brought_up() {
    let (source, fake) = FakeSource::of(
        FakeDevice::new(vec![unfocused_email_tree()]).with_id("android:emulator-5554"),
    );
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    fake.on_gesture(|_| Some(vec![opened_window_tree("", false, true)]));
    let e = err(
        &d,
        "default",
        "act",
        json!({"action": {"kind": "type", "text": "mine", "into": {"text": "Email"}}}),
    )
    .await;
    assert!(
        e.data["hint"].as_str().unwrap().contains("--secret"),
        "{e:?}"
    );
    assert!(texts(&fake).is_empty(), "{:?}", fake.calls());
}

/// An agent that finds no field to put text into says so, not that the connection failed (decision D949).
#[tokio::test(start_paused = true)]
async fn android_text_with_no_field_in_focus_is_refused_in_plain_words() {
    let (source, fake) = FakeSource::of(
        FakeDevice::new(vec![two_fields_tree("old", true)]).with_id("android:emulator-5554"),
    );
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    fake.lose_input_focus();
    let e = err(
        &d,
        "default",
        "act",
        json!({"action": {"kind": "type", "text": "mine", "into": {"text": "Email"}}}),
    )
    .await;
    assert!(
        e.message.contains("no field has input focus, so the text had nowhere to go; tap the field, then type; nothing was sent"),
        "{e:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn text_for_a_field_that_was_just_tapped_is_sent_once_the_field_has_focus() {
    let (source, fake) = FakeSource::of(
        FakeDevice::new(vec![two_fields_tree("old", false)]).with_id("android:emulator-5554"),
    );
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    fake.on_gesture(|_| {
        Some(vec![
            two_fields_tree("old", false),
            two_fields_tree("old", false),
            two_fields_tree("old", true),
        ])
    });
    let reads_at_text = Arc::new(std::sync::atomic::AtomicUsize::new(usize::MAX));
    let (seen, at) = (fake.clone(), reads_at_text.clone());
    fake.on_text(move |_| {
        at.fetch_min(seen.tree_reads(), std::sync::atomic::Ordering::SeqCst);
        Some(vec![two_fields_tree("new", true)])
    });
    let before = fake.tree_reads();
    let params = json!({"action": {"kind": "type", "text": "new", "into": {"text": "Email"}}});
    let r = ok(&d, "default", "act", params).await;
    assert_eq!(r["verified"], true, "{r}");
    let reads = reads_at_text.load(std::sync::atomic::Ordering::SeqCst) - before;
    assert!(reads >= 3, "text was sent after {reads} reads");
}

/// A Compose field shows a value it was set to only once it recomposes, and a paste before that goes in after the
/// old text (decision D921).
#[tokio::test(start_paused = true)]
async fn text_that_replaces_a_set_value_is_sent_once_the_field_reads_empty() {
    let (source, fake) = FakeSource::of(
        FakeDevice::new(vec![two_fields_tree("old", true)]).with_id("android:emulator-5554"),
    );
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let at_text = Arc::new(std::sync::Mutex::new(Vec::new()));
    let (seen, reads) = (fake.clone(), at_text.clone());
    fake.on_text(move |_| {
        let mut reads = reads.lock().unwrap();
        reads.push(seen.tree_reads());
        Some(match reads.len() {
            1 => vec![
                two_fields_tree("old", true),
                two_fields_tree("old", true),
                two_fields_tree("", true),
            ],
            _ => vec![two_fields_tree("new", true)],
        })
    });
    let r = ok(&d, "default", "act", type_into_email()).await;
    assert_eq!(r["verified"], true, "{r}");
    let reads = at_text.lock().unwrap().clone();
    assert_eq!(reads.len(), 2, "a wipe and the text: {reads:?}");
    assert!(
        reads[1] - reads[0] >= 3,
        "the text was sent after {} reads of the wiped field",
        reads[1] - reads[0]
    );
}

fn type_into_email() -> Value {
    json!({"action": {"kind": "type", "text": "new", "into": {"text": "Email"}}})
}

/// F9 of the first-time-user round of 2026-12-01: a tap on the second field of a form left focus on the first, and the
/// text of the second overwrote the first.
#[tokio::test(start_paused = true)]
async fn text_is_not_typed_when_the_tap_left_focus_on_another_field() {
    let (source, fake) = FakeSource::of(
        FakeDevice::new(vec![two_fields_tree("old", false)]).with_id("android:emulator-5554"),
    );
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let e = err(&d, "default", "act", type_into_email()).await;
    assert_eq!(e.data["code_name"], "refused", "{e:?}");
    assert!(
        e.message.contains("did not take focus") && e.message.contains("so nothing was typed"),
        "{e:?}"
    );
    let calls = fake.calls();
    assert!(
        !calls.iter().any(|c| matches!(c, Call::Text(_))),
        "{calls:?}"
    );
}

/// A tap that did not move focus is made once more, and the text goes in when that one does.
#[tokio::test(start_paused = true)]
async fn a_tap_that_left_focus_on_another_field_is_made_once_more() {
    let (source, fake) = FakeSource::of(
        FakeDevice::new(vec![two_fields_tree("old", false)]).with_id("android:emulator-5554"),
    );
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let taps = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = taps.clone();
    fake.on_gesture(move |_| {
        (counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 1)
            .then(|| vec![two_fields_tree("old", true)])
    });
    fake.on_text(|_| Some(vec![two_fields_tree("new", true)]));
    let r = ok(&d, "default", "act", type_into_email()).await;
    assert_eq!(r["verified"], true, "{r}");
    assert_eq!(taps.load(std::sync::atomic::Ordering::SeqCst), 2);
}

fn display_tree() -> RawTree {
    let json = r#"{"windows":[{"id":1,"type":"application","package":"com.android.settings","bounds":[0,0,360,800]}],"nodes":[
        {"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"},
        {"p":0,"w":1,"cls":"android.widget.LinearLayout","b":[0,100,360,180],"f":"vVe","a":["tap"]},
        {"p":1,"w":1,"cls":"android.widget.TextView","text":"Dark theme","b":[20,100,280,140],"f":"vVe"},
        {"p":1,"w":1,"cls":"android.widget.TextView","text":"Will turn on at sunset","b":[20,140,280,180],"f":"vVe"},
        {"p":1,"w":1,"cls":"android.widget.Switch","desc":"Dark theme","sd":"Off","b":[300,110,350,170],"f":"vVce","a":["tap"]},
        {"p":0,"w":1,"cls":"android.widget.LinearLayout","b":[0,180,360,260],"f":"vVe","a":["tap"]},
        {"p":5,"w":1,"cls":"android.widget.TextView","text":"Screen timeout","b":[20,180,280,220],"f":"vVe"}]}"#;
    RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap()
}

/// F15 of the first-time-user round of 2026-12-01: the README's `tap "Dark theme"` on Android's Display screen said
/// two elements matched, a row and the switch in it, while `check` of the same text read the switch.
#[tokio::test(start_paused = true)]
async fn a_tap_on_a_text_that_names_a_row_and_the_switch_in_it_taps_the_switch() {
    let (source, fake) = FakeSource::with(vec![display_tree()]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    ok(&d, "default", "act", tap_text("Dark theme")).await;
    assert_eq!(
        starts(&fake),
        [Point { x: 325.0, y: 140.0 }],
        "{:?}",
        fake.calls()
    );
}

fn chrome_dialog_tree() -> RawTree {
    let json = r#"{"windows":[
        {"id":2,"type":"application","package":"com.android.chrome","layer":1,"bounds":[28,300,332,500]},
        {"id":1,"type":"application","package":"com.android.chrome","layer":0,"bounds":[0,0,360,800]}],"nodes":[
        {"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"},
        {"p":0,"w":1,"cls":"android.widget.TextView","text":"Logout","b":[0,60,360,120],"f":"vVe","a":["tap"]},
        {"p":-1,"w":2,"cls":"android.widget.FrameLayout","b":[28,300,332,500],"f":"vVe"},
        {"p":2,"w":2,"cls":"android.widget.TextView","text":"Change your password","b":[40,310,320,360],"f":"vVe"},
        {"p":2,"w":2,"cls":"android.widget.Button","text":"Change","b":[40,420,160,480],"f":"vVe","a":["tap"]}]}"#;
    RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap()
}

/// F16 of the first-time-user round of 2026-12-01: with Chrome's "Change your password" dialog up, `snapshot` printed
/// its lines with no sign that it was a dialog, and a tap on what was behind it said nothing on the screen matched.
#[tokio::test(start_paused = true)]
async fn a_dialog_in_front_is_said_in_the_header_and_in_what_a_tap_behind_it_is_told() {
    let (source, _fake) = FakeSource::with(vec![chrome_dialog_tree()]);
    let (d, _home) = daemon(source);
    let snap = ok(&d, "default", "snapshot", json!({})).await;
    let text = snap["text"].as_str().unwrap();
    assert!(text.contains("a dialog is in front"), "{text}");
    let e = err(&d, "default", "act", tap_text("Zebra")).await;
    assert_eq!(e.data["code_name"], "not_found", "{e:?}");
    let hint = e.data["hint"].as_str().unwrap();
    assert!(
        hint.starts_with(
            "A dialog is in front: what is behind it cannot be tapped until it is answered."
        ),
        "{hint}"
    );
}

const KEY_TWICE: &str = "the keyboard was slow to answer: this key may have arrived twice";
const TEXT_TWICE: &str = "the keyboard was slow to answer: the text may have arrived twice";

/// Decision D319: an app gives the keyboard 2.5 s to answer each key, then handles the key itself and handles it
/// again when the keyboard answers. A key whose delivery took that long says so; one that did not says nothing.
#[tokio::test(start_paused = true)]
async fn a_key_the_keyboard_was_slow_to_answer_says_it_may_have_arrived_twice() {
    let (source, fake) = FakeSource::of(
        FakeDevice::new(vec![two_fields_tree("ab", true)]).with_id("android:emulator-5554"),
    );
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let press = json!({"action": {"kind": "press", "key": "enter"}});
    let r = ok(&d, "default", "act", press.clone()).await;
    assert!(!r.to_string().contains("slow to answer"), "{r}");
    fake.keyboard_late();
    let r = ok(&d, "default", "act", press.clone()).await;
    assert!(r["summary"].as_str().unwrap().contains(KEY_TWICE), "{r}");
    let r = ok(&d, "default", "act", press).await;
    assert!(!r.to_string().contains("slow to answer"), "{r}");
}

/// A backspace handled twice takes two characters: the reply shows the field's text as it is and says why it may be.
#[tokio::test(start_paused = true)]
async fn a_backspace_handled_twice_shows_two_characters_gone_and_says_the_keyboard_was_slow() {
    let (source, fake) = FakeSource::of(
        FakeDevice::new(vec![two_fields_tree("abc", true)]).with_id("android:emulator-5554"),
    );
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    fake.set_trees(vec![two_fields_tree("a", true)]);
    fake.keyboard_late();
    let r = ok(
        &d,
        "default",
        "act",
        json!({"action": {"kind": "press", "key": "backspace"}}),
    )
    .await;
    let shown = r.to_string();
    assert!(shown.contains(KEY_TWICE), "{r}");
    assert!(
        shown.contains("\\\"abc\\\" → \\\"a\\\"") || shown.contains("\"abc\" → \"a\""),
        "{r}"
    );
}

/// A letter typed as keys and handled twice reads NOT verified, with the doubled text shown.
#[tokio::test(start_paused = true)]
async fn a_letter_typed_as_keys_and_handled_twice_reads_not_verified_with_the_doubled_text() {
    let (source, fake) = FakeSource::of(
        FakeDevice::new(vec![two_fields_tree("", true)]).with_id("android:emulator-5554"),
    );
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    fake.on_text(|_| Some(vec![two_fields_tree("aa", true)]));
    fake.keyboard_late();
    let params = json!({"action": {"kind": "type", "text": "a", "mode": "keys", "append": true}});
    let r = ok(&d, "default", "act", params).await;
    assert_eq!(r["verified"], false, "{r}");
    let shown = r.to_string();
    assert!(shown.contains("shows \\\"aa\\\""), "{r}");
    assert!(shown.contains(TEXT_TWICE), "{r}");
}

/// An app that rewrites its field, in capitals say, reads like a held Shift, and typing there again can arrive short:
/// a keys text that reads back different is reported, never erased and typed again (decision D842).
#[tokio::test(start_paused = true)]
async fn keys_that_read_back_different_are_reported_and_never_typed_again() {
    for (append, before, shown, asked) in [
        (false, "", "HELLO WORLD 42!", "hello World 42!"),
        (false, "", "HELLO World", "Hello World"),
        (false, "", "HI! ok@1", "Hi! ok@1"),
        (true, "to ", "to BO@!", "bo@1"),
    ] {
        let (source, fake) = FakeSource::of(
            FakeDevice::new(vec![two_fields_tree(before, true)]).with_id("ios:00000000-FAKE"),
        );
        let (d, _home) = daemon(source);
        ok(&d, "default", "snapshot", json!({})).await;
        fake.on_text(move |_| Some(vec![two_fields_tree(shown, true)]));
        let params = json!({"action": {"kind": "type", "text": asked, "mode": "keys", "append": append,
            "into": {"text": "Email"}}});
        let r = ok(&d, "default", "act", params).await;
        assert_eq!(r["verified"], false, "{r}");
        assert!(
            r.to_string().contains(&format!("shows \\\"{shown}\\\"")),
            "{r}"
        );
        let typed: Vec<Call> = fake
            .calls()
            .into_iter()
            .filter(|c| matches!(c, Call::Text(TextInput::Keystrokes(k)) if k.contains(asked)))
            .collect();
        assert!(
            matches!(&typed[..], [Call::Text(TextInput::Keystrokes(k))] if k == asked),
            "{shown}: {typed:?}"
        );
    }
}

/// The two-field screen of another app, nothing focused.
fn another_apps_tree() -> RawTree {
    let json = r#"{"windows":[{"id":1,"type":"application","package":"com.apple.MobileSMS","bounds":[0,0,360,800]}],"nodes":[
        {"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"},
        {"p":0,"w":1,"cls":"android.widget.EditText","text":"","desc":"Message","b":[0,700,360,760],"f":"vVeEF","a":["tap","set_text"]}]}"#;
    RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap()
}

/// On an iPhone or Simulator a tap can land on a notification banner as it arrives: the app that sent it opens over
/// the next second, and the keys that followed the tap went into it (decision D891). Nothing is typed unless the
/// field tapped has focus in the app it was aimed at, a moment after the tap when it had focus before it.
#[tokio::test(start_paused = true)]
async fn text_is_not_sent_once_the_tap_for_it_left_the_app_or_did_not_give_the_field_focus() {
    let ours = || two_fields_tree("", false);
    let cases = [
        (
            "the app left",
            ours(),
            another_apps_tree(),
            None,
            "focus moved to",
        ),
        (
            "the app left as it still named ours with the field focused",
            two_fields_tree("old", true),
            two_fields_tree("old", true),
            Some(another_apps_tree()),
            "focus moved to",
        ),
        (
            "the field never took focus",
            ours(),
            ours(),
            None,
            "did not take focus",
        ),
    ];
    let typed = json!({"action": {"kind": "type", "text": "stray", "mode": "keys",
        "into": {"text": "Email"}}});
    let cleared = json!({"action": {"kind": "clear", "target": {"text": "Email"}}});
    for ((case, before, after, later, said), (params, nothing)) in cases.iter().flat_map(|c| {
        [
            (c.clone(), (typed.clone(), "nothing was typed")),
            (c.clone(), (cleared.clone(), "nothing was cleared")),
        ]
    }) {
        // A field that had focus and holds text is tapped for its caret on an iPhone with nothing installed, which
        // can neither set a value nor select all; where a value can be set, `clear` of it needs no tap at all.
        let had_focus = case.ends_with("focused");
        if had_focus && params["action"]["kind"] == "clear" {
            continue;
        }
        let fake = FakeDevice::new(vec![before]).with_id("ios:00000000-FAKE");
        let fake = match had_focus {
            true => fake.lacking(Capabilities::TEXT_SET),
            false => fake,
        };
        let (source, fake) = FakeSource::of(fake);
        let (d, _home) = daemon(source);
        ok(&d, "default", "snapshot", json!({})).await;
        let weak = Arc::downgrade(&fake);
        fake.on_gesture(move |_| {
            if let Some(then) = later.clone() {
                let weak = weak.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(800)).await;
                    if let Some(fake) = weak.upgrade() {
                        fake.set_tree(then);
                    }
                });
            }
            Some(vec![after.clone()])
        });
        let e = err(&d, "default", "act", params.clone()).await;
        assert!(e.message.contains(said), "{case}: {e:?}");
        let nothing = [nothing, "nothing more was sent"];
        assert!(
            nothing.iter().any(|n| e.message.contains(n)),
            "{case} {params}: {e:?}"
        );
        assert!(
            !fake.calls().iter().any(|c| matches!(c, Call::Text(_))),
            "{case}: {:?}",
            fake.calls()
        );
    }
}

/// The tap that gives a field focus on an iPhone is followed by its text.
#[tokio::test(start_paused = true)]
async fn text_for_an_iphone_field_is_sent_once_the_tap_gave_it_focus() {
    let (source, fake) = FakeSource::of(
        FakeDevice::new(vec![two_fields_tree("", false)]).with_id("ios:00000000-FAKE"),
    );
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    fake.on_gesture(|_| Some(vec![two_fields_tree("", false), two_fields_tree("", true)]));
    fake.on_text(|_| Some(vec![two_fields_tree("mine", true)]));
    let params = json!({"action": {"kind": "type", "text": "mine", "mode": "keys",
        "into": {"text": "Email"}}});
    let r = ok(&d, "default", "act", params).await;
    assert_eq!(r["verified"], true, "{r}");
}

/// An iPhone with the daemon's own keyboard attached shows no software keyboard. A field that had focus waits the
/// second an app its tap opened takes to show, with no wait for a keyboard on top: on the phone the keyboard waits
/// made it 4 s (decision D891).
#[tokio::test(start_paused = true)]
async fn text_for_an_iphone_field_that_had_focus_goes_about_a_second_after_its_tap() {
    let email = |ime: &str, value: &str| {
        let json = format!(
            r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}}{ime}],"nodes":[
            {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},
            {{"p":0,"w":1,"cls":"android.widget.EditText","text":"{value}","desc":"Email","b":[0,100,360,160],"f":"vVeEF","a":["tap","set_text"]}}]}}"#
        );
        RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
    };
    let ime =
        r#",{"id":2,"type":"input_method","package":"com.google.ime","bounds":[0,500,360,800]}"#;
    let (source, fake) = FakeSource::of(
        FakeDevice::new(vec![email(ime, "old")])
            .with_id("ios:00000000-FAKE")
            .lacking(Capabilities::TEXT_SET),
    );
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let tapped = Arc::new(Mutex::new(None));
    let waited = Arc::new(Mutex::new(None));
    let at = tapped.clone();
    let after = email("", "old");
    fake.on_gesture(move |_| {
        *at.lock().unwrap() = Some(tokio::time::Instant::now());
        Some(vec![after.clone()])
    });
    let (from, to, typed) = (tapped.clone(), waited.clone(), email("", "mine"));
    fake.on_text(move |_| {
        *to.lock().unwrap() = from.lock().unwrap().map(|t| t.elapsed());
        Some(vec![typed.clone()])
    });
    let params = json!({"action": {"kind": "type", "text": "mine", "mode": "keys",
        "into": {"text": "Email"}}});
    ok(&d, "default", "act", params).await;
    let waited = waited.lock().unwrap().expect("tapped, then typed");
    assert!(
        waited >= Duration::from_secs(1) && waited < Duration::from_millis(1300),
        "{waited:?}"
    );
}

/// A field that already has focus needs no tap when nothing needs its caret placed, so no tap can land on a banner;
/// one read right before the keys says it still has focus in the app it was aimed at (decision D921).
#[tokio::test(start_paused = true)]
async fn an_iphone_field_that_has_focus_is_typed_into_without_a_tap() {
    for (held, sim) in [("", false), ("old", true)] {
        let fake = FakeDevice::new(vec![two_fields_tree(held, true)]);
        let fake = match sim {
            true => fake
                .with_id("sim:FAKE-UDID")
                .lacking(Capabilities::TEXT_SET)
                .erasing_by_selecting(),
            false => fake
                .with_id("ios:00000000-FAKE")
                .lacking(Capabilities::TEXT_SET),
        };
        let (source, fake) = FakeSource::of(fake);
        let (d, _home) = daemon(source);
        ok(&d, "default", "snapshot", json!({})).await;
        let texts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        fake.on_text(move |_| {
            let n = texts.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let value = if sim && n == 0 { "" } else { "mine" };
            Some(vec![two_fields_tree(value, true)])
        });
        let params = json!({"action": {"kind": "type", "text": "mine", "mode": "keys",
            "into": {"text": "Email"}}});
        let r = ok(&d, "default", "act", params).await;
        assert_eq!(r["verified"], true, "{held:?}: {r}");
        let calls = fake.calls();
        assert!(
            !calls.iter().any(|c| matches!(c, Call::Gesture(_))),
            "{held:?}: {calls:?}"
        );
        let first = calls.iter().find_map(|c| match c {
            Call::Text(TextInput::Keystrokes(t)) => Some(t.clone()),
            _ => None,
        });
        let first = first.unwrap_or_default();
        if sim {
            assert!(
                first.len() > 32 && first.bytes().all(|b| b == 8),
                "{held:?}: the erase selects all, wherever the caret is: {first:?}"
            );
        } else {
            assert_eq!(first, "mine", "{held:?}");
        }
    }
}

/// What the agent last saw is not enough to skip the tap: the read before the keys decides.
#[tokio::test(start_paused = true)]
async fn a_field_that_lost_focus_or_its_app_since_it_was_seen_is_not_typed_into_without_a_tap() {
    for (now, tapped, said) in [
        (another_apps_tree(), false, Some("focus moved to")),
        (two_fields_tree("", false), true, None),
    ] {
        let (source, fake) = FakeSource::of(
            FakeDevice::new(vec![two_fields_tree("", true)]).with_id("ios:00000000-FAKE"),
        );
        let (d, _home) = daemon(source);
        ok(&d, "default", "snapshot", json!({})).await;
        // Gone between the read that found the field and the one before the keys.
        fake.set_trees(vec![two_fields_tree("", true), now]);
        fake.on_gesture(|_| Some(vec![two_fields_tree("", true)]));
        fake.on_text(|_| Some(vec![two_fields_tree("mine", true)]));
        let params = json!({"action": {"kind": "type", "text": "mine", "mode": "keys",
            "into": {"ref": "e1"}}});
        let r = d.call("default", "act", params).await;
        let calls = fake.calls();
        assert_eq!(
            calls.iter().any(|c| matches!(c, Call::Gesture(_))),
            tapped,
            "{r:?} {calls:?}"
        );
        match said {
            Some(said) => {
                let e = r.unwrap_err();
                assert!(e.message.contains(said), "{e:?}");
                assert!(
                    !calls.iter().any(|c| matches!(c, Call::Text(_))),
                    "{calls:?}"
                );
            }
            None => assert!(r.is_ok(), "{r:?}"),
        }
    }
}

/// `type` with no `--into` goes to whatever has the keyboard, so right before the keys the app the agent last saw
/// must still be in front with something to type into (decision D922).
#[tokio::test(start_paused = true)]
async fn text_without_into_is_not_sent_to_an_app_that_came_up_since_the_agent_looked() {
    let nothing_focused = || {
        let json = r#"{"windows":[{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}],"nodes":[
            {"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}]}"#;
        RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap()
    };
    for (seen, now, sent) in [
        (two_fields_tree("", true), another_apps_tree(), false),
        (nothing_focused(), another_apps_tree(), false),
        (two_fields_tree("", true), nothing_focused(), false),
        (two_fields_tree("", true), two_fields_tree("", true), true),
    ] {
        let (source, fake) =
            FakeSource::of(FakeDevice::new(vec![seen]).with_id("ios:00000000-FAKE"));
        let (d, _home) = daemon(source);
        ok(&d, "default", "snapshot", json!({})).await;
        fake.set_tree(now);
        let params = json!({"action": {"kind": "type", "text": "stray", "mode": "keys"}});
        let r = d.call("default", "act", params).await;
        let typed = fake.calls().iter().any(|c| matches!(c, Call::Text(_)));
        assert_eq!(typed, sent, "{r:?}");
        if !sent {
            let e = r.unwrap_err();
            assert!(
                e.message.contains("focus moved to") || e.message.contains("no field has focus"),
                "{e:?}"
            );
        }
    }
}

/// D921 on Android: a field that had focus is typed into and cleared without a tap, a web page's field included.
#[tokio::test(start_paused = true)]
async fn an_android_field_that_has_focus_is_typed_into_without_a_tap() {
    let in_a_page = |value: &str| {
        let json = format!(
            r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}}],"nodes":[
            {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},
            {{"p":0,"w":1,"cls":"android.webkit.WebView","b":[0,50,360,800],"f":"vVeF"}},
            {{"p":1,"w":1,"cls":"android.widget.EditText","text":"{value}","desc":"Email","b":[0,100,360,160],"f":"vVeEF","a":["tap","set_text"]}}]}}"#
        );
        RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
    };
    for web in [false, true] {
        for action in [
            json!({"kind": "type", "text": "mine", "into": {"text": "Email"}}),
            json!({"kind": "clear", "target": {"text": "Email"}}),
        ] {
            let after = if action["kind"] == "clear" {
                ""
            } else {
                "mine"
            };
            let tree = move |value: &str| match web {
                true => in_a_page(value),
                false => two_fields_tree(value, true),
            };
            let (source, fake) =
                FakeSource::of(FakeDevice::new(vec![tree("old")]).with_id("android:emulator-5554"));
            let (d, _home) = daemon(source);
            ok(&d, "default", "snapshot", json!({})).await;
            fake.on_text(move |_| Some(vec![tree(after)]));
            let r = ok(&d, "default", "act", json!({"action": action})).await;
            let calls = fake.calls();
            assert!(
                !calls.iter().any(|c| matches!(c, Call::Gesture(_))),
                "{web} {action}: {calls:?}"
            );
            assert!(
                calls.iter().any(|c| matches!(c, Call::Text(_))),
                "{web} {action}: {calls:?} {r}"
            );
        }
    }
}

/// The tap stays where the keys could go elsewhere without it: behind a dialog, with two fields that read as
/// focused, and for an addition, which the tap places the caret for.
#[tokio::test(start_paused = true)]
async fn an_android_field_that_may_not_get_the_keys_without_a_tap_is_tapped_first() {
    let behind_a_dialog = || {
        let json = r#"{"windows":[{"id":1,"type":"application","package":"com.example","layer":0,"bounds":[0,0,360,800]},
            {"id":2,"type":"application","package":"com.example","layer":1,"bounds":[0,500,360,700]}],"nodes":[
            {"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"},
            {"p":0,"w":1,"cls":"android.widget.EditText","text":"old","desc":"Email","b":[0,100,360,160],"f":"vVeEF","a":["tap","set_text"]},
            {"p":-1,"w":2,"cls":"android.widget.FrameLayout","b":[0,500,360,700],"f":"vVe"},
            {"p":2,"w":2,"cls":"android.widget.Button","text":"OK","b":[0,600,360,660],"f":"vVec","a":["tap"]}]}"#;
        RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap()
    };
    let both_focused = || {
        let json = r#"{"windows":[{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}],"nodes":[
            {"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"},
            {"p":0,"w":1,"cls":"android.widget.EditText","text":"old","desc":"Email","b":[0,100,360,160],"f":"vVeEF","a":["tap","set_text"]},
            {"p":0,"w":1,"cls":"android.widget.EditText","text":"x","desc":"Confirm","b":[0,200,360,260],"f":"vVeEF","a":["tap","set_text"]}]}"#;
        RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap()
    };
    for (name, tree, append) in [
        ("dialog", behind_a_dialog(), false),
        ("two", both_focused(), false),
        ("append", two_fields_tree("old", true), true),
    ] {
        let (source, fake) =
            FakeSource::of(FakeDevice::new(vec![tree]).with_id("android:emulator-5554"));
        let (d, _home) = daemon(source);
        ok(&d, "default", "snapshot", json!({})).await;
        let params = json!({"action": {"kind": "type", "text": "mine", "append": append,
            "into": {"text": "Email"}}});
        let r = d.call("default", "act", params).await;
        assert!(
            fake.calls().iter().any(|c| matches!(c, Call::Gesture(_))),
            "{name}: {:?} {r:?}",
            fake.calls()
        );
    }
}

/// An addition to a field that has focus moves the caret to its end instead of tapping there, and taps where the
/// device cannot (decision D947).
#[tokio::test(start_paused = true)]
async fn an_android_addition_to_a_focused_field_moves_the_caret_instead_of_tapping() {
    for moves in [true, false] {
        let fake =
            FakeDevice::new(vec![two_fields_tree("old", true)]).with_id("android:emulator-5554");
        let fake = match moves {
            true => fake.moving_the_caret(),
            false => fake,
        };
        let (source, fake) = FakeSource::of(fake);
        let (d, _home) = daemon(source);
        ok(&d, "default", "snapshot", json!({})).await;
        fake.on_gesture(|_| Some(vec![two_fields_tree("old", true)]));
        fake.on_text(|_| Some(vec![two_fields_tree("old!", true)]));
        let params = json!({"action": {"kind": "type", "text": "!", "append": true,
            "into": {"text": "Email"}}});
        let r = ok(&d, "default", "act", params).await;
        assert_eq!(r["verified"], true, "{moves}: {r}");
        assert_eq!(
            fake.carets_moved(),
            [Some("com.example".to_string())],
            "{moves}"
        );
        assert_eq!(
            fake.calls().iter().any(|c| matches!(c, Call::Gesture(_))),
            !moves,
            "{:?}",
            fake.calls()
        );
    }
}

/// With no tap there was nothing sent before the keys, and the refusal says so.
#[tokio::test(start_paused = true)]
async fn an_android_refusal_for_a_field_typed_without_a_tap_says_nothing_was_sent() {
    for action in [
        json!({"kind": "type", "text": "mine", "into": {"text": "Email"}}),
        json!({"kind": "clear", "target": {"text": "Email"}}),
    ] {
        let (source, fake) = FakeSource::of(
            FakeDevice::new(vec![two_fields_tree("old", true)]).with_id("android:emulator-5554"),
        );
        let (d, _home) = daemon(source);
        ok(&d, "default", "snapshot", json!({})).await;
        fake.keys_go_to("com.android.mms");
        let e = err(&d, "default", "act", json!({"action": action})).await;
        assert!(
            e.message
                .contains("focus moved to com.android.mms; nothing was sent"),
            "{action}: {e:?}"
        );
    }
}

/// The Android agent is told which app each send of text is for and sends nothing when another app would get the
/// keys, which the call says as it does on an iPhone (decision D924).
#[tokio::test(start_paused = true)]
async fn android_text_is_not_sent_to_an_app_that_has_taken_the_keys() {
    for (action, said) in [
        (
            json!({"kind": "type", "text": "stray", "into": {"text": "Confirm"}}),
            "focus moved to com.android.mms; nothing more was sent",
        ),
        (
            json!({"kind": "type", "text": "stray"}),
            "focus moved to com.android.mms; nothing was sent",
        ),
        (
            json!({"kind": "type", "text": "stray", "mode": "keys", "submit": true}),
            "focus moved to com.android.mms; nothing was sent",
        ),
        (
            json!({"kind": "clear", "target": {"text": "Confirm"}}),
            "focus moved to com.android.mms; nothing more was sent",
        ),
    ] {
        let (source, fake) = FakeSource::of(
            FakeDevice::new(vec![two_fields_tree("old", true)]).with_id("android:emulator-5554"),
        );
        let (d, _home) = daemon(source);
        ok(&d, "default", "snapshot", json!({})).await;
        fake.on_gesture(|_| Some(vec![two_fields_tree("old", false)]));
        fake.keys_go_to("com.android.mms");
        let e = err(&d, "default", "act", json!({"action": action})).await;
        assert!(e.message.contains(said), "{action}: {e:?}");
        assert!(
            !fake
                .calls()
                .iter()
                .any(|c| matches!(c, Call::Text(_) | Call::Key(_))),
            "{action}: {:?}",
            fake.calls()
        );
    }
}

#[tokio::test(start_paused = true)]
async fn android_text_and_enter_are_meant_for_the_app_that_holds_the_field() {
    let split = |value: &str, focused: bool| {
        let flags = if focused { "vVeEF" } else { "vVeE" };
        let json = format!(
            r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,400]}},
            {{"id":2,"type":"application","package":"com.other","bounds":[0,400,360,800]}}],"nodes":[
            {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,400],"f":"vVe"}},
            {{"p":0,"w":1,"cls":"android.widget.TextView","text":"top","b":[0,100,360,160],"f":"vVe"}},
            {{"p":-1,"w":2,"cls":"android.widget.FrameLayout","b":[0,400,360,800],"f":"vVe"}},
            {{"p":2,"w":2,"cls":"android.widget.EditText","text":"{value}","desc":"Other","b":[0,500,360,560],"f":"{flags}","a":["tap","set_text"]}}]}}"#
        );
        RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
    };
    for into in [json!({"text": "Other"}), Value::Null] {
        let (source, fake) = FakeSource::of(
            FakeDevice::new(vec![split("old", into.is_null())]).with_id("android:emulator-5554"),
        );
        let (d, _home) = daemon(source);
        ok(&d, "default", "snapshot", json!({})).await;
        fake.on_gesture(move |_| Some(vec![split("old", true)]));
        fake.on_text(move |_| Some(vec![split("hi", true)]));
        let mut action = json!({"kind": "type", "text": "hi", "submit": true});
        if !into.is_null() {
            action["into"] = into.clone();
        }
        ok(&d, "default", "act", json!({"action": action})).await;
        let meant = fake.keys_meant();
        assert!(meant.len() >= 2, "{into}: {meant:?}");
        assert!(
            meant.iter().all(|m| m.as_deref() == Some("com.other")),
            "{into}: {meant:?}"
        );
    }
}

/// The settle that follows is not cut short by the reads that checked the focus: on an iPhone 13 Pro Max they used
/// up its 5 s, and the reply said the screen was still animating (decision D923).
#[tokio::test(start_paused = true)]
async fn slow_focus_reads_do_not_use_up_the_settle() {
    let (source, fake) = FakeSource::of(
        FakeDevice::new(vec![two_fields_tree("", false)])
            .with_id("ios:00000000-FAKE")
            .with_live_tree(Duration::from_millis(2600)),
    );
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    fake.on_gesture(|_| Some(vec![two_fields_tree("", false), two_fields_tree("", true)]));
    fake.on_text(|_| Some(vec![two_fields_tree("mine", true)]));
    let params = json!({"action": {"kind": "type", "text": "mine", "mode": "keys",
        "into": {"text": "Email"}}});
    let r = ok(&d, "default", "act", params).await;
    assert_eq!(r["settled"], true, "{r}");
}

/// A keyboard can push the field it was raised for off the screen, where only the device's own tree still has it.
#[tokio::test(start_paused = true)]
async fn text_for_an_iphone_field_the_keyboard_pushed_off_the_screen_is_sent() {
    let pushed_off = || {
        let json = r#"{"windows":[{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}],"nodes":[
            {"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"},
            {"p":0,"w":1,"cls":"android.widget.EditText","text":"","desc":"Email","b":[0,-90,360,-30],"f":"eEF","a":["tap","set_text"]},
            {"p":0,"w":1,"cls":"android.widget.Button","text":"Send","b":[0,100,360,160],"f":"vVe","a":["tap"]}]}"#;
        RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap()
    };
    let (source, fake) = FakeSource::of(
        FakeDevice::new(vec![two_fields_tree("", false)]).with_id("ios:00000000-FAKE"),
    );
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    fake.on_gesture(move |_| Some(vec![pushed_off()]));
    let params = json!({"action": {"kind": "type", "text": "mine", "mode": "keys",
        "into": {"text": "Email"}}});
    ok(&d, "default", "act", params).await;
    assert!(
        fake.calls().iter().any(|c| matches!(c, Call::Text(_))),
        "{:?}",
        fake.calls()
    );
}

/// A `type --submit` whose Enter the keyboard was slow to answer says the text may have arrived twice.
#[tokio::test(start_paused = true)]
async fn a_submit_the_keyboard_was_slow_to_answer_says_so() {
    let (source, fake) = FakeSource::of(
        FakeDevice::new(vec![two_fields_tree("", true)]).with_id("android:emulator-5554"),
    );
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    fake.on_text(|_| Some(vec![two_fields_tree("hi", true)]));
    let params = json!({"action": {"kind": "type", "text": "hi", "append": true, "submit": true}});
    let r = ok(&d, "default", "act", params.clone()).await;
    assert!(!r.to_string().contains("slow to answer"), "{r}");
    fake.keyboard_late();
    let r = ok(&d, "default", "act", params).await;
    assert!(r.to_string().contains(TEXT_TWICE), "{r}");
}

/// `Intent.parseUri` takes any action: on a person's phone `intent:tel:…;action=android.intent.action.CALL` dials
/// at once, with no screen to approve.
#[tokio::test]
async fn an_intent_link_that_places_a_call_is_refused_on_a_physical_phone() {
    let (source, fake) = physical();
    let (d, _home) = daemon(source);
    let call = "intent:5551234#Intent;scheme=tel;action=android.intent.action.CALL;end";
    let e = err(
        &d,
        "s",
        "act",
        json!({"action": {"kind": "open", "url": call}}),
    )
    .await;
    assert!(e.message.contains("CALL"), "{e:?}");
    assert!(!fake.calls().iter().any(|c| matches!(c, Call::OpenUrl(..))));
    for url in [
        "intent://example.com/a#Intent;scheme=https;action=android.intent.action.VIEW;end",
        "intent:#Intent;action=android.settings.WIFI_SETTINGS;end",
    ] {
        ok(
            &d,
            "s",
            "act",
            json!({"action": {"kind": "open", "url": url}, "settle": false}),
        )
        .await;
    }
    let opened = fake
        .calls()
        .iter()
        .filter(|c| matches!(c, Call::OpenUrl(..)))
        .count();
    assert_eq!(opened, 2);
}

/// With the guard off (`PHONEDRIVER_GUARD=off` sends every action as autonomous) a call link opens: the person
/// turned the checks off.
#[tokio::test(start_paused = true)]
async fn an_autonomous_open_places_a_call_on_a_physical_phone() {
    let (source, fake) = physical();
    let (d, _home) = daemon(source);
    let call = "intent:5551234#Intent;scheme=tel;action=android.intent.action.CALL;end";
    ok(
        &d,
        "s",
        "act",
        json!({"action": {"kind": "open", "url": call}, "approval": "autonomous", "settle": false}),
    )
    .await;
    assert!(fake.calls().iter().any(|c| matches!(c, Call::OpenUrl(..))));
}

/// A wait answered with the whole screen, though the agent had just seen it: a `wait` after a `tap` cost the full
/// screen again. It now answers as an action does, with what changed since the agent last saw the screen.
#[tokio::test(start_paused = true)]
async fn a_wait_answers_with_what_changed_since_the_screen_the_agent_saw() {
    let (source, fake) = FakeSource::with(vec![tree(&["One"])]);
    let (d, _home) = daemon(source);
    ok(&d, "s", "snapshot", json!({})).await;
    let r = ok(
        &d,
        "s",
        "wait",
        json!({"condition": {"appears": {"text": "One"}}}),
    )
    .await;
    assert_eq!(r["observation"]["kind"], "diff", "{r}");
    assert_eq!(r["observation"]["text"], "", "{r}");
    assert_eq!(r["changed"], false, "{r}");
    fake.set_tree(tree(&["One", "Two"]));
    let r = ok(
        &d,
        "s",
        "wait",
        json!({"condition": {"appears": {"text": "Two"}}}),
    )
    .await;
    assert_eq!(r["observation"]["kind"], "diff", "{r}");
    let text = r["observation"]["text"].as_str().unwrap();
    assert!(text.contains("+ @e2 button \"Two\""), "{text}");
    assert!(!text.contains("\"One\""), "{text}");
    let r = ok(&d, "s", "wait", json!({"condition": {"settled": true}})).await;
    assert_eq!(r["observation"]["kind"], "diff", "{r}");
    assert_eq!(r["observation"]["text"], "", "{r}");
    ok(&d, "s", "release", json!({})).await;
    let r = ok(&d, "fresh", "wait", json!({"condition": {"settled": true}})).await;
    assert_eq!(
        r["observation"]["kind"], "full",
        "a session that saw nothing gets the screen: {r}"
    );
}

#[tokio::test]
async fn a_wait_or_a_waiting_assert_ends_when_its_client_goes_away_and_the_next_call_does_not_queue_behind_it()
 {
    let requests = [
        (
            "wait",
            json!({"condition": {"appears": {"text": "Never"}}, "timeout_ms": 30000}),
        ),
        (
            "assert",
            json!({"that": "text", "text": "Never", "timeout_ms": 30000}),
        ),
    ];
    for (method, mut params) in requests {
        let (source, _fake) = FakeSource::with(vec![tree(&["One"])]);
        let (d, home) = daemon(source);
        let path = local_socket(home.path(), "d.sock");
        tokio::spawn(d.clone().serve(path.clone()));
        wait_for_socket(&path).await;
        rpc(&path, "s", "snapshot", json!({})).await;
        let stream = phonedriver::daemon::socket::connect(&path).await.unwrap();
        let (read, mut write) = tokio::io::split(stream);
        params["session"] = json!("s");
        let req = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
        write
            .write_all(format!("{req}\n").as_bytes())
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        drop(write);
        drop(read);
        let started = std::time::Instant::now();
        let reply = rpc(&path, "s", "snapshot", json!({})).await;
        assert!(reply.get("result").is_some(), "{reply}");
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the next call waited {:?} behind a {method} nobody was listening to",
            started.elapsed()
        );
    }
}

#[tokio::test]
async fn releasing_the_device_during_a_recording_ends_it_with_a_saved_file_and_says_so() {
    let (source, fake) = FakeSource::with(vec![tree(&["One"])]);
    fake.with_recorder();
    let (d, home) = daemon(source);
    let path = home.path().join("r.mp4");
    ok(&d, "s", "record", json!({"action": "start", "path": path})).await;
    let released = ok(&d, "s", "release", json!({})).await;
    assert_eq!(
        released["recording_ended"]["path"],
        json!(path),
        "{released}"
    );
    assert!(released["recording_ended"]["frames"].is_u64(), "{released}");
    let stopped = ok(&d, "s", "record", json!({"action": "stop"})).await;
    assert_eq!(stopped["path"], json!(path), "{stopped}");
    let again = d
        .call("s", "record", json!({"action": "stop"}))
        .await
        .expect_err("nothing is recording now");
    assert!(again.message.contains("no recording"), "{again:?}");
}

#[tokio::test]
async fn a_scroll_to_text_stops_between_drags_when_its_client_goes_away() {
    let rows: Vec<String> = (0..60).map(|i| format!("Row {i}")).collect();
    let trees: Vec<RawTree> = (0..60)
        .map(|i| {
            list_tree(&[
                rows[i].as_str(),
                rows[i + 1 - usize::from(i == 59)].as_str(),
            ])
        })
        .collect();
    let (source, fake) = FakeSource::with(trees);
    let (d, home) = daemon(source);
    let path = local_socket(home.path(), "d.sock");
    tokio::spawn(d.clone().serve(path.clone()));
    wait_for_socket(&path).await;
    rpc(&path, "s", "snapshot", json!({})).await;
    let stream = phonedriver::daemon::socket::connect(&path).await.unwrap();
    let (read, mut write) = tokio::io::split(stream);
    let mut params = scroll(json!({"until": {"text": "Never appears"}, "max": 50}));
    params["session"] = "s".into();
    let req = json!({"jsonrpc": "2.0", "id": 1, "method": "act", "params": params});
    write
        .write_all(format!("{req}\n").as_bytes())
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(400)).await;
    drop(write);
    drop(read);
    let started = std::time::Instant::now();
    let reply = rpc(&path, "s", "snapshot", json!({})).await;
    assert!(reply.get("result").is_some(), "{reply}");
    let scrolls = fake.calls().len();
    assert!(
        scrolls < 15 && started.elapsed() < Duration::from_secs(5),
        "{scrolls} drags went out in all, the next call waited {:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn a_batch_stops_before_its_next_step_when_its_client_goes_away() {
    let (source, fake) = FakeSource::with(vec![tree(&["One", "Two"])]);
    let (d, home) = daemon(source);
    let path = local_socket(home.path(), "d.sock");
    tokio::spawn(d.clone().serve(path.clone()));
    wait_for_socket(&path).await;
    rpc(&path, "s", "snapshot", json!({})).await;
    let taps = || {
        fake.calls()
            .iter()
            .filter(|c| matches!(c, Call::Gesture(_)))
            .count()
    };
    let stream = phonedriver::daemon::socket::connect(&path).await.unwrap();
    let (read, mut write) = tokio::io::split(stream);
    let tap = json!({"kind": "tap", "target": {"text": "One"}});
    let req = json!({"jsonrpc": "2.0", "id": 1, "method": "batch", "params": {"session": "s", "steps": vec![tap; 8]}});
    write
        .write_all(format!("{req}\n").as_bytes())
        .await
        .unwrap();
    while taps() == 0 {
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    drop(write);
    drop(read);
    let at_hangup = taps();
    let reply = rpc(&path, "s", "snapshot", json!({})).await;
    assert!(reply.get("result").is_some(), "{reply}");
    assert!(
        taps() <= at_hangup + 1 && taps() < 8,
        "{} taps went out, {at_hangup} of them before the client went away",
        taps()
    );
}

#[tokio::test]
async fn a_wait_cut_by_its_client_leaving_keeps_the_session_s_refs() {
    let (source, fake) = FakeSource::with(vec![tree(&["One", "Two"])]);
    let (d, home) = daemon(source);
    let path = local_socket(home.path(), "d.sock");
    tokio::spawn(d.clone().serve(path.clone()));
    wait_for_socket(&path).await;
    rpc(&path, "s", "snapshot", json!({})).await;
    let stream = phonedriver::daemon::socket::connect(&path).await.unwrap();
    let (read, mut write) = tokio::io::split(stream);
    let req = json!({"jsonrpc": "2.0", "id": 1, "method": "wait", "params": {
        "session": "s", "condition": {"appears": {"text": "Never"}}, "timeout_ms": 20000
    }});
    write
        .write_all(format!("{req}\n").as_bytes())
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    drop(write);
    drop(read);
    let started = std::time::Instant::now();
    let reply = rpc(
        &path,
        "s",
        "act",
        json!({"action": {"kind": "tap", "target": {"ref": "e1"}}}),
    )
    .await;
    assert!(
        reply.get("result").is_some(),
        "@e1 is still the session's: {reply}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
    assert!(fake.calls().iter().any(|c| matches!(c, Call::Gesture(_))));
}

#[tokio::test(start_paused = true)]
async fn a_call_that_waited_behind_another_says_so_in_its_summary() {
    let (source, _fake) = FakeSource::with(vec![tree(&["One"])]);
    let (d, _home) = daemon(source);
    ok(&d, "s", "snapshot", json!({})).await;
    let waiting = {
        let d = d.clone();
        tokio::spawn(async move {
            d.call(
                "other",
                "wait",
                json!({"condition": {"appears": {"text": "Never"}}, "timeout_ms": 6000, "share": true}),
            )
            .await
        })
    };
    tokio::time::sleep(Duration::from_millis(500)).await;
    let r = ok(
        &d,
        "s",
        "act",
        json!({"action": {"kind": "tap", "target": {"text": "One"}}, "share": true}),
    )
    .await;
    let _ = waiting.await;
    let summary = r["summary"].as_str().unwrap_or_default();
    assert!(
        summary.contains("waited") && summary.contains("for the wait before it"),
        "{r}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_set_of_a_name_the_screen_lacks_whose_value_is_a_segment_says_to_set_the_segment() {
    let json = r#"{"windows":[{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}],"nodes":[
        {"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"},
        {"p":0,"w":1,"cls":"android.widget.LinearLayout","b":[0,100,360,160],"f":"vVe"},
        {"p":1,"w":1,"cls":"android.widget.Button","text":"Free","b":[0,100,120,160],"f":"vVe","a":["tap"]},
        {"p":1,"w":1,"cls":"android.widget.Button","text":"Pro","b":[120,100,240,160],"f":"vVe","a":["tap"]},
        {"p":1,"w":1,"cls":"android.widget.Button","text":"Team","b":[240,100,360,160],"f":"vVe","a":["tap"]}]}"#;
    let (source, _fake) = FakeSource::with(vec![
        RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap(),
    ]);
    let (d, _home) = daemon(source);
    ok(&d, "s", "snapshot", json!({})).await;
    let e = err(
        &d,
        "s",
        "act",
        json!({"action": {"kind": "set", "fields": [{"field": {"text": "Plan"}, "value": "Pro"}]}}),
    )
    .await;
    let hint = e.data["set"]["error"]["data"]["hint"]
        .as_str()
        .or_else(|| e.data["hint"].as_str())
        .unwrap_or_default()
        .to_string();
    assert!(hint.contains("\"Pro=on\""), "{hint} / {:?}", e.data);
}

#[tokio::test(start_paused = true)]
async fn a_snapshot_that_waited_behind_another_call_says_how_long_and_an_ordinary_one_says_nothing()
{
    let (source, _fake) = FakeSource::with(vec![tree(&["One"])]);
    let (d, _home) = daemon(source);
    let plain = ok(&d, "s", "snapshot", json!({})).await;
    assert!(plain.get("waited_ms").is_none(), "{plain}");
    let waiting = {
        let d = d.clone();
        tokio::spawn(async move {
            d.call(
                "other",
                "wait",
                json!({"condition": {"appears": {"text": "Never"}}, "timeout_ms": 6000, "share": true}),
            )
            .await
        })
    };
    tokio::time::sleep(Duration::from_millis(500)).await;
    let r = ok(&d, "s", "snapshot", json!({"share": true})).await;
    let _ = waiting.await;
    assert!(r["waited_ms"].as_u64().unwrap_or(0) >= 2000, "{r}");
    assert_eq!(r["waited_for"], "wait", "{r}");
}

fn blank_web_view_tree() -> RawTree {
    let json = r#"{"windows":[{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}],"nodes":[
        {"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"},
        {"p":0,"w":1,"cls":"android.webkit.WebView","b":[0,0,360,800],"f":"vVe"}]}"#;
    RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap()
}

fn spinner_tree() -> RawTree {
    let json = r#"{"windows":[{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}],"nodes":[
        {"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"},
        {"p":0,"w":1,"cls":"android.widget.ProgressBar","b":[150,370,210,430],"f":"vVe"}]}"#;
    RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap()
}

/// A tap that opened a spinner, then a web view that never filled: each read after the settle (stabilize, the wait
/// for a bare screen to fill, stabilize again on what filled it) had its own limit, and together they took 18 s.
#[tokio::test(start_paused = true)]
async fn the_reads_after_a_settle_stop_at_one_deadline_on_a_page_that_never_loads() {
    let (source, fake) = FakeSource::with(vec![tree(&["Open"])]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    fake.on_gesture(|_| {
        let mut reads: Vec<RawTree> = std::iter::repeat_n(spinner_tree(), 60).collect();
        reads.push(blank_web_view_tree());
        Some(reads)
    });
    let started = tokio::time::Instant::now();
    let r = ok(&d, "default", "act", tap_ref("e1")).await;
    let took = started.elapsed();
    assert_eq!(r["ok"], true, "{r}");
    assert!(took <= Duration::from_secs(11), "the reply took {took:?}");
}

fn web_field_tree(value: &str) -> RawTree {
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"com.android.chrome","bounds":[0,0,360,800]}}],"nodes":[
        {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},
        {{"p":0,"w":1,"cls":"android.webkit.WebView","text":"Checkout","b":[0,0,360,800],"f":"vVe"}},
        {{"p":1,"w":1,"cls":"android.widget.EditText","text":"{value}","desc":"Postcode","b":[0,100,360,160],"f":"vVeEF","a":["tap"]}}]}}"#
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

fn web_type(text: &str) -> Value {
    json!({"action": {"kind": "type", "text": text, "into": {"text": "Postcode"}}})
}

fn is_keys(t: &TextInput) -> bool {
    matches!(t, TextInput::Keystrokes(_))
}

#[tokio::test(start_paused = true)]
async fn a_web_field_that_ignores_a_paste_gets_the_text_key_by_key() {
    let (source, fake) = FakeSource::with(vec![web_field_tree("")]);
    fake.on_text(|t| is_keys(t).then(|| vec![web_field_tree("WC2H 7LU")]));
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let r = ok(&d, "default", "act", web_type("WC2H 7LU")).await;
    assert_eq!(r["verified"], true, "{r}");
    assert_eq!(r["via"], "keys", "{r}");
    let texts: Vec<Call> = fake
        .calls()
        .into_iter()
        .filter(|c| matches!(c, Call::Text(_)))
        .collect();
    assert_eq!(
        texts,
        [
            Call::Text(TextInput::Paste("WC2H 7LU".into())),
            Call::Text(TextInput::Keystrokes("WC2H 7LU".into()))
        ]
    );
}

fn two_web_fields_tree(notes: &str) -> RawTree {
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"com.apple.mobilesafari","bounds":[0,0,360,800]}}],"nodes":[
        {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},
        {{"p":0,"w":1,"cls":"android.webkit.WebView","text":"Order","b":[0,0,360,800],"f":"vVe"}},
        {{"p":1,"w":1,"cls":"android.widget.EditText","text":"Test Pilot","desc":"Name","b":[0,100,360,160],"f":"vVeEF","a":["tap"]}},
        {{"p":1,"w":1,"cls":"android.widget.EditText","text":"{notes}","desc":"Notes","b":[0,300,360,360],"f":"vVeEF","a":["tap"]}}]}}"#
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

#[tokio::test(start_paused = true)]
async fn a_web_page_that_calls_several_fields_focused_still_gets_the_text_in_the_field_asked_for() {
    let (source, fake) = FakeSource::with(vec![two_web_fields_tree("")]);
    fake.on_text(|_| Some(vec![two_web_fields_tree("ring twice")]));
    let (d, _home) = daemon(source);
    let shown = ok(&d, "default", "snapshot", json!({})).await;
    let notes = shown["text"]
        .as_str()
        .unwrap()
        .lines()
        .find(|l| l.contains("\"Notes\""))
        .and_then(|l| l.trim().split(' ').next())
        .unwrap()
        .trim_start_matches('@')
        .to_string();
    let params =
        json!({"action": {"kind": "type", "text": "ring twice", "into": {"text": "Notes"}}});
    let r = ok(&d, "default", "act", params).await;
    assert!(
        r["summary"]
            .as_str()
            .unwrap()
            .contains(&format!("into @{notes}")),
        "{r}"
    );
    assert_eq!(r["verified"], true, "{r}");
}

fn small_web_field_tree(value: &str, zoomed: bool) -> RawTree {
    let b = if zoomed {
        "[20,100,350,200]"
    } else {
        "[60,100,160,130]"
    };
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"com.apple.mobilesafari","bounds":[0,0,360,800]}}],"nodes":[
        {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},
        {{"p":0,"w":1,"cls":"android.webkit.WebView","text":"Order","b":[0,0,360,800],"f":"vVe"}},
        {{"p":1,"w":1,"cls":"android.widget.EditText","text":"{value}","desc":"Name","b":{b},"f":"vVeEF","a":["tap"]}}]}}"#
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

fn web_radio_tree(on: bool) -> RawTree {
    let checked = if on { "C" } else { "" };
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"com.apple.mobilesafari","bounds":[0,0,360,800]}}],"nodes":[
        {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},
        {{"p":0,"w":1,"cls":"android.webkit.WebView","text":"Order","b":[0,0,360,800],"f":"vVe"}},
        {{"p":1,"w":1,"cls":"android.widget.RadioButton","text":"Medium","b":[20,100,120,130],"f":"vVec{checked}","a":["tap"]}}]}}"#
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

#[tokio::test(start_paused = true)]
async fn a_web_radio_seen_to_flip_on_a_polled_device_does_not_wait_again_for_a_first_change() {
    let (source, fake) = FakeSource::polled(vec![web_radio_tree(false)]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    fake.on_gesture(|_| Some(vec![web_radio_tree(true)]));
    let before = tokio::time::Instant::now();
    let params = json!({"action": {"kind": "tap", "target": {"text": "Medium"}}});
    let r = ok(&d, "default", "act", params).await;
    let text = r["observation"]["text"].as_str().unwrap();
    assert!(text.contains("off → on"), "{r}");
    assert!(
        before.elapsed() < Duration::from_millis(500),
        "{:?}",
        before.elapsed()
    );
}

#[tokio::test(start_paused = true)]
async fn a_settled_tap_the_device_then_loses_fails_that_call() {
    for polled in [true, false] {
        let device = if polled {
            FakeSource::polled
        } else {
            FakeSource::with
        };
        let (source, fake) = device(vec![web_radio_tree(false)]);
        fake.lose_inputs(vec![Error::Transport {
            detail: "the tap was not delivered".into(),
        }]);
        let (d, _home) = daemon(source);
        ok(&d, "default", "snapshot", json!({})).await;
        let params = json!({"action": {"kind": "tap", "target": {"text": "Medium"}}});
        let e = err(&d, "default", "act", params.clone()).await;
        assert!(e.message.contains("the tap was not delivered"), "{e:?}");
        ok(&d, "default", "act", params).await;
    }
}

/// The change comes 600 ms after the tap, which the device confirms 300 ms after it: inside the 500 ms the first
/// change is waited for only when they are counted from the confirmation.
#[tokio::test(start_paused = true)]
async fn a_polled_device_s_settle_window_starts_once_its_tap_is_confirmed() {
    let (source, fake) = FakeSource::polled(vec![tree(&["Load"])]);
    fake.take_to_land(Duration::from_millis(300));
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let shown = fake.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(600)).await;
        shown.set_trees(vec![tree(&["Load", "Loaded content"])]);
        shown.push_frame(big_frame(1));
    });
    let r = ok(&d, "default", "act", tap_point(10.0, 10.0)).await;
    assert_eq!(fake.landings(), 1);
    assert!(
        r["observation"]["text"]
            .as_str()
            .unwrap_or_default()
            .contains("Loaded content"),
        "{r}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_page_that_zooms_in_on_a_field_it_focuses_is_zoomed_back_out_after_typing() {
    let (source, fake) = FakeSource::with(vec![small_web_field_tree("", false)]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    fake.on_gesture(|g| (g.fingers.len() == 1).then(|| vec![small_web_field_tree("", true)]));
    fake.on_text(|_| Some(vec![small_web_field_tree("Test Pilot", false)]));
    let params =
        json!({"action": {"kind": "type", "text": "Test Pilot", "into": {"text": "Name"}}});
    let r = ok(&d, "default", "act", params).await;
    assert_eq!(r["verified"], true, "{r}");
    assert!(
        r["summary"]
            .as_str()
            .unwrap()
            .contains("zoomed the page back out"),
        "{r}"
    );
    let calls = fake.calls();
    let typed = calls
        .iter()
        .position(|c| matches!(c, Call::Text(_)))
        .unwrap();
    assert!(
        calls[typed..]
            .iter()
            .any(|c| matches!(c, Call::Gesture(g) if g.fingers.len() == 2)),
        "{calls:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn chrome_on_android_zooms_in_on_a_field_and_is_not_pinched_back_out() {
    let (source, fake) = FakeSource::of(
        FakeDevice::new(vec![small_web_field_tree("", false)]).with_id("android:emulator-5554"),
    );
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    fake.on_gesture(|g| (g.fingers.len() == 1).then(|| vec![small_web_field_tree("", true)]));
    fake.on_text(|_| Some(vec![small_web_field_tree("Test Pilot", true)]));
    let params =
        json!({"action": {"kind": "type", "text": "Test Pilot", "into": {"text": "Name"}}});
    let r = ok(&d, "default", "act", params).await;
    assert!(!r["summary"].as_str().unwrap().contains("zoomed"), "{r}");
    assert!(
        !fake
            .calls()
            .iter()
            .any(|c| matches!(c, Call::Gesture(g) if g.fingers.len() == 2)),
        "{:?}",
        fake.calls()
    );
}

#[tokio::test(start_paused = true)]
async fn a_page_that_does_not_zoom_is_not_pinched() {
    let (source, fake) = FakeSource::with(vec![small_web_field_tree("", false)]);
    fake.on_text(|_| Some(vec![small_web_field_tree("Test Pilot", false)]));
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let params =
        json!({"action": {"kind": "type", "text": "Test Pilot", "into": {"text": "Name"}}});
    let r = ok(&d, "default", "act", params).await;
    assert!(!r["summary"].as_str().unwrap().contains("zoomed"), "{r}");
    assert!(
        !fake
            .calls()
            .iter()
            .any(|c| matches!(c, Call::Gesture(g) if g.fingers.len() == 2))
    );
}

fn flutter_field_tree(value: &str, focused: bool) -> RawTree {
    let text = if value.is_empty() {
        r#""hint":"Name""#.to_string()
    } else {
        format!(r#""text":"{value}""#)
    };
    let (flags, actions) = if focused {
        ("vVeEF", r#"["tap","set_text"]"#)
    } else {
        ("vVeE", r#"["tap"]"#)
    };
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"dev.phonedriver.testbed.flutter","bounds":[0,0,360,800]}}],"nodes":[
        {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},
        {{"p":0,"w":1,"cls":"android.view.View","b":[0,0,360,800],"f":"vVe"}},
        {{"p":1,"w":1,"cls":"android.widget.EditText",{text},"id":"name","b":[16,126,395,174],"f":"{flags}","a":{actions}}}]}}"#
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

#[tokio::test(start_paused = true)]
async fn a_native_field_that_ignores_a_paste_gets_the_text_set() {
    let (source, fake) = FakeSource::with(vec![flutter_field_tree("", false)]);
    fake.on_gesture(|_| Some(vec![flutter_field_tree("", true)]));
    fake.on_text(|t| {
        matches!(t, TextInput::SetValue(_)).then(|| vec![flutter_field_tree("Ada", true)])
    });
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let params = json!({"action": {"kind": "type", "text": "Ada", "into": {"id": "name"}}});
    let r = ok(&d, "default", "act", params).await;
    assert_eq!(r["verified"], true, "{r}");
    assert_eq!(r["via"], "set", "{r}");
    let texts: Vec<Call> = fake
        .calls()
        .into_iter()
        .filter(|c| matches!(c, Call::Text(_)))
        .collect();
    assert_eq!(
        texts,
        [
            Call::Text(TextInput::Paste("Ada".into())),
            Call::Text(TextInput::SetValue("Ada".into()))
        ]
    );
}

fn flutter_password_tree(held: usize, focused: bool) -> RawTree {
    let text = if held == 0 {
        r#""hint":"Password""#.to_string()
    } else {
        format!(r#""text":"{}""#, "\u{2022}".repeat(held))
    };
    let (flags, actions) = if focused {
        ("vVeEPF", r#"["tap","set_text"]"#)
    } else {
        ("vVeEP", r#"["tap"]"#)
    };
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"dev.phonedriver.testbed.flutter","bounds":[0,0,360,800]}}],"nodes":[
        {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},
        {{"p":0,"w":1,"cls":"android.view.View","b":[0,0,360,800],"f":"vVe"}},
        {{"p":1,"w":1,"cls":"android.widget.EditText",{text},"id":"password","b":[16,174,395,222],"f":"{flags}","a":{actions}}}]}}"#
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

/// D278: Flutter's password field ignores the paste key as its other fields do, offers set-text once focused, and
/// then shows the text it was set to as dots (Flutter 3.50, API 37).
#[tokio::test(start_paused = true)]
async fn a_password_field_that_ignores_a_paste_gets_the_secret_set_and_never_typed() {
    let (source, fake) = FakeSource::with(vec![flutter_password_tree(0, false)]);
    fake.on_gesture(|_| Some(vec![flutter_password_tree(0, true)]));
    fake.on_text(|t| match t {
        TextInput::SetSecret(s) => Some(vec![flutter_password_tree(s.chars().count(), true)]),
        _ => None,
    });
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let params = json!({"action": {"kind": "type", "text": "hunter22", "into": {"id": "password"}, "secret": true}});
    let r = ok(&d, "default", "act", params).await;
    assert_eq!(r["verified"], true, "{r}");
    assert_eq!(r["via"], "set", "{r}");
    assert!(!r.to_string().contains("hunter22"), "{r}");
    let texts: Vec<Call> = fake
        .calls()
        .into_iter()
        .filter(|c| matches!(c, Call::Text(_)))
        .collect();
    assert_eq!(
        texts,
        [
            Call::Text(TextInput::PasteSecret("hunter22".into())),
            Call::Text(TextInput::SetSecret("hunter22".into()))
        ]
    );
}

/// D278: text appended to a Flutter field that ignored the paste is set as what the field held and the text.
#[tokio::test(start_paused = true)]
async fn an_append_that_a_field_ignores_sets_the_text_it_held_and_the_new_text() {
    let (source, fake) = FakeSource::with(vec![flutter_field_tree("Ada", true)]);
    fake.on_text(|t| match t {
        TextInput::SetValue(v) => Some(vec![flutter_field_tree(v, true)]),
        _ => None,
    });
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let params = json!({"action": {"kind": "type", "text": " Lovelace", "append": true}});
    let r = ok(&d, "default", "act", params).await;
    assert_eq!(r["verified"], true, "{r}");
    assert_eq!(r["via"], "set", "{r}");
    let texts: Vec<Call> = fake
        .calls()
        .into_iter()
        .filter(|c| matches!(c, Call::Text(_)))
        .collect();
    assert_eq!(
        texts,
        [
            Call::Text(TextInput::Paste(" Lovelace".into())),
            Call::Text(TextInput::SetValue("Ada Lovelace".into()))
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn a_paste_asked_for_by_name_is_not_retried_another_way() {
    let (source, fake) = FakeSource::with(vec![web_field_tree("")]);
    fake.on_text(|t| is_keys(t).then(|| vec![web_field_tree("WC2H 7LU")]));
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let params = json!({"action": {"kind": "type", "text": "WC2H 7LU", "into": {"text": "Postcode"}, "mode": "paste"}});
    let r = ok(&d, "default", "act", params).await;
    assert_eq!(r["verified"], false, "{r}");
    assert!(
        !fake
            .calls()
            .iter()
            .any(|c| matches!(c, Call::Text(t) if is_keys(t)))
    );
}

#[tokio::test(start_paused = true)]
async fn text_that_shows_in_a_web_field_a_moment_late_is_verified() {
    let (source, fake) = FakeSource::with(vec![web_field_tree("")]);
    fake.on_text(|t| {
        matches!(t, TextInput::Paste(_)).then(|| {
            let mut trees = vec![web_field_tree(""); 8];
            trees.push(web_field_tree("Sam"));
            trees
        })
    });
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let r = ok(&d, "default", "act", web_type("Sam")).await;
    assert_eq!(r["verified"], true, "{r}");
    assert_eq!(r["via"], "paste", "{r}");
}

#[tokio::test(start_paused = true)]
async fn typing_with_submit_into_a_field_that_closes_is_not_reported_as_unverified() {
    let (source, _fake) = FakeSource::with(vec![
        field_tree("", false),
        field_tree("", false),
        page_tree(),
    ]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let params = json!({"action": {"kind": "type", "text": "Grace Hopper", "into": {"ref": "e1"}, "submit": true}});
    let r = ok(&d, "default", "act", params).await;
    assert!(r["verified"].is_null(), "{r}");

    let (source, _fake) = FakeSource::with(vec![
        field_tree("", false),
        field_tree("", false),
        page_tree(),
    ]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let r = ok(&d, "default", "act", type_params("Grace Hopper", false)).await;
    assert_eq!(r["verified"], false, "{r}");
}

#[tokio::test(start_paused = true)]
async fn secret_text_never_reaches_the_trace_the_reply_or_the_debug_output() {
    let (source, fake) = FakeSource::with(vec![
        field_tree("", false),
        field_tree("", false),
        field_tree("hunter2", false),
    ]);
    let (d, home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let r = ok(&d, "default", "act", type_params("hunter2", true)).await;
    assert_eq!(r["verified"], true);
    assert!(!r.to_string().contains("hunter2"), "{r}");
    let shown = ok(&d, "default", "snapshot", json!({})).await;
    assert!(
        shown["text"].as_str().unwrap().contains("\"•••\""),
        "{shown}"
    );
    assert!(!shown.to_string().contains("hunter2"), "{shown}");
    assert_eq!(
        fake.calls()[1],
        Call::Text(phonedriver_core::device::TextInput::PasteSecret(
            "hunter2".into()
        ))
    );
    assert!(!format!("{:?}", fake.calls()).contains("hunter2"));
    let trace = trace_text(home.path());
    assert!(trace.contains("\"secret_len\":7"), "{trace}");
    assert!(!trace.contains("hunter2"), "{trace}");
}

#[tokio::test(start_paused = true)]
async fn a_secret_typed_into_a_plain_field_is_masked_in_a_batch_and_in_every_later_reply() {
    let (source, fake) = FakeSource::polled(vec![field_tree("", false)]);
    fake.on_text(|_| Some(vec![field_tree("hunter2", false)]));
    let home = tempfile::tempdir().unwrap();
    let d = Daemon::with_trace(
        source,
        Config {
            home: home.path().to_path_buf(),
        },
        phonedriver::daemon::trace::TraceOptions {
            full: true,
            screens: false,
        },
    );
    ok(&d, "default", "snapshot", json!({})).await;
    let typed = json!({"kind": "type", "text": "hunter2", "into": {"ref": "e1"}, "secret": true});
    let batch = ok(&d, "default", "batch", json!({"steps": [typed]})).await;
    let shown = ok(&d, "default", "snapshot", json!({})).await;
    ok(&d, "default", "release", json!({"device": "fake:1"})).await;
    let found = ok(&d, "other", "find", json!({"text": "Field"})).await;
    for reply in [&batch, &shown, &found] {
        assert!(!reply.to_string().contains("hunter2"), "{reply}");
    }
    assert!(
        shown["text"].as_str().unwrap().contains("\"•••\""),
        "{shown}"
    );
    let trace = trace_text(home.path());
    assert!(!trace.contains("hunter2"), "{trace}");
}

#[tokio::test(start_paused = true)]
async fn a_long_secret_that_the_snapshot_cuts_short_shows_no_part_of_itself() {
    let secret = format!("tok-{}", "Zq7".repeat(80));
    let (source, fake) = FakeSource::polled(vec![field_tree("", false)]);
    let shown = secret.clone();
    fake.on_text(move |_| Some(vec![field_tree(&shown, false)]));
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let typed = ok(&d, "default", "act", type_params(&secret, true)).await;
    let shown = ok(&d, "default", "snapshot", json!({})).await;
    for reply in [&typed, &shown] {
        assert!(!reply.to_string().contains("Zq7Zq7"), "{reply}");
    }
    assert!(
        shown["text"].as_str().unwrap().contains("\"•••…(+"),
        "{shown}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_secret_the_field_reformats_is_masked_in_that_reply_and_on_later_screens() {
    let (source, fake) = FakeSource::polled(vec![field_tree("", false)]);
    fake.on_text(|_| Some(vec![field_tree("4000 1234 1234 1234", false)]));
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let typed = ok(&d, "default", "act", type_params("4000123412341234", true)).await;
    let shown = ok(&d, "default", "snapshot", json!({})).await;
    fake.set_tree(tree(&["Paid with 4000-1234-1234-1234"]));
    let receipt = ok(&d, "default", "snapshot", json!({})).await;
    for reply in [&typed, &shown, &receipt] {
        assert!(!reply.to_string().contains("1234 1234"), "{reply}");
        assert!(!reply.to_string().contains("1234-1234"), "{reply}");
    }
    assert!(
        shown["text"].as_str().unwrap().contains("\"•••\""),
        "{shown}"
    );
    assert!(
        receipt["text"]
            .as_str()
            .unwrap()
            .contains("\"Paid with •••\""),
        "{receipt}"
    );

    let (source, fake) = FakeSource::polled(vec![field_tree("", false)]);
    fake.on_text(|_| Some(vec![field_tree("+1 (KQX) WZ7-PL4", false)]));
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let typed = ok(&d, "default", "act", type_params("kqxwz7pl4", true)).await;
    let shown = ok(&d, "default", "snapshot", json!({})).await;
    for reply in [&typed, &shown] {
        assert!(!reply.to_string().contains("WZ7"), "{reply}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_secret_with_quotes_and_backslashes_is_masked_where_a_reply_escapes_it() {
    let secret = r#"pa"ss\word-9"#;
    let (source, fake) = FakeSource::polled(vec![field_tree("", false)]);
    fake.on_text(|_| Some(vec![field_tree(r#"pa\"ss\\word-9"#, false)]));
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    ok(&d, "default", "act", type_params(secret, true)).await;
    let shown = ok(&d, "default", "snapshot", json!({})).await;
    assert!(!shown.to_string().contains("word-9"), "{shown}");
    assert!(
        shown["text"]
            .as_str()
            .unwrap()
            .contains("\"Field\" \"•••\""),
        "{shown}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_replayed_secret_is_typed_only_into_a_password_or_one_time_code_field() {
    let replayed = |text: &str| {
        let mut p = type_params(text, true);
        p["secret_field_only"] = json!(true);
        p
    };
    let (source, fake) = FakeSource::with(vec![field_tree("", false)]);
    let (d, home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let e = err(&d, "default", "act", replayed("hunter2-r")).await;
    assert!(
        e.message
            .contains("only into a password or one-time code field"),
        "{e:?}"
    );
    assert!(!e.to_json().to_string().contains("hunter2-r"));
    assert!(
        !fake
            .calls()
            .iter()
            .any(|c| matches!(c, Call::Text(_) | Call::Gesture(_))),
        "{:?}",
        fake.calls()
    );
    assert!(!trace_text(home.path()).contains("hunter2-r"));

    let (source, fake) = FakeSource::with(vec![
        field_tree("", true),
        field_tree("", true),
        field_tree("•••••••••", true),
    ]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let r = ok(&d, "default", "act", replayed("hunter2-r")).await;
    assert_eq!(r["verified"], true, "{r}");
    assert!(fake.calls().iter().any(|c| matches!(
        c,
        Call::Text(phonedriver_core::device::TextInput::PasteSecret(_))
    )));
}

#[tokio::test(start_paused = true)]
async fn mask_answers_the_text_with_every_remembered_secret_masked() {
    let (source, _fake) = FakeSource::with(vec![tree(&["One"])]);
    let (d, home) = daemon(source);
    ok(
        &d,
        "default",
        "shell",
        json!({"command": "hunter2-mask", "secret": true, "settle": false}),
    )
    .await;
    let r = ok(
        &d,
        "default",
        "mask",
        json!({"text": "+ \"hunter2-mask\" at 1,1"}),
    )
    .await;
    assert_eq!(r["text"], "+ \"•••\" at 1,1");
    assert!(!trace_text(home.path()).contains("hunter2-mask"));
}

#[cfg(unix)]
#[tokio::test(start_paused = true)]
async fn a_screenshot_the_daemon_keeps_can_be_read_only_by_its_owner() {
    use std::os::unix::fs::PermissionsExt;
    let (source, _fake) =
        FakeSource::of(FakeDevice::new(vec![tree(&["One"])]).with_screenshot(fake_png()));
    let (d, _home) = daemon(source);
    let r = ok(&d, "default", "screenshot", json!({})).await;
    let path = std::path::PathBuf::from(r["path"].as_str().unwrap());
    let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&path), 0o600, "{}", path.display());
    assert_eq!(mode(path.parent().unwrap()), 0o700);
    assert_eq!(mode(path.parent().unwrap().parent().unwrap()), 0o700);
}

fn article() -> WebPage {
    let body: String = (1..=200)
        .map(|n| format!("Paragraph {n} of the article, which is one line of text.\n\n"))
        .collect();
    WebPage {
        title: "Grace Hopper - Wikipedia".into(),
        url: "https://en.wikipedia.org/wiki/Grace_Hopper".into(),
        text: format!(
            "Grace Hopper\n\n  Born  \nGrace Brewster Murray\nDecember 9, 1906\nNew York City\n\n{body}"
        ),
    }
}

#[tokio::test(start_paused = true)]
async fn a_web_page_is_read_whole_without_blank_lines_and_cut_at_a_line_end() {
    let (source, fake) = FakeSource::with(vec![tree(&["One"])]);
    let (d, _home) = daemon(source);
    let e = err(&d, "default", "page", json!({})).await;
    assert_eq!(e.code, -32025, "{e:?}");
    fake.show_page(article());
    let r = ok(&d, "default", "page", json!({})).await;
    assert_eq!(r["title"], "Grace Hopper - Wikipedia");
    assert_eq!(r["lines"], 205);
    let text = r["text"].as_str().unwrap();
    assert!(
        text.starts_with("Grace Hopper\nBorn\nGrace Brewster Murray\n"),
        "{text}"
    );
    let chars = text.lines().map(|l| l.chars().count()).sum::<usize>();
    assert!(chars <= 8000 && chars > 7900, "{chars}");
    assert!(text.ends_with("one line of text."), "{text}");
    let shown = text.lines().count() as u64;
    assert_eq!(r["omitted_lines"], 205 - shown);
    let all = ok(&d, "default", "page", json!({"all": true})).await;
    assert_eq!(all["text"].as_str().unwrap().lines().count(), 205);
    assert_eq!(all["omitted_lines"], 0);
}

#[tokio::test(start_paused = true)]
async fn a_page_that_is_one_long_line_is_cut_by_characters_not_bytes() {
    let (source, fake) = FakeSource::with(vec![tree(&["One"])]);
    fake.show_page(WebPage {
        title: "長い".into(),
        url: "https://example.com/".into(),
        text: "é".repeat(9000),
    });
    let (d, _home) = daemon(source);
    let r = ok(&d, "default", "page", json!({})).await;
    assert_eq!(r["text"].as_str().unwrap().chars().count(), 8001);
    assert_eq!(r["omitted_lines"], 0);
    assert_eq!(r["omitted_chars"], 1000);
}

#[tokio::test(start_paused = true)]
async fn a_word_keeps_the_lines_of_a_page_that_have_it_and_the_two_after_each() {
    let (source, fake) = FakeSource::with(vec![tree(&["One"])]);
    fake.show_page(article());
    let (d, _home) = daemon(source);
    let r = ok(
        &d,
        "default",
        "page",
        json!({"grep": "BORN|paragraph 200 "}),
    )
    .await;
    assert_eq!(
        r["text"],
        "Born\nGrace Brewster Murray\nDecember 9, 1906\nParagraph 200 of the article, which is one line of text."
    );
    let none = ok(&d, "default", "page", json!({"grep": "zebra"})).await;
    assert_eq!(none["text"], "");
}

fn two_fields(password_focused: bool) -> RawTree {
    let (note, password) = if password_focused {
        ("vVeE", "vVeEPF")
    } else {
        ("vVeEF", "vVeEP")
    };
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}}],"nodes":[
        {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},
        {{"p":0,"w":1,"cls":"android.widget.EditText","text":"","desc":"Note","b":[0,100,360,160],"f":"{note}","a":["tap","set_text"]}},
        {{"p":0,"w":1,"cls":"android.widget.EditText","text":"","desc":"Password","b":[0,200,360,260],"f":"{password}","a":["tap","set_text"]}}]}}"#
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

#[tokio::test(start_paused = true)]
async fn after_a_failed_action_the_focused_field_is_read_again_before_plain_text_goes_in() {
    let (source, fake) = FakeSource::polled(vec![two_fields(false)]);
    fake.on_gesture(|_| Some(vec![two_fields(true)]));
    fake.fail_text(vec![Error::Transport {
        detail: "the agent could not run text".into(),
    }]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    err(
        &d,
        "default",
        "act",
        json!({"action": {"kind": "type", "text": "hunter2", "into": {"ref": "e2"}, "secret": true}}),
    )
    .await;
    let e = err(
        &d,
        "default",
        "act",
        json!({"action": {"kind": "type", "text": "shopping list"}}),
    )
    .await;
    assert_eq!(e.code, -32020, "{e:?}");
    assert!(
        !fake.calls().iter().any(|c| matches!(c, Call::Text(_))),
        "{:?}",
        fake.calls()
    );
}

#[tokio::test(start_paused = true)]
async fn type_into_a_field_with_text_replaces_it_and_append_keeps_it() {
    use phonedriver_core::device::TextInput;
    let (source, fake) = FakeSource::with(vec![
        field_tree("10", false),
        field_tree("10", false),
        field_tree("07", false),
    ]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let r = ok(&d, "default", "act", type_params("07", false)).await;
    assert_eq!(r["verified"], true, "{r}");
    let calls = fake.calls();
    assert_eq!(calls[1], Call::Text(TextInput::SetValue(String::new())));
    assert_eq!(calls[2], Call::Text(TextInput::Paste("07".into())));

    let (source, fake) = FakeSource::with(vec![
        field_tree("ab", false),
        field_tree("ab", false),
        field_tree("ab", false),
        field_tree("abcd", false),
    ]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let mut p = type_params("cd", false);
    p["action"]["append"] = json!(true);
    let r = ok(&d, "default", "act", p).await;
    assert_eq!(r["verified"], true, "{r}");
    assert_eq!(fake.calls()[1], Call::Text(TextInput::Paste("cd".into())));
}

#[tokio::test(start_paused = true)]
async fn an_append_into_a_field_taps_at_the_end_of_its_text_so_the_caret_is_there() {
    let (source, fake) = FakeSource::with(vec![
        field_tree("ab", false),
        field_tree("ab", false),
        field_tree("abcd", false),
    ]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let mut p = type_params("cd", false);
    p["action"]["append"] = json!(true);
    ok(&d, "default", "act", p).await;
    let Some(Call::Gesture(g)) = fake.calls().into_iter().next() else {
        panic!("{:?}", fake.calls());
    };
    let at = g.fingers[0][0].at;
    assert!(at.x > 300.0, "{at:?}");
}

fn named_fields(fields: &[(&str, &str, &str)]) -> RawTree {
    let nodes: String = fields
        .iter()
        .enumerate()
        .map(|(i, (id, hint, text))| {
            let y = 100 + 60 * i;
            format!(
                r#",{{"p":0,"w":1,"id":"{id}","cls":"android.widget.EditText","text":"{text}","hint":"{hint}","b":[0,{y},360,{}],"f":"vVeEF","a":["tap","set_text"]}}"#,
                y + 50
            )
        })
        .collect();
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}}],"nodes":[
        {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}}{nodes}]}}"#
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

/// D349: a Flutter text field loses its hint once it holds text, so its line has the id and the text and no name.
#[tokio::test(start_paused = true)]
async fn a_field_that_showed_its_hint_while_empty_is_still_named_by_it_once_it_holds_text() {
    let (source, fake) = FakeSource::with(vec![
        named_fields(&[("name", "Name", ""), ("email", "Email", "")]),
        named_fields(&[("name", "", "Ada"), ("email", "", "")]),
        named_fields(&[("name", "", "Ada"), ("email", "", "")]),
    ]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    ok(
        &d,
        "default",
        "act",
        json!({"action": {"kind": "tap", "target": {"text": "Name"}}}),
    )
    .await;
    let called = fake.calls().len();
    assert!(called > 0, "{:?}", fake.calls());
    let set = ok(
        &d,
        "default",
        "act",
        json!({"action": {"kind": "set", "fields": [{"field": {"text": "Name"}, "value": "Ada"}]}}),
    )
    .await;
    assert_eq!(
        set["fields"][0]["field"], "\"Name\" (hint it showed when empty)",
        "{set}"
    );
}

#[tokio::test(start_paused = true)]
async fn two_fields_that_showed_the_same_hint_are_not_guessed_between() {
    let (source, _fake) = FakeSource::with(vec![
        named_fields(&[("home", "Address", ""), ("work", "Address", "")]),
        named_fields(&[("home", "", "1 Main"), ("work", "", "2 Side")]),
        named_fields(&[("home", "", "1 Main"), ("work", "", "2 Side")]),
    ]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let e = err(
        &d,
        "default",
        "act",
        json!({"action": {"kind": "tap", "target": {"text": "Address"}}}),
    )
    .await;
    assert_eq!(e.code, -32008, "{e:?}");
    assert!(e.message.contains("2 elements match"), "{e:?}");
}

#[tokio::test(start_paused = true)]
async fn a_field_never_seen_empty_is_offered_by_its_id_when_its_name_is_asked_for() {
    let (source, _fake) = FakeSource::with(vec![
        named_fields(&[("name", "", "Ada")]),
        named_fields(&[("name", "", "Ada")]),
    ]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let e = err(
        &d,
        "default",
        "act",
        json!({"action": {"kind": "tap", "target": {"text": "Name"}}}),
    )
    .await;
    assert_eq!(e.code, -32007, "{e:?}");
    let similar = e.data["similar"].to_string();
    assert!(similar.contains("#name"), "{similar}");
}

/// Settings' search field on the test iPhone (13 Pro Max, iOS 27.0.1) draws a Dictate button 17 points wide at its
/// right edge. The tap that puts the caret at the end before the old text is deleted landed on it, dictation started,
/// and the paste after it did not land; a tap 4 points left of the drawn button started it too.
#[tokio::test(start_paused = true)]
async fn the_tap_that_puts_the_caret_at_the_end_misses_a_button_inside_the_field() {
    let tree = |value: &str| {
        let json = format!(
            r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}}],"nodes":[
            {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},
            {{"p":0,"w":1,"cls":"android.widget.EditText","text":"{value}","desc":"Field","b":[0,100,360,160],"f":"vVeEF","a":["tap","set_text"]}},
            {{"p":0,"w":1,"cls":"android.widget.Button","desc":"Dictate","b":[315,115,333,145],"f":"vVe","a":["tap"]}}]}}"#
        );
        RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
    };
    let (source, fake) = FakeSource::of(
        FakeDevice::new(vec![tree("ab"), tree("ab"), tree("cd")]).lacking(Capabilities::TEXT_SET),
    );
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    ok(&d, "default", "act", type_params("cd", false)).await;
    let Some(Call::Gesture(g)) = fake.calls().into_iter().next() else {
        panic!("{:?}", fake.calls());
    };
    let at = g.fingers[0][0].at;
    assert!(at.x < 324.0 - 22.0 && at.x > 200.0, "{at:?}");
}

/// An iOS Simulator cannot set a field's value, so `clear` was refused with a hint about `--mode`; `type "" --into`
/// emptied the same field.
#[tokio::test(start_paused = true)]
async fn clear_on_a_device_that_cannot_set_values_empties_the_field_by_replacing_it() {
    let (source, fake) = FakeSource::of(
        FakeDevice::new(vec![
            field_tree("ab", false),
            field_tree("ab", false),
            field_tree("", false),
        ])
        .lacking(Capabilities::TEXT_SET),
    );
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let r = ok(
        &d,
        "default",
        "act",
        json!({"action": {"kind": "clear", "target": {"ref": "e1"}}}),
    )
    .await;
    assert!(r["summary"].as_str().unwrap().starts_with("cleared"), "{r}");
    assert!(
        fake.calls()
            .iter()
            .any(|c| matches!(c, Call::Text(TextInput::Keystrokes(_)))),
        "{:?}",
        fake.calls()
    );
}

#[tokio::test(start_paused = true)]
async fn typed_text_settles_in_under_a_tap_s_first_change_wait() {
    let (source, _) = FakeSource::with(vec![
        field_tree("", false),
        field_tree("", false),
        field_tree("hi", false),
    ]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let r = ok(&d, "default", "act", type_params("hi", false)).await;
    assert!(r["settle_ms"].as_u64().unwrap() <= 200, "{r}");
}

#[tokio::test(start_paused = true)]
async fn type_into_a_group_that_holds_a_text_field_types_into_that_field() {
    let grouped = |value: &str| {
        let json = format!(
            r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}}],"nodes":[
            {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},
            {{"p":0,"w":1,"cls":"android.view.ViewGroup","desc":"Search","b":[0,100,360,160],"f":"vVe","a":["tap"]}},
            {{"p":1,"w":1,"cls":"android.widget.EditText","text":"{value}","b":[10,110,350,150],"f":"vVeEF","a":["tap","set_text"]}}]}}"#
        );
        RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
    };
    let (source, fake) = FakeSource::with(vec![grouped(""), grouped(""), grouped("cats")]);
    let (d, _home) = daemon(source);
    let r = ok(&d, "default", "snapshot", json!({})).await;
    let text = r["text"].as_str().unwrap();
    assert!(text.contains("textbox"), "{text}");
    let r = ok(
        &d,
        "default",
        "act",
        json!({"action": {"kind": "type", "text": "cats", "into": {"text": "Search"}}}),
    )
    .await;
    assert_eq!(r["verified"], true, "{r}");
    assert!(
        matches!(&fake.calls()[0], Call::Gesture(g) if (g.fingers[0][0].at.y - 130.0).abs() < 1.0),
        "{:?}",
        fake.calls()
    );
}

#[tokio::test(start_paused = true)]
async fn a_field_that_kept_its_old_text_is_reported_with_what_it_shows_and_a_hint_for_that_cause() {
    let (source, _) = FakeSource::with(vec![
        field_tree("10", false),
        field_tree("10", false),
        field_tree("10", false),
    ]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let r = ok(&d, "default", "act", type_params("07", false)).await;
    assert_eq!(r["verified"], false, "{r}");
    assert_eq!(r["unverified"]["shows"], "@e1 shows \"10\"", "{r}");
    assert!(r["unverified"]["hint"].is_string(), "{r}");
}

#[tokio::test(start_paused = true)]
async fn typing_a_secret_into_a_password_field_is_verified_by_length() {
    let (source, fake) = FakeSource::with(vec![
        field_tree("", true),
        field_tree("", true),
        field_tree("•••••••", true),
    ]);
    let (d, home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let r = ok(&d, "default", "act", type_params("hunter2", true)).await;
    assert_eq!(r["verified"], true, "{r}");
    assert_eq!(r["changed"], true, "{r}");
    assert_eq!(r["observation"]["text"], "", "{r}");
    assert_eq!(
        fake.calls()[1],
        Call::Text(phonedriver_core::device::TextInput::PasteSecret(
            "hunter2".into()
        ))
    );
    assert!(!r.to_string().contains("hunter2"), "{r}");
    assert!(!trace_text(home.path()).contains("hunter2"));
}

#[tokio::test(start_paused = true)]
async fn plain_text_is_refused_in_a_password_field_and_nothing_is_typed() {
    let (source, fake) = FakeSource::with(vec![field_tree("", true)]);
    let (d, home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let e = err(&d, "default", "act", type_params("hunter2", false)).await;
    assert_eq!(e.code, -32020, "{e:?}");
    assert_eq!(e.data["code_name"], "secret_field");
    assert!(e.message.contains("password"), "{}", e.message);
    assert!(
        e.data["hint"].as_str().unwrap().contains("--secret"),
        "{e:?}"
    );
    assert!(!e.to_json().to_string().contains("hunter2"));
    assert!(!trace_text(home.path()).contains("hunter2"));
    assert!(
        !fake
            .calls()
            .iter()
            .any(|c| matches!(c, Call::Text(_) | Call::Gesture(_))),
        "{:?}",
        fake.calls()
    );
}

#[tokio::test(start_paused = true)]
async fn plain_text_is_refused_in_the_focused_password_field_and_clearing_it_is_not() {
    let (source, fake) = FakeSource::with(vec![field_tree("", true)]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let e = err(
        &d,
        "default",
        "act",
        json!({"action": {"kind": "type", "text": "hunter2"}}),
    )
    .await;
    assert_eq!(e.code, -32020, "{e:?}");
    ok(
        &d,
        "default",
        "act",
        json!({"action": {"kind": "type", "text": "", "into": {"ref": "e1"}}, "settle": false}),
    )
    .await;
    assert!(
        fake.calls()
            .iter()
            .all(|c| !matches!(c, Call::Text(phonedriver_core::device::TextInput::Paste(_)))),
        "{:?}",
        fake.calls()
    );
}

#[tokio::test(start_paused = true)]
async fn clearing_a_field_whose_state_description_says_empty_is_verified_and_shows_no_text() {
    let json = r#"{"windows":[{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}],"nodes":[
        {"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"},
        {"p":0,"w":1,"cls":"android.widget.EditText","text":"","sd":"Empty","b":[0,100,360,160],"f":"vVeEF","a":["tap","set_text"]}]}"#;
    let tree = RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap();
    let (source, _) = FakeSource::with(vec![tree.clone(), tree]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let r = ok(
        &d,
        "default",
        "act",
        json!({"action": {"kind": "type", "text": "", "into": {"ref": "e1"}}}),
    )
    .await;
    assert_eq!(r["verified"], true, "{r}");
    let snapshot = ok(&d, "default", "snapshot", json!({})).await;
    assert!(
        snapshot["text"]
            .as_str()
            .unwrap()
            .contains("@e1 textbox focused"),
        "{snapshot}"
    );
}

fn coded_field(label: Option<&str>, hint: Option<&str>, id: Option<&str>) -> RawTree {
    let node = json!({
        "p": 0, "w": 1, "cls": "android.widget.EditText", "text": "", "desc": label, "hint": hint, "id": id,
        "b": [0, 100, 360, 160], "f": "vVeEF", "a": ["tap", "set_text"],
    });
    let json = json!({
        "windows": [{"id": 1, "type": "application", "package": "com.example", "bounds": [0, 0, 360, 800]}],
        "nodes": [
            {"p": -1, "w": 1, "cls": "android.widget.FrameLayout", "b": [0, 0, 360, 800], "f": "vVe"},
            node,
        ],
    });
    RawTree::from_android_json(&json.to_string(), Scale { density: 1.0 }).unwrap()
}

type FieldNames = (
    Option<&'static str>,
    Option<&'static str>,
    Option<&'static str>,
);

const CODE_FIELDS: &[FieldNames] = &[
    (Some("Verification code"), None, None),
    (None, Some("Enter OTP"), None),
    (None, None, Some("com.shop:id/otp_input")),
    (None, None, Some("com.shop:id/verification_code")),
    (Some("One-time password"), None, None),
    (Some("SMS code"), None, None),
    (None, Some("2FA code"), None),
    (None, Some("Code"), None),
    (Some("Código de verificación"), None, None),
    (Some("Code de vérification"), None, None),
    (None, Some("Bestätigungscode"), None),
    (None, Some("Codice di verifica"), None),
    (Some("验证码"), None, None),
    (None, Some("请输入验证码"), None),
    (Some("認証コード"), None, None),
    (None, Some("인증번호 6자리"), None),
    (Some("ओटीपी"), None, None),
];

const PLAIN_FIELDS: &[FieldNames] = &[
    (Some("Promo code"), None, None),
    (None, Some("Zip code"), None),
    (None, Some("Postal code"), None),
    (Some("Coupon code"), None, None),
    (Some("Country code"), None, None),
    (None, Some("Discount code"), None),
    (None, Some("Referral code"), None),
    (None, Some("Invite code"), None),
    (Some("Barcode"), None, None),
    (Some("Search"), None, None),
    (None, Some("Your name"), None),
    (None, None, Some("com.shop:id/promo_code")),
    (Some("优惠码"), None, None),
    (Some("Pin location"), None, None),
    (None, Some("Search pins"), None),
    (Some("Spinner"), None, None),
];

const CARD_CODE_FIELDS: &[FieldNames] = &[
    (Some("CVV"), None, None),
    (None, Some("CVC"), None),
    (Some("Security code"), None, None),
    (None, Some("Card security code"), None),
    (Some("PIN"), None, None),
    (None, Some("Enter your PIN"), None),
    (None, None, Some("com.bank:id/cvv_input")),
    (None, None, Some("com.bank:id/pin_entry")),
    (Some("Código de seguridad"), None, None),
    (Some("Sicherheitscode"), None, None),
    (Some("セキュリティコード"), None, None),
    (Some("ｾｷｭﾘﾃｨｺｰﾄﾞ"), None, None),
    (Some("セキュリティ\u{200B}コード"), None, None),
];

#[tokio::test(start_paused = true)]
async fn plain_text_is_refused_in_a_pin_or_card_security_code_field() {
    for (label, hint, id) in CARD_CODE_FIELDS {
        let (source, fake) = FakeSource::with(vec![
            coded_field(*label, *hint, *id),
            coded_field(*label, *hint, *id),
        ]);
        let (d, _home) = daemon(source);
        ok(&d, "default", "snapshot", json!({})).await;
        let e = err(&d, "default", "act", type_params("4931", false)).await;
        assert_eq!(e.code, -32020, "{label:?} {hint:?} {id:?}: {e:?}");
        assert!(
            e.message.contains("PIN or card security code"),
            "{}",
            e.message
        );
        assert!(!e.to_json().to_string().contains("4931"));
        assert!(fake.calls().is_empty(), "{:?}", fake.calls());
    }
}

#[tokio::test(start_paused = true)]
async fn plain_text_is_refused_in_a_one_time_code_field_but_a_secret_goes_in() {
    for (label, hint, id) in CODE_FIELDS {
        let (source, fake) = FakeSource::with(vec![
            coded_field(*label, *hint, *id),
            coded_field(*label, *hint, *id),
        ]);
        let (d, _home) = daemon(source);
        ok(&d, "default", "snapshot", json!({})).await;
        let e = err(&d, "default", "act", type_params("493021", false)).await;
        assert_eq!(e.code, -32020, "{label:?} {hint:?} {id:?}: {e:?}");
        assert!(e.message.contains("one-time code"), "{}", e.message);
        assert!(!e.to_json().to_string().contains("493021"));
        assert!(fake.calls().is_empty(), "{:?}", fake.calls());
        ok(&d, "default", "act", type_params("493021", true)).await;
        assert!(
            fake.calls().iter().any(|c| matches!(
                c,
                Call::Text(phonedriver_core::device::TextInput::PasteSecret(_))
            )),
            "{:?}",
            fake.calls()
        );
    }
}

#[tokio::test(start_paused = true)]
async fn plain_text_still_goes_into_fields_that_only_mention_a_code() {
    for (label, hint, id) in PLAIN_FIELDS {
        let (source, fake) = FakeSource::with(vec![
            coded_field(*label, *hint, *id),
            coded_field(*label, *hint, *id),
        ]);
        let (d, _home) = daemon(source);
        ok(&d, "default", "snapshot", json!({})).await;
        ok(&d, "default", "act", type_params("SAVE10", false)).await;
        assert!(
            fake.calls()
                .iter()
                .any(|c| matches!(c, Call::Text(phonedriver_core::device::TextInput::Paste(_)))),
            "{label:?} {hint:?} {id:?}: {:?}",
            fake.calls()
        );
    }
}

#[tokio::test(start_paused = true)]
async fn a_batch_refuses_plain_text_for_a_password_field_and_says_what_to_do() {
    let (source, fake) = FakeSource::with(vec![field_tree("", true)]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let r = ok(
        &d,
        "default",
        "batch",
        json!({"steps": [{"kind": "type", "text": "hunter2", "into": {"ref": "e1"}}]}),
    )
    .await;
    assert_eq!(r["failed"]["error"]["code"], -32020, "{r}");
    assert!(
        r["failed"]["error"]["data"]["hint"]
            .as_str()
            .unwrap()
            .contains("--secret"),
        "{r}"
    );
    assert!(!r.to_string().contains("hunter2"), "{r}");
    assert!(fake.calls().is_empty(), "{:?}", fake.calls());
}

#[tokio::test(start_paused = true)]
async fn a_malformed_type_action_does_not_echo_the_text_in_its_error() {
    let (source, _) = FakeSource::with(vec![field_tree("", false)]);
    let (d, _home) = daemon(source);
    let e = err(
        &d,
        "default",
        "act",
        json!({"action": {"kind": "type", "text": "hunter2", "mode": "hunter2"}}),
    )
    .await;
    assert_eq!(e.code, -32602);
    assert!(!e.to_json().to_string().contains("hunter2"));
}

#[tokio::test(start_paused = true)]
async fn a_malformed_action_names_the_missing_field_and_never_the_value() {
    let (source, _) = FakeSource::with(vec![tree(&["One"])]);
    let (d, _home) = daemon(source);
    let e = err(&d, "default", "act", json!({"action": {"kind": "open"}})).await;
    assert_eq!(e.code, -32602);
    assert!(e.message.contains("missing field `url`"), "{}", e.message);
    let e = err(
        &d,
        "default",
        "act",
        json!({"action": {"kind": "type", "text": "hunter2", "secret": "hunter2"}}),
    )
    .await;
    assert!(e.message.contains("expected a boolean"), "{}", e.message);
    assert!(!e.to_json().to_string().contains("hunter2"));
}

#[tokio::test(start_paused = true)]
async fn an_action_the_daemon_does_not_know_says_the_daemon_is_older() {
    let (source, _) = FakeSource::with(vec![tree(&["One"])]);
    let (d, _home) = daemon(source);
    let e = err(
        &d,
        "default",
        "act",
        json!({"action": {"kind": "teleport", "direction": "down"}}),
    )
    .await;
    assert_eq!(e.code, -32602);
    assert!(
        e.message.contains("does not know the action `teleport`") && e.message.contains("older"),
        "{}",
        e.message
    );
}

#[tokio::test(start_paused = true)]
async fn a_snapshot_of_a_screen_that_has_been_quiet_returns_at_once_and_one_right_after_activity_waits()
 {
    let (source, fake) = FakeSource::with(vec![tree(&["One"])]);
    let (d, _home) = daemon(source);
    let first = ok(&d, "default", "snapshot", json!({})).await;
    let ms = first["settle_ms"].as_u64().unwrap();
    assert!(
        (200..=260).contains(&ms),
        "right after connect the quiet period is still running: {ms}"
    );
    tokio::time::sleep(Duration::from_secs(1)).await;
    let second = ok(&d, "default", "snapshot", json!({})).await;
    assert_eq!(second["settle_ms"], 0, "{second}");
    assert_eq!(second["settled"], true);
    fake.push_frame(big_frame(1));
    tokio::time::sleep(Duration::from_millis(100)).await;
    let third = ok(&d, "default", "snapshot", json!({})).await;
    let ms = third["settle_ms"].as_u64().unwrap();
    assert!(
        (140..=260).contains(&ms),
        "100 ms into a burst, about 150 ms of quiet remain: {ms}"
    );
}

#[tokio::test(start_paused = true)]
async fn act_without_settle_returns_when_the_input_is_delivered_and_reads_no_tree() {
    let (source, fake) = FakeSource::with(vec![tree(&["One"]), tree(&["Two"])]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let mut params = tap_point(10.0, 10.0);
    params["settle"] = json!(false);
    let started = tokio::time::Instant::now();
    let r = ok(&d, "default", "act", params).await;
    assert_eq!(started.elapsed(), Duration::ZERO, "no settle wait");
    assert_eq!(r["ok"], true);
    assert_eq!(r["settled"], false);
    assert_eq!(r["observation"]["text"], "");
    assert_eq!(fake.calls().len(), 1);
    let next = ok(&d, "default", "snapshot", json!({"no_settle": true})).await;
    assert!(
        next["text"].as_str().unwrap().contains("Two"),
        "the second scripted tree is still unread: {next}"
    );
}

#[tokio::test(start_paused = true)]
async fn type_without_into_finds_the_focused_field_in_the_last_observation_instead_of_reading_a_tree()
 {
    let (source, fake) = FakeSource::with(vec![field_tree("", true), tree(&["Two"])]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let r = ok(
        &d,
        "default",
        "act",
        json!({"action": {"kind": "type", "text": "hunter2", "secret": true}, "settle": false}),
    )
    .await;
    assert_eq!(r["ok"], true);
    assert_eq!(
        fake.calls()[0],
        Call::Text(phonedriver_core::device::TextInput::PasteSecret(
            "hunter2".into()
        )),
        "the last observation showed a focused password field"
    );
    let next = ok(&d, "default", "snapshot", json!({"no_settle": true})).await;
    assert!(
        next["text"].as_str().unwrap().contains("Two"),
        "second tree unread: {next}"
    );
}

#[tokio::test(start_paused = true)]
async fn type_without_into_when_nothing_has_focus_types_nothing_and_names_the_fields() {
    let unfocused = || {
        let json = r#"{"windows":[{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}],"nodes":[
        {"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"},
        {"p":0,"w":1,"cls":"android.widget.EditText","desc":"Search","b":[0,100,360,160],"f":"vVeE","a":["tap","set_text"]}]}"#;
        RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap()
    };
    let (source, fake) = FakeSource::with(vec![unfocused(), unfocused()]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let e = err(
        &d,
        "default",
        "act",
        json!({"action": {"kind": "type", "text": "Grace Hopper"}}),
    )
    .await;
    assert_eq!(e.code, -32023, "{e:?}");
    assert_eq!(e.data["code_name"], "not_focused");
    assert!(e.message.contains("nothing was typed"), "{}", e.message);
    let hint = e.data["hint"].as_str().unwrap_or_default();
    assert!(hint.contains("--into"), "{e:?}");
    assert!(hint.contains("textbox \"Search\""), "{e:?}");
    assert!(
        !fake.calls().iter().any(|c| matches!(c, Call::Text(_))),
        "{:?}",
        fake.calls()
    );
}

#[tokio::test(start_paused = true)]
async fn wait_settled_right_after_an_unobserved_action_waits_for_its_first_change() {
    let (source, fake) = FakeSource::with(vec![tree(&["One"])]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    let mut params = tap_point(10.0, 10.0);
    params["settle"] = json!(false);
    ok(&d, "default", "act", params).await;
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(300)).await;
        fake.push_frame(big_frame(1));
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    let r = ok(
        &d,
        "default",
        "wait",
        json!({"condition": {"settled": true}}),
    )
    .await;
    let ms = r["settle_ms"].as_u64().unwrap();
    assert!(
        (500..=600).contains(&ms),
        "the first change arrived 300 ms after the action and quiet takes 250 ms more: {ms}"
    );
}

/// Seen on the iOS 26.5 Simulator: `wait About` answered `"About" appeared after 1 tree read · still animating after
/// 123ms, read as it is now`. A wait returns when its text shows and has no settle to report.
#[tokio::test(start_paused = true)]
async fn a_wait_that_finds_its_text_reports_no_settle() {
    let (source, fake) = FakeSource::with(vec![tree(&["Zero"])]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(150)).await;
        fake.set_tree(tree(&["One"]));
        fake.push_frame(big_frame(1));
    });
    let r = ok(
        &d,
        "default",
        "wait",
        json!({"condition": {"appears": {"text": "One", "role": null}}}),
    )
    .await;
    assert_eq!(r["summary"], "\"One\" appeared after 2 tree reads", "{r}");
    assert_eq!(r["settle_ms"], 0, "{r}");
}

#[tokio::test(start_paused = true)]
async fn an_unobserved_action_is_forgotten_after_the_first_change_window() {
    let (source, _) = FakeSource::with(vec![tree(&["One"])]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let mut params = tap_point(10.0, 10.0);
    params["settle"] = json!(false);
    ok(&d, "default", "act", params).await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    let r = ok(
        &d,
        "default",
        "wait",
        json!({"condition": {"settled": true}}),
    )
    .await;
    assert_eq!(r["settle_ms"], 0, "{r}");
}

#[tokio::test(start_paused = true)]
async fn expect_change_ms_widens_the_first_change_window_of_an_action_and_of_a_wait() {
    let (source, fake) = FakeSource::with(vec![tree(&["One"])]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let pusher = fake.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(700)).await;
        pusher.push_frame(big_frame(1));
    });
    let mut params = tap_point(10.0, 10.0);
    params["expect_change_ms"] = json!(1500);
    let r = ok(&d, "default", "act", params).await;
    assert_eq!(r["changed"], true, "{r}");
    let ms = r["settle_ms"].as_u64().unwrap();
    assert!((940..=1000).contains(&ms), "{ms}");

    let mut params = tap_point(10.0, 10.0);
    params["settle"] = json!(false);
    ok(&d, "default", "act", params).await;
    let late = fake.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(700)).await;
        late.push_frame(big_frame(2));
    });
    let r = ok(
        &d,
        "default",
        "wait",
        json!({"condition": {"settled": true}, "expect_change_ms": 1500}),
    )
    .await;
    let ms = r["settle_ms"].as_u64().unwrap();
    assert!((940..=1000).contains(&ms), "{ms}");
}

#[tokio::test(start_paused = true)]
async fn a_misspelled_text_target_is_not_found_and_names_the_close_element() {
    let (source, fake) = FakeSource::with(vec![tree(&["Row 5", "Wallpaper"])]);
    let (d, _home) = daemon(source);
    let e = err(
        &d,
        "default",
        "act",
        json!({"action": {"kind": "tap", "target": {"text": "Rwo 5"}}}),
    )
    .await;
    assert_eq!(e.code, -32007);
    let similar = e.data["similar"].to_string();
    assert!(similar.contains("Row 5"), "{similar}");
    assert!(!similar.contains("Wallpaper"), "{similar}");
    assert!(fake.calls().is_empty());
}

fn receipt(total: &str) -> RawTree {
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}}],"nodes":[
        {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},
        {{"p":0,"w":1,"cls":"android.widget.TextView","text":"Total","b":[0,100,180,160],"f":"vVe"}},
        {{"p":0,"w":1,"cls":"android.widget.TextView","text":"{total}","b":[180,100,360,160],"f":"vVe"}},
        {{"p":0,"w":1,"cls":"android.widget.Button","text":"One","b":[0,200,360,260],"f":"vVe","a":["tap"]}},
        {{"p":0,"w":1,"cls":"android.widget.Button","text":"Two","b":[0,300,360,360],"f":"vVe","a":["tap"]}}]}}"#
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

/// Issue #52: a batch gave back its last screen only, so a value on the way (a total before paying, a price in
/// one app before opening another) cost a turn to read. `check` reads it, and with `equals` stops on another.
#[tokio::test(start_paused = true)]
async fn a_check_reads_the_value_beside_a_label_and_touches_nothing() {
    let (source, fake) = FakeSource::with(vec![receipt("€24.99")]);
    let (d, _home) = daemon(source);
    let r = ok(
        &d,
        "default",
        "check",
        json!({"target": {"text": "Total"}, "as": "price_a"}),
    )
    .await;
    assert_eq!(r["summary"], "\"Total\" = \"€24.99\" · price_a", "{r}");
    let r = ok(
        &d,
        "default",
        "check",
        json!({"target": {"text": "total"}, "equals": "€24.99"}),
    )
    .await;
    assert_eq!(r["summary"], "\"total\" = \"€24.99\"", "{r}");
    let e = err(
        &d,
        "default",
        "check",
        json!({"target": {"text": "Total"}, "equals": "€19.99"}),
    )
    .await;
    assert_eq!(e.code, -32027, "{e:?}");
    assert_eq!(e.message, "\"Total\" shows \"€24.99\", not \"€19.99\"");
    let e = err(
        &d,
        "default",
        "check",
        json!({"target": {"point": {"x": 10.0, "y": 10.0}}}),
    )
    .await;
    assert!(e.message.contains("not a point"), "{e:?}");
    assert!(fake.calls().is_empty(), "{:?}", fake.calls());

    let saved = ok(&d, "default", "journal", json!({})).await;
    assert_eq!(saved["steps"][0]["method"], "check", "{saved}");
    assert_eq!(saved["steps"][1]["params"]["equals"], "€24.99", "{saved}");
    assert_eq!(saved["steps"].as_array().unwrap().len(), 2, "{saved}");
}

#[tokio::test(start_paused = true)]
async fn a_check_in_a_batch_that_reads_another_value_stops_the_steps_after_it() {
    let (source, fake) = FakeSource::with(vec![receipt("€24.99")]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let r = ok(
        &d,
        "default",
        "batch",
        json!({"steps": [
            {"kind": "tap", "target": {"text": "One"}},
            {"kind": "check", "target": {"text": "Total"}, "equals": "€19.99"},
            {"kind": "tap", "target": {"text": "Two"}},
        ]}),
    )
    .await;
    assert_eq!(r["failed"]["step"], 2, "{r}");
    assert_eq!(r["failed"]["error"]["data"]["code_name"], "not_as_expected");
    assert_eq!(fake.calls().len(), 1, "{:?}", fake.calls());

    let r = ok(
        &d,
        "default",
        "batch",
        json!({"steps": [
            {"kind": "check", "target": {"text": "Total"}, "equals": "€24.99"},
            {"kind": "tap", "target": {"text": "Two"}},
        ]}),
    )
    .await;
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(r["steps"][0]["summary"], "\"Total\" = \"€24.99\"", "{r}");
    let e = err(
        &d,
        "default",
        "batch",
        json!({"steps": [{"kind": "check", "target": {"text": "Total"}, "equal": "x"}]}),
    )
    .await;
    assert!(e.message.contains("no `equal`"), "{e:?}");
}

/// Issue #37: a tap that found no element answered with a hint to run `snapshot`, a model turn spent fetching the
/// screen the daemon had just read. The failure carries that screen, against the one the agent last saw.
#[tokio::test(start_paused = true)]
async fn a_tap_that_finds_no_element_answers_with_the_screen_as_it_is_now() {
    let (source, fake) = FakeSource::with(vec![tree(&["One", "Two", "A", "B", "C", "D"])]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    fake.set_tree(tree(&["One", "Three", "A", "B", "C", "D"]));
    let e = err(
        &d,
        "default",
        "act",
        json!({"action": {"kind": "tap", "target": {"text": "Two"}}}),
    )
    .await;
    assert_eq!(e.code, -32007);
    let screen = e.data["screen"].as_str().expect("the screen");
    assert!(screen.contains("\"Three\""), "{screen}");
    assert!(!screen.contains("\"One\""), "only what changed: {screen}");
    let hint = e.data["hint"].as_str().unwrap();
    assert!(!hint.contains("snapshot"), "{hint}");
    let reads = fake.tree_reads();

    let e = err(&d, "default", "act", tap_ref("e2")).await;
    assert_eq!(e.code, -32006, "{e:?}");
    assert_eq!(e.data["screen"], "", "nothing changed since: {e:?}");
    let hint = e.data["hint"].as_str().unwrap();
    assert!(hint.contains("as you last saw it"), "{hint}");
    assert_eq!(fake.tree_reads(), reads + 1, "one read finds the ref gone");

    let third = screen
        .lines()
        .find(|l| l.contains("\"Three\""))
        .and_then(|l| l.split_whitespace().find(|w| w.starts_with("@e")))
        .unwrap()
        .trim_start_matches('@');
    ok(&d, "default", "act", tap_ref(third)).await;
    assert_eq!(fake.calls().len(), 1, "{:?}", fake.calls());

    fake.set_tree(tree(&["One", "Four", "A", "B", "C", "D"]));
    let reads = fake.tree_reads();
    let e = err(&d, "default", "check", json!({"target": {"text": "Three"}})).await;
    assert_eq!(e.code, -32007);
    let after = e.data["screen"].as_str().expect("a check's screen");
    assert!(after.contains("\"Four\""), "{after}");
    assert_eq!(
        fake.tree_reads(),
        reads + 1,
        "the check's own read is the one shown"
    );
}

/// A ref from another session has no screen to be measured against, so it still says to read one.
#[tokio::test(start_paused = true)]
async fn a_ref_the_session_never_saw_comes_back_with_no_screen() {
    let (source, _fake) = FakeSource::with(vec![tree(&["One"])]);
    let (d, _home) = daemon(source);
    let e = err(&d, "default", "act", tap_ref("e9")).await;
    assert_eq!(e.code, -32006);
    assert_eq!(e.data["screen"], Value::Null, "{e:?}");
    assert!(e.data["hint"].as_str().unwrap().contains("snapshot"));
}

#[tokio::test(start_paused = true)]
async fn find_lists_the_elements_whose_text_contains_the_query_in_any_case() {
    let (source, _) = FakeSource::with(vec![tree(&["Row 1", "Row 10", "Row 2", "Settings"])]);
    let (d, _home) = daemon(source);
    let r = ok(&d, "default", "find", json!({"text": "row 1"})).await;
    let lines: Vec<&str> = r
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l.as_str().unwrap())
        .collect();
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(
        lines[0].contains("\"Row 1\"") && lines[1].contains("\"Row 10\""),
        "{lines:?}"
    );
    let r = ok(
        &d,
        "default",
        "find",
        json!({"text": "row 1", "role": "cell"}),
    )
    .await;
    assert_eq!(r.as_array().unwrap().len(), 0);
    let r = ok(
        &d,
        "default",
        "find",
        json!({"text": "row 1", "role": "button"}),
    )
    .await;
    assert_eq!(r.as_array().unwrap().len(), 2);
}

#[tokio::test(start_paused = true)]
async fn find_matches_the_text_a_snapshot_prints_from_an_elements_value() {
    let nodes = vec![
        json!({"p": -1, "cls": "XCUIElementTypeApplication", "b": [0, 0, 402, 874], "f": "vVe"}),
        json!({"p": 0, "cls": "XCUIElementTypeOther", "sd": "Page 7 of 7", "b": [100, 800, 300, 830], "f": "vVe"}),
        json!({"p": 0, "cls": "XCUIElementTypeButton", "text": "Dock", "b": [0, 840, 402, 874], "f": "vVe", "a": ["tap"]}),
    ];
    let mut tree = RawTree::from_ios_json(&json!({ "nodes": nodes }).to_string()).unwrap();
    tree.windows.push(phonedriver_core::raw::RawWindow {
        title: None,
        id: 0,
        kind: "application".into(),
        package: Some("com.example".into()),
        layer: 0,
        bounds: Rect {
            x: 0.0,
            y: 0.0,
            w: 402.0,
            h: 874.0,
        },
    });
    let (source, _) = FakeSource::with(vec![tree]);
    let (d, _home) = daemon(source);
    let shown = ok(&d, "default", "snapshot", json!({})).await;
    assert!(
        shown["text"].as_str().unwrap().contains("\"Page 7 of 7\""),
        "{shown}"
    );
    for query in ["Page 7 of 7", "page", "7 of 7"] {
        let r = ok(&d, "default", "find", json!({"text": query})).await;
        let lines = r.as_array().unwrap();
        assert_eq!(lines.len(), 1, "{query}: {r}");
        assert!(
            lines[0].as_str().unwrap().contains("\"Page 7 of 7\""),
            "{query}: {r}"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn a_scroll_of_a_form_starts_beside_the_picker_wheels_it_crosses() {
    let (source, fake) = FakeSource::with(vec![form_with_wheels(&[("Name", 120.0)], Some(300.0))]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    ok(
        &d,
        "default",
        "act",
        json!({"action": {"kind": "scroll", "direction": "down"}, "settle": false}),
    )
    .await;
    let Call::Gesture(g) = fake.calls().pop().unwrap() else {
        panic!("no gesture")
    };
    let x = g.fingers[0][0].at.x;
    for (left, width) in [(40.0, 100.0), (150.0, 100.0), (260.0, 100.0)] {
        assert!(
            !(left..=left + width).contains(&x),
            "starts at {x}, on a wheel at {left}"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn find_with_a_role_word_no_label_holds_lists_that_role() {
    let (source, _) = FakeSource::with(vec![field_tree("", false)]);
    let (d, _home) = daemon(source);
    let r = ok(&d, "default", "find", json!({"text": "radio|textbox"})).await;
    let lines: Vec<&str> = r
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l.as_str().unwrap())
        .collect();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].contains("textbox \"Field\""), "{lines:?}");
    let r = ok(&d, "default", "find", json!({"text": "field"})).await;
    assert_eq!(r.as_array().unwrap().len(), 1, "{r}");
}

#[tokio::test(start_paused = true)]
async fn a_snapshot_of_a_screen_still_empty_waits_for_its_elements() {
    let empty = RawTree::from_android_json(
        r#"{"windows":[{"id":1,"type":"application","package":"com.android.settings","bounds":[0,0,360,800]}],"nodes":[]}"#,
        Scale { density: 1.0 },
    )
    .unwrap();
    let (source, fake) = FakeSource::with(vec![empty]);
    let (d, _home) = daemon(source);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(300)).await;
        fake.set_tree(tree(&["Storage & cache"]));
    });
    let r = ok(&d, "default", "snapshot", json!({})).await;
    assert!(
        r["text"].as_str().unwrap().contains("Storage & cache"),
        "{r}"
    );
}

fn list_tree(labels: &[&str]) -> RawTree {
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
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

fn notice(
    package: &str,
    title: &str,
    text: &str,
    posted_ms: u64,
) -> phonedriver_core::notice::Notice {
    phonedriver_core::notice::Notice {
        key: format!("0|{package}|1|{title}|1"),
        package: package.into(),
        title: Some(title.into()),
        text: Some(text.into()),
        posted_ms,
        ongoing: false,
    }
}

fn notices(
    now_ms: u64,
    notices: Vec<phonedriver_core::notice::Notice>,
) -> phonedriver_core::notice::Notices {
    phonedriver_core::notice::Notices {
        now_ms,
        notices,
        ..Default::default()
    }
}

/// Issue #52: reading a notification took `press notifications` (2.2 s, the whole shade) and `press back`.
#[tokio::test(start_paused = true)]
async fn notifications_are_listed_newest_first_by_app_name_and_say_how_many_more() {
    let (source, fake) = FakeSource::with(vec![tree(&["One"])]);
    fake.install(&[("com.chat", "Chat")]);
    fake.answer_notifications(vec![notices(
        10_000_000,
        vec![
            notice("com.chat", "Ada", "See you at 6", 10_000_000 - 125_000),
            notice(
                "com.android.shell",
                "Your code",
                "Your code is 482913",
                10_000_000 - 7_200_000,
            ),
        ],
    )]);
    let (d, _home) = daemon(source);
    let r = ok(&d, "default", "notifications", json!({})).await;
    assert_eq!(
        r["lines"],
        json!([
            "Chat · \"Ada\" \"See you at 6\" · 2m ago",
            "com.android.shell · \"Your code\" \"Your code is 482913\" · 2h ago"
        ])
    );
    assert_eq!(r["more"], 0);
    let r = ok(&d, "default", "notifications", json!({"limit": 1})).await;
    assert_eq!(r["lines"].as_array().unwrap().len(), 1);
    assert_eq!(r["more"], 1);
    let r = ok(&d, "default", "notifications", json!({"app": "chat"})).await;
    assert_eq!(r["lines"].as_array().unwrap().len(), 1, "{r}");
    let r = ok(
        &d,
        "default",
        "notifications",
        json!({"app": "com.android.shell"}),
    )
    .await;
    assert!(r["lines"][0].as_str().unwrap().contains("482913"), "{r}");
    assert!(fake.calls().is_empty(), "a list touches nothing");

    let (source, _fake) = FakeSource::with(vec![tree(&["One"])]);
    let (d, _home) = daemon(source);
    let e = err(&d, "default", "notifications", json!({})).await;
    assert_eq!(e.code, -32011, "{e:?}");
}

#[tokio::test(start_paused = true)]
async fn an_app_whose_words_are_withheld_is_named_and_never_waited_on_as_if_it_were_silent() {
    let (source, fake) = FakeSource::with(vec![tree(&["One"])]);
    fake.install(&[("com.chat", "Chat"), ("com.bank", "Bank")]);
    let mut up = notices(10_000_000, vec![notice("com.chat", "Ada", "hi", 9_999_000)]);
    up.withheld = vec![phonedriver_core::notice::Withheld {
        package: "com.bank".into(),
        other: "com.evil".into(),
    }];
    fake.answer_notifications(vec![up]);
    let (d, _home) = daemon(source);
    let why = "Bank · words withheld: this Android's dump files records of com.evil under com.bank, where one app's words could pass as the other's";
    let r = ok(&d, "default", "notifications", json!({})).await;
    assert_eq!(r["lines"], json!(["Chat · \"Ada\" \"hi\" · now", why]));
    let r = ok(&d, "default", "notifications", json!({"app": "chat"})).await;
    assert_eq!(r["lines"].as_array().unwrap().len(), 1, "{r}");
    let e = err(&d, "default", "notifications", json!({"app": "bank"})).await;
    assert!(e.message.contains(why), "{e:?}");
    let wait = |app: Option<&str>| json!({"condition": {"notification": {"pattern": "code", "app": app}}, "timeout_ms": 2000});
    let e = err(&d, "default", "wait", wait(Some("bank"))).await;
    assert!(e.message.contains(why), "{e:?}");
    let e = err(&d, "default", "wait", wait(None)).await;
    assert!(
        e.message
            .contains("the words of 1 more apps' notifications are withheld"),
        "{e:?}"
    );
}

/// The answer to "send me a code" is the notification that arrives after the tap, not the code from an hour ago
/// that is still up.
#[tokio::test(start_paused = true)]
async fn a_wait_for_a_notification_takes_one_posted_since_the_last_action_and_never_an_older_one() {
    let old = || notice("com.chat", "Your code", "Your code is 111111", 5_000_000);
    let (source, fake) = FakeSource::with(vec![tree(&["Send code"])]);
    fake.install(&[("com.chat", "Chat")]);
    fake.answer_notifications(vec![
        notices(10_000_000, vec![old()]),
        notices(10_001_000, vec![old()]),
        notices(
            10_002_000,
            vec![
                notice("com.chat", "Your code", "Your code is 482913", 10_001_500),
                old(),
            ],
        ),
    ]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    ok(
        &d,
        "default",
        "act",
        json!({"action": {"kind": "tap", "target": {"text": "Send code"}}}),
    )
    .await;
    let r = ok(
        &d,
        "default",
        "wait",
        json!({"condition": {"notification": {"pattern": "CODE"}}}),
    )
    .await;
    assert_eq!(r["summary"], "a notification from Chat is up");
    assert_eq!(
        rows(&r),
        ["Chat · \"Your code\" \"Your code is 482913\" · now"]
    );
    let saved = ok(&d, "default", "journal", json!({})).await;
    assert!(!saved.to_string().contains("482913"), "{saved}");
    assert!(saved.to_string().contains("\"notification\""), "{saved}");

    fake.answer_notifications(vec![notices(20_000_000, vec![old()])]);
    let e = err(
        &d,
        "default",
        "wait",
        json!({"condition": {"notification": {"pattern": "code"}}, "timeout_ms": 2500}),
    )
    .await;
    assert_eq!(e.code, -32013, "{e:?}");
    assert!(e.message.contains("1 is up"), "{}", e.message);
    assert!(!e.message.contains("111111"), "{}", e.message);

    let e = err(
        &d,
        "default",
        "wait",
        json!({"condition": {"notification": {"pattern": ""}}}),
    )
    .await;
    assert_eq!(e.code, -32025, "{e:?}");
}

/// A notification that arrived between the tap and the wait is the answer too.
#[tokio::test(start_paused = true)]
async fn a_notification_posted_after_the_action_and_before_the_wait_began_counts() {
    let (source, fake) = FakeSource::with(vec![tree(&["Send code"])]);
    fake.answer_notifications(vec![notices(
        10_000_000,
        vec![notice(
            "com.chat",
            "Your code",
            "Your code is 482913",
            9_999_000,
        )],
    )]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let wait = json!({"condition": {"notification": {"pattern": "code"}}, "timeout_ms": 1500});
    let e = err(&d, "default", "wait", wait.clone()).await;
    assert_eq!(
        e.code, -32013,
        "posted before any action of this session: {e:?}"
    );
    ok(
        &d,
        "default",
        "act",
        json!({"action": {"kind": "tap", "target": {"text": "Send code"}}}),
    )
    .await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    let r = ok(&d, "default", "wait", wait).await;
    assert_eq!(rows(&r).len(), 1, "{r}");
}

fn list_page(labels: &[&str], more: bool) -> RawTree {
    let actions = if more { r#"["scroll_down"]"# } else { "[]" };
    let mut nodes = vec![
        r#"{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}"#
            .to_string(),
        format!(
            r#"{{"p":0,"w":1,"cls":"androidx.recyclerview.widget.RecyclerView","b":[0,100,360,700],"f":"vVeS","a":{actions}}}"#
        ),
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
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

fn rows(r: &Value) -> Vec<&str> {
    r["rows"]
        .as_array()
        .map(|rows| rows.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default()
}

fn wrapped_list_page(labels: &[&str], more: bool) -> RawTree {
    let actions = if more { r#"["scroll_down"]"# } else { "[]" };
    let mut nodes = vec![
        format!(
            r#"{{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVeS","a":{actions}}}"#
        ),
        format!(
            r#"{{"p":0,"w":1,"cls":"androidx.recyclerview.widget.RecyclerView","b":[0,100,360,700],"f":"vVeS","a":{actions}}}"#
        ),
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
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

/// F10 of the first-time-user round of 2026-12-01: on Settings' About screen `scroll up --collect 30` said it
/// collected 2 rows, the screen's two top groups, because the group around the list scrolls too and is the larger.
#[tokio::test(start_paused = true)]
async fn a_scroll_that_collects_reads_the_rows_of_the_list_and_not_of_the_group_around_it() {
    let (source, _fake) = FakeSource::with(vec![
        wrapped_list_page(&["Row 0", "Row 1", "Row 2"], true),
        wrapped_list_page(&["Row 2", "Row 3", "Row 4"], true),
        wrapped_list_page(&["Row 4", "Row 5"], false),
    ]);
    let (d, _home) = daemon(source);
    let r = ok(&d, "default", "act", scroll(json!({"collect": 60}))).await;
    assert_eq!(
        rows(&r),
        [
            "cell \"Row 0\"",
            "cell \"Row 1\"",
            "cell \"Row 2\"",
            "cell \"Row 3\"",
            "cell \"Row 4\"",
            "cell \"Row 5\""
        ]
    );
}

/// At the top of the list nothing scrolls up, and the rows are still the list's, not the group's around it.
#[tokio::test(start_paused = true)]
async fn a_scroll_that_collects_at_the_end_of_a_list_reads_the_list_and_not_the_group_around_it() {
    let (source, _fake) = FakeSource::with(vec![wrapped_list_page(&["Row 0", "Row 1"], true)]);
    let (d, _home) = daemon(source);
    let r = ok(
        &d,
        "default",
        "act",
        scroll(json!({"collect": 60, "direction": "up"})),
    )
    .await;
    assert_eq!(rows(&r), ["cell \"Row 0\"", "cell \"Row 1\""], "{r}");
}

/// Issue #52: two scrolls in a batch showed 11 of the 17 rows two single scrolls showed, since a batch answers with
/// one diff. A scroll that collects answers with every row it passed.
#[tokio::test(start_paused = true)]
async fn a_scroll_that_collects_returns_each_row_once_in_order_and_stops_where_the_list_ends() {
    let (source, fake) = FakeSource::with(vec![
        list_page(&["Row 0", "Row 1", "Row 2"], true),
        list_page(&["Row 2", "Row 3", "Row 4"], true),
        list_page(&["Row 4", "Row 5"], false),
    ]);
    let (d, _home) = daemon(source);
    let r = ok(&d, "default", "act", scroll(json!({"collect": 60}))).await;
    assert_eq!(
        rows(&r),
        [
            "cell \"Row 0\"",
            "cell \"Row 1\"",
            "cell \"Row 2\"",
            "cell \"Row 3\"",
            "cell \"Row 4\"",
            "cell \"Row 5\""
        ]
    );
    assert_eq!(
        r["summary"],
        "collected 6 rows in 2 scrolls down: the list ended"
    );
    assert_eq!(fake.calls().len(), 2, "{:?}", fake.calls());
    let seen = r["observation"]["text"].as_str().unwrap();
    assert!(seen.contains("\"Row 5\""), "the screen it ended on: {seen}");
}

/// Seen on Settings' Display page (API 37 emulator): the page is a group that scrolls up only (its header
/// collapses) around the list that scrolls down. The group is the larger one, and its two children came back as the
/// rows.
#[tokio::test(start_paused = true)]
async fn a_collecting_scroll_reads_the_list_that_scrolls_its_way_inside_a_page_that_scrolls_the_other()
 {
    let json = r#"{"windows":[{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}],"nodes":[
        {"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"},
        {"p":0,"w":1,"cls":"android.widget.ScrollView","b":[0,0,360,800],"f":"vVeS","a":["scroll_up"]},
        {"p":1,"w":1,"cls":"android.widget.TextView","text":"Display","b":[0,0,360,100],"f":"vVe"},
        {"p":1,"w":1,"cls":"androidx.recyclerview.widget.RecyclerView","b":[0,100,360,700],"f":"vVeS","a":[]},
        {"p":3,"w":1,"cls":"android.widget.TextView","text":"Brightness","b":[0,100,360,150],"f":"vVe"},
        {"p":3,"w":1,"cls":"android.widget.TextView","text":"Dark theme","b":[0,150,360,200],"f":"vVe"}
    ]}"#;
    let page = |list_scrolls: bool| {
        let json = if list_scrolls {
            json.replace(r#""f":"vVeS","a":[]"#, r#""f":"vVeS","a":["scroll_down"]"#)
        } else {
            json.to_string()
        };
        RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
    };
    let (source, _fake) = FakeSource::with(vec![page(true), page(false)]);
    let (d, _home) = daemon(source);
    let r = ok(&d, "default", "act", scroll(json!({"collect": 60}))).await;
    assert_eq!(
        rows(&r),
        ["cell \"Brightness\"", "cell \"Dark theme\""],
        "{r}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_collecting_scroll_stops_at_its_limit_and_at_a_list_that_stops_moving() {
    let (source, fake) = FakeSource::with(vec![
        list_page(&["Row 0", "Row 1", "Row 2"], true),
        list_page(&["Row 2", "Row 3", "Row 4"], true),
    ]);
    let (d, _home) = daemon(source);
    let r = ok(&d, "default", "act", scroll(json!({"collect": 4}))).await;
    assert_eq!(rows(&r).len(), 4, "{r}");
    assert_eq!(
        r["summary"],
        "collected 4 rows in 1 scroll down: stopped at the limit of 4"
    );
    assert_eq!(fake.calls().len(), 1);

    let (source, fake) = FakeSource::with(vec![
        list_page(&["Row 0", "Row 1"], true),
        list_page(&["Row 1", "Row 2"], true),
    ]);
    let (d, _home) = daemon(source);
    let r = ok(&d, "default", "act", scroll(json!({"collect": 60}))).await;
    assert_eq!(rows(&r).len(), 3, "{r}");
    assert!(
        r["summary"].as_str().unwrap().ends_with("the list ended"),
        "{r}"
    );
    assert_eq!(fake.calls().len(), 3, "two drags that add nothing end it");

    let (source, fake) = FakeSource::with(vec![list_page(&["Row 0", "Row 1"], true)]);
    let (d, _home) = daemon(source);
    let r = ok(
        &d,
        "default",
        "act",
        scroll(json!({"collect": 60, "max": 1})),
    )
    .await;
    assert!(
        r["summary"]
            .as_str()
            .unwrap()
            .ends_with("stopped after 1 scroll"),
        "{r}"
    );
    assert_eq!(fake.calls().len(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_collecting_scroll_is_refused_with_until_and_on_a_screen_that_does_not_scroll() {
    let (source, fake) = FakeSource::with(vec![list_page(&["Row 0"], true)]);
    let (d, _home) = daemon(source);
    let e = err(
        &d,
        "default",
        "act",
        scroll(json!({"collect": 5, "until": {"text": "Row 9"}})),
    )
    .await;
    assert_eq!(e.code, -32025, "{e:?}");
    assert!(fake.calls().is_empty());

    let (source, fake) = FakeSource::with(vec![tree(&["One", "Two"])]);
    let (d, _home) = daemon(source);
    let e = err(&d, "default", "act", scroll(json!({"collect": 5}))).await;
    assert_eq!(e.code, -32025, "{e:?}");
    assert!(e.message.contains("no rows to collect"), "{e:?}");
    assert!(fake.calls().is_empty());
}

fn scroll(extra: Value) -> Value {
    let mut action = json!({"kind": "scroll", "direction": "down"});
    for (k, v) in extra.as_object().unwrap() {
        action[k] = v.clone();
    }
    json!({"action": action})
}

#[tokio::test(start_paused = true)]
async fn scroll_drags_inside_the_scrollable_container_60_percent_of_its_height_and_holds_before_the_lift()
 {
    let (source, fake) = FakeSource::with(vec![
        list_tree(&["Row 0", "Row 1"]),
        list_tree(&["Row 5", "Row 6"]),
    ]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let r = ok(&d, "default", "act", scroll(json!({}))).await;
    assert_eq!(r["ok"], true);
    let Call::Gesture(g) = &fake.calls()[0] else {
        panic!("{:?}", fake.calls())
    };
    let p = &g.fingers[0];
    assert!(
        (p[0].at.y - 580.0).abs() < 0.1,
        "20% above the bottom edge: {p:?}"
    );
    assert!((p[10].at.y - 220.0).abs() < 0.1, "{p:?}");
    assert!((p[0].at.x - 180.0).abs() < 0.1);
    assert_eq!(p.last().unwrap().t_ms - p[10].t_ms, 150);
}

#[tokio::test(start_paused = true)]
async fn scroll_until_stops_when_the_text_shows_and_reports_its_ref() {
    let (source, fake) = FakeSource::with(vec![
        list_tree(&["Row 0", "Row 1"]),
        list_tree(&["Row 5", "Row 6"]),
        list_tree(&["Row 9", "Row 10"]),
    ]);
    let (d, _home) = daemon(source);
    let r = ok(
        &d,
        "default",
        "act",
        scroll(json!({"until": {"text": "Row 10"}})),
    )
    .await;
    let summary = r["summary"].as_str().unwrap();
    assert!(
        summary.contains("2 times") && summary.contains("Row 10"),
        "{summary}"
    );
    assert_eq!(fake.calls().len(), 2);
}

#[tokio::test]
async fn told_says_whether_the_session_was_last_shown_the_same_device_line() {
    let (source, _fake) = FakeSource::with(vec![list_tree(&["Row 0"])]);
    let (d, _home) = daemon(source);
    let said = |line: &'static str, session: &'static str| {
        let d = &d;
        async move {
            ok(d, session, "told", json!({"line": line})).await["same"]
                .as_bool()
                .unwrap()
        }
    };
    assert!(!said("device a · portrait", "one").await);
    assert!(said("device a · portrait", "one").await);
    assert!(!said("device a · landscape", "one").await);
    assert!(!said("device a · portrait", "one").await);
    assert!(!said("device a · portrait", "two").await);
}

#[tokio::test(start_paused = true)]
async fn scroll_until_does_not_stop_at_a_sentence_already_on_the_first_screen() {
    let sentence = "If you choose to 'Reject all', we will not use cookies for these purposes.";
    let (source, fake) = FakeSource::with(vec![
        list_tree(&[sentence, "Accept all"]),
        list_tree(&[sentence, "Accept all", "Reject all"]),
    ]);
    let (d, _home) = daemon(source);
    let r = ok(
        &d,
        "default",
        "act",
        scroll(json!({"until": {"text": "Reject all"}})),
    )
    .await;
    let summary = r["summary"].as_str().unwrap();
    assert!(
        summary.contains("1 time") && summary.ends_with("\"Reject all\""),
        "{summary}"
    );
    assert_eq!(fake.calls().len(), 1);
}

#[tokio::test(start_paused = true)]
async fn scroll_until_row_3_does_not_stop_at_row_364() {
    let (source, fake) = FakeSource::with(vec![
        list_tree(&["Row 0", "Row 1"]),
        list_tree(&["Row 1", "Row 364"]),
        list_tree(&["Row 364", "Row 3"]),
    ]);
    let (d, _home) = daemon(source);
    let r = ok(
        &d,
        "default",
        "act",
        scroll(json!({"until": {"text": "Row 3"}})),
    )
    .await;
    let summary = r["summary"].as_str().unwrap();
    assert!(
        summary.contains("2 times") && summary.contains("\"Row 3\""),
        "{summary}"
    );
    assert_eq!(fake.calls().len(), 2);
}

#[tokio::test(start_paused = true)]
async fn scroll_until_text_already_on_screen_twice_stops_at_the_first_without_scrolling() {
    let (source, fake) = FakeSource::with(vec![list_tree(&["Row 1", "Row 2"])]);
    let (d, _home) = daemon(source);
    let r = ok(
        &d,
        "default",
        "act",
        scroll(json!({"until": {"text": "Row"}})),
    )
    .await;
    let summary = r["summary"].as_str().unwrap();
    assert!(summary.contains("\"Row 1\""), "{summary}");
    assert!(summary.contains("already on screen"), "{summary}");
    assert_eq!(
        r["settled"], false,
        "no settle ran, so no 'no change' hint: {r}"
    );
    assert!(fake.calls().is_empty());
}

fn page_under_a_toolbar(rows: &[&str]) -> RawTree {
    let mut nodes = vec![
        r#"{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}"#.to_string(),
        r#"{"p":0,"w":1,"cls":"android.widget.EditText","hint":"Search Google or type URL","b":[56,30,300,90],"f":"vVe","a":["tap","set_text"]}"#.to_string(),
        r#"{"p":0,"w":1,"cls":"androidx.recyclerview.widget.RecyclerView","b":[0,100,360,700],"f":"vVeS","a":["scroll_down","scroll_up"]}"#.to_string(),
    ];
    for (i, l) in rows.iter().enumerate() {
        let top = 100 + 50 * i as i32;
        nodes.push(format!(
            r#"{{"p":2,"w":1,"cls":"android.widget.Button","text":"{l}","b":[0,{top},360,{}],"f":"vVe","a":["tap"]}}"#,
            top + 50
        ));
    }
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}}],"nodes":[{}]}}"#,
        nodes.join(",")
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

fn page_without_its_toolbar(rows: &[&str]) -> RawTree {
    let mut nodes = vec![
        r#"{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}"#.to_string(),
        r#"{"p":0,"w":1,"cls":"androidx.recyclerview.widget.RecyclerView","b":[0,0,360,700],"f":"vVeS","a":["scroll_down","scroll_up"]}"#.to_string(),
    ];
    for (i, l) in rows.iter().enumerate() {
        let top = 100 + 50 * i as i32;
        nodes.push(format!(
            r#"{{"p":1,"w":1,"cls":"android.widget.Button","text":"{l}","b":[0,{top},360,{}],"f":"vVe","a":["tap"]}}"#,
            top + 50
        ));
    }
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}}],"nodes":[{}]}}"#,
        nodes.join(",")
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

#[tokio::test(start_paused = true)]
async fn scroll_until_ignores_a_toolbar_that_slides_back_over_the_page() {
    let (source, fake) = FakeSource::with(vec![
        page_without_its_toolbar(&["of chips", "made by Qualcomm"]),
        page_under_a_toolbar(&["Snapdragon is a suite", "of chips"]),
        page_under_a_toolbar(&["Wikipedia", "Search"]),
    ]);
    let (d, _home) = daemon(source);
    let r = ok(
        &d,
        "default",
        "act",
        scroll(json!({"direction": "up", "until": {"text": "Search"}})),
    )
    .await;
    let summary = r["summary"].as_str().unwrap();
    assert!(summary.contains("2 times"), "{summary}");
    assert!(summary.ends_with("\"Search\""), "{summary}");
    assert_eq!(fake.calls().len(), 2);
}

#[tokio::test(start_paused = true)]
async fn scroll_until_looks_inside_what_it_scrolls_not_at_a_toolbar_above_it() {
    let (source, fake) = FakeSource::with(vec![
        page_under_a_toolbar(&["Snapdragon is a suite", "of chips"]),
        page_under_a_toolbar(&["Wikipedia", "Search"]),
    ]);
    let (d, _home) = daemon(source);
    let r = ok(
        &d,
        "default",
        "act",
        scroll(json!({"direction": "up", "until": {"text": "Search"}})),
    )
    .await;
    let summary = r["summary"].as_str().unwrap();
    assert!(summary.contains("1 time"), "{summary}");
    assert!(summary.ends_with("\"Search\""), "{summary}");
    assert_eq!(fake.calls().len(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_tap_on_a_target_that_is_not_there_fails_without_the_daemon_waiting() {
    let (source, fake) = FakeSource::with(vec![tree(&["Row 0", "Row 1"])]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let started = tokio::time::Instant::now();
    let e = err(
        &d,
        "default",
        "act",
        json!({"action": {"kind": "tap", "target": {"text": "Nope"}}}),
    )
    .await;
    assert_eq!(e.code, -32007, "{e:?}");
    assert_eq!(started.elapsed(), Duration::ZERO);
    assert!(fake.calls().is_empty());
}

#[tokio::test(start_paused = true)]
async fn scroll_until_after_one_gesture_says_one_time() {
    let (source, _fake) = FakeSource::with(vec![
        list_tree(&["Row 0", "Row 1"]),
        list_tree(&["Row 5", "Row 6"]),
    ]);
    let (d, _home) = daemon(source);
    let r = ok(
        &d,
        "default",
        "act",
        scroll(json!({"until": {"text": "Row 6"}})),
    )
    .await;
    let summary = r["summary"].as_str().unwrap();
    assert!(summary.contains("down 1 time to"), "{summary}");
}

#[tokio::test(start_paused = true)]
async fn scroll_until_reports_unsettled_when_the_last_scroll_never_settled() {
    let (source, fake) = FakeSource::with(vec![
        list_tree(&["Row 0", "Row 1"]),
        list_tree(&["Row 5", "Row 6"]),
        list_tree(&["Row 9", "Row 10"]),
    ]);
    let (d, _home) = daemon(source);
    let pusher = tokio::spawn({
        let fake = fake.clone();
        async move {
            for seq in 1..400 {
                tokio::time::sleep(Duration::from_millis(50)).await;
                fake.push_frame(big_frame(seq));
            }
        }
    });
    let r = ok(
        &d,
        "default",
        "act",
        scroll(json!({"until": {"text": "Row 10"}})),
    )
    .await;
    pusher.abort();
    assert_eq!(r["ok"], true);
    assert_eq!(r["settled"], false, "{r}");
    assert!(r["summary"].as_str().unwrap().contains("Row 10"), "{r}");
}

#[tokio::test(start_paused = true)]
async fn scroll_until_says_the_list_ended_where_it_ended_after_it_had_moved() {
    let (source, fake) = FakeSource::with(vec![
        list_tree(&["Row 0", "Row 1"]),
        list_tree(&["Row 1", "Row 6"]),
        list_tree(&["Row 6", "Row 999"]),
    ]);
    let (d, _home) = daemon(source);
    let e = err(
        &d,
        "default",
        "act",
        scroll(json!({"until": {"text": "Zebra"}})),
    )
    .await;
    assert_eq!(e.code, -32016, "{e:?}");
    assert!(
        e.message.contains("scrolled 4 times")
            && e.message.contains("the list ended at \"Row 999\"")
            && e.message.contains("\"Zebra\""),
        "{}",
        e.message
    );
    assert_eq!(fake.calls().len(), 4);
}

#[tokio::test(start_paused = true)]
async fn a_list_end_is_named_by_a_row_never_by_a_floating_toolbar() {
    let (source, _fake) = FakeSource::with(vec![
        toolbar_list(300, "General"),
        toolbar_list(300, "Developer"),
    ]);
    let (d, _home) = daemon(source);
    let e = err(
        &d,
        "default",
        "act",
        scroll(json!({"until": {"text": "Zebra"}})),
    )
    .await;
    assert!(
        e.message.contains("ended at \"Developer\""),
        "not the Toolbar: {}",
        e.message
    );
}

#[tokio::test(start_paused = true)]
async fn scroll_until_says_the_list_did_not_move_when_nothing_ever_changed() {
    let (source, fake) = FakeSource::with(vec![list_tree(&["Row 998", "Row 999"])]);
    let (d, _home) = daemon(source);
    let e = err(
        &d,
        "default",
        "act",
        scroll(json!({"until": {"text": "Row 5000"}})),
    )
    .await;
    assert_eq!(e.code, -32016, "{e:?}");
    assert!(
        e.message.contains("the list did not move") && e.message.contains("2 scrolls"),
        "{}",
        e.message
    );
    assert!(!e.message.contains("no element matches"), "{}", e.message);
    assert_eq!(
        fake.calls().len(),
        2,
        "the end is two scrolls that change nothing"
    );
}

#[tokio::test(start_paused = true)]
async fn scroll_until_gives_up_after_max_gestures_and_says_how_many() {
    let trees: Vec<RawTree> = (0..10)
        .map(|i| list_tree(&[&format!("Row {}", i * 2), &format!("Row {}", i * 2 + 1)]))
        .collect();
    let (source, fake) = FakeSource::with(trees);
    let (d, _home) = daemon(source);
    let e = err(
        &d,
        "default",
        "act",
        scroll(json!({"until": {"text": "Row 99"}, "max": 3})),
    )
    .await;
    assert_eq!(e.code, -32016, "{e:?}");
    assert!(
        e.message.contains("scrolled 3 times") && e.message.contains("still not on screen"),
        "{}",
        e.message
    );
    assert_eq!(fake.calls().len(), 3);
}

fn is_fling(call: &Call) -> bool {
    let Call::Gesture(g) = call else {
        panic!("{call:?}")
    };
    g.fingers[0].last().unwrap().t_ms <= 100
}

#[tokio::test(start_paused = true)]
async fn a_scroll_reaches_the_device_as_a_scroll_and_a_swipe_or_a_far_fling_as_a_gesture() {
    let (source, fake) = FakeSource::with(vec![list_tree(&["Row 0", "Row 1"])]);
    let (d, _home) = daemon(source);
    let _ = err(
        &d,
        "default",
        "act",
        scroll(json!({"until": {"text": "Row 500"}})),
    )
    .await;
    assert!(fake.calls().iter().all(is_fling), "{:?}", fake.calls());
    assert_eq!(fake.scrolls(), 0, "a fling keeps its speed");
    ok(&d, "default", "act", scroll(json!({}))).await;
    assert_eq!(fake.scrolls(), 1);
    ok(
        &d,
        "default",
        "act",
        json!({"action": {"kind": "swipe", "direction": "up"}}),
    )
    .await;
    assert_eq!(fake.scrolls(), 1, "a swipe is a gesture");
}

#[tokio::test(start_paused = true)]
async fn scroll_until_a_far_numbered_row_flings_on_a_device_with_a_frame_stream() {
    let (source, fake) = FakeSource::with(vec![list_tree(&["Row 0", "Row 1"])]);
    let (d, _home) = daemon(source);
    let _ = err(
        &d,
        "default",
        "act",
        scroll(json!({"until": {"text": "Row 500"}})),
    )
    .await;
    assert!(fake.calls().iter().all(is_fling), "{:?}", fake.calls());
}

#[tokio::test(start_paused = true)]
async fn scroll_until_a_name_far_down_an_alphabetical_list_flings_and_a_near_one_drags() {
    let apps = [
        "Activity Launcher",
        "Adobe Scan",
        "Airlearn",
        "Amazon Shopping",
        "Android Auto",
    ];
    let first_gesture = |target: &'static str, rows: &'static [&'static str]| async move {
        let (source, fake) = FakeSource::with(vec![list_tree(rows)]);
        let (d, _home) = daemon(source);
        let _ = d
            .call(
                "default",
                "act",
                scroll(json!({"until": {"text": target}, "max": 1})),
            )
            .await;
        fake.calls().first().map(is_fling)
    };
    let sorted: &'static [&'static str] = Box::leak(Box::new(apps));
    assert_eq!(first_gesture("YouTube", sorted).await, Some(true));
    assert_eq!(first_gesture("Bluetooth", sorted).await, Some(false));
    let mixed: &'static [&'static str] = Box::leak(Box::new([
        "Wi-Fi",
        "Bluetooth",
        "Apps",
        "Battery",
        "Display",
    ]));
    assert_eq!(first_gesture("YouTube", mixed).await, Some(false));
}

/// A sorted list of 39 names, A to M without "Gmail", five on screen. A drag moves it three rows and a fling twelve.
struct AlphaList {
    inner: Arc<FakeDevice>,
    rows: Vec<String>,
    top: Mutex<usize>,
}

impl AlphaList {
    fn new() -> AlphaList {
        let rows = ('A'..='M')
            .flat_map(|c| (0..3).map(move |k| format!("{c}{}app{k}", c.to_ascii_lowercase())))
            .collect();
        AlphaList {
            inner: Arc::new(FakeDevice::new(vec![tree(&["unused"])])),
            rows,
            top: Mutex::new(0),
        }
    }
}

#[async_trait]
impl DeviceCore for AlphaList {
    fn info(&self) -> &phonedriver_core::device::DeviceInfo {
        self.inner.info()
    }
    fn events(&self) -> tokio::sync::broadcast::Receiver<DeviceEvent> {
        self.inner.events()
    }
}

#[async_trait]
impl DeviceScreen for AlphaList {
    async fn tree(&self) -> Result<RawTree, Error> {
        let top = *self.top.lock().unwrap();
        let shown: Vec<&str> = self.rows[top..(top + 5).min(self.rows.len())]
            .iter()
            .map(String::as_str)
            .collect();
        Ok(list_tree(&shown))
    }
    fn frames(&self) -> Option<tokio::sync::watch::Receiver<FrameRef>> {
        self.inner.frames()
    }
    async fn screenshot(
        &self,
        q: phonedriver_core::device::Quality,
    ) -> Result<phonedriver_core::device::Image, Error> {
        self.inner.screenshot(q).await
    }
}

#[async_trait]
impl DeviceInput for AlphaList {
    async fn gesture(&self, g: phonedriver_core::device::Gesture) -> Result<(), Error> {
        let path = &g.fingers[0];
        let (a, b) = (path.first().unwrap(), path.last().unwrap());
        let rows = if b.t_ms - a.t_ms < 150 { 12 } else { 3 };
        let moved = {
            let mut top = self.top.lock().unwrap();
            let before = *top;
            let last = self.rows.len() - 5;
            *top = if b.at.y < a.at.y {
                (*top + rows).min(last)
            } else {
                top.saturating_sub(rows)
            };
            *top != before
        };
        if moved {
            let seq = self.inner.calls().len() as u64 + 1;
            self.inner.push_frame(big_frame(seq));
        }
        self.inner.gesture(g).await
    }
    async fn key(&self, k: phonedriver_core::device::Key) -> Result<(), Error> {
        self.inner.key(k).await
    }
    async fn button(&self, b: phonedriver_core::device::Button) -> Result<(), Error> {
        self.inner.button(b).await
    }
    async fn text(&self, t: phonedriver_core::device::TextInput) -> Result<(), Error> {
        self.inner.text(t).await
    }
    async fn clipboard(
        &self,
        op: phonedriver_core::device::ClipboardOp,
    ) -> Result<Option<String>, Error> {
        self.inner.clipboard(op).await
    }
}

#[async_trait]
impl DeviceApps for AlphaList {
    async fn open_url(
        &self,
        u: &phonedriver_core::device::Url,
        app: Option<&AppId>,
    ) -> Result<Option<AppId>, Error> {
        self.inner.open_url(u, app).await
    }
    async fn apps(&self) -> Result<Vec<phonedriver_core::device::App>, Error> {
        self.inner.apps().await
    }
    async fn launch(
        &self,
        app: &phonedriver_core::device::AppId,
        fresh: bool,
    ) -> Result<(), Error> {
        self.inner.launch(app, fresh).await
    }
    async fn foreground(&self) -> Result<Option<phonedriver_core::device::AppId>, Error> {
        self.inner.foreground().await
    }
}

impl DeviceObserve for AlphaList {}

impl DeviceEnvironment for AlphaList {}

impl DeviceFiles for AlphaList {}

#[tokio::test(start_paused = true)]
async fn scroll_until_a_name_missing_from_an_alphabetical_list_goes_on_one_way_to_the_end() {
    let list = Arc::new(AlphaList::new());
    let home = tempfile::tempdir().unwrap();
    let d = Daemon::new(
        Arc::new(OneDevice(list.clone())),
        Config {
            home: home.path().to_path_buf(),
        },
    );
    let found = ok(
        &d,
        "default",
        "act",
        scroll(json!({"until": {"text": "Kkapp1"}})),
    )
    .await;
    assert!(
        found["summary"].as_str().unwrap().ends_with("\"Kkapp1\""),
        "{found}"
    );
    *list.top.lock().unwrap() = 0;
    let e = err(
        &d,
        "default",
        "act",
        scroll(json!({"until": {"text": "Gmail"}})),
    )
    .await;
    assert!(e.message.contains("list ended"), "{e:?}");
}

/// A Simulator declares `FRAMES` while simio follows its screen; once the follower ends, it no longer flings
/// (decision D1171).
#[tokio::test(start_paused = true)]
async fn scroll_until_never_flings_on_a_device_whose_frames_stopped() {
    let (source, fake) =
        FakeSource::of(FakeDevice::new(vec![list_tree(&["Row 0", "Row 1"])]).frames_lost());
    let (d, _home) = daemon(source);
    let _ = err(
        &d,
        "default",
        "act",
        scroll(json!({"until": {"text": "Row 500"}})),
    )
    .await;
    let calls = fake.calls();
    assert!(!calls.is_empty());
    assert!(calls.iter().all(|c| !is_fling(c)), "{calls:?}");
}

#[tokio::test(start_paused = true)]
async fn scroll_until_never_flings_on_a_polled_device_where_a_fling_moves_nothing() {
    let (source, fake) = FakeSource::polled(vec![list_tree(&["Row 0", "Row 1"])]);
    let (d, _home) = daemon(source);
    let _ = err(
        &d,
        "default",
        "act",
        scroll(json!({"until": {"text": "Row 500"}})),
    )
    .await;
    let calls = fake.calls();
    assert!(!calls.is_empty());
    assert!(calls.iter().all(|c| !is_fling(c)), "{calls:?}");
}

#[tokio::test(start_paused = true)]
async fn scroll_until_a_far_numbered_row_on_a_polled_device_gets_more_than_thirty_scrolls() {
    let trees: Vec<RawTree> = (0..200)
        .map(|i| list_tree(&[&format!("Row {}", i * 8), &format!("Row {}", i * 8 + 7)]))
        .collect();
    let (source, fake) = FakeSource::polled(trees);
    let (d, _home) = daemon(source);
    let r = ok(
        &d,
        "default",
        "act",
        scroll(json!({"until": {"text": "Row 640"}})),
    )
    .await;
    assert!(r["summary"].as_str().unwrap().contains("Row 640"), "{r}");
    assert!(fake.calls().len() > 30, "{}", fake.calls().len());
}

fn act_with(action: Value) -> Value {
    json!({"action": action})
}

#[tokio::test(start_paused = true)]
async fn tap_count_2_sends_two_taps_80_ms_apart_and_long_sends_one_press_that_lifts_after_the_time()
{
    let (source, fake) = FakeSource::with(vec![list_tree(&["Row 0"])]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let point = json!({"point": {"x": 50.0, "y": 60.0}});
    ok(
        &d,
        "default",
        "act",
        act_with(json!({"kind": "tap", "target": point, "count": 2})),
    )
    .await;
    ok(
        &d,
        "default",
        "act",
        act_with(json!({"kind": "tap", "target": point, "long": 800})),
    )
    .await;
    let calls = fake.calls();
    let gestures: Vec<_> = calls
        .iter()
        .filter_map(|c| match c {
            Call::Gesture(g) => Some(g),
            _ => None,
        })
        .collect();
    assert_eq!(gestures[0].fingers.len(), 2, "{gestures:?}");
    assert_eq!(gestures[0].fingers[1][0].t_ms, 80);
    let p = &gestures[1].fingers[0];
    assert_eq!(p.last().unwrap().t_ms - p[0].t_ms, 800);
}

#[tokio::test(start_paused = true)]
async fn a_gesture_plays_the_fingers_it_is_given_and_a_finger_with_one_point_is_invalid() {
    let (source, fake) = FakeSource::with(vec![list_tree(&["Row 0"])]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let pinch = json!({"kind": "gesture", "fingers": [
        [{"x": 100.0, "y": 300.0, "t_ms": 0}, {"x": 50.0, "y": 300.0, "t_ms": 300}],
        [{"x": 200.0, "y": 300.0, "t_ms": 0}, {"x": 250.0, "y": 300.0, "t_ms": 300}]
    ]});
    ok(&d, "default", "act", act_with(pinch)).await;
    let Some(Call::Gesture(g)) = fake
        .calls()
        .into_iter()
        .find(|c| matches!(c, Call::Gesture(_)))
    else {
        panic!("no gesture")
    };
    assert_eq!(g.fingers.len(), 2);
    assert_eq!(g.fingers[1][1].at.x, 250.0);
    let bad = json!({"kind": "gesture", "fingers": [[{"x": 1.0, "y": 1.0, "t_ms": 0}]]});
    let e = err(&d, "default", "act", act_with(bad)).await;
    assert_eq!(e.code, -32602, "{e:?}");
}

fn installed() -> (Arc<FakeSource>, Arc<FakeDevice>) {
    let (source, fake) = FakeSource::with(vec![
        list_tree(&["Row 0"]),
        list_tree(&["Calculator", "7", "8"]),
    ]);
    fake.install(&[
        ("dev.phonedriver.testbed", "phonedriver testbed"),
        ("com.android.calculator2", "Calculator"),
        ("com.android.settings", "Settings"),
    ]);
    (source, fake)
}

#[cfg(target_os = "macos")]
fn installed_with_pixels() -> (Arc<FakeSource>, Arc<FakeDevice>) {
    let (source, fake) = FakeSource::of(
        FakeDevice::new(vec![
            list_tree(&["Row 0"]),
            list_tree(&["Calculator", "7", "8"]),
        ])
        .with_screenshot(fake_png()),
    );
    fake.install(&[("com.android.calculator2", "Calculator")]);
    (source, fake)
}

/// Every launch listed every installed app (`pm` and each app's label on Android) to find one it had found before.
#[tokio::test(start_paused = true)]
async fn a_second_launch_of_the_same_app_lists_the_apps_no_more() {
    let (source, fake) = installed();
    let (d, _home) = daemon(source);
    let launch = |app: &str| act_with(json!({"kind": "launch", "app": app}));
    ok(&d, "default", "act", launch("Calculator")).await;
    let first = fake.app_lists();
    assert!(
        first <= 2,
        "the connect's list and the first launch's: {first}"
    );
    ok(&d, "default", "act", launch("Calculator")).await;
    ok(&d, "default", "act", launch("com.android.calculator2")).await;
    assert_eq!(fake.app_lists(), first);
    fake.install(&[("com.example.notes", "Notes")]);
    ok(&d, "default", "act", launch("Notes")).await;
    assert_eq!(
        fake.app_lists(),
        first + 1,
        "a name the kept list lacks is read again"
    );
}

#[tokio::test(start_paused = true)]
async fn apps_lists_the_launchable_apps_with_their_names() {
    let (source, _fake) = installed();
    let (d, _home) = daemon(source);
    let r = ok(&d, "default", "apps", json!({})).await;
    let names: Vec<&str> = r
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["phonedriver testbed", "Calculator", "Settings"]);
}

#[tokio::test(start_paused = true)]
async fn launch_by_name_in_any_case_or_by_package_foregrounds_the_app_and_returns_a_full_snapshot()
{
    for app in [
        "phonedriver testbed",
        "PHONEDRIVER TESTBED",
        "dev.phonedriver.testbed",
    ] {
        let (source, fake) = installed();
        let (d, _home) = daemon(source);
        ok(&d, "default", "snapshot", json!({})).await;
        let r = ok(
            &d,
            "default",
            "act",
            act_with(json!({"kind": "launch", "app": app})),
        )
        .await;
        assert_eq!(r["observation"]["kind"], "full", "{app}: {r}");
        assert!(
            fake.calls()
                .contains(&Call::Launch(AppId("dev.phonedriver.testbed".into()))),
            "{app}: {:?}",
            fake.calls()
        );
    }
}

#[tokio::test(start_paused = true)]
async fn a_launch_that_is_the_first_call_on_a_polled_device_settles_without_waiting_out_its_window()
{
    let (source, fake) = FakeSource::polled(vec![list_tree(&["Calculator", "7", "8"])]);
    fake.install(&[("com.android.calculator2", "Calculator")]);
    let (d, _home) = daemon(source);
    let r = ok(
        &d,
        "default",
        "act",
        act_with(json!({"kind": "launch", "app": "Calculator"})),
    )
    .await;
    assert!(r["settle_ms"].as_u64().unwrap() < 1500, "{r}");
}

#[tokio::test(start_paused = true)]
async fn a_launch_waits_while_the_app_has_drawn_nothing_to_read_or_tap() {
    let empty = || {
        RawTree::from_android_json(
            r#"{"windows":[{"id":1,"type":"application","package":"com.android.chrome","bounds":[0,0,360,800]}],"nodes":[
            {"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"},
            {"p":0,"w":1,"cls":"androidx.recyclerview.widget.RecyclerView","b":[0,0,360,800],"f":"vVeS","a":["scroll_fwd"],"coll":{"rows":1,"cols":2}},
            {"p":1,"w":1,"cls":"android.widget.Button","text":"Stay signed out","b":[0,100,360,160],"f":"ve","a":["tap"]}]}"#,
            Scale { density: 1.0 },
        )
        .unwrap()
    };
    let (source, fake) = FakeSource::with(vec![
        empty(),
        empty(),
        empty(),
        empty(),
        empty(),
        tree_of("com.android.chrome", &["Stay signed out"]),
    ]);
    fake.install(&[("com.android.chrome", "Chrome")]);
    let (d, _home) = daemon(source);
    let r = ok(
        &d,
        "default",
        "act",
        act_with(json!({"kind": "launch", "app": "Chrome"})),
    )
    .await;
    let text = r["observation"]["text"].as_str().unwrap();
    assert!(text.contains("Stay signed out"), "{r}");
}

fn undrawn(package: &str) -> RawTree {
    RawTree::from_android_json(
        &format!(
            r#"{{"windows":[{{"id":1,"type":"application","package":"{package}","bounds":[0,0,360,800]}}],"nodes":[
            {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},
            {{"p":0,"w":1,"cls":"android.view.View","b":[0,0,360,800],"f":"vVe"}}]}}"#
        ),
        Scale { density: 1.0 },
    )
    .unwrap()
}

/// D281: a Flutter debug build drew its first screen 3.7 to 6.2 s after a cold start (API 37 emulator).
#[tokio::test(start_paused = true)]
async fn a_launch_waits_for_an_app_that_draws_its_first_screen_after_six_seconds() {
    let mut trees: Vec<RawTree> = (0..60).map(|_| undrawn("com.example.flutter")).collect();
    trees.push(tree_of("com.example.flutter", &["Elevated", "Filled"]));
    let (source, fake) = FakeSource::with(trees);
    fake.install(&[("com.example.flutter", "Flutter Testbed")]);
    let (d, _home) = daemon(source);
    let r = ok(
        &d,
        "default",
        "act",
        act_with(json!({"kind": "launch", "app": "Flutter Testbed"})),
    )
    .await;
    let text = r["observation"]["text"].as_str().unwrap();
    assert!(text.contains("Elevated"), "{r}");
    assert_eq!(r["summary"], "launched Flutter Testbed", "{r}");
}

/// D281: a launch that outwaits its bound says the app has not drawn, rather than answering with an empty screen.
#[tokio::test(start_paused = true)]
async fn a_launch_whose_app_has_drawn_nothing_says_so() {
    let (source, fake) = FakeSource::with(vec![undrawn("com.example.flutter")]);
    fake.install(&[("com.example.flutter", "Flutter Testbed")]);
    let (d, _home) = daemon(source);
    let r = ok(
        &d,
        "default",
        "act",
        act_with(json!({"kind": "launch", "app": "Flutter Testbed"})),
    )
    .await;
    let summary = r["summary"].as_str().unwrap();
    assert!(
        summary.starts_with(
            "launched Flutter Testbed, but Flutter Testbed has not drawn its first screen after "
        ),
        "{r}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_launch_whose_app_is_not_in_front_afterwards_says_which_app_is() {
    let (source, fake) = installed();
    fake.launch(&AppId("com.launcher".into()), false)
        .await
        .unwrap();
    fake.set_quits_at_launch(true);
    let (d, _home) = daemon(source);
    let r = ok(
        &d,
        "default",
        "act",
        act_with(json!({"kind": "launch", "app": "Calculator"})),
    )
    .await;
    let summary = r["summary"].as_str().unwrap();
    assert!(
        summary.contains("Calculator is not in front")
            && summary.contains("com.launcher")
            && summary.contains("still starting")
            && summary.contains("quit"),
        "{summary}"
    );
}

/// An app that crashed at start left the agent reading "still starting, or it quit at start" and launching it again; its
/// crash log says which.
#[tokio::test(start_paused = true)]
async fn a_launch_whose_app_crashed_at_start_says_so_with_the_crash() {
    let (source, fake) = installed();
    fake.launch(&AppId("com.launcher".into()), false)
        .await
        .unwrap();
    fake.set_quits_at_launch(true);
    fake.answer_logs(phonedriver_core::device::LogReply {
        text: String::new(),
        crash: Some("java.lang.IllegalStateException: no config".into()),
        pid: None,
    });
    let (d, _home) = daemon(source);
    let r = ok(
        &d,
        "default",
        "act",
        act_with(json!({"kind": "launch", "app": "Calculator"})),
    )
    .await;
    let summary = r["summary"].as_str().unwrap();
    assert!(summary.contains("crashed at start"), "{summary}");
    assert!(!summary.contains("still starting"), "{summary}");
    assert_eq!(
        r["crashed"]["what"], "java.lang.IllegalStateException: no config",
        "{r}"
    );
}

/// Seen on an iOS 26.5 Simulator: Testbed crashed at every launch, the reply waited 11 s and said "still starting, or it
/// quit at start". macOS keeps the crash report (decision D356), and a Simulator has no `logs` to point at.
#[tokio::test(start_paused = true)]
async fn a_simulator_launch_whose_app_crashed_at_start_names_the_crash_and_not_a_logs_command() {
    let (source, fake) = FakeSource::of(
        FakeDevice::new(vec![
            list_tree(&["Row 0"]),
            list_tree(&["Calculator", "7", "8"]),
        ])
        .with_id("sim:FAKE-UDID"),
    );
    fake.install(&[("com.android.calculator2", "Calculator")]);
    fake.launch(&AppId("com.launcher".into()), false)
        .await
        .unwrap();
    fake.set_quits_at_launch(true);
    fake.answer_logs(phonedriver_core::device::LogReply {
        text: String::new(),
        crash: Some("EXC_BREAKPOINT (SIGTRAP) in AppDelegate.start()".into()),
        pid: None,
    });
    let (d, _home) = daemon(source);
    let r = ok(
        &d,
        "default",
        "act",
        act_with(json!({"kind": "launch", "app": "Calculator"})),
    )
    .await;
    let summary = r["summary"].as_str().unwrap();
    assert!(
        summary.contains(
            "Calculator crashed at start: EXC_BREAKPOINT (SIGTRAP) in AppDelegate.start()"
        ),
        "{summary}"
    );
    assert!(!summary.contains("`logs"), "{summary}");
    assert_eq!(r["crashed"]["app"], "com.android.calculator2", "{r}");
}

/// Seen on an iOS 26.5 Simulator: macOS wrote the crash report a moment after the launch had waited out its 11 s, and
/// the reply said `still starting` for an app that had crashed (decision D356).
#[tokio::test(start_paused = true)]
async fn a_simulator_launch_looks_a_moment_for_a_crash_report_that_macos_writes_late() {
    let (source, fake) = FakeSource::of(
        FakeDevice::new(vec![
            list_tree(&["Row 0"]),
            list_tree(&["Calculator", "7", "8"]),
        ])
        .with_id("sim:FAKE-UDID"),
    );
    fake.install(&[("com.android.calculator2", "Calculator")]);
    fake.launch(&AppId("com.launcher".into()), false)
        .await
        .unwrap();
    fake.set_quits_at_launch(true);
    fake.answer_logs(phonedriver_core::device::LogReply::default());
    let late = fake.clone();
    tokio::spawn(async move {
        while !late.calls().iter().any(|c| matches!(c, Call::Logs(..))) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        tokio::time::sleep(Duration::from_millis(600)).await;
        late.answer_logs(phonedriver_core::device::LogReply {
            text: String::new(),
            crash: Some("EXC_BAD_ACCESS (SIGSEGV) in Late.start()".into()),
            pid: None,
        });
    });
    let (d, _home) = daemon(source);
    let r = ok(
        &d,
        "default",
        "act",
        act_with(json!({"kind": "launch", "app": "Calculator"})),
    )
    .await;
    let summary = r["summary"].as_str().unwrap();
    assert!(
        summary.contains("crashed at start: EXC_BAD_ACCESS (SIGSEGV) in Late.start()"),
        "{summary}"
    );
}

/// macOS writes the report 21 to 24 s after the crash, long past what a launch waits; the Simulator's log has the
/// signal at once.
#[tokio::test(start_paused = true)]
async fn a_simulator_launch_names_a_crash_at_start_from_the_log_before_the_report_is_written() {
    let (source, fake) = FakeSource::of(
        FakeDevice::new(vec![
            list_tree(&["Row 0"]),
            list_tree(&["Calculator", "7", "8"]),
        ])
        .with_id("sim:FAKE-UDID"),
    );
    fake.install(&[("com.android.calculator2", "Calculator")]);
    fake.launch(&AppId("com.launcher".into()), false)
        .await
        .unwrap();
    fake.set_quits_at_launch(true);
    fake.answer_logs(phonedriver_core::device::LogReply::default());
    fake.answer_exit(phonedriver_core::device::AppExit::Crashed("SIGTRAP".into()));
    let (d, _home) = daemon(source);
    let r = ok(
        &d,
        "default",
        "act",
        act_with(json!({"kind": "launch", "app": "Calculator"})),
    )
    .await;
    let summary = r["summary"].as_str().unwrap();
    assert!(
        summary
            .contains("Calculator crashed at start: exited on SIGTRAP (from the Simulator's log"),
        "{summary}"
    );
    assert_eq!(r["crashed"]["app"], "com.android.calculator2", "{r}");
}

/// Calculator is in front when the launch looks, and 300 ms after it started the launcher is back, as Clock was on the
/// API 37 emulator when it crashed during the launch's settle.
async fn launch_gone_during_settle(crash: Option<&str>) -> Value {
    let (source, fake) = installed();
    fake.launch(&AppId("com.launcher".into()), false)
        .await
        .unwrap();
    fake.answer_logs(phonedriver_core::device::LogReply {
        text: String::new(),
        crash: crash.map(String::from),
        pid: None,
    });
    let crashing = Arc::downgrade(&fake);
    fake.on_launch(move |app| {
        if app.0 == "com.android.calculator2"
            && let Some(fake) = crashing.upgrade()
        {
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(300)).await;
                fake.launch(&AppId("com.launcher".into()), false)
                    .await
                    .unwrap();
            });
        }
        None
    });
    let (d, _home) = daemon(source);
    ok(
        &d,
        "default",
        "act",
        act_with(json!({"kind": "launch", "app": "Calculator"})),
    )
    .await
}

/// Seen on the API 37 emulator: Clock crashed 300 ms after its process appeared, after the launch had found it in
/// front, and 2 of 5 replies said `launched Clock · new screen` over the launcher (decision D314).
#[tokio::test(start_paused = true)]
async fn a_launch_whose_app_crashed_during_its_settle_says_so_with_the_crash() {
    let r =
        launch_gone_during_settle(Some("java.lang.RuntimeException: shell-induced crash")).await;
    let summary = r["summary"].as_str().unwrap();
    assert!(summary.contains("crashed at start"), "{summary}");
    assert_eq!(
        r["crashed"]["what"], "java.lang.RuntimeException: shell-induced crash",
        "{r}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_launch_whose_app_left_the_front_during_its_settle_says_it_is_not_in_front() {
    let r = launch_gone_during_settle(None).await;
    let summary = r["summary"].as_str().unwrap();
    assert!(
        summary.contains("Calculator is not in front after")
            && summary.contains("(com.launcher is)"),
        "{summary}"
    );
}

/// The system's dialog over `under`'s window: Android's crash dialog has `aerr_close` with `aerr_restart` and
/// `aerr_app_info`, its not-responding dialog `aerr_close` with `aerr_wait`.
fn system_dialog(under: &str, title: &str, buttons: &[(&str, &str)]) -> RawTree {
    let mut nodes = vec![
        r#"{"p":-1,"w":3,"cls":"android.widget.TextView","text":"Behind","b":[0,0,360,100],"f":"vVe"}"#.to_string(),
        r#"{"p":-1,"w":9,"cls":"android.widget.LinearLayout","id":"android:id/parentPanel","b":[20,300,340,560],"f":"vVe"}"#.to_string(),
        format!(r#"{{"p":1,"w":9,"cls":"android.widget.TextView","id":"android:id/alertTitle","text":"{title}","b":[30,310,330,350],"f":"vVe"}}"#),
    ];
    for (k, (id, text)) in buttons.iter().enumerate() {
        let y = 380 + 60 * k;
        nodes.push(format!(
            r#"{{"p":1,"w":9,"cls":"android.widget.Button","id":"android:id/{id}","text":"{text}","b":[30,{y},330,{}],"f":"vVe","a":["tap"]}}"#,
            y + 50
        ));
    }
    RawTree::from_android_json(
        &format!(
            r#"{{"windows":[{{"id":9,"type":"system","package":"android","bounds":[20,300,340,560]}},
            {{"id":3,"type":"application","package":"{under}","bounds":[0,0,360,800]}}],"nodes":[{}]}}"#,
            nodes.join(",")
        ),
        Scale { density: 1.0 },
    )
    .unwrap()
}

const CRASH_BUTTONS: &[(&str, &str)] =
    &[("aerr_app_info", "App info"), ("aerr_close", "Close app")];

async fn launch_under(dialog: RawTree, quits: bool) -> Value {
    let (source, fake) = installed();
    fake.launch(&AppId("com.launcher".into()), false)
        .await
        .unwrap();
    fake.set_quits_at_launch(quits);
    fake.answer_logs(phonedriver_core::device::LogReply {
        text: String::new(),
        crash: Some("java.lang.RuntimeException: shell-induced crash".into()),
        pid: None,
    });
    fake.on_launch(move |_| Some(vec![dialog.clone()]));
    let (d, _home) = daemon(source);
    ok(
        &d,
        "default",
        "act",
        act_with(json!({"kind": "launch", "app": "Calculator"})),
    )
    .await
}

/// Seen on the API 37 emulator: Clock crashed at start and the system said `Clock keeps stopping`; the dialog names
/// the app, so it passed as the app's own prompt and 4 of 20 replies said `launched Clock` (decision D314).
#[tokio::test(start_paused = true)]
async fn a_launch_over_the_systems_crash_dialog_for_its_app_says_it_crashed() {
    let r = launch_under(
        system_dialog("com.launcher", "Calculator keeps stopping", CRASH_BUTTONS),
        true,
    )
    .await;
    let summary = r["summary"].as_str().unwrap();
    assert!(summary.contains("Calculator crashed at start"), "{summary}");
    assert!(r.to_string().contains("Calculator keeps stopping"), "{r}");
}

#[tokio::test(start_paused = true)]
async fn a_launch_whose_app_is_in_front_under_its_crash_dialog_says_it_crashed() {
    let r = launch_under(
        system_dialog(
            "com.android.calculator2",
            "Calculator keeps stopping",
            CRASH_BUTTONS,
        ),
        false,
    )
    .await;
    let summary = r["summary"].as_str().unwrap();
    assert!(summary.contains("Calculator crashed at start"), "{summary}");
}

#[tokio::test(start_paused = true)]
async fn a_launch_under_another_apps_crash_dialog_says_launched() {
    let r = launch_under(
        system_dialog(
            "com.android.calculator2",
            "Shop keeps stopping",
            CRASH_BUTTONS,
        ),
        false,
    )
    .await;
    assert_eq!(r["summary"], "launched Calculator", "{r}");
}

#[tokio::test(start_paused = true)]
async fn a_launch_under_the_not_responding_dialog_for_its_app_says_launched_as_before() {
    let r = launch_under(
        system_dialog(
            "com.launcher",
            "Calculator isn't responding",
            &[("aerr_close", "Close app"), ("aerr_wait", "Wait")],
        ),
        true,
    )
    .await;
    assert_eq!(r["summary"], "launched Calculator", "{r}");
}

/// Seen on the iOS 26.5 Simulator: Maps asked for the location at start, iOS put SpringBoard's prompt in front of it,
/// and `launch Maps` waited 13 s and said Maps was not in front.
#[tokio::test(start_paused = true)]
async fn a_launch_behind_a_system_prompt_naming_the_app_says_launched_without_waiting() {
    let prompt = RawTree::from_android_json(
        r#"{"windows":[{"id":1,"type":"application","package":"com.apple.springboard","bounds":[0,0,360,800]},
        {"id":2,"type":"alert","package":"com.apple.springboard","bounds":[40,250,320,600]}],"nodes":[
        {"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"},
        {"p":-1,"w":2,"cls":"android.widget.TextView","text":"Allow “Calculator” to use your location?","b":[40,260,320,300],"f":"vVe"},
        {"p":-1,"w":2,"cls":"android.widget.Button","text":"Don’t Allow","b":[40,540,320,590],"f":"vVe","a":["tap"]}]}"#,
        Scale { density: 1.0 },
    )
    .unwrap();
    let (source, fake) = FakeSource::with(vec![prompt]);
    fake.install(&[("com.android.calculator2", "Calculator")]);
    fake.launch(&AppId("com.apple.springboard".into()), false)
        .await
        .unwrap();
    fake.set_quits_at_launch(true);
    let (d, _home) = daemon(source);
    let started = tokio::time::Instant::now();
    let r = ok(
        &d,
        "default",
        "act",
        act_with(json!({"kind": "launch", "app": "Calculator"})),
    )
    .await;
    assert_eq!(r["summary"], "launched Calculator", "{r}");
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
}

/// API 37's System UI covers an app it has just updated with an `Updating...` screen, then ends the app's task and
/// starts it from its launcher entry about 2 s later. A launch sent meanwhile was replaced: after `adb install -r`, a
/// launch of the testbed's form came up on its first tab (emulator, 4 runs of 5).
#[tokio::test(start_paused = true)]
async fn a_launch_or_link_waits_while_the_system_shows_the_app_it_is_updating() {
    let veil = RawTree::from_android_json(
        r#"{"windows":[{"id":2,"type":"application","package":"com.android.systemui","bounds":[0,0,360,800]}],"nodes":[
            {"p":-1,"w":2,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"},
            {"p":0,"w":2,"cls":"android.widget.ProgressBar","id":"com.android.systemui:id/circular_progress_indicator","b":[130,350,230,450],"f":"vVe"},
            {"p":0,"w":2,"cls":"android.widget.TextView","id":"com.android.systemui:id/package_update_text","text":"Updating...","b":[140,470,220,490],"f":"vVe"}
        ]}"#,
        Scale { density: 1.0 },
    )
    .unwrap();
    for (sent, action) in [
        (
            "launch",
            json!({"kind": "launch", "app": "dev.phonedriver.testbed"}),
        ),
        (
            "open",
            json!({"kind": "open", "url": "dev.phonedriver.testbed://tab/form", "app": "dev.phonedriver.testbed"}),
        ),
    ] {
        let mut trees = vec![veil.clone(); 20];
        trees.push(tree_of("dev.phonedriver.testbed", &["Notify me"]));
        let (source, fake) = FakeSource::of(FakeDevice::new(trees));
        fake.install(&[("dev.phonedriver.testbed", "phonedriver testbed")]);
        fake.launch(&AppId("com.android.systemui".into()), false)
            .await
            .unwrap();
        let (d, _home) = daemon(source);
        let r = ok(&d, "default", "act", act_with(action)).await;
        let text = r["observation"]["text"].as_str().unwrap_or_default();
        assert!(
            text.contains("Notify me") && !text.contains("Updating"),
            "{sent}: {r}"
        );
        let order = fake.order();
        let sent_at = order.iter().rposition(|o| *o == sent).unwrap();
        let before = order[..sent_at].iter().filter(|o| **o == "tree").count();
        assert!(before >= 20, "the {sent} went out after {before} reads");
    }
}

/// The update screen is System UI's, so only a launch or link that finds System UI in front reads the screen for it
/// first (decision D1175).
#[tokio::test(start_paused = true)]
async fn a_launch_or_link_with_an_app_in_front_reads_no_tree_before_it_goes_out() {
    for (sent, action) in [
        (
            "launch",
            json!({"kind": "launch", "app": "dev.phonedriver.testbed"}),
        ),
        (
            "open",
            json!({"kind": "open", "url": "dev.phonedriver.testbed://tab/form", "app": "dev.phonedriver.testbed"}),
        ),
    ] {
        let (source, fake) = FakeSource::of(FakeDevice::new(vec![tree_of(
            "dev.phonedriver.testbed",
            &["Notify me"],
        )]));
        fake.install(&[("dev.phonedriver.testbed", "phonedriver testbed")]);
        fake.launch(&AppId("com.launcher".into()), false)
            .await
            .unwrap();
        let (d, _home) = daemon(source);
        ok(&d, "default", "act", act_with(action)).await;
        let order = fake.order();
        let launched = order.iter().rposition(|o| *o == sent).unwrap();
        let before = order[..launched]
            .iter()
            .rev()
            .take_while(|o| **o == "tree")
            .count();
        assert_eq!(before, 0, "{sent}: {order:?}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_launch_waits_for_an_app_that_comes_to_the_front_late() {
    let (source, fake) = installed();
    fake.launch(&AppId("com.launcher".into()), false)
        .await
        .unwrap();
    fake.set_launch_takes(12);
    let (d, _home) = daemon(source);
    let started = tokio::time::Instant::now();
    let r = ok(
        &d,
        "default",
        "act",
        act_with(json!({"kind": "launch", "app": "Calculator"})),
    )
    .await;
    assert_eq!(r["summary"], "launched Calculator", "{r}");
    assert!(
        started.elapsed() > Duration::from_secs(2),
        "{:?}",
        started.elapsed()
    );
}

#[tokio::test(start_paused = true)]
async fn a_launch_whose_app_starts_slowly_still_settles_after_it_starts() {
    let (source, fake) = installed();
    fake.launch(&AppId("com.launcher".into()), false)
        .await
        .unwrap();
    fake.set_launch_takes(22);
    let (d, _home) = daemon(source);
    let started = tokio::time::Instant::now();
    let r = ok(
        &d,
        "default",
        "act",
        act_with(json!({"kind": "launch", "app": "Calculator"})),
    )
    .await;
    assert!(
        started.elapsed() > Duration::from_secs(6),
        "the start alone outlasts the settle timeout: {:?}",
        started.elapsed()
    );
    assert_eq!(r["settled"], true, "{r}");
    assert_eq!(r["summary"], "launched Calculator", "{r}");
}

#[tokio::test(start_paused = true)]
async fn a_restart_whose_stop_fails_does_not_say_the_app_was_restarted() {
    let (source, fake) = installed();
    let (d, _home) = daemon(source);
    fake.fail_app_ops(vec![Error::Transport {
        detail: "the app is still running".into(),
    }]);
    let e = d
        .call(
            "default",
            "act",
            act_with(json!({"kind": "launch", "app": "Calculator", "restart": true})),
        )
        .await
        .unwrap_err();
    assert!(
        e.message.contains("not restarted") && e.message.contains("still running"),
        "{}",
        e.message
    );
    assert!(
        !fake
            .calls()
            .iter()
            .any(|c| matches!(c, Call::Launch(_) | Call::Relaunch(_))),
        "{:?}",
        fake.calls()
    );
}

/// Issue #51: stopping the app was not enough. A screen another package had put in its task stayed in front of
/// every restart, so the launch itself asks for the first screen.
#[tokio::test(start_paused = true)]
async fn a_launch_with_restart_stops_the_app_first_and_asks_for_its_first_screen() {
    let (source, fake) = installed();
    let (d, _home) = daemon(source);
    let r = ok(
        &d,
        "default",
        "act",
        act_with(json!({"kind": "launch", "app": "Calculator", "restart": true})),
    )
    .await;
    assert!(
        r["summary"]
            .as_str()
            .unwrap()
            .starts_with("restarted Calculator"),
        "{r}"
    );
    let calls = fake.calls();
    let stop = calls
        .iter()
        .position(|c| matches!(c, Call::AppOp(phonedriver_core::device::AppOp::Stop, _)))
        .expect("a stop");
    let launch = calls
        .iter()
        .position(|c| matches!(c, Call::Relaunch(_)))
        .expect("a launch that asks for the first screen");
    assert!(stop < launch, "{calls:?}");

    ok(
        &d,
        "default",
        "act",
        act_with(json!({"kind": "launch", "app": "Calculator"})),
    )
    .await;
    assert!(
        matches!(fake.calls().last(), Some(Call::Launch(_))),
        "a plain launch keeps the app where it was: {:?}",
        fake.calls()
    );
}

#[tokio::test(start_paused = true)]
async fn the_first_taps_after_a_launch_wait_for_a_cold_app_that_reacts_after_900_ms() {
    let (source, fake) = installed();
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    ok(
        &d,
        "default",
        "act",
        act_with(json!({"kind": "launch", "app": "Calculator"})),
    )
    .await;
    let late = fake.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(900)).await;
        late.push_frame(big_frame(1));
    });
    let r = ok(&d, "default", "act", tap_point(10.0, 10.0)).await;
    assert_eq!(r["changed"], true, "{r}");
}

#[tokio::test(start_paused = true)]
async fn a_tap_whose_ripple_settles_before_the_next_page_draws_waits_for_the_page() {
    let (source, fake) =
        FakeSource::with(vec![tree_of("com.android.settings", &["Apps", "Battery"])]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let late = fake.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(30)).await;
        late.push_frame(big_frame(1));
        tokio::time::sleep(Duration::from_millis(670)).await;
        late.set_tree(tree_of(
            "com.android.settings",
            &["App launch", "Default apps"],
        ));
        late.push_frame(big_frame(2));
    });
    let r = ok(&d, "default", "act", tap_point(10.0, 120.0)).await;
    let text = r["observation"]["text"].as_str().unwrap();
    assert!(text.contains("Default apps"), "{r}");
}

#[tokio::test(start_paused = true)]
async fn a_new_screen_that_shows_two_buttons_first_is_read_once_the_rest_is_there() {
    let (source, fake) = FakeSource::with(vec![tree_of("com.photos", &["Share", "Edit", "Trash"])]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let late = fake.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(30)).await;
        late.set_tree(tree_of("com.photos", &["Cancel edits", "Save copy"]));
        late.push_frame(big_frame(1));
        tokio::time::sleep(Duration::from_millis(700)).await;
        late.set_tree(tree_of(
            "com.photos",
            &["Cancel edits", "Save copy", "Crop tab", "Adjust tab"],
        ));
    });
    let r = ok(&d, "default", "act", tap_point(10.0, 220.0)).await;
    let text = r["observation"]["text"].as_str().unwrap();
    assert!(text.contains("Crop tab"), "{r}");
}

#[tokio::test(start_paused = true)]
async fn a_new_screen_that_is_only_a_spinner_is_waited_for_past_four_seconds() {
    let spinner = || {
        let json = r#"{"windows":[{"id":1,"type":"application","package":"com.photos","bounds":[0,0,360,800]}],"nodes":[
            {"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"},
            {"p":0,"w":1,"cls":"android.widget.ProgressBar","desc":"in progress","b":[150,370,210,430],"f":"vVe"}]}"#;
        RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap()
    };
    let (source, fake) = FakeSource::with(vec![tree_of("com.photos", &["Share", "Edit", "Trash"])]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let late = fake.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(30)).await;
        late.set_tree(spinner());
        late.push_frame(big_frame(1));
        tokio::time::sleep(Duration::from_millis(6500)).await;
        late.set_tree(tree_of(
            "com.photos",
            &["Cancel edits", "Save copy", "Crop tab"],
        ));
    });
    let r = ok(&d, "default", "act", tap_point(10.0, 220.0)).await;
    let text = r["observation"]["text"].as_str().unwrap();
    assert!(text.contains("Crop tab"), "{r}");
}

#[tokio::test(start_paused = true)]
async fn a_list_that_keeps_growing_past_a_second_is_read_once_it_stops() {
    let (source, fake) = FakeSource::with(vec![tree_of("com.files", &["Storage"])]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    fake.on_gesture(|_| {
        let upto = |n: usize| {
            let rows: String = (0..n)
                .map(|i| {
                    let top = 100 + 40 * i;
                    format!(
                        r#",{{"p":0,"w":1,"cls":"android.widget.Button","text":"Folder {i}","b":[0,{top},360,{}],"f":"vVe","a":["tap"]}}"#,
                        top + 36
                    )
                })
                .collect();
            let json = format!(
                r#"{{"windows":[{{"id":1,"type":"application","package":"com.files","bounds":[0,0,360,800]}}],"nodes":[{{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}}{rows}]}}"#
            );
            RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
        };
        Some((1..=17).map(upto).collect())
    });
    let late = fake.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(30)).await;
        late.push_frame(big_frame(1));
    });
    let r = ok(&d, "default", "act", tap_point(10.0, 120.0)).await;
    let text = r["observation"]["text"].as_str().unwrap();
    assert!(text.contains("Folder 16"), "{r}");
}

#[tokio::test(start_paused = true)]
async fn a_tap_long_after_a_launch_still_reports_no_change_after_500_ms() {
    let (source, fake) = installed();
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    ok(
        &d,
        "default",
        "act",
        act_with(json!({"kind": "launch", "app": "Calculator"})),
    )
    .await;
    tokio::time::sleep(Duration::from_secs(60)).await;
    let late = fake.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(900)).await;
        late.push_frame(big_frame(1));
    });
    let r = ok(&d, "default", "act", tap_point(10.0, 10.0)).await;
    assert_eq!(r["changed"], false, "{r}");
}

#[tokio::test(start_paused = true)]
async fn a_launch_that_never_settles_still_answers_with_the_screen_lines_once_the_tree_has_them() {
    let hollow = || tree_of("com.android.calculator2", &[]);
    let (source, fake) = FakeSource::with(vec![
        hollow(),
        hollow(),
        hollow(),
        hollow(),
        tree_of("com.android.calculator2", &["Calculator", "7", "8"]),
    ]);
    fake.install(&[("com.android.calculator2", "Calculator")]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "apps", json!({})).await;
    tokio::time::sleep(Duration::from_millis(1)).await;
    let busy = fake.clone();
    tokio::spawn(async move {
        for seq in 1..400 {
            tokio::time::sleep(Duration::from_millis(50)).await;
            busy.push_frame(big_frame(seq));
        }
    });
    let r = ok(
        &d,
        "default",
        "act",
        act_with(json!({"kind": "launch", "app": "Calculator"})),
    )
    .await;
    assert_eq!(r["settled"], false, "{r}");
    let text = r["observation"]["text"].as_str().unwrap();
    assert!(text.contains("@e"), "{r}");
    assert!(text.contains("\"Calculator\""), "{r}");
}

fn fake_png() -> phonedriver_core::device::Image {
    let (w, h) = (360usize, 800usize);
    let frame = phonedriver_video::frame_store::Frame::from_i420(
        w as u32,
        h as u32,
        vec![128; w * h],
        vec![128; w * h / 4],
        vec![128; w * h / 4],
    );
    phonedriver_core::device::Image {
        width: w as u32,
        height: h as u32,
        format: phonedriver_core::device::ImageFormat::Png,
        bytes: phonedriver_video::image::encode_png(&frame, 1.0).unwrap(),
    }
}

/// Reading a screen's pixels (`pixels`, or a tree with no element list) turned on OCR for every fresh read of the
/// session, and a launch into an app with a full tree kept it on: each later tap paid a screenshot and OCR.
#[cfg(target_os = "macos")]
#[tokio::test]
async fn a_launch_leaves_the_last_apps_ocr_behind() {
    let (source, fake) = installed_with_pixels();
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({"pixels": true})).await;
    assert!(fake.order().contains(&"screenshot"));
    ok(
        &d,
        "default",
        "act",
        act_with(json!({"kind": "launch", "app": "Calculator"})),
    )
    .await;
    let before = fake.order().len();
    ok(&d, "default", "act", tap_ref("e1")).await;
    let after: Vec<&str> = fake.order()[before..].to_vec();
    assert!(!after.contains(&"screenshot"), "{after:?}");
}

#[tokio::test(start_paused = true)]
async fn a_screenshot_with_marks_is_taken_after_the_tree_it_is_marked_with() {
    let (source, fake) =
        FakeSource::of(FakeDevice::new(vec![tree(&["One"])]).with_screenshot(fake_png()));
    let (d, _home) = daemon(source);
    ok(&d, "default", "screenshot", json!({"marks": true})).await;
    assert_eq!(fake.order(), ["tree", "screenshot"]);
}

/// Issue #52: a whole screen is 411x914 when the agent wants one chart or one row. The crop says where it was cut
/// from, so a pixel of it is still a point to tap (D5).
#[tokio::test(start_paused = true)]
async fn a_screenshot_within_an_element_is_cut_to_it_with_a_margin_and_says_where_from() {
    let (source, fake) =
        FakeSource::of(FakeDevice::new(vec![tree(&["One", "Two"])]).with_screenshot(fake_png()));
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let r = ok(
        &d,
        "default",
        "screenshot",
        json!({"within": {"ref": "e2"}, "inline": true}),
    )
    .await;
    assert_eq!(
        (r["width"].as_u64(), r["height"].as_u64()),
        (Some(360), Some(76)),
        "{}",
        r["path"]
    );
    assert_eq!(r["origin"], json!({"x": 0.0, "y": 192.0}), "{}", r["path"]);
    assert_eq!(r["scale"], 1.0);
    let png = base64::Engine::decode(
        &base64::engine::general_purpose::STANDARD,
        r["data_b64"].as_str().unwrap(),
    )
    .unwrap();
    let decoder = png::Decoder::new(std::io::Cursor::new(png));
    let info = decoder.read_info().unwrap();
    assert_eq!((info.info().width, info.info().height), (360, 76));
    assert!(fake.calls().is_empty(), "a picture touches nothing");

    let r = ok(
        &d,
        "default",
        "screenshot",
        json!({"within": {"text": "One"}, "marks": true}),
    )
    .await;
    assert_eq!(
        r["marks"], 1,
        "only the marks inside the crop are counted: {r}"
    );
    let e = err(
        &d,
        "default",
        "screenshot",
        json!({"within": {"text": "Nope"}}),
    )
    .await;
    assert_eq!(e.code, -32007, "{e:?}");
    let e = err(
        &d,
        "default",
        "screenshot",
        json!({"within": {"point": {"x": 5, "y": 5}}}),
    )
    .await;
    assert_eq!(e.code, -32025, "{e:?}");
}

fn bar_tree() -> RawTree {
    let json = r#"{"windows":[{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}],"nodes":[
        {"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"},
        {"p":0,"w":1,"cls":"android.widget.LinearLayout","desc":"Toolbar","b":[0,0,360,64],"f":"vV"},
        {"p":1,"w":1,"cls":"android.widget.ImageButton","b":[8,8,56,56],"f":"vVe","a":["tap"]},
        {"p":1,"w":1,"cls":"android.widget.ImageButton","b":[64,8,112,56],"f":"vVe","a":["tap"]},
        {"p":0,"w":1,"cls":"android.widget.Button","text":"Save","b":[0,100,360,160],"f":"vVe","a":["tap"]},
        {"p":0,"w":1,"cls":"android.widget.ImageButton","b":[8,300,56,348],"f":"vVe","a":["tap"]}]}"#;
    RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap()
}

fn png_size(r: &Value) -> (u32, u32) {
    let png = base64::Engine::decode(
        &base64::engine::general_purpose::STANDARD,
        r["data_b64"].as_str().unwrap(),
    )
    .unwrap();
    let info = png::Decoder::new(std::io::Cursor::new(png))
        .read_info()
        .unwrap();
    (info.info().width, info.info().height)
}

/// D162: the controls the snapshot shows with no text, as one strip cut from one capture, read with the same tree
/// `marks` uses, and with `within` only those inside that element.
#[tokio::test(start_paused = true)]
async fn an_unlabeled_screenshot_is_one_strip_of_the_controls_with_no_label() {
    let (source, fake) =
        FakeSource::of(FakeDevice::new(vec![bar_tree()]).with_screenshot(fake_png()));
    let (d, _home) = daemon(source);
    let r = ok(
        &d,
        "default",
        "screenshot",
        json!({"unlabeled": true, "inline": true}),
    )
    .await;
    assert_eq!(r["unlabeled"], json!(["e2", "e3", "e5"]), "{r}");
    assert_eq!(fake.order(), ["tree", "screenshot"]);
    let (w, h) = png_size(&r);
    assert_eq!(
        (r["width"].as_u64(), r["height"].as_u64()),
        (Some(w.into()), Some(h.into()))
    );
    assert!(w <= 400 && w * h < 360 * 800 / 10, "{w}x{h}");
    assert!(r.get("origin").is_none() && r.get("marks").is_none(), "{r}");
    assert!(std::path::Path::new(r["path"].as_str().unwrap()).is_file());

    let r = ok(
        &d,
        "default",
        "screenshot",
        json!({"unlabeled": true, "within": {"text": "Toolbar"}}),
    )
    .await;
    assert_eq!(r["unlabeled"], json!(["e2", "e3"]), "{r}");
    let e = err(
        &d,
        "default",
        "screenshot",
        json!({"unlabeled": true, "within": {"point": {"x": 5, "y": 5}}}),
    )
    .await;
    assert_eq!(e.code, -32025, "{e:?}");
    let e = err(
        &d,
        "default",
        "screenshot",
        json!({"unlabeled": true, "marks": true}),
    )
    .await;
    assert_eq!(e.code, -32025, "{e:?}");
}

#[tokio::test(start_paused = true)]
async fn with_no_unlabeled_control_there_is_no_picture_and_no_capture() {
    let (source, fake) =
        FakeSource::of(FakeDevice::new(vec![tree(&["One", "Two"])]).with_screenshot(fake_png()));
    let (d, _home) = daemon(source);
    let r = ok(
        &d,
        "default",
        "screenshot",
        json!({"unlabeled": true, "inline": true}),
    )
    .await;
    assert_eq!(r["unlabeled"], json!([]), "{r}");
    assert_eq!(r["path"], "", "{r}");
    assert!(r.get("data_b64").is_none(), "{r}");
    assert_eq!(fake.order(), ["tree"], "nothing was captured");
    let r = ok(
        &d,
        "default",
        "screenshot",
        json!({"unlabeled": true, "within": {"text": "One"}}),
    )
    .await;
    assert_eq!(r["unlabeled"], json!([]), "{r}");
}

#[tokio::test(start_paused = true)]
async fn a_screenshot_whose_stream_was_gone_reconnects_once_and_answers() {
    let (source, fake) =
        FakeSource::of(FakeDevice::new(vec![tree(&["One"])]).with_screenshot(fake_png()));
    fake.fail_screenshots(vec![Error::DeviceGone {
        id: "fake:1".into(),
    }]);
    let (d, _home) = daemon(source);
    let r = ok(&d, "default", "screenshot", json!({})).await;
    assert_eq!(r["width"], 360, "{r}");
    assert_eq!(fake.order(), ["screenshot", "screenshot"]);
}

#[tokio::test(start_paused = true)]
async fn a_screenshot_that_is_gone_twice_is_an_error() {
    let (source, fake) =
        FakeSource::of(FakeDevice::new(vec![tree(&["One"])]).with_screenshot(fake_png()));
    let gone = || Error::DeviceGone {
        id: "fake:1".into(),
    };
    fake.fail_screenshots(vec![gone(), gone()]);
    let (d, _home) = daemon(source);
    let e = err(&d, "default", "screenshot", json!({})).await;
    assert_eq!(e.code, -32003, "{e:?}");
}

/// One connection of a phone, as the Android agent counts them: the phone's own screen is one lane, and the
/// agent gives it to a second connection only once the first is closed.
struct OneLane(Arc<FakeDevice>);

#[async_trait]
impl DeviceCore for OneLane {
    fn info(&self) -> &phonedriver_core::device::DeviceInfo {
        self.0.info()
    }
    fn events(&self) -> tokio::sync::broadcast::Receiver<DeviceEvent> {
        self.0.events()
    }
}

#[async_trait]
impl DeviceScreen for OneLane {
    async fn tree(&self) -> Result<RawTree, Error> {
        self.0.tree().await
    }
    fn frames(&self) -> Option<tokio::sync::watch::Receiver<FrameRef>> {
        self.0.frames()
    }
    async fn screenshot(
        &self,
        q: phonedriver_core::device::Quality,
    ) -> Result<phonedriver_core::device::Image, Error> {
        self.0.screenshot(q).await
    }
}

#[async_trait]
impl DeviceInput for OneLane {
    async fn gesture(&self, g: phonedriver_core::device::Gesture) -> Result<(), Error> {
        self.0.gesture(g).await
    }
    async fn key(&self, k: Key) -> Result<(), Error> {
        self.0.key(k).await
    }
    async fn button(&self, b: phonedriver_core::device::Button) -> Result<(), Error> {
        self.0.button(b).await
    }
    async fn text(&self, t: TextInput) -> Result<(), Error> {
        self.0.text(t).await
    }
    async fn clipboard(
        &self,
        op: phonedriver_core::device::ClipboardOp,
    ) -> Result<Option<String>, Error> {
        self.0.clipboard(op).await
    }
}

#[async_trait]
impl DeviceApps for OneLane {
    async fn open_url(&self, u: &Url, app: Option<&AppId>) -> Result<Option<AppId>, Error> {
        self.0.open_url(u, app).await
    }
    async fn apps(&self) -> Result<Vec<phonedriver_core::device::App>, Error> {
        self.0.apps().await
    }
    async fn launch(&self, app: &AppId, fresh: bool) -> Result<(), Error> {
        self.0.launch(app, fresh).await
    }
    async fn foreground(&self) -> Result<Option<AppId>, Error> {
        self.0.foreground().await
    }
}

impl DeviceObserve for OneLane {}

impl DeviceEnvironment for OneLane {}

impl DeviceFiles for OneLane {}

struct OneLaneSource {
    fake: Arc<FakeDevice>,
    open: Mutex<std::sync::Weak<OneLane>>,
}

#[async_trait]
impl DeviceSource for OneLaneSource {
    async fn list(&self) -> Result<Vec<Listed>, Error> {
        Ok(vec![Listed {
            id: "fake:1".into(),
            model: "Fake".into(),
            os: Some("FakeOS 1".into()),
            tier: "fake".into(),
            capabilities: self.fake.info().capabilities,
        }])
    }
    async fn connect(&self, _id: &str) -> Result<Arc<dyn Device>, Error> {
        let asked = tokio::time::Instant::now();
        while self.open.lock().unwrap().upgrade().is_some() {
            if asked.elapsed() >= Duration::from_secs(5) {
                return Err(Error::Refused {
                    detail: "lane the phone's own screen of this device is already open from this daemon"
                        .into(),
                });
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let lane = Arc::new(OneLane(self.fake.clone()));
        *self.open.lock().unwrap() = Arc::downgrade(&lane);
        Ok(lane)
    }
}

#[tokio::test(start_paused = true)]
async fn a_screenshot_whose_stream_was_gone_closes_its_connection_before_it_opens_the_next() {
    let fake = Arc::new(FakeDevice::new(vec![tree(&["One"])]).with_screenshot(fake_png()));
    fake.fail_screenshots(vec![Error::DeviceGone {
        id: "fake:1".into(),
    }]);
    let home = tempfile::tempdir().unwrap();
    let d = Daemon::new(
        Arc::new(OneLaneSource {
            fake: fake.clone(),
            open: Mutex::default(),
        }),
        Config {
            home: home.path().to_path_buf(),
        },
    );
    let r = ok(&d, "default", "screenshot", json!({})).await;
    assert_eq!(r["width"], 360, "{r}");
    assert_eq!(fake.order(), ["screenshot", "screenshot"]);
}

fn tree_of(package: &str, labels: &[&str]) -> RawTree {
    let mut nodes = vec![
        r#"{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}"#
            .to_string(),
    ];
    for (i, l) in labels.iter().enumerate() {
        let top = 100 + 100 * i as i32;
        nodes.push(format!(
            r#"{{"p":0,"w":1,"cls":"android.widget.Button","text":"{l}","b":[0,{top},360,{}],"f":"vVe","a":["tap"]}}"#,
            top + 60
        ));
    }
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"{package}","bounds":[0,0,360,800]}}],"nodes":[{}]}}"#,
        nodes.join(",")
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

#[tokio::test(start_paused = true)]
async fn opening_a_link_from_the_launcher_waits_for_another_app_to_come_to_the_front() {
    let home = || tree_of("com.launcher", &["Gmail", "Chrome"]);
    let (source, fake) = FakeSource::with(vec![
        home(),
        home(),
        home(),
        home(),
        tree_of("com.chrome", &["Stay signed out"]),
    ]);
    fake.launch(&AppId("com.launcher".into()), false)
        .await
        .unwrap();
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let r = ok(
        &d,
        "default",
        "act",
        act_with(json!({"kind": "open", "url": "https://example.org"})),
    )
    .await;
    let text = r["observation"]["text"].as_str().unwrap();
    assert!(text.contains("com.chrome"), "{text}");
    assert!(text.contains("Stay signed out"), "{text}");
}

fn web_tree(loaded: bool) -> RawTree {
    let page = if loaded {
        r#",{"p":1,"w":1,"cls":"android.view.View","text":"Example Domain","b":[0,100,360,160],"f":"vVe"}"#
    } else {
        ""
    };
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}}],"nodes":[
        {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},
        {{"p":0,"w":1,"cls":"android.webkit.WebView","b":[0,100,360,700],"f":"vVe"}}{page}]}}"#
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

#[tokio::test(start_paused = true)]
async fn an_action_that_opens_a_cold_webview_waits_up_to_ten_seconds_for_its_page() {
    let mut trees = vec![tree(&["Web"])];
    trees.extend(vec![web_tree(false); 70]);
    trees.push(web_tree(true));
    let (source, fake) = FakeSource::with(trees);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(100)).await;
        fake.push_frame(big_frame(1));
    });
    let r = ok(&d, "default", "act", tap_point(10.0, 10.0)).await;
    let text = r["observation"]["text"].as_str().unwrap();
    assert!(text.contains("Example Domain"), "{text}");
}

#[tokio::test(start_paused = true)]
async fn a_tap_the_pixels_barely_show_still_waits_for_the_web_view_it_opened() {
    let mut trees = vec![tree(&["Web"])];
    trees.extend(vec![web_tree(false); 20]);
    trees.push(web_tree(true));
    let (source, _fake) = FakeSource::with(trees);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let r = ok(&d, "default", "act", tap_point(10.0, 10.0)).await;
    let text = r["observation"]["text"].as_str().unwrap();
    assert!(text.contains("Example Domain"), "{text}");
}

fn password_screen(in_web_view: bool) -> RawTree {
    let parent = if in_web_view { 1 } else { 0 };
    let page = if in_web_view {
        r#"{"p":0,"w":1,"cls":"android.webkit.WebView","b":[0,0,360,800],"f":"vVe"},"#
    } else {
        ""
    };
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}}],"nodes":[
        {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},{page}
        {{"p":{parent},"w":1,"cls":"android.widget.EditText","hint":"Password","b":[0,100,360,160],"f":"vVeFE","a":["tap","set_text"]}}]}}"#
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

/// The screen changed by itself after the last reply, or the agent opened a web page after tapping a native screen: the
/// field a secret goes to is a web page's, which can never be set, so the secret must not be typed into it.
#[tokio::test(start_paused = true)]
async fn a_secret_for_a_field_that_became_a_web_page_s_is_refused() {
    for names_the_field in [true, false] {
        let (source, fake) = FakeSource::of(
            FakeDevice::new(vec![password_screen(false)])
                .with_id("sim:AAAA")
                .setting_fields(),
        );
        let (d, _home) = daemon(source);
        ok(&d, "default", "snapshot", json!({})).await;
        let mut action = json!({"kind": "type", "text": "hunter2", "secret": true});
        if names_the_field {
            action["into"] = json!({"text": "Password"});
        } else {
            ok(&d, "default", "act", tap_text("Password")).await;
        }
        fake.set_tree(password_screen(true));
        if !names_the_field {
            ok(&d, "default", "snapshot", json!({})).await;
        }
        let e = err(&d, "default", "act", json!({ "action": action })).await;
        assert_eq!(e.code, -32025, "{e:?}");
        assert!(
            !fake
                .calls()
                .iter()
                .any(|c| format!("{c:?}").contains("hunter2")),
            "{:?}",
            fake.calls()
        );
    }
}

fn launch_settings() -> Value {
    act_with(json!({"kind": "launch", "app": "Settings"}))
}

#[tokio::test(start_paused = true)]
async fn launch_waits_for_a_webview_to_have_children_before_the_first_snapshot() {
    let mut trees = vec![web_tree(false); 6];
    trees.push(web_tree(true));
    let (source, fake) = FakeSource::with(trees);
    fake.install(&[("com.android.settings", "Settings")]);
    let (d, _home) = daemon(source);
    let r = ok(&d, "default", "act", launch_settings()).await;
    let text = r["observation"]["text"].as_str().unwrap();
    assert!(text.contains("Example Domain"), "{text}");
}

#[tokio::test(start_paused = true)]
async fn launch_on_a_polled_device_waits_for_three_equal_node_counts_in_a_row() {
    let mut trees = vec![list_tree(&["Search"]); 4];
    trees.push(list_tree(&["Toolbar", "Search"]));
    let (source, fake) = FakeSource::polled(trees);
    fake.install(&[("com.android.settings", "Settings")]);
    let (d, _home) = daemon(source);
    let r = ok(&d, "default", "act", launch_settings()).await;
    let text = r["observation"]["text"].as_str().unwrap();
    assert!(text.contains("Toolbar"), "{text}");
}

#[tokio::test(start_paused = true)]
async fn launching_a_misspelled_app_is_not_found_and_names_the_close_app() {
    let (source, fake) = installed();
    let (d, _home) = daemon(source);
    let e = err(
        &d,
        "default",
        "act",
        act_with(json!({"kind": "launch", "app": "Calculatr"})),
    )
    .await;
    assert_eq!(e.code, -32017, "{e:?}");
    assert!(
        e.data["similar"].to_string().contains("Calculator"),
        "{e:?}"
    );
    assert!(fake.calls().is_empty());
}

#[tokio::test(start_paused = true)]
async fn launching_an_unknown_app_says_no_app_and_lists_apps_that_share_a_word() {
    let (source, fake) = FakeSource::with(vec![tree(&["One"])]);
    fake.install(&[
        ("dev.phonedriver.testbed", "Testbed"),
        ("com.apple.Preferences", "Settings"),
    ]);
    let (d, _home) = daemon(source);
    let e = err(
        &d,
        "default",
        "act",
        act_with(json!({"kind": "launch", "app": "testbed app"})),
    )
    .await;
    assert_eq!(e.code, -32017, "{e:?}");
    assert_eq!(e.message, "no app named \"testbed app\"");
    let hint = e.data["hint"].as_str().unwrap();
    assert!(hint.contains("Testbed (dev.phonedriver.testbed)"), "{hint}");
    assert!(!hint.contains("snapshot"), "{hint}");
}

#[tokio::test(start_paused = true)]
async fn launching_an_app_a_short_list_lacks_names_every_installed_app() {
    let (source, fake) = FakeSource::with(vec![tree(&["One"])]);
    fake.install(&[
        ("com.apple.reminders", "Reminders"),
        ("com.apple.Preferences", "Settings"),
        ("com.apple.mobilesafari", "Safari"),
    ]);
    let (d, _home) = daemon(source);
    let e = err(
        &d,
        "default",
        "act",
        act_with(json!({"kind": "launch", "app": "Notes"})),
    )
    .await;
    let hint = e.data["hint"].as_str().unwrap();
    assert!(hint.contains("Reminders, Safari, Settings"), "{hint}");
    assert!(!hint.contains("com.apple"), "{hint}");
}

async fn launch_refusal(apps: &[(&str, &str)], app: &str) -> (String, String) {
    let (source, fake) = FakeSource::with(vec![tree(&["One"])]);
    fake.install(apps);
    let (d, _home) = daemon(source);
    let e = err(
        &d,
        "default",
        "act",
        act_with(json!({"kind": "launch", "app": app})),
    )
    .await;
    assert_eq!(e.code, -32017, "{e:?}");
    (
        e.message.clone(),
        e.data["hint"].as_str().unwrap().to_string(),
    )
}

const GOOGLE_APPS: [(&str, &str); 3] = [
    ("com.google.android.deskclock", "Clock"),
    ("com.google.android.googlequicksearchbox", "Google"),
    ("com.google.android.contacts", "Contacts"),
];

#[tokio::test(start_paused = true)]
async fn a_package_that_is_not_installed_suggests_no_app_that_only_shares_a_word_of_it() {
    let (message, hint) = launch_refusal(&GOOGLE_APPS, "com.google.android.nothing.here").await;
    assert_eq!(message, "no app named \"com.google.android.nothing.here\"");
    assert!(!hint.contains("Google"), "{hint}");
    assert!(!hint.contains("Contacts"), "{hint}");
    assert!(hint.contains("phonedriver apps"), "{hint}");
}

#[tokio::test(start_paused = true)]
async fn a_package_with_a_typo_suggests_the_app_whose_package_it_nearly_is() {
    let (_, hint) = launch_refusal(&GOOGLE_APPS, "com.google.android.deskclok").await;
    assert!(
        hint.contains("Clock (com.google.android.deskclock)"),
        "{hint}"
    );
    assert!(!hint.contains("Google"), "{hint}");
    assert!(!hint.contains("Contacts"), "{hint}");
}

fn chrome_tree(page: Option<&str>) -> RawTree {
    let content = match page {
        Some(text) => format!(
            r#"{{"p":1,"w":1,"cls":"android.webkit.WebView","b":[0,100,360,800],"f":"vVe"}},
            {{"p":2,"w":1,"cls":"android.widget.TextView","text":"{text}","b":[0,120,360,160],"f":"vVe"}}"#
        ),
        None => r#"{"p":1,"w":1,"cls":"android.widget.FrameLayout","desc":"Web View","b":[0,100,360,800],"f":"vVeF"}"#.to_string(),
    };
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"com.android.chrome","bounds":[0,0,360,800]}}],"nodes":[
        {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},
        {{"p":0,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},
        {content}]}}"#
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

#[tokio::test(start_paused = true)]
async fn an_opened_page_is_in_the_reply_not_chromes_empty_web_view() {
    let mut trees: Vec<RawTree> = (0..12).map(|_| chrome_tree(None)).collect();
    trees.extend((0..4).map(|_| chrome_tree(Some("Android is a mobile operating system"))));
    let (source, _fake) = FakeSource::with(trees);
    let (d, _home) = daemon(source);
    let r = ok(
        &d,
        "default",
        "act",
        act_with(json!({"kind": "open", "url": "https://en.wikipedia.org/wiki/Android"})),
    )
    .await;
    let text = r["observation"]["text"].as_str().unwrap();
    assert!(text.contains("Android is a mobile operating system"), "{r}");
}

#[tokio::test(start_paused = true)]
async fn a_link_opened_in_the_browser_already_in_front_does_not_wait_for_the_browser_to_leave() {
    let mut trees: Vec<RawTree> = (0..2)
        .map(|_| chrome_tree(Some("Example Domain")))
        .collect();
    trees.extend((0..60).map(|_| chrome_tree(Some("Example Org"))));
    let (source, fake) = FakeSource::with(trees);
    let chrome = AppId("com.android.chrome".into());
    fake.launch(&chrome, false).await.unwrap();
    fake.set_url_handler(Some(chrome));
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let started = tokio::time::Instant::now();
    ok(
        &d,
        "default",
        "act",
        act_with(json!({"kind": "open", "url": "https://example.org"})),
    )
    .await;
    let took = started.elapsed();
    assert!(took < Duration::from_millis(1500), "{took:?}");
}

#[tokio::test(start_paused = true)]
async fn open_hands_the_url_to_the_device() {
    let (source, fake) = installed();
    let (d, _home) = daemon(source);
    ok(
        &d,
        "default",
        "act",
        act_with(json!({"kind": "open", "url": "https://example.com"})),
    )
    .await;
    assert_eq!(
        fake.calls(),
        vec![Call::OpenUrl(Url("https://example.com".into()), None)]
    );
}

#[tokio::test(start_paused = true)]
async fn open_with_an_app_hands_the_url_to_that_app() {
    let (source, fake) = installed();
    let (d, _home) = daemon(source);
    ok(
        &d,
        "default",
        "act",
        act_with(json!({"kind": "open", "url": "https://example.com", "app": "Settings"})),
    )
    .await;
    assert_eq!(
        fake.calls(),
        vec![Call::OpenUrl(
            Url("https://example.com".into()),
            Some(AppId("com.android.settings".into()))
        )]
    );
}

#[tokio::test(start_paused = true)]
async fn clear_taps_the_field_sets_its_value_to_nothing_and_verifies_it_is_empty() {
    let (source, fake) = FakeSource::with(vec![
        field_tree("hello", false),
        field_tree("hello", false),
        field_tree("", false),
    ]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let r = ok(
        &d,
        "default",
        "act",
        json!({"action": {"kind": "clear", "target": {"ref": "e1"}}}),
    )
    .await;
    assert_eq!(r["verified"], true, "{r}");
    assert_eq!(r["via"], "set");
    let calls = fake.calls();
    assert!(matches!(calls[0], Call::Gesture(_)), "{calls:?}");
    assert_eq!(
        calls[1],
        Call::Text(phonedriver_core::device::TextInput::SetValue(String::new()))
    );
}

/// `field_tree` as an API 37 emulator reads it while the keyboard slides in: the field is there, marked as not visible
/// to the user, and the keyboard has no window yet.
fn hidden_field_tree() -> RawTree {
    let mut tree = field_tree("hello", false);
    tree.nodes[1]
        .flags
        .remove(phonedriver_core::raw::NodeFlags::VISIBLE_TO_USER);
    tree
}

#[tokio::test(start_paused = true)]
async fn clear_waits_for_a_field_the_arriving_keyboard_hid_for_a_moment() {
    for target in [json!({"text": "Field"}), json!({"ref": "e1"})] {
        let mut trees = vec![field_tree("hello", false)];
        trees.extend(std::iter::repeat_with(hidden_field_tree).take(8));
        trees.extend([field_tree("hello", false), field_tree("", false)]);
        let (source, _fake) = FakeSource::with(trees);
        let (d, _home) = daemon(source);
        ok(&d, "default", "snapshot", json!({})).await;
        let clear = json!({"action": {"kind": "clear", "target": target}});
        let r = ok(&d, "default", "act", clear).await;
        assert_eq!(r["verified"], true, "{r}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_field_that_left_the_screen_or_stays_hidden_is_not_waited_for_for_long() {
    for (after, most) in [(tree(&["Other"]), 1), (hidden_field_tree(), 5)] {
        let (source, fake) = FakeSource::with(vec![field_tree("hello", false), after]);
        let (d, _home) = daemon(source);
        ok(&d, "default", "snapshot", json!({})).await;
        let began = tokio::time::Instant::now();
        let clear = json!({"action": {"kind": "clear", "target": {"text": "Field"}}});
        let e = err(&d, "default", "act", clear).await;
        assert_eq!(e.data["code_name"], "not_found", "{e:?}");
        assert!(began.elapsed().as_secs() < most, "{:?}", began.elapsed());
        assert!(fake.calls().is_empty(), "{:?}", fake.calls());
    }
}

/// What an API 37 emulator in three-button navigation reads for a few hundred milliseconds after a navigation: an
/// application window whose root has not come, or has no children yet.
fn windows_between_screens() -> [RawTree; 2] {
    let read = |nodes: &str| {
        let json = format!(
            r#"{{"windows":[{{"id":1,"type":"application","bounds":[0,0,360,800]}}],"nodes":[{nodes}]}}"#
        );
        RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
    };
    [
        read(""),
        read(r#"{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}"#),
    ]
}

fn unseen_tree(labels: &[&str]) -> RawTree {
    let mut unseen = tree(labels);
    for node in &mut unseen.nodes {
        node.flags
            .remove(phonedriver_core::raw::NodeFlags::VISIBLE_TO_USER);
    }
    unseen
}

#[tokio::test(start_paused = true)]
async fn a_snapshot_waits_for_a_tree_that_lists_nothing_for_a_moment() {
    let [no_root, empty_root] = windows_between_screens();
    for between in [no_root, empty_root, unseen_tree(&["Loaded"])] {
        for no_settle in [true, false] {
            let mut trees = vec![tree(&["Before"])];
            trees.extend(std::iter::repeat_n(between.clone(), 6));
            trees.push(tree(&["Loaded"]));
            let (source, _fake) = FakeSource::with(trees);
            let (d, _home) = daemon(source);
            ok(&d, "default", "snapshot", json!({"no_settle": true})).await;
            let r = ok(&d, "default", "snapshot", json!({"no_settle": no_settle})).await;
            assert!(r["text"].as_str().unwrap().contains("Loaded"), "{r}");
        }
    }
}

#[tokio::test(start_paused = true)]
async fn a_snapshot_of_a_screen_that_stays_unlisted_answers_after_a_few_seconds() {
    let [no_root, _] = windows_between_screens();
    let (source, _fake) = FakeSource::with(vec![no_root]);
    let (d, _home) = daemon(source);
    let began = tokio::time::Instant::now();
    ok(&d, "default", "snapshot", json!({"no_settle": true})).await;
    let took = began.elapsed();
    assert!(took.as_millis() >= 1500 && took.as_secs() < 4, "{took:?}");
}

#[tokio::test(start_paused = true)]
async fn clear_on_a_device_that_cannot_set_values_taps_the_field_and_backspaces_what_it_holds() {
    let (source, fake) = FakeSource::of(
        FakeDevice::new(vec![
            field_tree("hello", false),
            field_tree("hello", false),
            field_tree("", false),
        ])
        .lacking(Capabilities::TEXT_SET),
    );
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let r = ok(
        &d,
        "default",
        "act",
        json!({"action": {"kind": "clear", "target": {"ref": "e1"}}}),
    )
    .await;
    assert_eq!(r["verified"], true, "{r}");
    assert!(
        r["summary"].as_str().unwrap().starts_with("cleared @e1"),
        "{r}"
    );
    let calls = fake.calls();
    assert!(matches!(calls[0], Call::Gesture(_)), "{calls:?}");
    assert_eq!(
        calls[1],
        Call::Text(phonedriver_core::device::TextInput::Keystrokes(
            "\u{8}".repeat(5)
        ))
    );
}

#[tokio::test(start_paused = true)]
async fn clear_reports_not_verified_when_the_field_still_holds_text() {
    let (source, _) = FakeSource::with(vec![field_tree("stuck", false)]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let r = ok(
        &d,
        "default",
        "act",
        json!({"action": {"kind": "clear", "target": {"ref": "e1"}}}),
    )
    .await;
    assert_eq!(r["verified"], false, "{r}");
}

#[tokio::test(start_paused = true)]
async fn clipboard_sets_and_reads_the_device_clipboard_and_the_trace_keeps_neither() {
    let (source, _) = FakeSource::with(vec![]);
    let (d, home) = daemon(source);
    let r = ok(&d, "default", "clipboard", json!({"set": "clip-secret-1"})).await;
    assert_eq!(r, json!({}));
    let r = ok(&d, "default", "clipboard", json!({})).await;
    assert_eq!(r["text"], "clip-secret-1");
    assert!(!trace_text(home.path()).contains("clip-secret-1"));
}

fn screen(on: bool, locked: bool, secure: bool) -> phonedriver_core::device::ScreenState {
    phonedriver_core::device::ScreenState {
        on,
        locked,
        secure,
        focused: true,
        assumed: false,
    }
}

/// A lock screen Android reports while System UI restarts, on a device with no lock set (D778).
fn assumed_lock() -> phonedriver_core::device::ScreenState {
    phonedriver_core::device::ScreenState {
        assumed: true,
        ..screen(true, true, false)
    }
}

#[tokio::test(start_paused = true)]
async fn an_assumed_lock_screen_is_waited_out_and_nothing_is_swiped() {
    let (source, fake) = FakeSource::with(vec![tree(&["One"])]);
    fake.set_screen(assumed_lock());
    let (d, _home) = daemon(source);
    let back = fake.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(8)).await;
        back.set_screen(screen(true, false, false));
    });
    let r = ok(&d, "default", "act", tap_point(10.0, 10.0)).await;
    assert!(r.get("unlocked").is_none(), "{r}");
    let gestures = fake
        .calls()
        .iter()
        .filter(|c| matches!(c, Call::Gesture(_)))
        .count();
    assert_eq!(gestures, 1, "{:?}", fake.calls());
}

#[tokio::test(start_paused = true)]
async fn an_assumed_lock_screen_that_stays_is_not_called_a_locked_device() {
    let (source, fake) = FakeSource::with(vec![tree(&["One"])]);
    fake.set_screen(assumed_lock());
    let (d, _home) = daemon(source);
    let e = err(&d, "default", "act", tap_point(10.0, 10.0)).await;
    assert!(
        e.message
            .contains("Android reports a lock screen though no PIN, pattern or password is set"),
        "{}",
        e.message
    );
    assert!(!e.message.contains("The device is locked"), "{}", e.message);
    assert!(fake.calls().is_empty(), "{:?}", fake.calls());
}

#[tokio::test(start_paused = true)]
async fn a_dark_screen_is_woken_before_the_action_and_the_reply_says_so() {
    let (source, fake) = FakeSource::with(vec![tree(&["One"])]);
    fake.set_screen(screen(false, false, false));
    let (d, _home) = daemon(source);
    let r = ok(&d, "default", "act", tap_point(10.0, 10.0)).await;
    assert_eq!(r["woke"], true, "{r}");
    assert!(r.get("unlocked").is_none(), "{r}");
    let calls = fake.calls();
    assert_eq!(calls[0], Call::Wake, "{calls:?}");
    assert!(matches!(calls[1], Call::Gesture(_)), "{calls:?}");
    let r = ok(&d, "default", "act", tap_point(10.0, 10.0)).await;
    assert!(r.get("woke").is_none(), "an awake screen is not woken: {r}");
}

/// D580: the reply for a dark screen pointed at `screenshot`, which a dark screen cannot give.
#[tokio::test(start_paused = true)]
async fn a_snapshot_of_a_dark_screen_says_the_screen_is_off() {
    let (source, fake) = FakeSource::with(vec![tree(&[])]);
    fake.set_screen(screen(false, false, false));
    let (d, _home) = daemon(source);
    let r = ok(&d, "default", "snapshot", json!({})).await;
    let text = r["text"].as_str().unwrap();
    assert!(
        text.ends_with(
            "hint: the screen is off, so there is nothing to list; any action wakes it first, such as `press home`"
        ),
        "{r}"
    );
    assert_ne!(r["empty"], true, "{r}");
    assert!(
        fake.calls().is_empty(),
        "a snapshot wakes nothing: {:?}",
        fake.calls()
    );
}

#[tokio::test(start_paused = true)]
async fn the_power_state_is_read_once_for_taps_in_quick_succession() {
    let (source, fake) = FakeSource::with(vec![tree(&["One"])]);
    let (d, _home) = daemon(source);
    for _ in 0..3 {
        ok(&d, "default", "act", tap_point(10.0, 10.0)).await;
    }
    assert_eq!(fake.screen_reads(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_device_that_pushes_its_power_state_is_asked_once_and_again_only_after_it_says_so() {
    let (source, fake) = FakeSource::with(vec![tree(&["One"])]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "act", tap_point(10.0, 10.0)).await;
    fake.emit(phonedriver_core::device::DeviceEvent::WindowChanged { package: None });
    tokio::time::sleep(std::time::Duration::from_secs(30)).await;
    ok(&d, "default", "act", tap_point(10.0, 10.0)).await;
    assert_eq!(fake.screen_reads(), 1);
    fake.emit(phonedriver_core::device::DeviceEvent::Locked(false));
    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    ok(&d, "default", "act", tap_point(10.0, 10.0)).await;
    assert_eq!(fake.screen_reads(), 2);
}

#[tokio::test(start_paused = true)]
async fn the_power_state_is_read_again_after_a_window_event_a_pause_or_a_lock_press() {
    let (source, fake) =
        FakeSource::of(FakeDevice::new(vec![tree(&["One"])]).lacking(Capabilities::POWER_EVENTS));
    let (d, _home) = daemon(source);
    ok(&d, "default", "act", tap_point(10.0, 10.0)).await;
    fake.emit(phonedriver_core::device::DeviceEvent::WindowChanged { package: None });
    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    ok(&d, "default", "act", tap_point(10.0, 10.0)).await;
    assert_eq!(fake.screen_reads(), 2);
    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    ok(&d, "default", "act", tap_point(10.0, 10.0)).await;
    assert_eq!(fake.screen_reads(), 3);
    ok(
        &d,
        "default",
        "act",
        json!({"action": {"kind": "press", "key": "lock"}}),
    )
    .await;
    ok(&d, "default", "act", tap_point(10.0, 10.0)).await;
    assert_eq!(fake.screen_reads(), 4);
}

#[tokio::test(start_paused = true)]
async fn a_swipe_only_keyguard_is_swiped_away_before_the_action() {
    let (source, fake) = FakeSource::with(vec![tree(&["One"])]);
    fake.set_screen(screen(true, true, false));
    let (d, _home) = daemon(source);
    let r = ok(&d, "default", "act", tap_point(10.0, 10.0)).await;
    assert_eq!(r["unlocked"], true, "{r}");
    let calls = fake.calls();
    assert_eq!(calls.len(), 2, "{calls:?}");
    let Call::Gesture(swipe) = &calls[0] else {
        panic!("{calls:?}")
    };
    let path = &swipe.fingers[0];
    assert!(path.last().unwrap().at.y < path[0].at.y, "{swipe:?}");
    assert!(matches!(calls[1], Call::Gesture(_)));
}

/// Seen on an iOS 26.5 Simulator after `press lock`: a swipe from 90% of the height did not open the lock screen (it
/// opens for one that starts on the home indicator), and a tap sent as soon as the lock was gone reached nothing (D355).
#[tokio::test(start_paused = true)]
async fn a_locked_simulator_is_swiped_open_from_its_bottom_edge_and_given_time_before_the_action() {
    async fn run(id: &str) -> (f32, std::time::Duration) {
        let (source, fake) = FakeSource::of(FakeDevice::new(vec![tree(&["One"])]).with_id(id));
        fake.set_screen(screen(true, true, false));
        let (d, _home) = daemon(source);
        let began = tokio::time::Instant::now();
        let r = ok(&d, "default", "act", tap_point(10.0, 10.0)).await;
        assert_eq!(r["unlocked"], true, "{r}");
        let calls = fake.calls();
        let Call::Gesture(swipe) = &calls[0] else {
            panic!("{calls:?}")
        };
        (swipe.fingers[0][0].at.y, began.elapsed())
    }
    let (phone_y, phone_took) = run("android:emulator-5554").await;
    let (sim_y, sim_took) = run("sim:FAKE").await;
    assert!(sim_y > phone_y + 20.0, "{sim_y} against {phone_y}");
    assert!(
        sim_took >= phone_took + std::time::Duration::from_millis(900),
        "{sim_took:?} against {phone_took:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_pin_keyguard_fails_needs_user_unlock_and_sends_no_input() {
    let (source, fake) = FakeSource::with(vec![tree(&["One"])]);
    fake.set_screen(screen(false, true, true));
    let (d, _home) = daemon(source);
    let e = err(&d, "default", "act", tap_point(10.0, 10.0)).await;
    assert_eq!(e.code, -32005, "{e:?}");
    assert_eq!(e.data["action"]["kind"], "unlock_device", "{e:?}");
    assert_eq!(fake.calls(), vec![Call::Wake]);
}

#[tokio::test(start_paused = true)]
async fn pressing_lock_does_not_wake_the_screen_first() {
    let (source, fake) = FakeSource::with(vec![tree(&["One"])]);
    fake.set_screen(screen(false, false, false));
    let (d, _home) = daemon(source);
    ok(
        &d,
        "default",
        "act",
        json!({"action": {"kind": "press", "key": "lock"}}),
    )
    .await;
    assert_eq!(
        fake.calls(),
        vec![Call::Button(phonedriver_core::device::Button::Lock)]
    );
}

fn keyboard_tree() -> RawTree {
    let json = r#"{"windows":[
        {"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]},
        {"id":2,"type":"input_method","package":"com.google.ime","bounds":[0,500,360,800]}],
      "nodes":[
        {"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"},
        {"p":0,"w":1,"cls":"android.widget.EditText","desc":"Field","b":[0,100,360,160],"f":"vVeEF","a":["tap","set_text"]},
        {"p":0,"w":1,"cls":"android.widget.Button","text":"Send","b":[0,600,360,660],"f":"vVe","a":["tap"]},
        {"p":0,"w":1,"cls":"android.widget.Button","text":"Cancel","b":[0,300,360,360],"f":"vVe","a":["tap"]},
        {"p":-1,"w":2,"cls":"android.inputmethodservice.SoftInputWindow","b":[0,500,360,800],"f":"vVe"}]}"#;
    RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap()
}

#[tokio::test(start_paused = true)]
async fn a_submit_that_leaves_the_keyboard_up_says_so_and_how_to_close_it() {
    let (source, fake) = FakeSource::polled(vec![keyboard_tree()]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let r = ok(
        &d,
        "default",
        "act",
        json!({"action": {"kind": "type", "text": "Gym", "submit": true}}),
    )
    .await;
    assert!(
        fake.calls().contains(&Call::Key(Key::Enter)),
        "{:?}",
        fake.calls()
    );
    let summary = r["summary"].as_str().unwrap();
    assert!(
        summary.ends_with("and enter left the keyboard up (`press hide-keyboard` closes it)"),
        "{summary}"
    );
    let r = ok(
        &d,
        "default",
        "act",
        json!({"action": {"kind": "type", "text": "Gym"}}),
    )
    .await;
    assert!(!r["summary"].as_str().unwrap().contains("keyboard"), "{r}");
}

fn half_covered_tree() -> RawTree {
    let json = r#"{"windows":[
        {"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]},
        {"id":2,"type":"input_method","package":"com.google.ime","bounds":[0,500,360,800]}],
      "nodes":[
        {"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"},
        {"p":0,"w":1,"cls":"androidx.recyclerview.widget.RecyclerView","b":[0,80,360,800],"f":"vVeS","a":["scroll_down","scroll_up"]},
        {"p":1,"w":1,"cls":"android.widget.EditText","desc":"Last name","b":[0,100,360,160],"f":"vVeEF","a":["tap","set_text"]},
        {"p":1,"w":1,"cls":"android.widget.Button","text":"add phone","b":[0,470,360,530],"f":"vVe","a":["tap"]},
        {"p":1,"w":1,"cls":"android.widget.Button","text":"add email","b":[0,495,360,555],"f":"vVe","a":["tap"]},
        {"p":-1,"w":2,"cls":"android.inputmethodservice.SoftInputWindow","b":[0,500,360,800],"f":"vVe"}]}"#;
    RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap()
}

#[tokio::test(start_paused = true)]
async fn a_row_the_keyboard_half_covers_is_tapped_above_the_keyboard_and_a_sliver_is_under_it() {
    let (source, fake) = FakeSource::with(vec![half_covered_tree()]);
    let (d, _home) = daemon(source);
    let snap = ok(&d, "default", "snapshot", json!({})).await;
    let text = snap["text"].as_str().unwrap();
    let phone = text.lines().find(|l| l.contains("add phone")).unwrap();
    assert!(!phone.contains("under-keyboard"), "{phone}");
    let email = text.lines().find(|l| l.contains("add email")).unwrap();
    assert!(email.ends_with("under-keyboard"), "{email}");
    ok(
        &d,
        "default",
        "act",
        json!({"action": {"kind": "tap", "target": {"text": "add phone"}}, "settle": false}),
    )
    .await;
    let Some(Call::Gesture(g)) = fake.calls().into_iter().next() else {
        panic!("{:?}", fake.calls())
    };
    let y = g.fingers[0][0].at.y;
    assert!(
        (470.0..500.0).contains(&y),
        "the tap must land above the keyboard: {y}"
    );
    let e = err(
        &d,
        "default",
        "act",
        json!({"action": {"kind": "tap", "target": {"text": "add email"}}}),
    )
    .await;
    assert_eq!(e.data["behind_keyboard"], true, "{e:?}");
    assert_eq!(
        fake.calls()[1..],
        [Call::Button(phonedriver_core::device::Button::Back)],
        "a keyboard that stays is not tapped through"
    );
}

fn form_tree(keyboard: bool, phone_y: Option<f32>) -> RawTree {
    let ime = if keyboard {
        r#",{"id":2,"type":"input_method","package":"com.google.ime","bounds":[0,500,360,800]}"#
    } else {
        ""
    };
    let phone = phone_y.map_or(String::new(), |y| {
        format!(
            r#",{{"p":1,"w":1,"cls":"android.widget.EditText","desc":"Phone (Mobile)","b":[0,{y},360,{}],"f":"vVeE","a":["tap","set_text"]}}"#,
            y + 60.0
        )
    });
    let keys = if keyboard {
        r#",{"p":-1,"w":2,"cls":"android.inputmethodservice.SoftInputWindow","b":[0,500,360,800],"f":"vVe"}"#
    } else {
        ""
    };
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}}{ime}],
      "nodes":[
        {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},
        {{"p":0,"w":1,"cls":"androidx.recyclerview.widget.RecyclerView","b":[0,80,360,800],"f":"vVeS","a":["scroll_down","scroll_up"]}},
        {{"p":1,"w":1,"cls":"android.widget.EditText","desc":"First name","b":[0,100,360,160],"f":"vVeE{}","a":["tap","set_text"]}}{phone}{keys}]}}"#,
        if keyboard { "F" } else { "" }
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

#[tokio::test(start_paused = true)]
async fn type_into_a_field_the_keyboard_pushed_out_of_the_list_scrolls_it_back_and_types_there() {
    let (source, fake) = FakeSource::with(vec![form_tree(false, Some(600.0))]);
    let (d, _home) = daemon(source);
    let snap = ok(&d, "default", "snapshot", json!({})).await;
    let phone = snap["text"]
        .as_str()
        .unwrap()
        .lines()
        .find(|l| l.contains("\"Phone (Mobile)\""))
        .and_then(|l| l.trim_start().split(' ').next())
        .unwrap()
        .trim_start_matches('@')
        .to_string();
    fake.set_tree(form_tree(true, None));
    ok(&d, "default", "snapshot", json!({})).await;
    fake.on_gesture(|g| {
        let path = &g.fingers[0];
        let moved = path.first()?.at.y - path.last()?.at.y;
        (moved > 20.0).then(|| vec![form_tree(true, Some(300.0))])
    });
    let r = ok(
        &d,
        "default",
        "act",
        json!({"action": {"kind": "type", "text": "555 0199", "into": {"ref": phone}}}),
    )
    .await;
    let summary = r["summary"].as_str().unwrap();
    assert!(summary.contains("Phone (Mobile)"), "{r}");
    assert!(summary.contains("scrolled"), "{r}");
    let calls = fake.calls();
    let drag = calls
        .iter()
        .position(|c| matches!(c, Call::Gesture(g) if g.fingers[0].len() > 2))
        .unwrap_or_else(|| panic!("no drag: {calls:?}"));
    let text = calls
        .iter()
        .position(|c| matches!(c, Call::Text(_)))
        .unwrap_or_else(|| panic!("nothing typed: {calls:?}"));
    assert!(drag < text, "{calls:?}");
    let text = r["observation"]["text"].as_str().unwrap();
    assert!(
        text.contains("Phone (Mobile)"),
        "the agent sees the field: {text}"
    );
}

#[tokio::test(start_paused = true)]
async fn type_into_the_text_of_a_field_the_keyboard_pushed_out_scrolls_it_back_too() {
    let (source, fake) = FakeSource::with(vec![form_tree(false, Some(600.0))]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    fake.set_tree(form_tree(true, None));
    ok(&d, "default", "snapshot", json!({})).await;
    fake.on_gesture(|g| {
        let path = &g.fingers[0];
        let moved = path.first()?.at.y - path.last()?.at.y;
        (moved > 20.0).then(|| vec![form_tree(true, Some(300.0))])
    });
    let r = ok(
        &d,
        "default",
        "act",
        json!({"action": {"kind": "type", "text": "555 0199", "into": {"text": "phone (mobile)"}}}),
    )
    .await;
    assert!(
        r["summary"]
            .as_str()
            .unwrap()
            .starts_with("scrolled down 1 time to"),
        "{r}"
    );
    let e = err(
        &d,
        "default",
        "act",
        json!({"action": {"kind": "type", "text": "x", "into": {"text": "Fax"}}}),
    )
    .await;
    assert_eq!(e.data["code_name"], "not_found", "{e:?}");
}

#[tokio::test(start_paused = true)]
async fn a_field_that_renames_itself_once_typed_into_is_named_by_its_new_ref() {
    let field = |label: &str, value: &str, focused: bool| {
        let json = format!(
            r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}}],"nodes":[
            {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},
            {{"p":0,"w":1,"cls":"android.widget.EditText","desc":"{label}","text":"{value}","b":[0,100,360,160],"f":"vVeE{}","a":["tap","set_text"]}}]}}"#,
            if focused { "F" } else { "" }
        );
        RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
    };
    let (source, fake) = FakeSource::with(vec![field("Phone (Mobile)", "", false)]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let after = field("Phone", "555", true);
    fake.on_gesture(move |_| Some(vec![after.clone()]));
    let r = ok(
        &d,
        "default",
        "act",
        json!({"action": {"kind": "type", "text": "555", "into": {"ref": "e1"}}}),
    )
    .await;
    assert_eq!(r["verified"], true, "{r}");
    let text = r["observation"]["text"].as_str().unwrap();
    let new = text
        .lines()
        .find(|l| l.contains("textbox \"Phone\""))
        .and_then(|l| l.split_whitespace().next())
        .unwrap_or_else(|| panic!("{text}"));
    assert!(
        r["summary"]
            .as_str()
            .unwrap()
            .ends_with(&format!("into {new}")),
        "{r}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_scroll_with_the_keyboard_up_drags_above_the_keyboard() {
    let (source, fake) = FakeSource::with(vec![half_covered_tree()]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    ok(
        &d,
        "default",
        "act",
        json!({"action": {"kind": "scroll", "direction": "down"}, "settle": false}),
    )
    .await;
    let Some(Call::Gesture(g)) = fake.calls().into_iter().next() else {
        panic!("{:?}", fake.calls())
    };
    let ys: Vec<f32> = g.fingers[0].iter().map(|p| p.at.y).collect();
    assert!(ys.iter().all(|y| *y < 500.0), "{ys:?}");
}

#[tokio::test(start_paused = true)]
async fn a_tap_on_a_disabled_button_fails_at_once_and_a_point_tap_still_goes() {
    let json = r#"{"windows":[{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}],"nodes":[
        {"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"},
        {"p":0,"w":1,"cls":"android.widget.Button","text":"Add","b":[300,40,360,90],"f":"vV","a":["tap"]}]}"#;
    let disabled = RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap();
    let (source, fake) = FakeSource::with(vec![disabled]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let started = tokio::time::Instant::now();
    let e = err(&d, "default", "act", tap_text("Add")).await;
    assert_eq!(e.data["code_name"], "disabled", "{e:?}");
    assert!(e.message.contains("disabled"), "{e:?}");
    assert_eq!(started.elapsed(), Duration::ZERO);
    assert!(fake.calls().is_empty(), "{:?}", fake.calls());
    ok(&d, "default", "act", json!({"action": {"kind": "tap", "target": {"point": {"x": 330.0, "y": 65.0}}}, "settle": false})).await;
    assert_eq!(fake.calls().len(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_tap_on_a_button_under_the_keyboard_hides_the_keyboard_and_then_taps_it() {
    let (source, fake) = FakeSource::with(vec![keyboard_tree()]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let watch = fake.clone();
    tokio::spawn(async move {
        loop {
            if watch
                .calls()
                .contains(&Call::Button(phonedriver_core::device::Button::Back))
            {
                watch.set_tree(tree(&["Field", "Cancel", "Send"]));
                watch.push_frame(big_frame(1));
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    });
    let r = ok(&d, "default", "act", tap_text("Send")).await;
    assert!(
        r["summary"]
            .as_str()
            .unwrap()
            .starts_with("hid the keyboard, then tapped"),
        "{r}"
    );
    let taps: Vec<f32> = fake
        .calls()
        .iter()
        .filter_map(|c| match c {
            Call::Gesture(g) => Some(g.fingers[0][0].at.y),
            _ => None,
        })
        .collect();
    assert_eq!(
        taps,
        [330.0],
        "the tap goes where Send is once the keyboard is gone"
    );
}

#[tokio::test(start_paused = true)]
async fn a_button_under_the_keyboard_is_marked_and_a_tap_on_it_fails_off_screen_with_a_way_out() {
    let (source, fake) = FakeSource::with(vec![keyboard_tree()]);
    let (d, _home) = daemon(source);
    let snap = ok(&d, "default", "snapshot", json!({})).await;
    let text = snap["text"].as_str().unwrap();
    assert!(text.contains("keyboard shown"), "{text}");
    let send = text.lines().find(|l| l.contains("\"Send\"")).unwrap();
    assert!(send.ends_with("under-keyboard"), "{send}");
    let cancel = text.lines().find(|l| l.contains("\"Cancel\"")).unwrap();
    assert!(!cancel.contains("under-keyboard"), "{cancel}");

    let e = err(
        &d,
        "default",
        "act",
        json!({"action": {"kind": "tap", "target": {"text": "Send"}}}),
    )
    .await;
    assert_eq!(e.code, -32009, "{e:?}");
    assert_eq!(e.data["behind_keyboard"], true, "{e:?}");
    assert!(e.message.contains("under the keyboard"), "{e:?}");
    let hint = e.data["hint"].as_str().unwrap();
    assert!(
        hint.contains("press hide-keyboard") && hint.contains("scroll"),
        "{hint}"
    );
    assert_eq!(
        fake.calls(),
        [Call::Button(phonedriver_core::device::Button::Back)],
        "it tried to hide the keyboard, which stayed, and did not tap"
    );

    ok(
        &d,
        "default",
        "act",
        json!({"action": {"kind": "tap", "target": {"text": "Cancel"}}}),
    )
    .await;
    assert_eq!(fake.calls().len(), 2);
}

async fn wait_with_frames(
    d: &Daemon,
    fake: &FakeDevice,
    params: Value,
    frames_at_ms: &[u64],
) -> Result<Value, RpcError> {
    let driver = async {
        let mut last = 0;
        for (i, at) in frames_at_ms.iter().enumerate() {
            tokio::time::sleep(Duration::from_millis(at - last)).await;
            last = *at;
            fake.push_frame(big_frame(i as u64 + 1));
        }
    };
    let (r, ()) = tokio::join!(d.call("default", "wait", params), driver);
    r
}

#[tokio::test(start_paused = true)]
async fn wait_for_text_reads_the_tree_once_per_frame_that_changed_and_returns_when_it_appears() {
    let (source, fake) = FakeSource::with(vec![
        tree(&["One"]),
        tree(&["One"]),
        tree(&["One"]),
        tree(&["One", "Two"]),
    ]);
    let (d, _home) = daemon(source);
    let r = wait_with_frames(
        &d,
        &fake,
        json!({"condition": {"appears": {"text": "Two"}}, "timeout_ms": 5000}),
        &[400, 800, 1200],
    )
    .await
    .unwrap();
    assert!(
        r["summary"]
            .as_str()
            .unwrap()
            .contains("after 4 tree reads"),
        "{r}"
    );
    assert!(
        r["observation"]["text"]
            .as_str()
            .unwrap()
            .contains("\"Two\""),
        "{r}"
    );
}

#[tokio::test(start_paused = true)]
async fn wait_for_a_text_already_on_screen_returns_after_one_read() {
    let (source, _) = FakeSource::with(vec![tree(&["Row 640"])]);
    let (d, _home) = daemon(source);
    let r = ok(
        &d,
        "default",
        "wait",
        json!({"condition": {"appears": {"text": "Row 640"}}}),
    )
    .await;
    assert!(
        r["summary"].as_str().unwrap().contains("after 1 tree read"),
        "{r}"
    );
}

#[tokio::test(start_paused = true)]
async fn wait_gone_returns_when_the_text_leaves() {
    let (source, fake) = FakeSource::with(vec![tree(&["Loading", "Done"]), tree(&["Done"])]);
    let (d, _home) = daemon(source);
    let r = wait_with_frames(
        &d,
        &fake,
        json!({"condition": {"gone": {"text": "Loading"}}, "timeout_ms": 5000}),
        &[1000],
    )
    .await
    .unwrap();
    assert!(r["summary"].as_str().unwrap().contains("gone"), "{r}");
    assert!(
        !r["observation"]["text"]
            .as_str()
            .unwrap()
            .contains("Loading"),
        "{r}"
    );
}

#[tokio::test(start_paused = true)]
async fn wait_for_text_that_never_shows_times_out_naming_the_condition_and_reads_once() {
    let (source, _) = FakeSource::with(vec![tree(&["One"])]);
    let (d, _home) = daemon(source);
    let started = tokio::time::Instant::now();
    let e = err(
        &d,
        "default",
        "wait",
        json!({"condition": {"appears": {"text": "Never"}}, "timeout_ms": 500}),
    )
    .await;
    assert_eq!(e.code, -32013, "{e:?}");
    assert!(e.message.contains("\"Never\""), "{e:?}");
    assert!(started.elapsed() < Duration::from_millis(700));
}

#[tokio::test(start_paused = true)]
async fn snapshot_within_a_ref_renders_only_that_subtree_and_a_missing_ref_is_stale() {
    let (source, _) = FakeSource::with(vec![tree(&["One", "Two"])]);
    let (d, _home) = daemon(source);
    let all = ok(&d, "default", "snapshot", json!({})).await;
    assert!(all["text"].as_str().unwrap().contains("\"Two\""));
    let one = ok(&d, "default", "snapshot", json!({"within": "e1"})).await;
    let text = one["text"].as_str().unwrap();
    assert!(
        text.contains("\"One\"") && !text.contains("\"Two\""),
        "{text}"
    );
    let e = err(&d, "default", "snapshot", json!({"within": "e99"})).await;
    assert_eq!(e.code, -32006, "{e:?}");
}

#[tokio::test(start_paused = true)]
async fn a_text_shared_by_an_inert_label_and_one_field_resolves_to_the_field() {
    let json = r#"{"windows":[{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}],"nodes":[
        {"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"},
        {"p":0,"w":1,"cls":"android.view.View","desc":"Name","b":[0,100,360,130],"f":"vVe"},
        {"p":0,"w":1,"cls":"android.widget.EditText","desc":"Name","b":[0,140,360,200],"f":"vVeE","a":["tap","set_text"]},
        {"p":0,"w":1,"cls":"android.widget.Button","text":"Same","b":[0,300,360,360],"f":"vVe","a":["tap"]},
        {"p":0,"w":1,"cls":"android.widget.Button","text":"Same","b":[0,400,360,460],"f":"vVe","a":["tap"]}]}"#;
    let tree = RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap();
    let (source, fake) = FakeSource::with(vec![tree]);
    let (d, _home) = daemon(source);
    ok(
        &d,
        "default",
        "act",
        json!({"action": {"kind": "tap", "target": {"text": "Name"}}}),
    )
    .await;
    let Call::Gesture(g) = &fake.calls()[0] else {
        panic!()
    };
    assert_eq!(
        g.fingers[0][0].at.y, 170.0,
        "the tap goes to the field, not the label"
    );
    let e = err(
        &d,
        "default",
        "act",
        json!({"action": {"kind": "tap", "target": {"text": "Same"}}}),
    )
    .await;
    assert_eq!(e.code, -32008, "two buttons are still ambiguous: {e:?}");
}

#[tokio::test(start_paused = true)]
async fn press_back_on_a_device_with_one_way_back_presses_the_button_and_has_no_via() {
    let (source, fake) = FakeSource::with(vec![tree(&["A"])]);
    let (d, _home) = daemon(source);
    let r = ok(
        &d,
        "s",
        "act",
        json!({"action": {"kind": "press", "key": "back"}, "settle": false}),
    )
    .await;
    assert!(r.get("via").is_none(), "{r}");
    assert!(
        fake.calls()
            .contains(&Call::Button(phonedriver_core::device::Button::Back))
    );
}

/// A device that polls for frames (no `FRAMES`) and whose gestures take 400 ms to be confirmed, like the iOS runner.
struct SlowPolled {
    inner: Arc<FakeDevice>,
    info: phonedriver_core::device::DeviceInfo,
    after: RawTree,
}

#[async_trait]
impl DeviceCore for SlowPolled {
    fn info(&self) -> &phonedriver_core::device::DeviceInfo {
        &self.info
    }
    fn events(&self) -> tokio::sync::broadcast::Receiver<DeviceEvent> {
        self.inner.events()
    }
}

#[async_trait]
impl DeviceScreen for SlowPolled {
    async fn tree(&self) -> Result<RawTree, Error> {
        let moved = self
            .inner
            .frames()
            .is_some_and(|f| f.borrow().changed_area_pt2 > 0.0);
        if moved {
            Ok(self.after.clone())
        } else {
            self.inner.tree().await
        }
    }
    fn frames(&self) -> Option<tokio::sync::watch::Receiver<FrameRef>> {
        self.inner.frames()
    }
    async fn screenshot(
        &self,
        q: phonedriver_core::device::Quality,
    ) -> Result<phonedriver_core::device::Image, Error> {
        self.inner.screenshot(q).await
    }
}

#[async_trait]
impl DeviceInput for SlowPolled {
    async fn gesture(&self, g: phonedriver_core::device::Gesture) -> Result<(), Error> {
        tokio::time::sleep(Duration::from_millis(400)).await;
        self.inner.gesture(g).await
    }
    async fn key(&self, k: phonedriver_core::device::Key) -> Result<(), Error> {
        self.inner.key(k).await
    }
    async fn button(&self, b: phonedriver_core::device::Button) -> Result<(), Error> {
        self.inner.button(b).await
    }
    async fn text(&self, t: phonedriver_core::device::TextInput) -> Result<(), Error> {
        self.inner.text(t).await
    }
    async fn clipboard(
        &self,
        op: phonedriver_core::device::ClipboardOp,
    ) -> Result<Option<String>, Error> {
        self.inner.clipboard(op).await
    }
}

#[async_trait]
impl DeviceApps for SlowPolled {
    async fn open_url(
        &self,
        u: &phonedriver_core::device::Url,
        app: Option<&AppId>,
    ) -> Result<Option<AppId>, Error> {
        self.inner.open_url(u, app).await
    }
    async fn apps(&self) -> Result<Vec<phonedriver_core::device::App>, Error> {
        self.inner.apps().await
    }
    async fn launch(
        &self,
        app: &phonedriver_core::device::AppId,
        fresh: bool,
    ) -> Result<(), Error> {
        self.inner.launch(app, fresh).await
    }
    async fn foreground(&self) -> Result<Option<phonedriver_core::device::AppId>, Error> {
        self.inner.foreground().await
    }
}

impl DeviceObserve for SlowPolled {}

impl DeviceEnvironment for SlowPolled {}

impl DeviceFiles for SlowPolled {}

struct OneDevice(Arc<dyn Device>);

#[async_trait]
impl DeviceSource for OneDevice {
    async fn list(&self) -> Result<Vec<Listed>, Error> {
        Ok(vec![Listed {
            id: "fake:1".into(),
            model: "Fake".into(),
            os: None,
            tier: "polled".into(),
            capabilities: self.0.info().capabilities,
        }])
    }
    async fn connect(&self, _id: &str) -> Result<Arc<dyn Device>, Error> {
        Ok(self.0.clone())
    }
}

#[tokio::test(start_paused = true)]
async fn on_a_polled_device_the_first_change_window_starts_when_the_input_is_delivered() {
    let fake = Arc::new(FakeDevice::new(vec![tree(&["One", "Two", "Three"])]));
    let mut info = fake.info().clone();
    info.capabilities -= Capabilities::FRAMES;
    let slow = Arc::new(SlowPolled {
        inner: fake.clone(),
        info,
        after: tree(&["One", "Two", "Three!"]),
    });
    let home = tempfile::tempdir().unwrap();
    let d = Daemon::new(
        Arc::new(OneDevice(slow)),
        Config {
            home: home.path().to_path_buf(),
        },
    );
    ok(&d, "default", "snapshot", json!({})).await;
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(650)).await;
        fake.push_frame(big_frame(1));
    });
    let r = ok(&d, "default", "act", tap_point(10.0, 10.0)).await;
    assert_eq!(r["changed"], true, "{r}");
    assert!(
        r["observation"]["text"]
            .as_str()
            .unwrap()
            .contains("Three!"),
        "{r}"
    );
}

#[tokio::test(start_paused = true)]
async fn health_reads_the_tree_and_times_the_next_frame() {
    let (source, fake) = FakeSource::with(vec![tree(&["One"])]);
    let (d, _home) = daemon(source);
    let probe = {
        let d = d.clone();
        tokio::spawn(async move { ok(&d, "doctor", "health", json!({})).await })
    };
    tokio::time::sleep(Duration::from_millis(150)).await;
    fake.push_frame(big_frame(1));
    let r = probe.await.unwrap();
    assert_eq!(r["id"], "fake:1", "{r}");
    assert_eq!(r["model"], "Fake");
    assert_eq!(r["os"], "FakeOS 1");
    let ms = r["frames_ms"].as_u64().expect("a frame arrived");
    assert!(ms < 1000, "{r}");
}

#[tokio::test(start_paused = true)]
async fn health_says_null_when_no_frame_arrives_within_a_second() {
    let (source, _fake) = FakeSource::with(vec![tree(&["One"])]);
    let (d, _home) = daemon(source);
    let r = ok(&d, "doctor", "health", json!({})).await;
    assert!(r["frames_ms"].is_null(), "{r}");
    assert_eq!(r["id"], "fake:1");
}

fn ime_tree(shown: bool) -> RawTree {
    let keyboard_window = if shown {
        r#",{"id":2,"type":"input_method","bounds":[0,500,360,800]}"#
    } else {
        ""
    };
    let keyboard_node = if shown {
        r#",{"p":-1,"w":2,"cls":"android.widget.FrameLayout","b":[0,500,360,800],"f":"vVe"}"#
    } else {
        ""
    };
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}}{keyboard_window}],"nodes":[
        {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},
        {{"p":0,"w":1,"cls":"android.widget.EditText","text":"","desc":"Field","b":[0,100,360,160],"f":"vVeEF","a":["tap","set_text"]}}{keyboard_node}]}}"#
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

fn covered_tree() -> RawTree {
    let json = r#"{"windows":[{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}],"nodes":[
        {"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"},
        {"p":0,"w":1,"cls":"androidx.recyclerview.widget.RecyclerView","b":[0,90,360,800],"f":"vVeS","a":["scroll_down"]},
        {"p":1,"w":1,"cls":"android.widget.Button","text":"Developer","b":[0,760,360,820],"f":"vVe","a":["tap"]},
        {"p":1,"w":1,"cls":"android.widget.Button","text":"Privacy","b":[0,100,360,160],"f":"vVe","a":["tap"]},
        {"p":0,"w":1,"cls":"androidx.appcompat.widget.Toolbar","desc":"Toolbar","b":[0,700,360,800],"f":"vVe"},
        {"p":4,"w":1,"cls":"android.widget.EditText","text":"","desc":"Search","b":[10,720,350,780],"f":"vVeE","a":["tap","set_text"]},
        {"p":0,"w":1,"cls":"android.widget.Button","text":"Back","b":[10,30,60,74],"f":"vVe","a":["tap"]},
        {"p":0,"w":1,"cls":"androidx.appcompat.widget.Toolbar","desc":"Toolbar","b":[0,50,360,98],"f":"vVe"}]}"#;
    RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap()
}

#[tokio::test(start_paused = true)]
async fn tapping_a_row_whose_center_is_under_a_floating_toolbar_is_off_screen_with_a_scroll_hint() {
    let (source, fake) = FakeSource::with(vec![covered_tree()]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let e = err(&d, "default", "act", tap_text("Developer")).await;
    assert_eq!(e.code, -32009, "{e:?}");
    assert!(e.message.contains("under the Toolbar"), "{}", e.message);
    assert!(
        e.data["hint"].as_str().unwrap().contains("scroll down"),
        "{}",
        e.data["hint"]
    );
    assert!(fake.calls().is_empty(), "{:?}", fake.calls());
    ok(&d, "default", "act", tap_text("Privacy")).await;
    ok(&d, "default", "act", tap_text("Search")).await;
    assert_eq!(
        fake.calls().len(),
        2,
        "an element inside the toolbar is tappable"
    );
    ok(&d, "default", "act", tap_text("Back")).await;
    assert_eq!(
        fake.calls().len(),
        3,
        "a bar button outside any list is never under a toolbar (iOS 26 contact card)"
    );
}

fn toolbar_list(row_top: i32, label: &str) -> RawTree {
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}}],"nodes":[
        {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},
        {{"p":0,"w":1,"cls":"androidx.recyclerview.widget.RecyclerView","b":[0,100,360,800],"f":"vVeS","a":["scroll_down"]}},
        {{"p":1,"w":1,"cls":"android.widget.Button","text":"{label}","b":[0,{row_top},360,{}],"f":"vVe","a":["tap"]}},
        {{"p":0,"w":1,"cls":"androidx.appcompat.widget.Toolbar","desc":"Toolbar","b":[0,700,360,800],"f":"vVe"}},
        {{"p":3,"w":1,"cls":"android.widget.Button","text":"Dictate","b":[10,720,60,780],"f":"vVe","a":["tap"]}}]}}"#,
        row_top + 40
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

#[tokio::test(start_paused = true)]
async fn scroll_until_keeps_going_while_the_target_is_under_the_toolbar() {
    let (source, fake) = FakeSource::with(vec![
        toolbar_list(750, "Developer"),
        toolbar_list(400, "Developer"),
    ]);
    let (d, _home) = daemon(source);
    let r = ok(
        &d,
        "default",
        "act",
        scroll(json!({"until": {"text": "Developer"}})),
    )
    .await;
    assert!(
        r["summary"].as_str().unwrap().contains("down 1 time to"),
        "{}",
        r["summary"]
    );
    assert_eq!(fake.calls().len(), 1);
}

fn screen_sized_toolbar(row_top: i32) -> RawTree {
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}}],"nodes":[
        {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},
        {{"p":0,"w":1,"cls":"androidx.recyclerview.widget.RecyclerView","b":[0,0,360,800],"f":"vVeS","a":["scroll_down"]}},
        {{"p":1,"w":1,"cls":"android.widget.Button","text":"Display","b":[0,{row_top},360,{}],"f":"vVe","a":["tap"]}},
        {{"p":0,"w":1,"cls":"androidx.appcompat.widget.Toolbar","desc":"Toolbar","b":[0,0,360,800],"f":"vVe"}}]}}"#,
        row_top + 40
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

/// iOS 27 Settings on an iPhone 13 Pro Max (2026-11-29): the floating search bar's container is a `Toolbar` the size of
/// the screen, and every row was refused as under it.
#[tokio::test(start_paused = true)]
async fn a_toolbar_the_size_of_the_screen_covers_no_row() {
    let (source, fake) = FakeSource::with(vec![screen_sized_toolbar(400)]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    ok(&d, "default", "act", tap_text("Display")).await;
    assert_eq!(fake.calls().len(), 1, "{:?}", fake.calls());
    let r = ok(
        &d,
        "default",
        "act",
        scroll(json!({"until": {"text": "Display"}})),
    )
    .await;
    assert!(
        r["summary"].as_str().unwrap().contains("already on screen"),
        "{}",
        r["summary"]
    );
    assert_eq!(fake.calls().len(), 1, "{:?}", fake.calls());
}

/// Chrome on the API 37 emulator showing a page with a fixed bottom bar (`position: fixed`, like Instagram's tab bar),
/// scrolled by `scroll` CSS pixels: 0 leaves the sixth row of tiles under the bar, 17 shows a 15 pt strip of it above
/// the bar, 68 shows its upper half.
fn chrome_fixed_bar(scroll: u32) -> RawTree {
    let json = match scroll {
        0 => include_str!("../../core/tests/fixtures/android/chrome_fixed_bar.json"),
        17 => include_str!("../../core/tests/fixtures/android/chrome_fixed_bar_strip.json"),
        _ => include_str!("../../core/tests/fixtures/android/chrome_fixed_bar_half.json"),
    };
    RawTree::from_android_json(json, Scale { density: 2.625 }).unwrap()
}

fn tapped_y(call: &Call) -> f32 {
    match call {
        Call::Gesture(g) => g.fingers[0][0].at.y,
        other => panic!("not a tap: {other:?}"),
    }
}

#[tokio::test(start_paused = true)]
async fn a_tile_under_a_pages_fixed_bar_is_tapped_where_it_shows_or_scrolled_clear() {
    let (source, fake) = FakeSource::with(vec![chrome_fixed_bar(17)]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    ok(&d, "default", "act", tap_text("Post 16")).await;
    let y = tapped_y(&fake.calls()[0]);
    assert!(
        (2171.0 / 2.625..2210.0 / 2.625).contains(&y),
        "the tap is in the strip above the bar: {y}"
    );

    let (source, fake) = FakeSource::with(vec![chrome_fixed_bar(0)]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let e = err(&d, "default", "act", tap_text("Post 16")).await;
    assert_eq!(e.code, -32009, "{e:?}");
    assert!(e.message.contains("under the page's bar"), "{}", e.message);
    assert!(
        e.data["hint"].as_str().unwrap().contains("scroll down"),
        "{}",
        e.data["hint"]
    );
    assert!(fake.calls().is_empty(), "{:?}", fake.calls());
    ok(&d, "default", "act", tap_text("Profile")).await;
    assert_eq!(fake.calls().len(), 1, "the bar's own links are tappable");
}

#[tokio::test(start_paused = true)]
async fn scroll_until_keeps_going_while_a_pages_fixed_bar_covers_the_target() {
    let (source, fake) = FakeSource::with(vec![chrome_fixed_bar(17), chrome_fixed_bar(68)]);
    let (d, _home) = daemon(source);
    let r = ok(
        &d,
        "default",
        "act",
        scroll(json!({"until": {"text": "Post 16"}})),
    )
    .await;
    assert!(
        r["summary"].as_str().unwrap().contains("down 1 time to"),
        "{}",
        r["summary"]
    );
    assert_eq!(fake.calls().len(), 1);
}

fn tap_text(text: &str) -> Value {
    json!({"action": {"kind": "tap", "target": {"text": text}}})
}

fn press_key(key: &str) -> Value {
    json!({"action": {"kind": "press", "key": key}})
}

#[tokio::test(start_paused = true)]
async fn press_landscape_and_portrait_turn_the_screen_and_an_unknown_key_lists_them() {
    use phonedriver_core::device::Button;
    let (source, fake) = FakeSource::with(vec![tree(&["A"])]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "act", press_key("landscape")).await;
    ok(&d, "default", "act", press_key("portrait")).await;
    let turned: Vec<Call> = fake
        .calls()
        .into_iter()
        .filter(|c| matches!(c, Call::Button(_)))
        .collect();
    assert_eq!(
        turned,
        [
            Call::Button(Button::Landscape),
            Call::Button(Button::Portrait)
        ]
    );
    let e = err(&d, "default", "act", press_key("sideways")).await;
    let valid = e.data["valid"].to_string();
    assert!(
        valid.contains("\"landscape\"") && valid.contains("\"portrait\""),
        "{valid}"
    );
}

/// On the test iPhone's no-install tier `press back` and `press hide-keyboard` overflowed the daemon's stack:
/// `button(Back)` called `back()`, whose default calls `button(Back)` (decision D267). Every key a press accepts
/// answers through the layers every device is wrapped in, with the keyboard shown and hidden.
#[tokio::test(start_paused = true)]
async fn every_key_a_press_accepts_answers_through_every_layer() {
    for shown in [true, false] {
        let (source, _) = FakeSource::with(vec![ime_tree(shown)]);
        let (d, _home) = daemon(source);
        let e = err(&d, "default", "act", press_key("sideways")).await;
        let keys: Vec<String> = serde_json::from_value(e.data["valid"].clone()).unwrap();
        assert!(keys.len() > 10, "{keys:?}");
        for key in keys {
            let answered = tokio::time::timeout(
                Duration::from_secs(60),
                d.call("default", "act", press_key(&key)),
            )
            .await;
            match answered {
                Ok(Ok(_)) => {}
                Ok(Err(e)) => assert!(
                    e.data["code_name"] == "unsupported" || e.data["code_name"] == "user_stopped",
                    "{key}: {e:?}"
                ),
                Err(_) => panic!("{key} did not answer"),
            }
        }
    }
}

#[tokio::test(start_paused = true)]
async fn press_hide_keyboard_hides_a_shown_keyboard_and_says_how() {
    let (source, fake) = FakeSource::with(vec![ime_tree(true), ime_tree(false)]);
    let (d, _home) = daemon(source);
    let r = ok(&d, "default", "act", press_key("hide-keyboard")).await;
    assert!(
        r["summary"].as_str().unwrap().contains("hid the keyboard"),
        "{r}"
    );
    assert!(
        fake.calls()
            .contains(&Call::Button(phonedriver_core::device::Button::Back))
    );
    assert!(!r["observation"]["header"]["keyboard"].is_object(), "{r}");
}

#[tokio::test(start_paused = true)]
async fn hiding_the_keyboard_says_so_in_one_line_instead_of_listing_what_it_covered() {
    let hidden = {
        let json = r#"{"windows":[
            {"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}],
          "nodes":[
            {"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"},
            {"p":0,"w":1,"cls":"android.widget.EditText","desc":"Field","b":[0,100,360,160],"f":"vVeEF","a":["tap","set_text"]},
            {"p":0,"w":1,"cls":"android.widget.Button","text":"Send","b":[0,600,360,660],"f":"vVe","a":["tap"]},
            {"p":0,"w":1,"cls":"android.widget.Button","text":"Cancel","b":[0,300,360,360],"f":"vVe","a":["tap"]}]}"#;
        RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap()
    };
    let (source, _fake) = FakeSource::with(vec![keyboard_tree(), keyboard_tree(), hidden]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let r = ok(&d, "default", "act", press_key("hide-keyboard")).await;
    let text = r["observation"]["text"].as_str().unwrap();
    assert!(
        text.lines().any(|l| l == "keyboard hidden") && !text.contains("under-keyboard"),
        "{text}"
    );
}

fn dialog_tree() -> RawTree {
    let json = r#"{"windows":[{"id":2,"type":"application","package":"com.example","bounds":[0,300,360,500]}],"nodes":[
        {"p":-1,"w":2,"cls":"android.widget.FrameLayout","b":[0,300,360,500],"f":"vVe"},
        {"p":0,"w":2,"cls":"android.widget.TextView","text":"Force stop?","b":[0,300,360,340],"f":"vVe"},
        {"p":0,"w":2,"cls":"android.widget.Button","text":"Cancel","b":[0,400,180,460],"f":"vVe","a":["tap"]},
        {"p":0,"w":2,"cls":"android.widget.Button","text":"OK","b":[180,400,360,460],"f":"vVe","a":["tap"]}]}"#;
    RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap()
}

#[tokio::test(start_paused = true)]
async fn a_dialog_that_closes_is_told_as_the_screen_being_back_not_as_a_new_screen() {
    let screen = || {
        tree(&[
            "One", "Two", "Three", "Four", "Five", "Six", "Seven", "Eight",
        ])
    };
    let mut trees = vec![screen()];
    trees.extend((0..4).map(|_| dialog_tree()));
    trees.extend((0..4).map(|_| screen()));
    let (source, fake) = FakeSource::with(trees);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let pusher = tokio::spawn({
        let fake = fake.clone();
        async move {
            for seq in 1..=2 {
                tokio::time::sleep(Duration::from_millis(100)).await;
                fake.push_frame(big_frame(seq));
                tokio::time::sleep(Duration::from_secs(3)).await;
            }
        }
    });
    let open = ok(&d, "default", "act", tap_point(10.0, 10.0)).await;
    let shown = open["observation"]["text"].as_str().unwrap();
    assert!(shown.contains("Force stop?"), "{shown}");
    let close = ok(&d, "default", "act", tap_point(10.0, 10.0)).await;
    pusher.abort();
    let text = close["observation"]["text"].as_str().unwrap();
    assert_eq!(close["observation"]["kind"], "diff", "{close}");
    assert_eq!(
        text, "the screen before the last one is back, unchanged",
        "{text}"
    );
}

/// A screen, a dialog over it, and the screen back, as an app that crashes lands on one the agent has seen.
async fn crash_back_to_a_seen_screen(
    replies: usize,
) -> (Arc<Daemon>, Arc<FakeDevice>, tempfile::TempDir, Vec<Value>) {
    let screen = || {
        tree(&[
            "One", "Two", "Three", "Four", "Five", "Six", "Seven", "Eight",
        ])
    };
    let mut trees = vec![screen()];
    for turn in 0..replies {
        let next = || {
            if turn % 2 == 0 {
                dialog_tree()
            } else {
                screen()
            }
        };
        trees.extend((0..4).map(|_| next()));
    }
    let (source, fake) = FakeSource::with(trees);
    let (d, home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let pusher = tokio::spawn({
        let fake = fake.clone();
        async move {
            for seq in 1..60 {
                tokio::time::sleep(Duration::from_millis(100)).await;
                fake.push_frame(big_frame(seq));
                tokio::time::sleep(Duration::from_secs(3)).await;
            }
        }
    });
    let mut said = Vec::new();
    for turn in 0..replies {
        if turn == 1 {
            fake.answer_logs(phonedriver_core::device::LogReply {
                text: String::new(),
                crash: Some("java.lang.IllegalStateException: planted".into()),
                pid: Some(41),
            });
        }
        said.push(ok(&d, "default", "act", tap_point(10.0, 10.0)).await);
    }
    pusher.abort();
    (d, fake, home, said)
}

#[tokio::test(start_paused = true)]
async fn a_tap_that_crashes_back_to_a_screen_the_agent_has_seen_names_the_crash() {
    let (_d, _fake, _home, said) = crash_back_to_a_seen_screen(2).await;
    let back = &said[1];
    assert_eq!(back["observation"]["kind"], "diff", "{back}");
    assert_eq!(
        back["crashed"]["what"], "java.lang.IllegalStateException: planted",
        "{back}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_crash_one_reply_has_named_is_not_said_again_by_the_next_action() {
    let (_d, _fake, _home, said) = crash_back_to_a_seen_screen(4).await;
    assert!(said[1]["crashed"].is_object(), "{}", said[1]);
    for later in &said[2..] {
        assert!(later["crashed"].is_null(), "{later}");
    }
}

/// A phone on `com.example` that is on the home screen from its third read on, with a crash in its log.
async fn crashes_under_a_wait(then: RawTree) -> (Arc<Daemon>, tempfile::TempDir) {
    let app = || tree_of("com.example", &["Loading"]);
    let (source, fake) = FakeSource::with(vec![app(), app(), then]);
    let (d, home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    fake.answer_logs(phonedriver_core::device::LogReply {
        text: String::new(),
        crash: Some("java.lang.IllegalStateException: planted".into()),
        pid: Some(41),
    });
    (d, home)
}

#[tokio::test(start_paused = true)]
async fn a_wait_the_app_crashes_out_of_names_the_crash() {
    let launcher = || tree_of("com.launcher", &["Gmail"]);
    for condition in [
        json!({"gone": {"text": "Loading"}}),
        json!({"appears": {"text": "Gmail"}}),
    ] {
        let (d, _home) = crashes_under_a_wait(launcher()).await;
        let p = json!({"condition": condition, "timeout_ms": 2000});
        let r = ok(&d, "default", "wait", p).await;
        assert_eq!(r["crashed"]["app"], "com.example", "{r}");
    }
    let (d, _home) = crashes_under_a_wait(launcher()).await;
    let p = json!({"condition": {"appears": {"text": "Done"}}, "timeout_ms": 2000});
    let e = err(&d, "default", "wait", p).await;
    assert_eq!(e.data["fault"]["app"], "com.example", "{}", e.data);
}

#[tokio::test(start_paused = true)]
async fn a_wait_that_ends_in_the_app_it_began_in_reads_no_crash() {
    let (d, _home) = crashes_under_a_wait(tree_of("com.example", &["Done"])).await;
    let p = json!({"condition": {"appears": {"text": "Done"}}, "timeout_ms": 2000});
    let r = ok(&d, "default", "wait", p).await;
    assert!(r["crashed"].is_null(), "{r}");
}

#[tokio::test(start_paused = true)]
async fn press_hide_keyboard_with_no_keyboard_sends_nothing_because_back_would_leave_the_screen() {
    let (source, fake) = FakeSource::with(vec![ime_tree(false)]);
    let (d, _home) = daemon(source);
    let r = ok(&d, "default", "act", press_key("hide-keyboard")).await;
    assert!(
        r["summary"].as_str().unwrap().contains("already hidden"),
        "{r}"
    );
    assert!(fake.calls().is_empty(), "{:?}", fake.calls());
}

/// Test iPhone: right after a `type` the runner listed no keyboard for up to a second while the field was focused and
/// the keyboard was up, and `press hide-keyboard` answered `keyboard already hidden` and left it there.
#[tokio::test(start_paused = true)]
async fn press_hide_keyboard_gives_a_focused_field_a_moment_to_show_a_keyboard_the_tree_does_not_list_yet()
 {
    let (source, fake) = FakeSource::with(vec![
        ime_tree(false),
        ime_tree(false),
        ime_tree(true),
        ime_tree(false),
    ]);
    let (d, _home) = daemon(source);
    let r = ok(&d, "default", "act", press_key("hide-keyboard")).await;
    assert!(
        r["summary"].as_str().unwrap().contains("hid the keyboard"),
        "{r}"
    );
    assert!(
        fake.calls()
            .contains(&Call::Button(phonedriver_core::device::Button::Back))
    );
}

fn ime_tree_with_send(shown: bool) -> RawTree {
    let keyboard = if shown {
        r#",{"id":2,"type":"input_method","bounds":[0,500,360,800]}"#
    } else {
        ""
    };
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}}{keyboard}],"nodes":[
        {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},
        {{"p":0,"w":1,"cls":"android.widget.EditText","text":"","desc":"Field","b":[0,100,360,160],"f":"vVeEF","a":["tap","set_text"]}},
        {{"p":0,"w":1,"cls":"android.widget.Button","text":"Send","b":[0,600,360,660],"f":"vVe","a":["tap"]}}]}}"#
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

/// Test iPhone: after a `type` the runner listed no keyboard for up to a second while it was up, so a tap on a button
/// under it went through to the keyboard and the reply said `tapped`.
#[tokio::test(start_paused = true)]
async fn a_tap_waits_for_a_keyboard_the_tree_stopped_listing_while_a_field_is_still_focused() {
    let (source, fake) = FakeSource::with(vec![
        ime_tree_with_send(true),
        ime_tree_with_send(false),
        ime_tree_with_send(true),
        ime_tree_with_send(false),
    ]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    ok(&d, "default", "act", tap_text("Send")).await;
    let calls = fake.calls();
    let back = calls
        .iter()
        .position(|c| *c == Call::Button(phonedriver_core::device::Button::Back));
    let tap = calls.iter().position(|c| matches!(c, Call::Gesture(_)));
    assert!(back.is_some() && back < tap, "{calls:?}");
}

/// Test iPhone: a tap sent 260 ms after the first read that listed the keyboard reached the tab bar while the keyboard
/// was still lifting it, and the tab did not change (2 of 60 runs); one sent after the keyboard stopped did (58 of 60).
#[tokio::test(start_paused = true)]
async fn a_tap_on_an_iphone_waits_for_a_keyboard_that_has_only_just_been_listed_to_stop_moving() {
    let elapsed = |id: &'static str| async move {
        let (source, _) = FakeSource::of(
            FakeDevice::new(vec![ime_tree_with_send(false), ime_tree_with_send(true)]).with_id(id),
        );
        let (d, _home) = daemon(source);
        ok(&d, "default", "snapshot", json!({})).await;
        let start = tokio::time::Instant::now();
        ok(&d, "default", "act", tap_text("Field")).await;
        start.elapsed()
    };
    let ios = elapsed("ios:fake").await;
    let other = elapsed("android:fake").await;
    assert!(
        ios >= other + Duration::from_millis(400),
        "{ios:?} {other:?}"
    );
}

fn stateful_tree(selected: &str, switch_on: bool, dialog: bool) -> RawTree {
    let tab = |label: &str| {
        let flags = if label == selected { "vVes" } else { "vVe" };
        format!(
            r#"{{"p":0,"w":1,"cls":"com.google.android.material.tabs.TabLayout$TabView","text":"{label}","b":[0,700,180,760],"f":"{flags}","a":["tap"]}}"#
        )
    };
    let switch = if switch_on { "vVecC" } else { "vVec" };
    let dialog = if dialog {
        r#",{"p":0,"w":1,"cls":"android.app.AlertDialog","text":"Sure?","b":[0,300,360,500],"f":"vVe"}"#
    } else {
        ""
    };
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}}],"nodes":[
        {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},
        {{"p":0,"w":1,"cls":"android.widget.Switch","text":"Alarm","b":[0,100,360,160],"f":"{switch}","a":["tap"]}},
        {},{}{dialog}]}}"#,
        tab("Home"),
        tab("Search").replace("[0,700,180,760]", "[180,700,360,760]")
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

fn summary(r: &Value) -> &str {
    r["summary"].as_str().unwrap_or_default()
}

/// Test iPhone: a tap that went to the keyboard's window while it was hiding changed the tree only by the keyboard
/// leaving, and the reply said `tapped` and `changed`.
#[tokio::test(start_paused = true)]
async fn a_tap_on_a_tab_that_does_not_become_selected_is_not_confirmed() {
    let (source, _) = FakeSource::with(vec![stateful_tree("Home", false, false)]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let r = ok(&d, "default", "act", tap_text("Search")).await;
    assert_eq!(
        summary(&r),
        "not confirmed: \"Search\" is not selected",
        "{r}"
    );
    assert_eq!(r["verified"], false, "{r}");
}

#[tokio::test(start_paused = true)]
async fn a_tap_on_a_tab_that_becomes_selected_says_tapped() {
    let (source, fake) = FakeSource::with(vec![stateful_tree("Home", false, false)]);
    fake.on_gesture(|_| Some(vec![stateful_tree("Search", false, false)]));
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let r = ok(&d, "default", "act", tap_text("Search")).await;
    assert!(summary(&r).starts_with("tapped"), "{r}");
    assert!(r["verified"].is_null(), "{r}");
}

#[tokio::test(start_paused = true)]
async fn a_tab_that_shows_after_a_moment_is_confirmed() {
    let (source, fake) = FakeSource::with(vec![stateful_tree("Home", false, false)]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let later = tokio::spawn({
        let fake = fake.clone();
        async move {
            tokio::time::sleep(Duration::from_millis(300)).await;
            fake.set_tree(stateful_tree("Search", false, false));
        }
    });
    let r = ok(&d, "default", "act", tap_text("Search")).await;
    later.await.unwrap();
    assert!(summary(&r).starts_with("tapped"), "{r}");
}

/// The Testbed's tab bar is nine buttons, one of which carries the selected trait; the system's bars list tabs.
#[tokio::test(start_paused = true)]
async fn a_tap_on_a_button_of_a_group_with_one_selected_that_does_not_select_is_not_confirmed() {
    let group = |selected: &str| {
        let button = |l: &str, x: i32| {
            let flags = if l == selected { "vVes" } else { "vVe" };
            format!(
                r#"{{"p":0,"w":1,"cls":"android.widget.Button","text":"{l}","b":[{x},700,{},760],"f":"{flags}","a":["tap"]}}"#,
                x + 100
            )
        };
        let json = format!(
            r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}}],"nodes":[
            {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},{},{},
            {{"p":0,"w":1,"cls":"android.widget.Button","text":"Save","b":[0,100,360,160],"f":"vVe","a":["tap"]}}]}}"#,
            button("Taps", 0),
            button("Text", 100)
        );
        RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
    };
    let (source, _) = FakeSource::with(vec![group("Taps")]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let r = ok(&d, "default", "act", tap_text("Text")).await;
    assert_eq!(
        summary(&r),
        "not confirmed: \"Text\" is not selected",
        "{r}"
    );
    let r = ok(&d, "default", "act", tap_text("Save")).await;
    assert!(summary(&r).starts_with("tapped"), "{r}");
}

#[tokio::test(start_paused = true)]
async fn a_tab_bar_that_reports_no_selection_is_not_judged() {
    let (source, _) = FakeSource::with(vec![stateful_tree("none", false, false)]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let r = ok(&d, "default", "act", tap_text("Search")).await;
    assert!(summary(&r).starts_with("tapped"), "{r}");
}

#[tokio::test(start_paused = true)]
async fn a_switch_that_keeps_its_state_after_a_tap_is_not_confirmed() {
    for (on, words) in [(false, "is still off"), (true, "is still on")] {
        let (source, _) = FakeSource::with(vec![stateful_tree("Home", on, false)]);
        let (d, _home) = daemon(source);
        ok(&d, "default", "snapshot", json!({})).await;
        let r = ok(&d, "default", "act", tap_text("Alarm")).await;
        assert_eq!(
            summary(&r),
            format!("not confirmed: \"Alarm\" {words}"),
            "{r}"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn a_switch_that_flips_says_tapped() {
    let (source, fake) = FakeSource::with(vec![stateful_tree("Home", false, false)]);
    fake.on_gesture(|_| Some(vec![stateful_tree("Home", true, false)]));
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let r = ok(&d, "default", "act", tap_text("Alarm")).await;
    assert!(summary(&r).starts_with("tapped"), "{r}");
}

fn other_app_switch(on: bool) -> RawTree {
    let switch = if on { "vVecC" } else { "vVec" };
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"com.other","bounds":[0,0,360,800]}}],"nodes":[
        {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},
        {{"p":0,"w":1,"cls":"android.widget.Switch","text":"Alarm","b":[0,100,360,160],"f":"{switch}","a":["tap"]}},
        {{"p":0,"w":1,"cls":"android.widget.TextView","text":"Welcome","b":[0,200,360,260],"f":"vVe"}}]}}"#
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

/// A switch that repaints after the screen settled but inside the confirm window: the reply tells the flip, and the
/// next call's diff does not tell it again. A tap that opened a new screen is still answered with that whole screen.
#[tokio::test(start_paused = true)]
async fn a_switch_that_repaints_late_is_told_in_its_own_reply_and_not_in_the_next_call() {
    for opens_a_screen in [false, true] {
        let screen = move |on: bool| match opens_a_screen {
            true => other_app_switch(on),
            false => stateful_tree("Home", on, false),
        };
        let flips_after = if opens_a_screen { 1800 } else { 900 };
        let (source, fake) = FakeSource::with(vec![stateful_tree("Home", false, false)]);
        if opens_a_screen {
            fake.on_gesture(|_| Some(vec![other_app_switch(false)]));
        }
        let (d, _home) = daemon(source);
        ok(&d, "default", "snapshot", json!({})).await;
        let later = tokio::spawn({
            let fake = fake.clone();
            async move {
                tokio::time::sleep(Duration::from_millis(flips_after)).await;
                fake.set_tree(screen(true));
            }
        });
        let r = ok(&d, "default", "act", tap_text("Alarm")).await;
        later.await.unwrap();
        let text = r["observation"]["text"].as_str().unwrap_or_default();
        assert!(summary(&r).starts_with("tapped"), "{r}");
        assert!(text.contains("Alarm"), "{r}");
        assert_eq!(
            r["observation"]["kind"],
            if opens_a_screen { "full" } else { "diff" },
            "{r}"
        );
        assert!(!opens_a_screen || text.contains("Welcome"), "{r}");
        assert!(r.get("nochange").is_none_or(Value::is_null), "{r}");
        let next = ok(
            &d,
            "default",
            "wait",
            json!({"condition": {"settled": true}}),
        )
        .await;
        assert!(
            !next["observation"]["text"]
                .as_str()
                .unwrap_or_default()
                .contains("Alarm"),
            "{next}"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn a_tap_that_brought_up_a_dialog_is_not_judged_by_the_state_behind_it() {
    let (source, fake) = FakeSource::with(vec![stateful_tree("Home", false, false)]);
    fake.on_gesture(|_| Some(vec![stateful_tree("Home", false, true)]));
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let r = ok(&d, "default", "act", tap_text("Alarm")).await;
    assert!(summary(&r).starts_with("tapped"), "{r}");
}

#[tokio::test(start_paused = true)]
async fn press_hide_keyboard_fails_with_a_way_forward_when_the_keyboard_stays() {
    let (source, _fake) = FakeSource::with(vec![ime_tree(true)]);
    let (d, _home) = daemon(source);
    let e = err(&d, "default", "act", press_key("hide-keyboard")).await;
    assert_eq!(e.code, -32011, "{e:?}");
    assert!(e.message.contains("kept the keyboard"), "{}", e.message);
    assert!(e.data["hint"].as_str().unwrap().contains("press enter"));
}

/// Flutter testbed, API 37 emulator at load 6: the settle went quiet on a 562 pt² frame 330 ms after `back`, the
/// tree still held the keyboard's window, and the app saw the keyboard go about 700 ms after the press.
#[tokio::test(start_paused = true)]
async fn press_hide_keyboard_waits_for_a_keyboard_that_goes_after_the_screen_went_quiet() {
    let (source, fake) = FakeSource::with(vec![ime_tree(true)]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let later = tokio::spawn({
        let fake = fake.clone();
        async move {
            tokio::time::sleep(Duration::from_millis(80)).await;
            fake.push_frame(FrameRef {
                seq: 1,
                shown_by: None,
                device_us: None,
                changed_area_pt2: 562.0,
                changed_box: Some(Rect {
                    x: 0.0,
                    y: 760.0,
                    w: 40.0,
                    h: 40.0,
                }),
            });
            tokio::time::sleep(Duration::from_millis(620)).await;
            fake.set_tree(ime_tree(false));
        }
    });
    let r = ok(&d, "default", "act", press_key("hide-keyboard")).await;
    later.abort();
    assert!(
        r["summary"].as_str().unwrap().contains("hid the keyboard"),
        "{r}"
    );
}

fn batch(steps: Value) -> Value {
    json!({"steps": steps})
}

#[tokio::test(start_paused = true)]
async fn a_batch_runs_its_steps_in_order_and_answers_with_one_diff_from_where_the_agent_last_looked()
 {
    let (source, fake) = FakeSource::with(vec![
        tree(&["One", "Two", "Three"]),
        tree(&["One", "Two", "Three"]),
        tree(&["One", "Two", "Three!"]),
    ]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let r = ok(
        &d,
        "default",
        "batch",
        batch(json!([
            {"kind": "tap", "target": {"point": {"x": 10.0, "y": 10.0}}},
            {"kind": "tap", "target": {"point": {"x": 20.0, "y": 20.0}}},
        ])),
    )
    .await;
    assert_eq!(r["ok"], true, "{r}");
    let steps = r["steps"].as_array().unwrap();
    assert_eq!(steps.len(), 2);
    assert!(
        steps[0]["summary"]
            .as_str()
            .unwrap()
            .starts_with("tapped at 10,10")
    );
    assert!(
        steps[1]["summary"]
            .as_str()
            .unwrap()
            .starts_with("tapped at 20,20")
    );
    assert_eq!(r["observation"]["kind"], "diff");
    assert_eq!(
        r["observation"]["text"],
        "- @e3
+ @e4 button \"Three!\""
    );
    let taps = fake
        .calls()
        .iter()
        .filter(|c| matches!(c, Call::Gesture(_)))
        .count();
    assert_eq!(taps, 2);
}

async fn typed_then_tapped(shown: &'static str, typed: &str) -> (Value, usize) {
    let (source, fake) = FakeSource::polled(vec![field_tree("", false)]);
    fake.on_text(move |_| Some(vec![field_tree(shown, false)]));
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let r = ok(
        &d,
        "default",
        "batch",
        batch(json!([
            {"kind": "type", "text": typed, "into": {"ref": "e1"}},
            {"kind": "tap", "target": {"point": {"x": 10.0, "y": 300.0}}},
        ])),
    )
    .await;
    let taps = fake
        .calls()
        .iter()
        .filter(|c| matches!(c, Call::Gesture(_)))
        .count();
    (r, taps)
}

#[tokio::test(start_paused = true)]
async fn a_batch_stops_before_the_next_step_when_a_field_shows_other_text_than_typed() {
    let (r, taps) = typed_then_tapped("5551299", "5551234").await;
    assert_eq!(r["ok"], false, "{r}");
    assert_eq!(r["failed"]["step"], 2, "{r}");
    let message = r["failed"]["error"]["message"].as_str().unwrap();
    assert!(
        message.contains("step 1") && message.contains("5551299"),
        "{message}"
    );
    assert_eq!(
        taps, 1,
        "only the focus tap of step 1, not step 2's tap: {r}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_batch_goes_on_when_a_field_only_spaced_or_cased_the_text_it_was_given() {
    for (shown, typed) in [("4111 1111 1111 1111", "4111111111111111"), ("Ada", "ada")] {
        let (r, taps) = typed_then_tapped(shown, typed).await;
        assert_eq!(r["ok"], true, "{shown}: {r}");
        assert_eq!(taps, 2, "{shown}: {r}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_batch_stops_at_the_first_failing_step_and_says_which_one_failed_and_what_is_on_screen() {
    let (source, fake) = FakeSource::with(vec![tree(&["One", "Two"])]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let r = ok(
        &d,
        "default",
        "batch",
        batch(json!([
            {"kind": "tap", "target": {"point": {"x": 10.0, "y": 10.0}}},
            {"kind": "tap", "target": {"ref": "e99"}},
            {"kind": "tap", "target": {"point": {"x": 30.0, "y": 30.0}}},
        ])),
    )
    .await;
    assert_eq!(r["ok"], false, "{r}");
    assert_eq!(r["steps"].as_array().unwrap().len(), 1);
    assert_eq!(r["failed"]["step"], 2);
    assert_eq!(r["failed"]["error"]["code"], -32006);
    assert!(
        r["failed"]["error"]["data"]["hint"]
            .as_str()
            .unwrap()
            .contains("snapshot")
    );
    assert!(r["observation"]["text"].is_string());
    let taps = fake
        .calls()
        .iter()
        .filter(|c| matches!(c, Call::Gesture(_)))
        .count();
    assert_eq!(taps, 1, "the step after the failure must not run");
}

#[tokio::test]
async fn a_ref_from_another_session_is_named_as_such_and_a_batch_does_not_dump_the_screen() {
    let (source, fake) = FakeSource::with(vec![tree(&["One", "Two"])]);
    let (d, _home) = daemon(source);
    ok(&d, "first", "snapshot", json!({})).await;
    let mut tap = tap_ref("e9");
    tap["share"] = json!(true);
    let e = err(&d, "second", "act", tap).await;
    assert_eq!(e.code, -32006, "{e:?}");
    assert!(
        e.message.contains("earlier screen or another session"),
        "{}",
        e.message
    );
    assert_eq!(e.data["unseen"], true, "{e:?}");
    assert!(e.data["hint"].as_str().unwrap().contains("snapshot"));
    let mut steps = batch(json!([{"kind": "tap", "target": {"ref": "e9"}}]));
    steps["share"] = json!(true);
    let r = ok(&d, "third", "batch", steps).await;
    assert_eq!(r["failed"]["step"], 1, "{r}");
    assert_eq!(r["failed"]["error"]["data"]["unseen"], true, "{r}");
    assert_eq!(r["observation"]["text"], "", "{r}");
    assert!(fake.calls().is_empty());
}

#[tokio::test]
async fn a_stale_ref_in_a_batch_still_shows_what_changed_in_this_session() {
    let (source, _fake) = FakeSource::with(vec![
        tree(&["One", "Two", "Three"]),
        tree(&["One", "Two", "Three"]),
        tree(&["Other"]),
    ]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let r = ok(
        &d,
        "default",
        "batch",
        batch(json!([
            {"kind": "tap", "target": {"ref": "e1"}},
            {"kind": "tap", "target": {"ref": "e3"}},
        ])),
    )
    .await;
    assert_eq!(r["failed"]["step"], 2, "{r}");
    assert_eq!(r["failed"]["error"]["data"]["unseen"], false, "{r}");
    assert!(
        !r["observation"]["text"].as_str().unwrap().is_empty(),
        "{r}"
    );
}

#[tokio::test]
async fn a_batch_with_a_malformed_step_runs_nothing_and_names_the_step() {
    let (source, fake) = FakeSource::with(vec![tree(&["One"])]);
    let (d, _home) = daemon(source);
    let e = err(
        &d,
        "default",
        "batch",
        batch(json!([
            {"kind": "tap", "target": {"point": {"x": 10.0, "y": 10.0}}},
            {"kind": "teleport"},
        ])),
    )
    .await;
    assert_eq!(e.code, -32602);
    assert!(e.message.contains("step 2"), "{}", e.message);
    assert!(fake.calls().is_empty());
    let e = err(&d, "default", "batch", batch(json!([]))).await;
    assert_eq!(e.code, -32602);
}

#[tokio::test]
async fn a_tap_with_more_taps_or_a_longer_hold_than_a_person_makes_is_refused_and_nothing_runs() {
    let (source, fake) = FakeSource::with(vec![tree(&["One"])]);
    let (d, _home) = daemon(source);
    let point = json!({"point": {"x": 10.0, "y": 10.0}});
    for (field, value, limit) in [
        ("count", json!(11), "10 times"),
        ("count", json!(u32::MAX), "10 times"),
        ("long", json!(10_001), "10 seconds"),
        ("long", json!(u32::MAX), "10 seconds"),
    ] {
        let mut action = json!({"kind": "tap", "target": point});
        action[field] = value;
        let e = err(&d, "default", "act", json!({"action": action})).await;
        assert_eq!(e.code, -32602, "{field}");
        assert!(e.message.contains(limit), "{}", e.message);
        let e = err(&d, "default", "batch", batch(json!([action]))).await;
        assert_eq!(e.code, -32602, "{field}");
        assert!(e.message.contains("step 1"), "{}", e.message);
    }
    assert!(fake.calls().is_empty());
    let action = json!({"kind": "tap", "target": point, "count": 10, "long": 10_000});
    ok(&d, "default", "act", json!({"action": action})).await;
}

#[tokio::test]
async fn a_closed_mcp_connection_drops_its_sessions_state_and_a_closed_cli_connection_keeps_it() {
    for (client, kept) in [("mcp", false), ("cli", true)] {
        let (source, _) = FakeSource::with(vec![tree(&["One"])]);
        let (d, home) = daemon(source);
        let path = local_socket(home.path(), "d.sock");
        tokio::spawn(d.clone().serve(path.clone()));
        wait_for_socket(&path).await;
        let stream = phonedriver::daemon::socket::connect(&path).await.unwrap();
        let (read, mut write) = tokio::io::split(stream);
        let mut replies = BufReader::new(read).lines();
        let hello = json!({"client": client, "version": env!("CARGO_PKG_VERSION")});
        for (method, mut params) in [("hello", hello), ("act", tap_point(10.0, 10.0))] {
            params["session"] = "s".into();
            let req = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
            write
                .write_all(format!("{req}\n").as_bytes())
                .await
                .unwrap();
            let reply: Value =
                serde_json::from_str(&replies.next_line().await.unwrap().unwrap()).unwrap();
            assert!(reply.get("result").is_some(), "{method}: {reply}");
        }
        drop((write, replies));
        for _ in 0..200 {
            let listed = ok(&d, "other", "devices", json!({})).await;
            if kept || listed[0]["leased_by"].is_null() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let traces_of_s = || {
            std::fs::read_dir(home.path().join("traces"))
                .unwrap()
                .filter(|f| {
                    std::fs::read_to_string(f.as_ref().unwrap().path())
                        .unwrap()
                        .contains("\"session\":\"s\"")
                })
                .count()
        };
        let mut saved = ok(&d, "s", "journal", json!({})).await;
        for _ in 0..200 {
            if saved["steps"].as_array().unwrap().len() == usize::from(kept) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
            saved = ok(&d, "s", "journal", json!({})).await;
        }
        assert_eq!(saved["steps"].as_array().unwrap().len(), usize::from(kept));
        let traces = traces_of_s();
        assert_eq!(traces, if kept { 1 } else { 2 }, "{client}");
    }
}

#[tokio::test(start_paused = true)]
async fn drag_presses_at_the_first_target_holds_then_moves_to_the_second_and_pinch_plays_two_fingers()
 {
    let (source, fake) = FakeSource::with(vec![tree(&["One", "Two"])]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let r = ok(
        &d,
        "default",
        "act",
        act_with(json!({"kind": "drag", "from": {"ref": "e1"}, "to": {"point": {"x": 300.0, "y": 700.0}}})),
    )
    .await;
    assert!(
        r["summary"].as_str().unwrap().starts_with("dragged @e1"),
        "{r}"
    );
    let Call::Gesture(g) = fake.calls().pop().unwrap() else {
        panic!("no gesture");
    };
    assert_eq!(g.fingers.len(), 1);
    let path = &g.fingers[0];
    assert_eq!((path[0].at.x, path[0].at.y), (180.0, 130.0));
    assert!(path.iter().find(|p| p.at != path[0].at).unwrap().t_ms >= 400);
    let end = path.last().unwrap().at;
    assert_eq!((end.x, end.y), (300.0, 700.0));

    let r = ok(
        &d,
        "default",
        "act",
        act_with(json!({"kind": "pinch", "direction": "out"})),
    )
    .await;
    assert_eq!(r["summary"], "pinched out");
    let Call::Gesture(g) = fake.calls().pop().unwrap() else {
        panic!("no gesture");
    };
    assert_eq!(g.fingers.len(), 2);
    let gap = |i: usize| g.fingers[1][i].at.x - g.fingers[0][i].at.x;
    assert!(gap(10) > gap(0) * 4.0);
    assert_eq!(g.fingers[0][0].at.x + g.fingers[1][0].at.x, 360.0);
}

#[tokio::test]
async fn pinch_needs_multi_touch() {
    let (source, _) =
        FakeSource::of(FakeDevice::new(vec![tree(&["One"])]).lacking(Capabilities::MULTI_TOUCH));
    let (d, _home) = daemon(source);
    let e = err(
        &d,
        "default",
        "act",
        act_with(json!({"kind": "pinch", "direction": "in"})),
    )
    .await;
    assert_eq!(e.code, -32011);
}

fn app_call(action: &str, app: &str) -> Value {
    json!({"action": action, "app": app})
}

#[tokio::test]
async fn stop_clear_and_uninstall_on_an_emulator_reach_the_device_by_name() {
    let (source, fake) = installed();
    let (d, _home) = daemon(source);
    let r = ok(&d, "default", "app", app_call("stop", "settings")).await;
    assert!(r["summary"].as_str().unwrap().starts_with("stopped"), "{r}");
    ok(&d, "default", "app", app_call("clear", "settings")).await;
    ok(&d, "default", "app", app_call("uninstall", "settings")).await;
    let ops: Vec<Call> = fake
        .calls()
        .into_iter()
        .filter(|c| matches!(c, Call::AppOp(..)))
        .collect();
    use phonedriver_core::device::AppOp;
    let id = AppId("com.android.settings".into());
    assert_eq!(
        ops,
        [
            Call::AppOp(AppOp::Stop, id.clone()),
            Call::AppOp(AppOp::ClearData, id.clone()),
            Call::AppOp(AppOp::Uninstall, id)
        ]
    );
    let e = err(&d, "default", "app", app_call("stop", "nonexistent app")).await;
    assert_eq!(e.code, -32017);
    let e = err(&d, "default", "app", json!({"action": "install"})).await;
    assert_eq!(e.code, -32025);
}

fn physical() -> (Arc<FakeSource>, Arc<FakeDevice>) {
    let fake = Arc::new(FakeDevice::new(vec![tree(&["One"])]));
    fake.install(&[
        ("com.example.installed", "Mine"),
        ("com.example.theirs", "Theirs"),
    ]);
    let source = Arc::new(FakeSource {
        devices: Mutex::new(vec![(
            Listed {
                id: "android:R5CT123".into(),
                model: "Pixel".into(),
                os: None,
                tier: "fake".into(),
                capabilities: fake.info().capabilities,
            },
            fake.clone(),
        )]),
        off: Mutex::new(vec![]),
        never_connects: Default::default(),
        connects: Default::default(),
    });
    (source, fake)
}

#[tokio::test]
async fn on_a_physical_device_only_apps_phonedriver_installed_can_be_cleared_or_removed() {
    let (source, fake) = physical();
    let (d, home) = daemon(source);
    for action in ["clear", "uninstall"] {
        let e = err(&d, "default", "app", app_call(action, "Theirs")).await;
        assert_eq!(e.code, -32011, "{action}");
        assert!(e.message.contains("did not install"), "{}", e.message);
        let e = err(&d, "default", "app", app_call(action, "Mine")).await;
        assert_eq!(e.code, -32011, "{action} before install");
    }
    ok(&d, "default", "app", app_call("stop", "Theirs")).await;
    let r = ok(
        &d,
        "default",
        "app",
        json!({"action": "install", "path": "/tmp/a.apk"}),
    )
    .await;
    assert_eq!(r["summary"], "installed com.example.installed");
    ok(&d, "default", "app", app_call("clear", "Mine")).await;
    ok(&d, "default", "app", app_call("uninstall", "Mine")).await;
    let e = err(&d, "default", "app", app_call("uninstall", "Mine")).await;
    assert_eq!(e.code, -32011, "the record ends with the uninstall");
    let removed = fake
        .calls()
        .iter()
        .filter(|c| {
            matches!(
                c,
                Call::AppOp(phonedriver_core::device::AppOp::Uninstall, _)
            )
        })
        .count();
    assert_eq!(removed, 1);
    assert!(home.path().join("installed.json").exists());
}

fn daemon_under_test(source: Arc<FakeSource>, apps: &[&str]) -> (Arc<Daemon>, tempfile::TempDir) {
    let home = tempfile::tempdir().unwrap();
    let d = Daemon::start(
        source,
        Config {
            home: home.path().to_path_buf(),
        },
        phonedriver::daemon::trace::TraceOptions::default(),
        apps.iter().map(|a| a.to_string()).collect(),
        phonedriver::daemon::policy::Policy::default(),
        None,
    );
    (d, home)
}

#[tokio::test]
async fn a_package_the_person_lists_as_under_test_is_theirs_to_clear_grant_and_revoke_on_a_physical_device()
 {
    let (source, fake) = physical();
    let (d, home) = daemon_under_test(source, &["com.example.theirs"]);
    ok(&d, "default", "app", app_call("clear", "Theirs")).await;
    ok(
        &d,
        "default",
        "app",
        json!({"action": "grant", "app": "Theirs", "permissions": ["camera"]}),
    )
    .await;
    ok(
        &d,
        "default",
        "app",
        json!({"action": "revoke", "app": "Theirs", "permissions": ["camera"]}),
    )
    .await;
    ok(
        &d,
        "default",
        "act",
        act_with(json!({"kind": "launch", "app": "Theirs", "grant": ["camera"]})),
    )
    .await;
    ok(&d, "default", "app", app_call("uninstall", "Theirs")).await;
    let calls = fake.calls();
    assert!(
        calls
            .iter()
            .any(|c| matches!(c, Call::AppOp(phonedriver_core::device::AppOp::ClearData, a) if a.0 == "com.example.theirs")),
        "{calls:?}"
    );
    assert!(
        calls
            .iter()
            .any(|c| matches!(c, Call::Grant(a, _) if a.0 == "com.example.theirs"))
    );
    assert!(
        calls
            .iter()
            .any(|c| matches!(c, Call::Revoke(a, _) if a.0 == "com.example.theirs"))
    );
    assert!(calls.iter().any(|c| matches!(c, Call::AppOp(phonedriver_core::device::AppOp::Uninstall, a) if a.0 == "com.example.theirs")));
    assert!(
        !home.path().join("installed.json").exists(),
        "a listed package is not written to the install record"
    );
}

#[tokio::test]
async fn a_package_outside_the_under_test_list_is_refused_and_the_refusal_names_the_variable() {
    let (source, fake) = physical();
    let (d, _home) = daemon_under_test(source, &["com.example.other"]);
    for e in [
        err(&d, "default", "app", app_call("clear", "Theirs")).await,
        err(&d, "default", "app", app_call("uninstall", "Theirs")).await,
        err(
            &d,
            "default",
            "app",
            json!({"action": "grant", "app": "Theirs", "permissions": ["camera"]}),
        )
        .await,
        err(
            &d,
            "default",
            "app",
            json!({"action": "revoke", "app": "Theirs", "permissions": ["camera"]}),
        )
        .await,
        err(
            &d,
            "default",
            "act",
            act_with(json!({"kind": "launch", "app": "Theirs", "grant": ["camera"]})),
        )
        .await,
    ] {
        assert_eq!(e.code, -32011);
        assert!(e.message.contains("did not install"), "{}", e.message);
        assert!(
            e.message.contains("PHONEDRIVER_APPS_UNDER_TEST"),
            "{}",
            e.message
        );
    }
    assert!(fake.calls().is_empty(), "{:?}", fake.calls());
}

#[tokio::test]
async fn listing_an_app_under_test_leaves_the_install_record_behaving_as_before() {
    let (source, fake) = physical();
    let (d, home) = daemon_under_test(source, &["com.example.theirs"]);
    ok(
        &d,
        "default",
        "app",
        json!({"action": "install", "path": "/tmp/a.apk"}),
    )
    .await;
    ok(&d, "default", "app", app_call("clear", "Mine")).await;
    assert_eq!(
        read_ledger(&home)["android:R5CT123"][0]["id"],
        "com.example.installed"
    );
    ok(&d, "default", "app", app_call("uninstall", "Mine")).await;
    let e = err(&d, "default", "app", app_call("uninstall", "Mine")).await;
    assert_eq!(e.code, -32011, "the record still ends with the uninstall");
    let removed = fake
        .calls()
        .iter()
        .filter(|c| {
            matches!(
                c,
                Call::AppOp(phonedriver_core::device::AppOp::Uninstall, _)
            )
        })
        .count();
    assert_eq!(removed, 1);
}

fn read_ledger(home: &tempfile::TempDir) -> Value {
    serde_json::from_slice(&std::fs::read(home.path().join("installed.json")).unwrap()).unwrap()
}

async fn install_apk(d: &Daemon) -> Value {
    ok(
        d,
        "default",
        "app",
        json!({"action": "install", "path": "/tmp/a.apk"}),
    )
    .await
}

fn replacing_the_front_app(returns: Option<usize>) -> (Arc<FakeSource>, Arc<FakeDevice>) {
    let (source, fake) = physical();
    fake.set_installs(&[]);
    fake.set_foreground(Some(AppId("com.example".into())));
    fake.set_home(Some(AppId("com.android.launcher".into())));
    fake.set_replaces_front(returns);
    (source, fake)
}

#[tokio::test(start_paused = true)]
async fn an_install_over_the_app_in_front_answers_once_it_is_back_and_says_it_was_started_again() {
    let (source, fake) = replacing_the_front_app(Some(6));
    let (d, _home) = daemon(source);
    let r = install_apk(&d).await;
    let summary = r["summary"].as_str().unwrap();
    assert!(
        summary.ends_with("; it was the app in front (com.example): Android stopped it and started it again, without the extras or link it was opened with, and it is on screen again"),
        "{summary}"
    );
    assert_eq!(
        fake.foreground().await.unwrap(),
        Some(AppId("com.example".into()))
    );
}

#[tokio::test(start_paused = true)]
async fn an_install_over_the_app_in_front_that_stays_closed_says_so() {
    let (source, _fake) = replacing_the_front_app(None);
    let (d, _home) = daemon(source);
    let r = install_apk(&d).await;
    let summary = r["summary"].as_str().unwrap();
    assert!(
        summary.ends_with(
            "; it was the app in front (com.example), and Android closed it: `launch` it to go on"
        ),
        "{summary}"
    );
}

#[tokio::test(start_paused = true)]
async fn an_install_over_the_app_in_front_that_never_comes_back_says_so() {
    let (source, _fake) = replacing_the_front_app(Some(100_000));
    let (d, _home) = daemon(source);
    let r = install_apk(&d).await;
    let summary = r["summary"].as_str().unwrap();
    assert!(
        summary.ends_with("; it was the app in front (com.example) and was not back after 20 s: `snapshot` shows the screen now"),
        "{summary}"
    );
}

fn connects(source: &FakeSource) -> usize {
    source.connects.load(std::sync::atomic::Ordering::SeqCst)
}

#[tokio::test(start_paused = true)]
async fn an_install_the_connection_dropped_out_of_says_what_it_found_and_connects_again() {
    let (source, fake) = replacing_the_front_app(Some(6));
    fake.set_install_cut(Some(&["com.example"]));
    let (d, _home) = daemon(source.clone());
    let r = install_apk(&d).await;
    let summary = r["summary"].as_str().unwrap();
    assert!(
        summary.starts_with("installed (it replaced an app already there")
            && summary.contains("; the connection dropped during the install, and com.example was found installed once the device was back; it was the app in front (com.example)"),
        "{summary}"
    );
    assert_eq!(connects(&source), 2, "the old connection is dead");
}

#[tokio::test(start_paused = true)]
async fn a_connection_that_drops_while_the_replaced_app_is_waited_for_is_made_again() {
    let (source, fake) = replacing_the_front_app(Some(6));
    fake.set_drops_after_install();
    let (d, _home) = daemon(source.clone());
    let r = install_apk(&d).await;
    let summary = r["summary"].as_str().unwrap();
    assert!(summary.ends_with("and it is on screen again"), "{summary}");
    assert_eq!(connects(&source), 2);
}

#[tokio::test(start_paused = true)]
async fn the_call_after_an_install_that_lost_the_device_connects_again() {
    let (source, fake) = replacing_the_front_app(None);
    fake.set_install_cut(None);
    let (d, _home) = daemon(source.clone());
    let e = err(
        &d,
        "default",
        "app",
        json!({"action": "install", "path": "/tmp/a.apk"}),
    )
    .await;
    assert_eq!(e.code, -32025, "{e:?}");
    ok(&d, "default", "snapshot", json!({})).await;
    assert_eq!(connects(&source), 2);
}

#[tokio::test]
async fn an_install_that_adds_several_packages_records_none_of_them_and_says_so() {
    let (source, fake) = physical();
    fake.set_installs(&["com.example.theirs", "com.example.installed"]);
    let (d, home) = daemon(source);
    let r = install_apk(&d).await;
    let summary = r["summary"].as_str().unwrap();
    assert!(
        summary.contains("2 packages are new") && summary.contains("com.example.theirs"),
        "{summary}"
    );
    let e = err(&d, "default", "app", app_call("clear", "Theirs")).await;
    assert_eq!(e.code, -32011, "{}", e.message);
    let e = err(&d, "default", "app", app_call("clear", "Mine")).await;
    assert_eq!(e.code, -32011, "{}", e.message);
    assert!(!home.path().join("installed.json").exists());
}

#[tokio::test]
async fn an_install_that_replaces_an_app_records_nothing() {
    let (source, fake) = physical();
    fake.set_installs(&[]);
    let (d, home) = daemon(source);
    let r = install_apk(&d).await;
    assert_eq!(
        r["summary"],
        "installed (it replaced an app already there, which phonedriver counts as its own only if it installed that one; if not, `apps clear`, `uninstall` and `checkpoint` refuse it until phonedriver installs it where none is, or it is listed in PHONEDRIVER_APPS_UNDER_TEST)"
    );
    assert!(!home.path().join("installed.json").exists());
}

#[tokio::test]
async fn an_app_installed_again_by_its_owner_is_no_longer_the_one_phonedriver_installed() {
    let (source, fake) = physical();
    fake.set_installed_at("2026-11-19 10:04:31");
    let (d, _home) = daemon(source);
    install_apk(&d).await;
    ok(&d, "default", "app", app_call("clear", "Mine")).await;
    fake.set_installed_at("2026-11-19 18:30:02");
    for action in ["clear", "uninstall"] {
        let e = err(&d, "default", "app", app_call(action, "Mine")).await;
        assert_eq!(e.code, -32011, "{action}");
        assert!(e.message.contains("installed again"), "{}", e.message);
    }
    let e = err(
        &d,
        "default",
        "app",
        json!({"action": "grant", "app": "Mine", "permissions": ["camera"]}),
    )
    .await;
    assert!(e.message.contains("installed again"), "{}", e.message);
    let removed = fake
        .calls()
        .iter()
        .filter(|c| {
            matches!(
                c,
                Call::AppOp(phonedriver_core::device::AppOp::Uninstall, _)
            )
        })
        .count();
    assert_eq!(removed, 0);
}

#[tokio::test]
async fn a_shell_clear_of_an_app_its_owner_installed_again_is_refused_like_the_typed_one() {
    let (source, fake) = physical();
    fake.set_installed_at("2026-11-19 10:04:31");
    let (d, _home) = daemon(source);
    install_apk(&d).await;
    ok(
        &d,
        "default",
        "shell",
        json!({"command": "pm clear com.example.installed"}),
    )
    .await;
    fake.set_installed_at("2026-11-19 18:30:02");
    for command in [
        "pm clear com.example.installed",
        "cmd package uninstall com.example.installed",
    ] {
        let e = err(&d, "default", "shell", json!({"command": command})).await;
        assert_eq!(e.code, -32011, "{command}: {}", e.message);
        assert!(e.message.contains("installed again"), "{}", e.message);
    }
    let shells = fake
        .calls()
        .iter()
        .filter(|c| matches!(c, Call::Shell(_)))
        .count();
    assert_eq!(shells, 1);
}

#[tokio::test]
async fn a_record_written_before_installs_were_identified_still_counts() {
    let (source, _fake) = physical();
    let (d, home) = daemon(source);
    std::fs::write(
        home.path().join("installed.json"),
        r#"{"android:R5CT123":["com.example.installed"]}"#,
    )
    .unwrap();
    ok(&d, "default", "app", app_call("clear", "Mine")).await;
    let e = err(&d, "default", "app", app_call("clear", "Theirs")).await;
    assert_eq!(e.code, -32011);
}

#[tokio::test]
async fn the_record_is_kept_under_the_phones_own_serial_and_not_its_connection() {
    let (source, fake) = physical();
    fake.set_hardware_serial("R5CT123");
    let (d, home) = daemon(source);
    install_apk(&d).await;
    assert_eq!(
        read_ledger(&home)["android:R5CT123"],
        json!([{"id": "com.example.installed"}])
    );

    let (source, fake) = physical();
    fake.set_hardware_serial("OTHER9");
    let (d, home) = daemon(source);
    std::fs::write(
        home.path().join("installed.json"),
        r#"{"android:R5CT123":["com.example.installed"]}"#,
    )
    .unwrap();
    let e = err(&d, "default", "app", app_call("clear", "Mine")).await;
    assert_eq!(e.code, -32011, "another phone at the same address");
}

#[tokio::test]
async fn an_install_that_cannot_be_recorded_says_so_and_a_damaged_record_is_not_replaced() {
    let (source, _fake) = physical();
    let (d, home) = daemon(source);
    std::fs::create_dir(home.path().join("installed.json")).unwrap();
    let e = err(
        &d,
        "default",
        "app",
        json!({"action": "install", "path": "/tmp/a.apk"}),
    )
    .await;
    assert!(
        e.message.contains("installed com.example.installed")
            && e.message.contains("installed.json"),
        "{}",
        e.message
    );

    let (source, _fake) = physical();
    let (d, home) = daemon(source);
    std::fs::write(home.path().join("installed.json"), "{not json").unwrap();
    let e = err(
        &d,
        "default",
        "app",
        json!({"action": "install", "path": "/tmp/a.apk"}),
    )
    .await;
    assert!(e.message.contains("installed.json"), "{}", e.message);
    assert_eq!(
        std::fs::read_to_string(home.path().join("installed.json")).unwrap(),
        "{not json"
    );
}

#[tokio::test(start_paused = true)]
async fn launch_with_grant_grants_before_it_launches_and_says_so() {
    let (source, fake) = installed();
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let r = ok(
        &d,
        "default",
        "act",
        act_with(
            json!({"kind": "launch", "app": "Settings", "grant": ["notifications", "camera"]}),
        ),
    )
    .await;
    let calls = fake.calls();
    let grant = calls
        .iter()
        .position(|c| matches!(c, Call::Grant(..)))
        .expect("granted");
    let launch = calls
        .iter()
        .position(|c| matches!(c, Call::Launch(..)))
        .expect("launched");
    assert!(grant < launch, "{calls:?}");
    assert_eq!(
        calls[grant],
        Call::Grant(
            AppId("com.android.settings".into()),
            vec!["notifications".into(), "camera".into()]
        )
    );
    assert!(
        r["summary"]
            .as_str()
            .unwrap()
            .contains("(granted notifications, camera)"),
        "{r}"
    );
}

#[tokio::test]
async fn grant_on_a_physical_device_needs_an_app_phonedriver_installed() {
    let (source, fake) = physical();
    let (d, _home) = daemon(source);
    let e = err(
        &d,
        "default",
        "act",
        act_with(json!({"kind": "launch", "app": "Theirs", "grant": ["camera"]})),
    )
    .await;
    assert_eq!(e.code, -32011);
    assert!(e.message.contains("will not grant"), "{}", e.message);
    assert!(
        !fake
            .calls()
            .iter()
            .any(|c| matches!(c, Call::Grant(..) | Call::Launch(..))),
        "{:?}",
        fake.calls()
    );
    ok(
        &d,
        "default",
        "app",
        json!({"action": "install", "path": "/tmp/a.apk"}),
    )
    .await;
    ok(
        &d,
        "default",
        "act",
        act_with(json!({"kind": "launch", "app": "Mine", "grant": ["camera"]})),
    )
    .await;
    assert!(
        fake.calls()
            .iter()
            .any(|c| matches!(c, Call::Grant(a, _) if a.0 == "com.example.installed"))
    );
}

#[tokio::test(start_paused = true)]
async fn apps_grant_and_revoke_change_an_apps_permissions_without_launching_it() {
    let (source, fake) = installed();
    let (d, _home) = daemon(source);
    let r = ok(
        &d,
        "default",
        "app",
        json!({"action": "grant", "app": "Settings", "permissions": ["camera", "location"]}),
    )
    .await;
    assert_eq!(r["summary"], "granted camera, location to Settings");
    let r = ok(
        &d,
        "default",
        "app",
        json!({"action": "revoke", "app": "Settings", "permissions": ["camera"]}),
    )
    .await;
    assert_eq!(r["summary"], "revoked camera from Settings");
    let settings = AppId("com.android.settings".into());
    assert_eq!(
        fake.calls(),
        vec![
            Call::Grant(settings.clone(), vec!["camera".into(), "location".into()]),
            Call::Revoke(settings, vec!["camera".into()]),
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn apps_notify_hands_the_payload_to_the_device_and_says_which_app_got_it() {
    let (source, fake) = installed();
    let (d, _home) = daemon(source);
    let payload = r#"{"aps":{"alert":"Hi"}}"#;
    let r = ok(
        &d,
        "default",
        "app",
        json!({"action": "notify", "app": "Settings", "payload": payload}),
    )
    .await;
    assert_eq!(r["summary"], "sent a push notification to Settings");
    assert_eq!(
        fake.calls(),
        vec![Call::Push(
            AppId("com.android.settings".into()),
            payload.into()
        )]
    );
}

#[tokio::test(start_paused = true)]
async fn apps_notify_without_a_payload_says_what_it_needs() {
    let (source, fake) = installed();
    let (d, _home) = daemon(source);
    let e = err(
        &d,
        "default",
        "app",
        json!({"action": "notify", "app": "Settings"}),
    )
    .await;
    assert!(e.message.contains("`payload`"), "{}", e.message);
    assert!(fake.calls().is_empty(), "{:?}", fake.calls());
}

#[tokio::test(start_paused = true)]
async fn apps_grant_without_permissions_says_what_it_needs() {
    let (source, fake) = installed();
    let (d, _home) = daemon(source);
    let e = err(
        &d,
        "default",
        "app",
        json!({"action": "grant", "app": "Settings"}),
    )
    .await;
    assert!(
        e.message.contains("needs a permission to grant"),
        "{}",
        e.message
    );
    assert!(fake.calls().is_empty(), "{:?}", fake.calls());
}

#[tokio::test]
async fn apps_grant_and_revoke_on_a_physical_device_need_an_app_phonedriver_installed() {
    let (source, fake) = physical();
    let (d, _home) = daemon(source);
    for action in ["grant", "revoke"] {
        let e = err(
            &d,
            "default",
            "app",
            json!({"action": action, "app": "Theirs", "permissions": ["camera"]}),
        )
        .await;
        assert_eq!(e.code, -32011);
        assert!(
            e.message.contains("will not change its permissions"),
            "{}",
            e.message
        );
    }
    assert!(fake.calls().is_empty(), "{:?}", fake.calls());
    ok(
        &d,
        "default",
        "app",
        json!({"action": "install", "path": "/tmp/a.apk"}),
    )
    .await;
    ok(
        &d,
        "default",
        "app",
        json!({"action": "revoke", "app": "Mine", "permissions": ["camera"]}),
    )
    .await;
    assert!(
        fake.calls()
            .iter()
            .any(|c| matches!(c, Call::Revoke(a, _) if a.0 == "com.example.installed"))
    );
}

#[tokio::test]
async fn a_system_dialog_over_an_app_is_named_in_the_header_and_is_not_the_app() {
    let json = r#"{"windows":[
        {"id":9,"type":"application","package":"com.google.android.permissioncontroller","bounds":[28,767,1052,1735]},
        {"id":3,"type":"application","package":"com.example","bounds":[0,0,360,800]}],"nodes":[
        {"p":-1,"w":9,"cls":"android.widget.LinearLayout","b":[28,767,1052,1735],"f":"vVe"},
        {"p":0,"w":9,"cls":"android.widget.TextView","id":"com.google.android.permissioncontroller:id/permission_message","text":"Allow Clock to send notifications?","b":[100,800,900,900],"f":"vVeH"},
        {"p":0,"w":9,"cls":"android.widget.Button","text":"Allow","b":[100,1000,900,1100],"f":"vVe","a":["tap"]},
        {"p":-1,"w":3,"cls":"android.widget.TextView","text":"Clock","b":[0,0,360,100],"f":"vVe"}]}"#;
    let tree = RawTree::from_android_json(json, Scale { density: 3.0 }).unwrap();
    let (source, _fake) = FakeSource::with(vec![tree]);
    let (d, _home) = daemon(source);
    let r = ok(&d, "default", "snapshot", json!({})).await;
    let text = r["text"].as_str().unwrap();
    assert!(text.contains("app com.example"), "{text}");
    assert!(
        text.contains(
            "alert com.google.android.permissioncontroller: \"Allow Clock to send notifications?\""
        ),
        "{text}"
    );
    assert!(text.contains("button \"Allow\""), "{text}");
}

/// A drag of more than 20 points up or to the left turns to the next of `pages`, one down or to the right turns
/// back, and the first and last pages stay.
fn turns_pages(fake: &FakeDevice, pages: Vec<RawTree>) {
    turns_pages_from(fake, pages, 0)
}

fn turns_pages_from(fake: &FakeDevice, pages: Vec<RawTree>, first: usize) {
    let at = std::sync::atomic::AtomicUsize::new(first);
    fake.on_gesture(move |g| {
        let path = &g.fingers[0];
        let (from, to) = (path.first()?.at, path.last()?.at);
        let pulled = (from.x - to.x) + (from.y - to.y);
        if pulled.abs() <= 20.0 {
            return None;
        }
        let was = at.load(std::sync::atomic::Ordering::Relaxed);
        let next = if pulled > 0.0 {
            (was + 1).min(pages.len() - 1)
        } else {
            was.saturating_sub(1)
        };
        at.store(next, std::sync::atomic::Ordering::Relaxed);
        Some(vec![pages[next].clone()])
    });
}

fn drags(fake: &FakeDevice) -> Vec<(Point, Point)> {
    fake.calls()
        .iter()
        .filter_map(|c| match c {
            Call::Gesture(g) => {
                let path = &g.fingers[0];
                Some((path.first()?.at, path.last()?.at))
            }
            _ => None,
        })
        .filter(|(from, to)| (from.x - to.x).abs() + (from.y - to.y).abs() > 20.0)
        .collect()
}

async fn kept_steps(d: &Daemon) -> Vec<Value> {
    let kept = ok(d, "default", "journal", json!({"keep": true})).await;
    kept["steps"].as_array().unwrap().clone()
}

/// Recorded agent runs of 2026-11-26: 8 taps named text that was further along a list or a row of tabs, each was
/// refused with "It may be off screen", and each agent's next call was the `scroll` the hint named, which found the
/// text in 1 or 4 drags (decision D140).
#[tokio::test(start_paused = true)]
async fn a_tap_on_text_further_down_the_list_scrolls_to_it_and_taps_it() {
    let pages = vec![
        list_tree(&["Row 0", "Row 1"]),
        list_tree(&["Row 1", "Row 6"]),
        list_tree(&["Row 6", "Shop"]),
    ];
    let (source, fake) = FakeSource::with(vec![pages[0].clone()]);
    turns_pages(&fake, pages);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let r = ok(&d, "default", "act", tap_text("Shop")).await;
    let summary = r["summary"].as_str().unwrap();
    assert!(
        summary.starts_with("scrolled down 2 times, then tapped @e")
            && summary.contains("\"Shop\""),
        "{r}"
    );
    assert_eq!(drags(&fake).len(), 2, "{:?}", fake.calls());
    let Some(Call::Gesture(tap)) = fake.calls().last().cloned() else {
        panic!("the last call is the tap: {:?}", fake.calls());
    };
    assert_eq!(tap.fingers[0][0].at, Point { x: 180.0, y: 175.0 });
    let text = r["observation"]["text"].as_str().unwrap();
    assert!(
        text.contains("\"Row 6\"") && text.contains("\"Shop\""),
        "the reply is against the screen the agent last saw, so it lists what the scrolls brought: {text}"
    );
    let kept = kept_steps(&d).await;
    assert_eq!(kept.len(), 1, "a replay's tap scrolls again: {kept:?}");
    assert_eq!(kept[0]["params"]["action"]["target"]["text"], "Shop");
}

/// A list that scrolls as Android's do, 600 points of it showing: it follows the finger from the first point of a
/// drag that is more than the touch slop from where the finger went down, so that move itself moves nothing (the
/// testbed's list and Settings on the API 37 emulator moved 166.1, 332.6 and 498.7 points for drags of 184.6, 369.2
/// and 553.8 in ten even steps), and it stops at both ends. A finger that goes on pulling down at the top is what
/// refreshes a feed, so `pulled` adds up how far; `shortest` is the shortest drag, since one under the slop is a
/// tap on whatever row is there. With `strip`, a row of tabs that says it scrolls right lies above the list. `late`
/// names drags, counted from 1, that move the list so many points less than their travel would.
struct Reel {
    rows: usize,
    tall: f32,
    strip: bool,
    stretch: f32,
    page: bool,
    /// A fixed header over the top of the page.
    header: bool,
    late: Mutex<Vec<(usize, f32)>>,
    drags: Mutex<usize>,
    at: Mutex<f32>,
    pulled: Mutex<f32>,
    shortest: Mutex<f32>,
}

impl Reel {
    const TOP: f32 = 100.0;
    const SHOWN: f32 = 600.0;
    const SLOP: f32 = 8.0;

    fn new(rows: usize, tall: f32, at: f32) -> Arc<Reel> {
        Arc::new(Reel {
            rows,
            tall,
            strip: false,
            stretch: 0.0,
            page: false,
            header: false,
            late: Mutex::new(Vec::new()),
            drags: Mutex::new(0),
            at: Mutex::new(at),
            pulled: Mutex::new(0.0),
            shortest: Mutex::new(f32::MAX),
        })
    }

    /// A list that has been dragged into its end gives back `stretch` points of the next drag before it moves.
    fn stretching(rows: usize, stretch: f32) -> Arc<Reel> {
        Arc::new(Reel {
            rows,
            tall: 80.0,
            strip: false,
            stretch,
            page: false,
            header: false,
            late: Mutex::new(Vec::new()),
            drags: Mutex::new(0),
            at: Mutex::new(0.0),
            pulled: Mutex::new(0.0),
            shortest: Mutex::new(f32::MAX),
        })
    }

    fn with_strip(rows: usize) -> Arc<Reel> {
        Arc::new(Reel {
            rows,
            tall: 80.0,
            strip: true,
            stretch: 0.0,
            page: false,
            header: false,
            late: Mutex::new(Vec::new()),
            drags: Mutex::new(0),
            at: Mutex::new(0.0),
            pulled: Mutex::new(0.0),
            shortest: Mutex::new(f32::MAX),
        })
    }

    /// A web page over a fixed bar, whose fields have a hint and no label, far enough apart that no two show at once.
    fn page() -> Arc<Reel> {
        Arc::new(Reel {
            rows: 3,
            tall: 500.0,
            strip: false,
            stretch: 0.0,
            page: true,
            header: false,
            late: Mutex::new(Vec::new()),
            drags: Mutex::new(0),
            at: Mutex::new(0.0),
            pulled: Mutex::new(0.0),
            shortest: Mutex::new(f32::MAX),
        })
    }

    fn headed_page() -> Arc<Reel> {
        let mut reel = Reel::page();
        Arc::get_mut(&mut reel).unwrap().header = true;
        reel
    }

    fn end(&self) -> f32 {
        self.rows as f32 * self.tall - Self::SHOWN
    }

    fn at(&self) -> f32 {
        *self.at.lock().unwrap()
    }

    fn tree(&self) -> RawTree {
        let at = self.at();
        let mut actions = Vec::new();
        if at > 0.5 {
            actions.push(r#""scroll_up""#);
        }
        if at < self.end() - 0.5 {
            actions.push(r#""scroll_down""#);
        }
        let mut nodes = vec![
            r#"{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}"#
                .to_string(),
            format!(
                r#"{{"p":0,"w":1,"n":"list","cls":"{}","b":[0,100,360,700],"f":"vVeS","a":[{}]}}"#,
                match self.page {
                    true => "android.webkit.WebView",
                    false => "androidx.recyclerview.widget.RecyclerView",
                },
                actions.join(",")
            ),
        ];
        for row in 0..self.rows {
            let top = Self::TOP + row as f32 * self.tall - at;
            let (from, to) = (
                top.max(Self::TOP),
                (top + self.tall).min(Self::TOP + Self::SHOWN),
            );
            if to - from < 1.0 {
                continue;
            }
            nodes.push(match self.page {
                true => format!(
                    r#"{{"p":1,"w":1,"n":"row{row}","cls":"android.widget.EditText","hint":"Field {row}","b":[0,{from},360,{}],"f":"vVeE","a":["tap","set_text"]}}"#,
                    to.min(from + 48.0)
                ),
                false => format!(
                    r#"{{"p":1,"w":1,"n":"row{row}","cls":"android.widget.Button","text":"Row {row}","b":[0,{from},360,{to}],"f":"vVe","a":["tap"]}}"#
                ),
            });
        }
        if self.page {
            let bar = nodes.len() - 1;
            nodes.push(r#"{"p":1,"w":1,"n":"bar","cls":"android.view.View","b":[0,640,360,700],"f":"vVe"}"#.to_string());
            for (i, name) in ["Home", "Account"].iter().enumerate() {
                nodes.push(format!(
                    r#"{{"p":{},"w":1,"n":"bar{i}","cls":"android.widget.Button","text":"{name}","b":[{},640,{},700],"f":"vVe","a":["tap"]}}"#,
                    bar + 1,
                    180 * i,
                    180 * (i + 1)
                ));
            }
        }
        if self.header {
            let head = nodes.len();
            nodes.push(r#"{"p":1,"w":1,"n":"head","cls":"android.view.View","b":[0,100,360,160],"f":"vVe"}"#.to_string());
            for (i, name) in ["Menu", "Cart"].iter().enumerate() {
                nodes.push(format!(
                    r#"{{"p":{head},"w":1,"n":"head{i}","cls":"android.widget.Button","text":"{name}","b":[{},100,{},160],"f":"vVe","a":["tap"]}}"#,
                    180 * i,
                    180 * (i + 1)
                ));
            }
        }
        if self.strip {
            nodes.push(
                r#"{"p":0,"w":1,"n":"tabs","cls":"android.view.View","b":[0,40,360,88],"f":"vVeS","a":["scroll_fwd","scroll_right"]}"#
                    .to_string(),
            );
            let tabs = nodes.len() - 1;
            for (i, tab) in ["Taps", "Text", "List", "Busy"].iter().enumerate() {
                let left = 90 * i;
                nodes.push(format!(
                    r#"{{"p":{tabs},"w":1,"n":"tab{i}","cls":"android.widget.Button","text":"{tab}","b":[{left},40,{},88],"f":"vVe","a":["tap"]}}"#,
                    left + 90
                ));
            }
        }
        let json = format!(
            r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}}],"nodes":[{}]}}"#,
            nodes.join(",")
        );
        RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
    }

    fn drive(self: &Arc<Reel>, fake: &FakeDevice) {
        let reel = self.clone();
        fake.on_gesture(move |g| {
            let path = &g.fingers[0];
            let (down, up) = (path.first()?.at.y, path.last()?.at.y);
            if path.len() <= 2 || down == up {
                return None;
            }
            let mut shortest = reel.shortest.lock().unwrap();
            *shortest = shortest.min((up - down).abs());
            let grabbed = path
                .iter()
                .map(|p| p.at.y)
                .find(|y| (y - down).abs() > Self::SLOP)?;
            let mut moved = grabbed - up;
            if moved < 0.0 && reel.at() > reel.end() - 0.5 {
                moved = (moved + reel.stretch).min(0.0);
            }
            let nth = {
                let mut drags = reel.drags.lock().unwrap();
                *drags += 1;
                *drags
            };
            for (_, less) in reel.late.lock().unwrap().iter().filter(|(n, _)| *n == nth) {
                moved = moved.signum() * (moved.abs() - less).max(0.0);
            }
            let wanted = reel.at() + moved;
            *reel.pulled.lock().unwrap() += (-wanted).max(0.0);
            *reel.at.lock().unwrap() = wanted.clamp(0.0, reel.end());
            Some(vec![reel.tree()])
        });
    }

    async fn daemon(self: &Arc<Reel>) -> (Arc<Daemon>, Arc<FakeDevice>, tempfile::TempDir) {
        let (source, fake) = FakeSource::with(vec![self.tree()]);
        self.drive(&fake);
        let (d, home) = daemon(source);
        ok(&d, "default", "snapshot", json!({})).await;
        (d, fake, home)
    }
}

#[tokio::test(start_paused = true)]
async fn a_tap_on_text_the_list_does_not_hold_scrolls_back_and_says_what_it_scrolled() {
    let reel = Reel::new(30, 80.0, 0.0);
    let (d, fake, _home) = reel.daemon().await;
    let e = err(&d, "default", "act", tap_text("Zebra")).await;
    assert_eq!(e.data["code_name"], "not_found", "{e:?}");
    assert_eq!(
        e.data["hint"],
        "Scrolled down to the end and back without finding it."
    );
    assert!(reel.at() < 0.5, "the list is where it was: {}", reel.at());
    assert!(
        *reel.pulled.lock().unwrap() < 0.5,
        "nothing pulled at the top"
    );
    assert_eq!(
        e.data["screen"], "",
        "the screen is the one the agent last saw: {e:?}"
    );
    let dragged = drags(&fake);
    let down = dragged.iter().filter(|(from, to)| from.y > to.y).count();
    assert_eq!(
        (down, dragged.len() - down),
        (4, 4),
        "1,800 points in four drags that move at most 464, and back in four of 450: {dragged:?}"
    );
    assert_eq!(fake.calls().len(), 8, "and no tap: {:?}", fake.calls());
    assert!(kept_steps(&d).await.is_empty());
}

/// The first build dragged back as often as it had dragged forward. From the middle of a list that left it short,
/// since the last drag forward was cut off by the end, and at the top of a list the last drag back pulled on. The
/// second measured how far the rows had moved and took every drag to lose the same length before it moves
/// anything, which a drag in even steps does not: Settings on the API 37 emulator came back 14.9 points short and
/// the testbed's list a row short. Ten points from the end is a drag back of 26, and rows 150 tall are never whole
/// in two reads that follow each other.
#[tokio::test(start_paused = true)]
async fn a_look_from_the_middle_of_a_list_comes_back_to_the_point_it_left() {
    for (tall, at) in [(80.0, 500.0), (80.0, 1790.0), (150.0, 333.0)] {
        let reel = Reel::new(30, tall, at);
        let (d, _fake, _home) = reel.daemon().await;
        let e = err(&d, "default", "act", tap_text("Zebra")).await;
        assert_eq!(e.data["code_name"], "not_found", "{e:?}");
        assert!(
            (reel.at() - at).abs() < 0.5,
            "rows {tall} tall from {at}: the list is at {}",
            reel.at()
        );
        assert_eq!(e.data["screen"], "", "{e:?}");
        let shortest = *reel.shortest.lock().unwrap();
        assert!(
            shortest > 2.0 * Reel::SLOP,
            "no drag short enough to be a tap: {shortest}"
        );
    }
}

/// The first drag back from the end of the testbed's row of tabs moved 20 to 68 points less than its length: the row
/// was still giving back the stretch of the drag that had reached its end (API 37 emulator).
#[tokio::test(start_paused = true)]
async fn a_list_that_gives_way_late_at_its_end_is_still_put_back_where_it_was() {
    let reel = Reel::stretching(30, 36.0);
    let (d, fake, _home) = reel.daemon().await;
    let e = err(&d, "default", "act", tap_text("Zebra")).await;
    assert_eq!(
        e.data["hint"],
        "Scrolled down to the end and back without finding it."
    );
    assert!(reel.at() < 0.5, "the list is where it was: {}", reel.at());
    assert!(*reel.pulled.lock().unwrap() < 0.5);
    assert_eq!(e.data["screen"], "", "{e:?}");
    assert_eq!(
        drags(&fake).len(),
        9,
        "four down, four back, and one for the 36 points the first of those lost: {:?}",
        drags(&fake)
    );
}

/// The first drag after the testbed started moved its row of tabs 278.5 points where the next two moved 313.1: the
/// app was late by one more of the drag's steps (3 runs in 30, API 37 emulator). Taken for what every drag loses,
/// that sent each drag back 34.7 points too far, the row was pulled into its start, and the tap that followed did
/// nothing while the row gave that back. Some drags also moved 10.7 points more than their travel less the first
/// move, and the least loss taken for every drag's left the testbed's list 10.7 short.
#[tokio::test(start_paused = true)]
async fn a_drag_that_moved_less_or_more_than_the_others_does_not_set_how_far_the_drags_back_go() {
    for (rows, late) in [(30, 34.7), (12, 34.7), (30, -10.7), (200, -10.7)] {
        let reel = Reel::new(rows, 80.0, 0.0);
        *reel.late.lock().unwrap() = vec![(1, late)];
        let (d, _fake, _home) = reel.daemon().await;
        let e = err(&d, "default", "act", tap_text("Zebra")).await;
        assert_eq!(e.data["code_name"], "not_found", "{e:?}");
        assert!(
            reel.at() < 0.5,
            "{rows} rows, {late}: the list is at {}",
            reel.at()
        );
        let pulled = *reel.pulled.lock().unwrap();
        assert!(
            pulled < 0.5,
            "{rows} rows, {late}: pulled {pulled} at the top"
        );
    }
}

/// One pull after the drags back left the testbed's row of tabs 16 points off in 1 run of 25: in another, the
/// drags back had left it 89.9 points off and the pull that followed 8.8 (API 37 emulator).
#[tokio::test(start_paused = true)]
async fn a_pull_that_falls_short_of_where_the_list_began_is_followed_by_one_more() {
    let reel = Reel::new(30, 80.0, 0.0);
    *reel.late.lock().unwrap() = vec![(5, 89.9), (9, 8.8)];
    let (d, fake, _home) = reel.daemon().await;
    let e = err(&d, "default", "act", tap_text("Zebra")).await;
    assert_eq!(e.data["code_name"], "not_found", "{e:?}");
    assert!(reel.at() < 0.5, "the list is at {}", reel.at());
    assert!(*reel.pulled.lock().unwrap() < 0.5);
    assert_eq!(
        drags(&fake).len(),
        10,
        "four down, four back, and two pulls: {:?}",
        drags(&fake)
    );
}

/// On an emulator that had run for hours the drags back fell so far short that no row of the first screen was in
/// view, and with nothing to read the distance against, the list stayed nine rows from where it began.
#[tokio::test(start_paused = true)]
async fn a_way_back_that_falls_far_short_is_measured_against_the_screens_the_look_passed() {
    let reel = Reel::new(30, 80.0, 0.0);
    *reel.late.lock().unwrap() = vec![(5, 300.0), (6, 300.0), (7, 300.0), (8, 300.0)];
    let (d, _fake, _home) = reel.daemon().await;
    let e = err(&d, "default", "act", tap_text("Zebra")).await;
    assert_eq!(
        e.data["hint"],
        "Scrolled down to the end and back without finding it."
    );
    assert!(reel.at() < 0.5, "the list is at {}", reel.at());
    assert!(*reel.pulled.lock().unwrap() < 0.5);
    assert_eq!(e.data["screen"], "", "{e:?}");
}

/// Six drags of 80% show as much of a list as the eight of 60% that the first build made, and a miss on the
/// testbed's 1,000 rows took 20.6 s with those eight, the drags back, and a look along the row of tabs after them
/// (API 37 emulator).
/// The testbed's web page over a fixed bar (API 37 emulator): the bar's buttons were the only rows with a name, so a
/// look that had left the page at its end read them as not having moved and said it had gone back.
#[tokio::test(start_paused = true)]
async fn a_look_does_not_take_a_pages_fixed_bar_for_rows_that_stayed_put() {
    let reel = Reel::page();
    let (d, _fake, _home) = reel.daemon().await;
    let e = err(&d, "default", "act", tap_text("Zebra")).await;
    assert_eq!(e.data["code_name"], "not_found", "{e:?}");
    let hint = e.data["hint"].as_str().unwrap();
    assert!(reel.at() > 0.5, "{hint}");
    assert!(
        hint.starts_with(
            "Scrolled down to the end without finding it. The screen is where that left it."
        ),
        "{hint}"
    );
}

/// The same under a fixed header: its buttons stayed put too, and the page left at its end read as gone back.
#[tokio::test(start_paused = true)]
async fn a_look_does_not_take_a_pages_fixed_header_for_rows_that_stayed_put() {
    let reel = Reel::headed_page();
    let (d, _fake, _home) = reel.daemon().await;
    let e = err(&d, "default", "act", tap_text("Zebra")).await;
    assert_eq!(e.data["code_name"], "not_found", "{e:?}");
    let hint = e.data["hint"].as_str().unwrap();
    assert!(reel.at() > 0.5, "{hint}");
    assert!(
        hint.starts_with(
            "Scrolled down to the end without finding it. The screen is where that left it."
        ),
        "{hint}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_tap_on_text_gives_up_after_six_drags_and_names_the_scroll_that_looks_further() {
    let reel = Reel::with_strip(200);
    let (d, fake, _home) = reel.daemon().await;
    let e = err(&d, "default", "act", tap_text("Zebra")).await;
    assert_eq!(e.data["code_name"], "not_found", "{e:?}");
    assert_eq!(
        e.data["hint"],
        "Scrolled down 6 times and back without finding it. `phonedriver scroll down --until \"Zebra\"` or `phonedriver scroll right --within @e1 --until \"Zebra\"` looks further."
    );
    assert!(reel.at() < 0.5, "{}", reel.at());
    assert!(*reel.pulled.lock().unwrap() < 0.5);
    let dragged = drags(&fake);
    assert!(
        dragged.iter().all(|(from, to)| from.x == to.x),
        "no drag along the tabs once the six are spent: {dragged:?}"
    );
    assert_eq!(
        dragged.len(),
        12,
        "six down, and the same six back: {dragged:?}"
    );
    assert_eq!(fake.calls().len(), 12, "{:?}", fake.calls());
    assert_eq!(e.data["screen"], "", "{e:?}");
}

#[tokio::test(start_paused = true)]
async fn a_tap_that_looks_plays_its_pulls_and_the_pulls_back_as_scrolls() {
    let reel = Reel::with_strip(200);
    let (d, fake, _home) = reel.daemon().await;
    let _ = err(&d, "default", "act", tap_text("Zebra")).await;
    let gestures = fake
        .calls()
        .iter()
        .filter(|c| matches!(c, Call::Gesture(_)))
        .count();
    assert_eq!(gestures, 12, "{:?}", fake.calls());
    assert_eq!(
        fake.scrolls(),
        gestures,
        "each stops where the finger stopped"
    );
}

fn list_under_tab_bar(rows: &[(&str, f32)]) -> RawTree {
    list_under_tab_bar_read(rows, true)
}

/// The same screen read by a route that cannot tell that the list scrolls, as a Simulator read through simio.
fn list_under_tab_bar_read(rows: &[(&str, f32)], scrolls: bool) -> RawTree {
    let list = if scrolls {
        r#"{"p":0,"w":1,"n":"list","cls":"androidx.recyclerview.widget.RecyclerView","b":[0,100,360,700],"f":"vVeS","a":["scroll_down","scroll_up"]}"#
    } else {
        r#"{"p":0,"w":1,"n":"list","cls":"androidx.recyclerview.widget.RecyclerView","b":[0,100,360,700],"f":"vVe"}"#
    };
    let mut nodes = vec![
        r#"{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}"#
            .to_string(),
        list.to_string(),
    ];
    for (label, top) in rows {
        nodes.push(format!(
            r#"{{"p":1,"w":1,"cls":"android.widget.Button","text":"{label}","b":[0,{top},360,{}],"f":"vVe","a":["tap"]}}"#,
            top + 52.0
        ));
    }
    nodes.push(
        r#"{"p":0,"w":1,"cls":"android.widget.Button","text":"Busy","b":[0,708,360,760],"f":"vVe","a":["tap"]}"#
            .to_string(),
    );
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}}],"nodes":[{}]}}"#,
        nodes.join(",")
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

fn form_with_wheels(cells: &[(&str, f32)], wheel_row: Option<f32>) -> RawTree {
    form_showing(cells, wheel_row, ["May", "15", "2026"])
}

fn form_showing(cells: &[(&str, f32)], wheel_row: Option<f32>, wheels: [&str; 3]) -> RawTree {
    let mut nodes = vec![
        json!({"p": -1, "cls": "XCUIElementTypeApplication", "b": [0, 0, 402, 874], "f": "vVe"}),
        json!({"p": 0, "cls": "XCUIElementTypeTable", "b": [0, 100, 402, 700], "f": "vVeS", "a": ["scroll_down", "scroll_up"]}),
    ];
    for (label, top) in cells {
        nodes.push(json!({"p": 1, "cls": "XCUIElementTypeCell", "text": label, "b": [16.0, *top, 386.0, top + 44.0], "f": "vVe", "a": ["tap"]}));
    }
    if let Some(top) = wheel_row {
        let row = nodes.len();
        nodes.push(json!({"p": 1, "cls": "XCUIElementTypeCell", "text": "Birthday", "b": [16.0, top, 386.0, top + 216.0], "f": "vVe"}));
        for (i, value) in wheels.iter().enumerate() {
            let left = 40.0 + 110.0 * i as f32;
            nodes.push(json!({"p": row, "cls": "XCUIElementTypePickerWheel", "sd": value, "b": [left, top + 8.0, left + 100.0, top + 208.0], "f": "vVe"}));
        }
    }
    let mut tree = RawTree::from_ios_json(&json!({ "nodes": nodes }).to_string()).unwrap();
    tree.windows.push(phonedriver_core::raw::RawWindow {
        title: None,
        id: 0,
        kind: "application".into(),
        package: Some("com.example".into()),
        layer: 0,
        bounds: Rect {
            x: 0.0,
            y: 0.0,
            w: 402.0,
            h: 874.0,
        },
    });
    tree
}

/// The testbed's form on an iPhone 17 Pro Simulator (iOS 26.5): `tap Large` looked down the form and back, and once
/// the pulls stopped where the finger stopped (D302), the second and third pulls back went down on the Birthday
/// wheels and turned them to May and June, 3 rounds in 3. A drag anywhere on a picker turns its nearest wheel.
#[tokio::test(start_paused = true)]
async fn a_look_pulls_beside_the_rows_that_hold_picker_wheels() {
    let pages = vec![
        form_with_wheels(&[("Name", 120.0), ("Email", 170.0)], Some(230.0)),
        form_with_wheels(&[("Plan", 500.0)], Some(150.0)),
        form_with_wheels(&[("Size", 300.0), ("Volume", 400.0)], None),
    ];
    let (source, fake) = FakeSource::with(vec![pages[0].clone()]);
    turns_pages(&fake, pages);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let _ = err(&d, "default", "act", tap_text("Zebra")).await;
    let dragged = drags(&fake);
    assert!(dragged.len() >= 3, "{:?}", fake.calls());
    for (from, to) in &dragged {
        assert!(
            from.x > 386.0 && to.x > 386.0 && from.x < 402.0,
            "beside the wheels' row: {from:?} to {to:?}"
        );
    }
}

/// The testbed's date wheel on an iPhone 17 Pro Simulator (iOS 26.5): after the lift a wheel snaps to its row for about
/// 220 ms, drawing less than the settle counts (at most 4,032 pt²), and 1 reply in 10 named the row it was passing.
#[tokio::test(start_paused = true)]
async fn the_reply_after_a_wheel_is_turned_waits_until_it_stops_drawing() {
    let at = |month| form_showing(&[("Name", 120.0)], Some(230.0), [month, "15", "2026"]);
    let (source, fake) = FakeSource::with(vec![at("January")]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    fake.on_gesture(move |_| Some(vec![at("April")]));
    let over = |seq, area| FrameRef {
        seq,
        shown_by: None,
        device_us: None,
        changed_area_pt2: area,
        changed_box: Some(Rect {
            x: 113.0,
            y: 238.0,
            w: 133.0,
            h: 200.0,
        }),
    };
    let f = fake.clone();
    tokio::spawn(async move {
        while !f.calls().iter().any(|c| matches!(c, Call::Gesture(_))) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        f.push_frame(over(1, 10_000.0));
        for seq in 2..10 {
            tokio::time::sleep(Duration::from_millis(40)).await;
            f.push_frame(over(seq, 2_000.0));
        }
        f.set_tree(at("May"));
    });
    let r = ok(
        &d,
        "default",
        "act",
        scroll(json!({"in": {"text": "Birthday"}})),
    )
    .await;
    let text = r["observation"]["text"].as_str().unwrap_or_default();
    assert!(text.contains("\"January\" → \"May\""), "{r}");
}

/// The testbed's list of words on an iPhone 17 Pro Simulator (iOS 26.5): two pulls that stop where the finger stops
/// left "Soteka" at y 785 to 837, drawn under the floating tab bar (796 down) past the list's frame (to 791.7), and its
/// middle was the "Busy" tab, 29 taps in 30.
#[tokio::test(start_paused = true)]
async fn a_look_that_finds_its_row_past_the_end_of_the_list_drags_it_in_before_tapping() {
    let pages = vec![
        list_under_tab_bar(&[("Tofusa", 120.0), ("Zipabe", 400.0)]),
        list_under_tab_bar(&[("Deziki", 300.0), ("Soteka", 690.0)]),
        list_under_tab_bar(&[("Soteka", 200.0), ("Pobami", 600.0)]),
    ];
    let (source, fake) = FakeSource::with(vec![pages[0].clone()]);
    turns_pages(&fake, pages);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let r = ok(&d, "default", "act", tap_text("Soteka")).await;
    assert!(
        r["summary"]
            .as_str()
            .unwrap()
            .starts_with("scrolled down 2 times, then tapped @e"),
        "{r}"
    );
    let y = tapped_y(fake.calls().last().unwrap());
    assert!(
        (200.0..252.0).contains(&y),
        "on Soteka, not under the bar: {y}"
    );
}

/// A Simulator read through simio shows a list's rows but not that the list scrolls (decision D312): a `tap` on a
/// row off screen moves the reads to the route that tells, then looks.
#[tokio::test(start_paused = true)]
async fn a_tap_on_a_row_off_screen_reads_by_the_route_that_tells_what_scrolls_and_looks() {
    let rows = [("Tofusa", 120.0), ("Zipabe", 400.0)];
    let pages = vec![
        list_under_tab_bar(&rows),
        list_under_tab_bar(&[("Deziki", 300.0), ("Soteka", 450.0)]),
    ];
    let (source, fake) = FakeSource::with(vec![list_under_tab_bar_read(&rows, false)]);
    fake.reads_what_scrolls_by_another_route(vec![pages[0].clone()]);
    turns_pages(&fake, pages);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let r = ok(&d, "default", "act", tap_text("Soteka")).await;
    assert!(
        r["summary"]
            .as_str()
            .unwrap()
            .starts_with("scrolled down 1 time, then tapped @e"),
        "{r}"
    );
}

/// A screen that holds nothing that scrolls by any route is refused as before, with no read moved.
#[tokio::test(start_paused = true)]
async fn a_tap_on_text_on_no_screen_where_no_route_tells_of_a_list_is_refused_at_once() {
    let rows = [("Tofusa", 120.0), ("Zipabe", 400.0)];
    let (source, fake) = FakeSource::with(vec![list_under_tab_bar_read(&rows, false)]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let e = err(&d, "default", "act", tap_text("Soteka")).await;
    assert!(e.message.contains("no element matches"), "{e:?}");
    assert!(fake.calls().is_empty(), "{:?}", fake.calls());
}

/// A feed of cards as tall as the window shares no row between one drag and the next, so how far it moved cannot
/// be read off the screen, and a drag back by guess could pull on at the top. The first drag's pull back over rows
/// it may have carried past (decision D309) shows the first card again, so the look pulls back no more.
#[tokio::test(start_paused = true)]
async fn a_look_that_cannot_tell_how_far_it_scrolled_leaves_the_list_there_and_says_so() {
    let pages = vec![
        list_tree(&["Row 0", "Row 1"]),
        list_tree(&["Row 5", "Row 6"]),
        list_tree(&["Row 998", "Row 999"]),
    ];
    let (source, fake) = FakeSource::with(vec![pages[0].clone()]);
    turns_pages(&fake, pages);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let e = err(&d, "default", "act", tap_text("Zebra")).await;
    assert_eq!(
        e.data["hint"],
        "Scrolled down to the end without finding it. The screen is where that left it."
    );
    assert_eq!(
        ways(&fake),
        [true, false, true, true, true, true],
        "a drag, a pull back that showed the first card again, the drag again, one more that moves the list, two \
         that do not, none back: {:?}",
        fake.calls()
    );
    let screen = e.data["screen"].as_str().unwrap();
    assert!(screen.contains("\"Row 999\""), "{screen}");
}

#[tokio::test(start_paused = true)]
async fn a_tap_on_text_close_to_a_label_on_screen_or_sent_without_settling_scrolls_nothing() {
    let (source, fake) = FakeSource::with(vec![list_tree(&["Wi-Fi", "Row 1"])]);
    turns_pages(
        &fake,
        vec![
            list_tree(&["Wi-Fi", "Row 1"]),
            list_tree(&["Wifi", "Row 3"]),
        ],
    );
    let (d, _home) = daemon(source);
    let e = err(&d, "default", "act", tap_text("Wifi")).await;
    let hint = e.data["hint"].as_str().unwrap();
    assert!(hint.starts_with("Use one of these instead"), "{hint}");
    let mut unsettled = tap_text("Zebra");
    unsettled["settle"] = json!(false);
    let e = err(&d, "default", "act", unsettled).await;
    assert!(
        e.data["hint"]
            .as_str()
            .unwrap()
            .starts_with("It may be off screen"),
        "{e:?}"
    );
    assert_eq!(fake.calls().len(), 0, "{:?}", fake.calls());
}

fn tab_row(labels: &[&str]) -> RawTree {
    sideways(48, labels)
}

/// Buttons side by side in something `tall` points high that scrolls to the right.
fn sideways(tall: i32, labels: &[&str]) -> RawTree {
    scrolling_sideways(tall, labels, r#""scroll_fwd","scroll_right""#)
}

/// A row of tabs part of the way along: it says it scrolls back and to the left, and forward and to the right when
/// `further`.
fn tab_row_along(labels: &[&str], further: bool) -> RawTree {
    let actions = match further {
        true => r#""scroll_back","scroll_left","scroll_fwd","scroll_right""#,
        false => r#""scroll_back","scroll_left""#,
    };
    scrolling_sideways(48, labels, actions)
}

fn scrolling_sideways(tall: i32, labels: &[&str], actions: &str) -> RawTree {
    let mut nodes = vec![
        r#"{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}"#
            .to_string(),
        format!(
            r#"{{"p":0,"w":1,"cls":"android.view.View","b":[0,0,360,{tall}],"f":"vVeS","a":[{actions}]}}"#
        ),
    ];
    for (i, l) in labels.iter().enumerate() {
        let left = 90 * i as i32;
        nodes.push(format!(
            r#"{{"p":1,"w":1,"cls":"android.widget.Button","text":"{l}","b":[{left},0,{},48],"f":"vVe","a":["tap"]}}"#,
            left + 90
        ));
    }
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}}],"nodes":[{}]}}"#,
        nodes.join(",")
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

/// The testbed's row of tabs (API 37 emulator) reports `scroll_fwd` and `scroll_right`. Read as "scrolls down and
/// right", it sent four agents' hints to `scroll` down first, and a drag down inside the row moves nothing.
#[tokio::test(start_paused = true)]
async fn a_tap_on_a_tab_further_along_its_row_drags_the_row_sideways() {
    let pages = vec![
        tab_row(&["Taps", "Text", "List", "Busy"]),
        tab_row(&["List", "Busy", "Wait", "Shop"]),
    ];
    let (source, fake) = FakeSource::with(vec![pages[0].clone()]);
    turns_pages(&fake, pages);
    let (d, _home) = daemon(source);
    let snap = ok(&d, "default", "snapshot", json!({})).await;
    let text = snap["text"].as_str().unwrap();
    assert!(text.contains("scrollable→"), "{text}");
    let r = ok(&d, "default", "act", tap_text("Shop")).await;
    let summary = r["summary"].as_str().unwrap();
    assert!(
        summary.starts_with("scrolled right 1 time, then tapped @e"),
        "{r}"
    );
    let dragged = drags(&fake);
    let [(from, to)] = dragged[..] else {
        panic!("one drag: {:?}", fake.calls());
    };
    assert!(
        from.x - to.x > 20.0 && from.y == to.y && from.y < 48.0,
        "{from:?} to {to:?}"
    );
}

fn tabs_from_the_middle() -> Vec<RawTree> {
    vec![
        tab_row(&["Taps", "Text", "List", "Busy"]),
        tab_row_along(&["List", "Busy", "Wait", "Shop"], true),
        tab_row_along(&["Wait", "Shop", "Cart", "Help"], false),
    ]
}

/// The testbed on the API 37 emulator, 2026-11-27: `tap "Shop"` scrolled the row of tabs to the right and tapped it,
/// and the `tap "Taps"` that followed answered `Scrolled right to the end and back without finding it`, with `Taps`
/// to the left of what the row showed. The tap that found one tab had put the others out of reach.
#[tokio::test(start_paused = true)]
async fn a_tap_on_a_tab_back_along_its_row_puts_the_row_back_and_then_looks_left() {
    let pages = tabs_from_the_middle();
    let (source, fake) = FakeSource::with(vec![pages[1].clone()]);
    turns_pages_from(&fake, pages, 1);
    let (d, _home) = daemon(source);
    let snap = ok(&d, "default", "snapshot", json!({})).await;
    let text = snap["text"].as_str().unwrap();
    assert!(text.contains("scrollable←→"), "{text}");
    let r = ok(&d, "default", "act", tap_text("Taps")).await;
    let summary = r["summary"].as_str().unwrap();
    assert!(
        summary.starts_with("scrolled right to the end and left 1 time, then tapped @e"),
        "{r}"
    );
    let dragged = drags(&fake);
    let leftward: Vec<bool> = dragged.iter().map(|(from, to)| from.x > to.x).collect();
    assert_eq!(
        leftward,
        [true, false, false],
        "to the end, back to where the row was, then one drag the other way: {dragged:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_tap_on_text_neither_end_of_the_row_holds_leaves_the_row_where_it_was() {
    let pages = tabs_from_the_middle();
    let (source, fake) = FakeSource::with(vec![pages[1].clone()]);
    turns_pages_from(&fake, pages, 1);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let e = err(&d, "default", "act", tap_text("Zebra")).await;
    assert_eq!(e.data["code_name"], "not_found", "{e:?}");
    assert_eq!(
        e.data["hint"],
        "Scrolled right to the end and left to the start and back without finding it."
    );
    assert_eq!(
        e.data["screen"], "",
        "the screen is the one the agent last saw: {e:?}"
    );
    let dragged = drags(&fake);
    let leftward: Vec<bool> = dragged.iter().map(|(from, to)| from.x > to.x).collect();
    assert_eq!(leftward, [true, false, false, true], "{dragged:?}");
    let after = ok(&d, "default", "snapshot", json!({})).await;
    let text = after["text"].as_str().unwrap();
    assert!(
        text.contains("\"Wait\"") && !text.contains("\"Taps\""),
        "{text}"
    );
}

/// The testbed's form on the Honor X8 (2026-11-29): `tap "Dialogs"` took the `Brightness` slider, which names
/// `scroll_fwd` and `scroll_back`, for the largest thing that scrolls down, and its drags went down on the slider's
/// middle and set it to 50%. They also spent the look's six drags, so the row of tabs was never looked along.
#[tokio::test(start_paused = true)]
async fn a_tap_on_text_that_is_nowhere_never_drags_a_slider() {
    let json = r#"{"windows":[{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}],"nodes":[
        {"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"},
        {"p":0,"w":1,"cls":"android.widget.SeekBar","desc":"Brightness","b":[0,214,360,232],"f":"vVe","a":["scroll_fwd","scroll_back"]},
        {"p":0,"w":1,"cls":"android.widget.Button","text":"Save","b":[0,312,360,360],"f":"vVe","a":["tap"]}]}"#;
    let tree = RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap();
    let (source, fake) = FakeSource::with(vec![tree]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let e = err(&d, "default", "act", tap_text("Dialogs")).await;
    assert_eq!(e.data["code_name"], "not_found", "{e:?}");
    let gestures = fake
        .calls()
        .into_iter()
        .filter(|c| matches!(c, Call::Gesture(_)))
        .count();
    assert_eq!(gestures, 0, "{:?}", fake.calls());
    assert!(
        !e.data["hint"]
            .as_str()
            .unwrap_or_default()
            .contains("scroll"),
        "{e:?}"
    );
}

/// A row at its start has nothing to its left, so a miss there is the drags it was before a tap looked left.
#[tokio::test(start_paused = true)]
async fn a_row_at_its_start_is_not_looked_along_to_the_left() {
    let pages = vec![
        tab_row(&["Taps", "Text", "List", "Busy"]),
        tab_row_along(&["List", "Busy", "Wait", "Shop"], false),
    ];
    let (source, fake) = FakeSource::with(vec![pages[0].clone()]);
    turns_pages(&fake, pages);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let e = err(&d, "default", "act", tap_text("Zebra")).await;
    assert_eq!(
        e.data["hint"],
        "Scrolled right to the end and back without finding it."
    );
    let dragged = drags(&fake);
    let leftward: Vec<bool> = dragged.iter().map(|(from, to)| from.x > to.x).collect();
    assert_eq!(leftward, [true, false], "{dragged:?}");
}

/// Settings on the API 37 emulator: a row that was also on screen one drag further down came back under a new ref,
/// since the reads on the way had last seen it at that other place, and the refused tap answered with the whole
/// screen under new refs.
#[tokio::test(start_paused = true)]
async fn a_tap_that_looked_and_found_nothing_leaves_the_rows_the_refs_they_had() {
    let reel = Reel::new(30, 80.0, 0.0);
    let (source, fake) = FakeSource::with(vec![reel.tree()]);
    reel.drive(&fake);
    let (d, _home) = daemon(source);
    let snap = ok(&d, "default", "snapshot", json!({})).await;
    let row = snap["text"]
        .as_str()
        .unwrap()
        .lines()
        .find(|l| l.contains("\"Row 5\""))
        .and_then(|l| l.trim_start().split(' ').next())
        .unwrap()
        .trim_start_matches('@')
        .to_string();
    let e = err(&d, "default", "act", tap_text("Zebra")).await;
    assert_eq!(e.data["screen"], "", "{e:?}");
    let r = ok(&d, "default", "act", tap_ref(&row)).await;
    assert!(r["summary"].as_str().unwrap().contains("\"Row 5\""), "{r}");
}

/// Chrome's first-run screen (API 37 emulator) is a pager that says it scrolls right and does not move: a tap on
/// `More options` dragged it twice and answered after 4 s. A pager that does move turns its page.
#[tokio::test(start_paused = true)]
async fn a_tap_on_text_a_pager_does_not_show_leaves_the_pager_alone() {
    let pages = vec![
        sideways(700, &["Add account", "Stay signed out"]),
        sideways(700, &["More options", "Sync"]),
    ];
    let (source, fake) = FakeSource::with(vec![pages[0].clone()]);
    turns_pages(&fake, pages);
    let (d, _home) = daemon(source);
    let started = tokio::time::Instant::now();
    let e = err(&d, "default", "act", tap_text("More options")).await;
    assert!(
        e.data["hint"].as_str().unwrap().starts_with(
            "It may be off screen: `phonedriver scroll right --within @e1 --until \"More options\"`"
        ),
        "{e:?}"
    );
    assert!(fake.calls().is_empty(), "{:?}", fake.calls());
    assert_eq!(started.elapsed(), Duration::ZERO);
}

/// Decision D265: on the test iPhone the Testbed gave no elements for 7 minutes and every reply was read from the
/// picture with no word of why. The first reply for each unread app says so in a line of its own, and the first one
/// with the whole service silent says what ends that; the header says it in every reply.
#[tokio::test(start_paused = true)]
async fn a_screen_an_app_gave_no_elements_for_says_why_once_for_each_app() {
    use phonedriver_core::raw::{RawWindow, Unread};
    let unread = |package: &str, why: Unread| RawTree {
        screen_off: false,
        windows: vec![RawWindow {
            title: None,
            id: 0,
            kind: "application".into(),
            package: Some(package.into()),
            layer: 0,
            bounds: Rect {
                x: 0.0,
                y: 0.0,
                w: 360.0,
                h: 800.0,
            },
        }],
        unread: Some(why),
        ..RawTree::default()
    };
    let (source, fake) = FakeSource::with(vec![tree(&["One"])]);
    let (d, _home) = daemon(source);
    let app_line = "hint: this app gave no elements with nothing installed";
    let said = |r: &Value| r["text"].as_str().unwrap().matches(app_line).count();
    let r = ok(&d, "default", "snapshot", json!({})).await;
    assert_eq!((said(&r), r["header"].get("unread")), (0, None), "{r}");
    fake.set_tree(unread("com.example.one", Unread::App));
    let r = ok(&d, "default", "snapshot", json!({})).await;
    assert_eq!(said(&r), 1, "{r}");
    assert_eq!(r["header"]["unread"], "app");
    let r = ok(&d, "default", "snapshot", json!({})).await;
    assert_eq!(
        (said(&r), &r["header"]["unread"]),
        (0, &json!("app")),
        "{r}"
    );
    fake.set_tree(unread("com.example.two", Unread::App));
    let r = ok(&d, "default", "act", tap_point(10.0, 10.0)).await;
    assert_eq!(
        said(&r["observation"]),
        1,
        "a second app is named once too: {r}"
    );
    fake.set_tree(unread("com.example.two", Unread::Stalled));
    let r = ok(&d, "default", "snapshot", json!({})).await;
    let text = r["text"].as_str().unwrap();
    assert!(
        text.contains("com.example.two stopped answering the iPhone's accessibility service")
            && text.contains("`phonedriver launch com.example.two --restart`"),
        "{r}"
    );
    fake.set_tree(unread("com.example.two", Unread::Service));
    let r = ok(&d, "default", "snapshot", json!({})).await;
    let text = r["text"].as_str().unwrap();
    assert!(
        text.contains("accessibility service answers for no app") && text.contains("--kill"),
        "{r}"
    );
    let r = ok(&d, "default", "snapshot", json!({})).await;
    assert!(
        !r["text"]
            .as_str()
            .unwrap()
            .contains("accessibility service"),
        "{r}"
    );
}

/// Decision D261: a tier chosen for the person, not asked for, says so on the device line, which a session is shown
/// once; a device driven as asked adds nothing.
#[tokio::test]
async fn a_tier_chosen_for_the_person_says_so_on_the_device_line_and_one_asked_for_does_not() {
    let notice =
        "nothing installed, the experimental route: `phonedriver ios setup` installs the runner";
    for (fake, said) in [
        (
            FakeDevice::new(vec![tree(&["One"])]).with_notice(notice),
            true,
        ),
        (FakeDevice::new(vec![tree(&["One"])]), false),
    ] {
        let home = tempfile::tempdir().unwrap();
        let d = Daemon::new(
            Arc::new(crate::fakes::OneDevice(Arc::new(fake))),
            Config {
                home: home.path().to_path_buf(),
            },
        );
        let r = ok(&d, "default", "snapshot", json!({})).await;
        let first = r["text"]
            .as_str()
            .unwrap()
            .lines()
            .next()
            .unwrap()
            .to_string();
        assert_eq!(
            first,
            if said {
                format!("device fake:1 · Fake · FakeOS 1 · 360x800pt · portrait · {notice}")
            } else {
                "device fake:1 · Fake · FakeOS 1 · 360x800pt · portrait".to_string()
            }
        );
        let r = ok(&d, "default", "act", tap_ref("e1")).await;
        assert_eq!(
            r["observation"]["header"]["device"].get("notice").is_some(),
            said,
            "{r}"
        );
    }
}

/// The emulator's Back areas (API 37, gesture navigation), 30 points down each side, on the fakes' 360-point screen.
const BACK_AREAS: [Rect; 2] = [
    Rect {
        x: 0.0,
        y: 0.0,
        w: 30.0,
        h: 800.0,
    },
    Rect {
        x: 330.0,
        y: 0.0,
        w: 30.0,
        h: 800.0,
    },
];

/// A strip `wide` points wide from `left`, 48 high at y 300, whose buttons are 60 points apart.
fn strip_at(left: i32, wide: i32, labels: &[&str], actions: &str) -> RawTree {
    let mut nodes = vec![
        r#"{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}"#
            .to_string(),
        format!(
            r#"{{"p":0,"w":1,"cls":"android.view.View","b":[{left},300,{},348],"f":"vVeS","a":[{actions}]}}"#,
            left + wide
        ),
    ];
    for (i, l) in labels.iter().enumerate() {
        let x = left + 60 * i as i32;
        nodes.push(format!(
            r#"{{"p":1,"w":1,"cls":"android.widget.Button","text":"{l}","b":[{x},300,{},348],"f":"vVe","a":["tap"]}}"#,
            (x + 60).min(left + wide)
        ));
    }
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}}],"nodes":[{}]}}"#,
        nodes.join(",")
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

/// A strip from `left` that scrolls right through three pages of three buttons, two buttons a page.
fn strip_pages(left: i32, wide: i32) -> Vec<RawTree> {
    vec![
        strip_at(
            left,
            wide,
            &["A0", "A1", "A2"],
            r#""scroll_fwd","scroll_right""#,
        ),
        strip_at(
            left,
            wide,
            &["A2", "A3", "A4"],
            r#""scroll_back","scroll_left","scroll_fwd","scroll_right""#,
        ),
        strip_at(
            left,
            wide,
            &["A4", "A5", "A6"],
            r#""scroll_back","scroll_left""#,
        ),
    ]
}

/// Pages that turn as `turns_pages` does, except that a drag that goes down inside one of `zones` is the system's:
/// the app leaves and the home screen is in front, as Back does on Android with gesture navigation.
fn turns_pages_unless_in(fake: &FakeDevice, pages: Vec<RawTree>, zones: &[Rect]) {
    turns_pages_from_unless_in(fake, pages, 0, zones)
}

fn turns_pages_from_unless_in(
    fake: &FakeDevice,
    pages: Vec<RawTree>,
    first: usize,
    zones: &[Rect],
) {
    let zones = zones.to_vec();
    let at = std::sync::atomic::AtomicUsize::new(first);
    fake.on_gesture(move |g| {
        let path = &g.fingers[0];
        let (from, to) = (path.first()?.at, path.last()?.at);
        if zones.iter().any(|z| inside(z, from)) {
            return Some(vec![tree(&["Home screen"])]);
        }
        let pulled = (from.x - to.x) + (from.y - to.y);
        if pulled.abs() <= 20.0 {
            return None;
        }
        let was = at.load(std::sync::atomic::Ordering::Relaxed);
        let next = if pulled > 0.0 {
            (was + 1).min(pages.len() - 1)
        } else {
            was.saturating_sub(1)
        };
        at.store(next, std::sync::atomic::Ordering::Relaxed);
        Some(vec![pages[next].clone()])
    });
}

fn all_drags(fake: &FakeDevice) -> Vec<(Point, Point)> {
    fake.calls()
        .iter()
        .filter_map(|c| match c {
            Call::Gesture(g) => Some((g.fingers[0].first()?.at, g.fingers[0].last()?.at)),
            _ => None,
        })
        .collect()
}

fn starts(fake: &FakeDevice) -> Vec<Point> {
    fake.calls()
        .iter()
        .filter_map(|c| match c {
            Call::Gesture(g) => Some(g.fingers[0].first()?.at),
            _ => None,
        })
        .collect()
}

fn in_back_area(p: &Point) -> bool {
    BACK_AREAS.iter().any(|z| inside(z, *p))
}

fn inside(z: &Rect, p: Point) -> bool {
    p.x >= z.x && p.x <= z.x + z.w && p.y >= z.y && p.y <= z.y + z.h
}

/// A field with `top` to `top + 60` of an 800-point screen, whose bars take the first and the last 40 points.
fn field_at(top: u32) -> RawTree {
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}}],"nodes":[
        {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},
        {{"p":0,"w":1,"cls":"android.widget.EditText","text":"","desc":"Field","b":[0,{top},360,{}],"f":"vVeE","a":["tap","set_text"]}}]}}"#,
        top + 60
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

#[tokio::test(start_paused = true)]
async fn text_and_clear_tap_a_field_half_under_a_system_bar_where_a_tap_would() {
    let bars = [0.0, 760.0].map(|y| Rect {
        x: 0.0,
        y,
        w: 360.0,
        h: 40.0,
    });
    for (top, clear) in [(0, 40.0..60.0), (740, 740.0..760.0)] {
        for action in [
            json!({"kind": "type", "text": "hi", "into": {"ref": "e1"}}),
            json!({"kind": "clear", "target": {"ref": "e1"}}),
        ] {
            let (source, fake) = FakeSource::with(vec![field_at(top)]);
            fake.set_gesture_zones(&bars);
            let (d, _home) = daemon(source);
            ok(&d, "default", "snapshot", json!({})).await;
            let _ = d
                .call("default", "act", json!({ "action": action.clone() }))
                .await;
            let first = starts(&fake)[0];
            assert!(clear.contains(&first.y), "{action}: {first:?}");
        }
    }
}

/// Decision D264: on the API 37 emulator with gesture navigation a 200-point strip against the right edge had its
/// first drag of the search go down at x 391 of 411, inside the 30-point Back area, and Back took the app away.
#[tokio::test(start_paused = true)]
async fn a_search_along_a_strip_at_the_right_edge_drags_outside_the_back_area_and_finds_the_far_end()
 {
    let pages = strip_pages(160, 200);
    let (source, fake) = FakeSource::with(vec![pages[0].clone()]);
    fake.set_gesture_zones(&BACK_AREAS);
    turns_pages_unless_in(&fake, pages, &BACK_AREAS);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let r = d
        .call("default", "act", tap_text("A6"))
        .await
        .unwrap_or_else(|e| panic!("{e:?} after {:?}", all_drags(&fake)));
    let summary = r["summary"].as_str().unwrap();
    assert!(
        summary.starts_with("scrolled right 2 times, then tapped @e"),
        "{r}"
    );
    let starts = starts(&fake);
    assert!(starts.len() >= 3, "two drags and the tap: {starts:?}");
    assert!(!starts.iter().any(in_back_area), "{starts:?}");
    assert_eq!(
        fake.gesture_zone_reads(),
        1,
        "one reading for the search's drags and its tap"
    );
}

/// The way back along a strip at the left edge starts near its left end. With Back sensitivity set high the Back
/// areas are wider (40 points here), and before D264 the drags back went down at x 32.
#[tokio::test(start_paused = true)]
async fn a_search_that_finds_nothing_along_a_strip_at_the_left_edge_puts_it_back_without_touching_the_back_area()
 {
    let wide = BACK_AREAS.map(|z| Rect {
        x: z.x.min(320.0),
        w: 40.0,
        ..z
    });
    let pages = strip_pages(0, 200);
    let (source, fake) = FakeSource::with(vec![pages[0].clone()]);
    fake.set_gesture_zones(&wide);
    turns_pages_unless_in(&fake, pages, &wide);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let e = err(&d, "default", "act", tap_text("Zebra")).await;
    assert_eq!(e.data["code_name"], "not_found", "{e:?}");
    assert_eq!(
        e.data["hint"],
        "Scrolled right to the end and back without finding it."
    );
    let starts = starts(&fake);
    assert!(starts.len() >= 3, "{starts:?}");
    assert!(
        !starts.iter().any(|p| wide.iter().any(|z| inside(z, *p))),
        "{starts:?}"
    );
    let snap = ok(&d, "default", "snapshot", json!({})).await;
    assert!(snap["text"].as_str().unwrap().contains("\"A0\""), "{snap}");
}

#[tokio::test(start_paused = true)]
async fn scroll_and_swipe_inside_a_strip_at_the_right_edge_go_down_outside_the_back_area() {
    let pages = strip_pages(260, 100);
    let (source, fake) = FakeSource::with(vec![pages[0].clone()]);
    fake.set_gesture_zones(&BACK_AREAS);
    turns_pages_unless_in(&fake, pages, &BACK_AREAS);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let mut right = scroll(json!({"in": {"ref": "e1"}}));
    right["action"]["direction"] = json!("right");
    let r = ok(&d, "default", "act", right).await;
    assert!(r.to_string().contains("A3"), "{r}");
    ok(
        &d,
        "default",
        "act",
        json!({"action": {"kind": "swipe", "direction": "left"}}),
    )
    .await;
    let starts = starts(&fake);
    assert_eq!(starts.len(), 2, "{starts:?}");
    assert!(!starts.iter().any(in_back_area), "{starts:?}");
}

/// A list 60 points tall against the bottom edge, as a bottom sheet that peeks: once the Home area is left out, 28
/// points remain, too short a drag. The search does not drag it and says so, and `scroll` refuses with the reason.
#[tokio::test(start_paused = true)]
async fn a_list_the_home_area_leaves_no_room_in_is_not_dragged_and_the_reply_says_why() {
    let home_area = Rect {
        x: 0.0,
        y: 768.0,
        w: 360.0,
        h: 32.0,
    };
    let json = r#"{"windows":[{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}],"nodes":[
        {"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"},
        {"p":0,"w":1,"cls":"androidx.recyclerview.widget.RecyclerView","b":[0,740,360,800],"f":"vVeS","a":["scroll_down"],"coll":{"rows":1000,"cols":1}},
        {"p":1,"w":1,"cls":"android.widget.TextView","text":"Row 0","b":[0,740,360,770],"f":"vVe"},
        {"p":1,"w":1,"cls":"android.widget.TextView","text":"Row 1","b":[0,770,360,800],"f":"vVe"}]}"#;
    let sheet = RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap();
    let (source, fake) = FakeSource::with(vec![sheet]);
    fake.set_gesture_zones(&[home_area]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let e = err(&d, "default", "act", tap_text("Zebra")).await;
    assert_eq!(e.data["code_name"], "not_found", "{e:?}");
    assert_eq!(
        e.data["hint"],
        "Did not drag down: the system's gesture area covers it."
    );
    let e = err(&d, "default", "act", scroll(json!({}))).await;
    assert!(e.message.contains("gesture area"), "{e:?}");
    assert!(starts(&fake).is_empty(), "{:?}", fake.calls());
}

/// Decision D264: on the API 37 emulator a search down a 60-point list at the bottom stopped with its last row half
/// under the Home area, the tap went to the row's middle, 4 points inside it, and the launcher came up.
#[tokio::test(start_paused = true)]
async fn a_tap_on_a_row_half_under_the_home_area_goes_to_the_half_outside_it() {
    let home_area = Rect {
        x: 0.0,
        y: 768.0,
        w: 360.0,
        h: 32.0,
    };
    let json = r#"{"windows":[{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}],"nodes":[
        {"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"},
        {"p":0,"w":1,"cls":"android.widget.TextView","text":"Lotus","b":[0,756,360,786],"f":"vVe","a":["tap"]},
        {"p":0,"w":1,"cls":"android.widget.TextView","text":"Ivy","b":[0,700,360,730],"f":"vVe","a":["tap"]}]}"#;
    let screen = RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap();
    let (source, fake) = FakeSource::with(vec![screen]);
    fake.set_gesture_zones(&[home_area]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    ok(&d, "default", "act", tap_text("Lotus")).await;
    ok(&d, "default", "act", tap_text("Ivy")).await;
    let taps = starts(&fake);
    assert_eq!(
        taps,
        [Point { x: 180.0, y: 762.0 }, Point { x: 180.0, y: 715.0 }],
        "{:?}",
        fake.calls()
    );
}

/// A row the Home area covers whole is not tapped: the reply says why and how to tap the point anyway.
#[tokio::test(start_paused = true)]
async fn a_tap_on_a_row_the_home_area_covers_whole_is_refused_with_the_reason() {
    let home_area = Rect {
        x: 0.0,
        y: 768.0,
        w: 360.0,
        h: 32.0,
    };
    let json = r#"{"windows":[{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}],"nodes":[
        {"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"},
        {"p":0,"w":1,"cls":"android.widget.TextView","text":"Lotus","b":[0,772,360,796],"f":"vVe","a":["tap"]}]}"#;
    let screen = RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap();
    let (source, fake) = FakeSource::with(vec![screen]);
    fake.set_gesture_zones(&[home_area]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let e = err(&d, "default", "act", tap_text("Lotus")).await;
    assert_eq!(e.data["code_name"], "off_screen", "{e:?}");
    assert!(
        e.message.contains("under the system gesture area") && !e.message.contains("not supported"),
        "{e:?}"
    );
    let hint = e.data["hint"].as_str().unwrap();
    assert!(
        hint.contains("`phonedriver scroll down`") && !hint.contains("doctor"),
        "{hint}"
    );
    assert!(starts(&fake).is_empty(), "{:?}", fake.calls());
}

/// A web form in a full-screen page whose checkbox lies wholly inside the left Back area, as Chrome draws one at the
/// body's default margin (API 37 emulator).
fn left_edge_checkbox(top: i32) -> RawTree {
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}}],"nodes":[
        {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},
        {{"p":0,"w":1,"cls":"androidx.recyclerview.widget.RecyclerView","b":[0,0,360,800],"f":"vVeS","a":["scroll_down","scroll_up"],"coll":{{"rows":1000,"cols":1}}}},
        {{"p":1,"w":1,"cls":"android.widget.CheckBox","desc":"Send me news","b":[11,{top},29,{}],"f":"vVec","a":["tap"]}},
        {{"p":1,"w":1,"cls":"android.widget.TextView","text":"Footer {top}","b":[40,600,360,630],"f":"vVe"}}]}}"#,
        top + 18
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

/// D976: the hint was `phonedriver scroll up`, which cannot move anything out of a strip down the side; in Chrome it
/// pulled the page to refresh and the filled form was lost.
#[tokio::test(start_paused = true)]
async fn a_checkbox_in_a_side_back_area_is_refused_with_the_point_to_tap_and_no_scroll() {
    for action in [
        tap_text("Send me news"),
        scroll(json!({"until": {"text": "Send me news"}})),
        json!({"action": {"kind": "set", "fields": [{"field": {"text": "Send me news"}, "value": "on"}]}}),
    ] {
        let (source, fake) = FakeSource::with(vec![left_edge_checkbox(365)]);
        fake.set_gesture_zones(&BACK_AREAS);
        let (d, _home) = daemon(source);
        ok(&d, "default", "snapshot", json!({})).await;
        let said = match d.call("default", "act", action.clone()).await {
            Err(e) => format!(
                "{}\n{}",
                e.message,
                e.data["hint"].as_str().unwrap_or_default()
            ),
            Ok(r) => format!(
                "{}\n{}",
                r["stopped"]["error"]["message"]
                    .as_str()
                    .unwrap_or_default(),
                r["stopped"]["error"]["data"]["hint"]
                    .as_str()
                    .unwrap_or_default()
            ),
        };
        assert!(
            said.contains("under the system gesture area"),
            "{action}: {said}"
        );
        assert!(
            said.contains("`phonedriver tap 20,374`"),
            "{action}: {said}"
        );
        assert!(!said.contains("phonedriver scroll"), "{action}: {said}");
        assert!(starts(&fake).is_empty(), "{action}: {:?}", fake.calls());
    }
}

/// D976: a search that scrolls such a checkbox onto the screen stops there. Pulling on would scroll it away again and
/// could never bring it out of the side strip.
#[tokio::test(start_paused = true)]
async fn a_search_stops_at_a_checkbox_it_scrolled_into_a_side_back_area() {
    let pages = vec![
        row_pages(&[("Name", 100), ("Email", 200)]),
        left_edge_checkbox(365),
    ];
    for action in [
        tap_text("Send me news"),
        scroll(json!({"until": {"text": "Send me news"}})),
    ] {
        let (source, fake) = FakeSource::with(vec![pages[0].clone()]);
        fake.set_gesture_zones(&BACK_AREAS);
        turns_pages_unless_in(&fake, pages.clone(), &BACK_AREAS);
        let (d, _home) = daemon(source);
        ok(&d, "default", "snapshot", json!({})).await;
        let e = err(&d, "default", "act", action.clone()).await;
        assert!(
            e.data["hint"]
                .as_str()
                .unwrap()
                .contains("`phonedriver tap 20,374`"),
            "{action}: {e:?}"
        );
        assert_eq!(starts(&fake).len(), 1, "{action}: {:?}", fake.calls());
    }
}

/// Settings' search after a query with no results: the focused field holds the query, and a line of plain text under
/// it repeats it.
fn no_results_under_a_focused_field(button: bool) -> RawTree {
    let (cls, actions) = if button {
        ("android.widget.Button", r#","a":["tap"]"#)
    } else {
        ("android.widget.TextView", "")
    };
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}}],"nodes":[
        {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},
        {{"p":0,"w":1,"cls":"android.widget.EditText","text":"zzqqx","b":[16,60,344,110],"f":"vVeFE","a":["tap","set_text"]}},
        {{"p":0,"w":1,"cls":"{cls}","text":"No results for zzqqx","b":[16,200,344,240],"f":"vVe"{actions}}}]}}"#
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

/// D977: on a session's first call `type --into` this text appended to the focused field and answered `typed into`
/// the text; later calls said to tap the text again, which can never give a field focus.
#[tokio::test(start_paused = true)]
async fn text_for_a_line_that_is_no_field_sends_nothing_and_names_the_field() {
    for action in [
        json!({"kind": "type", "text": "wifi", "into": {"text": "zzqqx"}}),
        json!({"kind": "clear", "target": {"text": "zzqqx"}}),
    ] {
        for seen in [false, true] {
            let (source, fake) = FakeSource::with(vec![no_results_under_a_focused_field(false)]);
            let (d, _home) = daemon(source);
            if seen {
                ok(&d, "default", "snapshot", json!({})).await;
            }
            let e = err(&d, "default", "act", json!({"action": action.clone()})).await;
            assert!(
                e.message.contains("is not a text field") && e.message.contains("textbox"),
                "{action} {seen}: {e:?}"
            );
            assert!(!e.message.contains("tap @e2 again"), "{e:?}");
            assert!(
                fake.calls().is_empty(),
                "{action} {seen}: {:?}",
                fake.calls()
            );
        }
    }
}

/// D977: a button may open a field, so it is tapped; when focus stays where it was, nothing is typed into the field
/// that kept it, on a session's first call as on a later one.
#[tokio::test(start_paused = true)]
async fn text_for_a_button_that_opens_no_field_is_not_typed_into_the_field_that_kept_focus() {
    for action in [
        json!({"kind": "type", "text": "wifi", "into": {"text": "No results"}}),
        json!({"kind": "clear", "target": {"text": "No results"}}),
    ] {
        for seen in [false, true] {
            let (source, fake) = FakeSource::of(
                FakeDevice::new(vec![no_results_under_a_focused_field(true)])
                    .with_id("android:emulator-5554"),
            );
            let (d, _home) = daemon(source);
            if seen {
                ok(&d, "default", "snapshot", json!({})).await;
            }
            let e = err(&d, "default", "act", json!({"action": action.clone()})).await;
            assert!(
                e.message.contains("is not a text field") && !e.message.contains("again, then"),
                "{action} {seen}: {e:?}"
            );
            assert!(
                !fake.calls().iter().any(|c| matches!(c, Call::Text(_))),
                "{action} {seen}: {:?}",
                fake.calls()
            );
        }
    }
}

fn row_pages(rows: &[(&str, i32)]) -> RawTree {
    let mut nodes = vec![
        r#"{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}"#
            .to_string(),
        r#"{"p":0,"w":1,"cls":"androidx.recyclerview.widget.RecyclerView","b":[0,0,360,800],"f":"vVeS","a":["scroll_down","scroll_up"],"coll":{"rows":1000,"cols":1}}"#
            .to_string(),
    ];
    for (label, top) in rows {
        nodes.push(format!(
            r#"{{"p":1,"w":1,"cls":"android.widget.TextView","text":"{label}","b":[0,{top},360,{}],"f":"vVe","a":["tap"]}}"#,
            top + 24
        ));
    }
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}}],"nodes":[{}]}}"#,
        nodes.join(",")
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

/// F6 of the first-time-user round of 2026-12-01: `scroll --until "Delete"` said `already on screen, no scroll` for a
/// row the Home area covers whole, after which the tap was refused for that reason.
#[tokio::test(start_paused = true)]
async fn a_scroll_until_does_not_stop_on_a_row_the_home_area_covers_whole() {
    let home_area = Rect {
        x: 0.0,
        y: 768.0,
        w: 360.0,
        h: 32.0,
    };
    let pages = vec![
        row_pages(&[("Name", 100), ("Delete", 772)]),
        row_pages(&[("Name", 0), ("Delete", 500)]),
    ];
    let (source, fake) = FakeSource::with(vec![pages[0].clone()]);
    fake.set_gesture_zones(&[home_area]);
    turns_pages_unless_in(&fake, pages, &[home_area]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let r = ok(
        &d,
        "default",
        "act",
        scroll(json!({"until": {"text": "Delete"}})),
    )
    .await;
    let summary = r["summary"].as_str().unwrap();
    assert!(summary.starts_with("scrolled down 1 time to"), "{summary}");
    ok(&d, "default", "act", tap_text("Delete")).await;
}

/// A list that ends with the row still under the Home area says so, and does not report the row as found.
#[tokio::test(start_paused = true)]
async fn a_scroll_until_that_ends_with_the_row_under_the_home_area_says_so() {
    let home_area = Rect {
        x: 0.0,
        y: 768.0,
        w: 360.0,
        h: 32.0,
    };
    let page = row_pages(&[("Name", 100), ("Delete", 772)]);
    let (source, fake) = FakeSource::with(vec![page.clone()]);
    fake.set_gesture_zones(&[home_area]);
    turns_pages_unless_in(&fake, vec![page], &[home_area]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let e = err(
        &d,
        "default",
        "act",
        scroll(json!({"until": {"text": "Delete"}})),
    )
    .await;
    assert_eq!(e.data["code_name"], "off_screen", "{e:?}");
    assert!(e.message.contains("under the system gesture area"), "{e:?}");
}

/// Three-button navigation reports no areas, and each drag is the one phonedriver made before D264.
#[tokio::test(start_paused = true)]
async fn with_no_gesture_areas_the_search_scroll_and_swipe_drag_exactly_as_before() {
    use phonedriver_core::error::Direction;
    use phonedriver_core::gesture;
    let pages = strip_pages(160, 200);
    let (source, fake) = FakeSource::with(vec![pages[0].clone()]);
    turns_pages_unless_in(&fake, pages, &[]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    ok(&d, "default", "act", tap_text("A4")).await;
    let strip = Rect {
        x: 160.0,
        y: 300.0,
        w: 200.0,
        h: 48.0,
    };
    let searched = gesture::pull(strip, Direction::Left, 0.8 * 200.0);
    let mut right = scroll(json!({"in": {"ref": "e1"}}));
    right["action"]["direction"] = json!("right");
    ok(&d, "default", "act", right).await;
    ok(
        &d,
        "default",
        "act",
        json!({"action": {"kind": "swipe", "direction": "left"}}),
    )
    .await;
    let gestures: Vec<_> = fake
        .calls()
        .into_iter()
        .filter_map(|c| match c {
            Call::Gesture(g) => Some(g),
            _ => None,
        })
        .collect();
    let screen = Rect {
        x: 0.0,
        y: 0.0,
        w: 360.0,
        h: 800.0,
    };
    let n = gestures.len();
    assert!(
        n >= 4,
        "a drag, the tap, the scroll and the swipe: {gestures:?}"
    );
    assert_eq!(gestures[0], searched);
    assert_eq!(gestures[n - 2], gesture::scroll(strip, Direction::Right));
    assert_eq!(
        gestures[n - 1],
        gesture::swipe(screen, Direction::Left, 0.5, false)
    );
}

/// An iPhone's tree, as the runner sends it: a strip 200 points wide at the left edge, part of the way along.
fn ios_strip(labels: &[&str], actions: &[&str]) -> RawTree {
    let mut nodes = vec![
        json!({"p": -1, "cls": "XCUIElementTypeApplication", "b": [0, 0, 360, 800], "f": "vVe"}),
        json!({"p": 0, "cls": "XCUIElementTypeScrollView", "b": [0, 300, 200, 348], "f": "vVeS", "a": actions}),
    ];
    for (i, l) in labels.iter().enumerate() {
        let x = 60 * i as i32;
        nodes.push(json!({"p": 1, "cls": "XCUIElementTypeButton", "text": l, "b": [x, 300, (x + 60).min(200), 348], "f": "vVe", "a": ["tap"]}));
    }
    let mut tree = RawTree::from_ios_json(&json!({ "nodes": nodes }).to_string()).unwrap();
    tree.windows.push(phonedriver_core::raw::RawWindow {
        title: None,
        id: 0,
        kind: "application".into(),
        package: Some("com.example".into()),
        layer: 0,
        bounds: Rect {
            x: 0.0,
            y: 0.0,
            w: 360.0,
            h: 800.0,
        },
    });
    tree
}

/// The search is shared, so on an iPhone a drag inside a strip at the left edge keeps out of whatever area the
/// device reports. The 24-point area is made up: an iPhone reports none, since Apple documents no size for the edge
/// that starts its interactive pop (D264).
#[tokio::test(start_paused = true)]
async fn on_an_iphone_a_search_along_a_strip_at_the_left_edge_starts_its_drags_outside_a_reported_area()
 {
    let edge = Rect {
        x: 0.0,
        y: 0.0,
        w: 24.0,
        h: 800.0,
    };
    let pages = vec![
        ios_strip(&["A0", "A1", "A2"], &["scroll_right"]),
        ios_strip(&["A2", "A3", "A4"], &["scroll_left", "scroll_right"]),
        ios_strip(&["A4", "A5", "A6"], &["scroll_left"]),
    ];
    let (source, fake) = FakeSource::with(vec![pages[1].clone()]);
    fake.set_gesture_zones(&[edge]);
    turns_pages_from_unless_in(&fake, pages, 1, &[edge]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let r = ok(&d, "default", "act", tap_text("A0")).await;
    let summary = r["summary"].as_str().unwrap();
    assert!(
        summary.starts_with("scrolled right to the end and left 1 time, then tapped @e"),
        "{r}"
    );
    let dragged = all_drags(&fake);
    assert!(
        dragged.iter().any(|(from, to)| to.x > from.x),
        "a drag to the right, toward A0: {dragged:?}"
    );
    let starts = starts(&fake);
    assert!(!starts.iter().any(|p| inside(&edge, *p)), "{starts:?}");
}

/// A row of tabs across the whole screen already keeps its drags 36 points from each side, outside the 30-point
/// Back areas: it is dragged exactly as with none. Cut to the part between the areas instead, every pull was 15%
/// shorter, and `tap Shimmer` reached the testbed's last tab 1 of 2 times (API 37 emulator).
#[tokio::test(start_paused = true)]
async fn a_full_width_row_whose_drags_are_already_clear_of_the_back_areas_is_dragged_as_before() {
    use phonedriver_core::error::Direction;
    use phonedriver_core::gesture;
    let pages = vec![
        tab_row(&["Taps", "Text", "List", "Busy"]),
        tab_row(&["List", "Busy", "Wait", "Shop"]),
    ];
    let (source, fake) = FakeSource::with(vec![pages[0].clone()]);
    fake.set_gesture_zones(&BACK_AREAS);
    turns_pages_unless_in(&fake, pages, &BACK_AREAS);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let r = ok(&d, "default", "act", tap_text("Shop")).await;
    assert!(
        r["summary"]
            .as_str()
            .unwrap()
            .starts_with("scrolled right 1 time, then tapped @e"),
        "{r}"
    );
    let row = Rect {
        x: 0.0,
        y: 0.0,
        w: 360.0,
        h: 48.0,
    };
    let first = fake.calls().into_iter().find_map(|c| match c {
        Call::Gesture(g) => Some(g),
        _ => None,
    });
    assert_eq!(
        first,
        Some(gesture::pull(row, Direction::Left, 0.8 * 360.0))
    );
}

/// A strip 120 points wide against the right edge holding twelve words 44 points apart, whose content moves as far
/// as each drag goes less the 16 points Android's touch slop takes. A drag that goes down in one of `zones` takes
/// the app away, as Back does.
fn reach_strip(fake: &FakeDevice, zones: &[Rect]) -> RawTree {
    const LEFT: f32 = 240.0;
    const WIDE: f32 = 120.0;
    const WORD: f32 = 44.0;
    const WORDS: [&str; 12] = [
        "Anchor", "Beacon", "Candle", "Dagger", "Ember", "Falcon", "Glacier", "Harbor", "Island",
        "Jasper", "Kettle", "Lantern",
    ];
    let most = WORD * WORDS.len() as f32 - WIDE;
    let draw = move |off: f32| {
        let mut nodes = vec![
            r#"{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}"#
                .to_string(),
        ];
        let mut actions = Vec::new();
        if off > 0.0 {
            actions.push(r#""scroll_back","scroll_left""#);
        }
        if off < most {
            actions.push(r#""scroll_fwd","scroll_right""#);
        }
        nodes.push(format!(
            r#"{{"p":0,"w":1,"cls":"android.widget.HorizontalScrollView","b":[240,300,360,328],"f":"vVeS","a":[{}]}}"#,
            actions.join(",")
        ));
        for (i, word) in WORDS.iter().enumerate() {
            let x = LEFT + WORD * i as f32 - off;
            let (l, r) = (x.max(LEFT), (x + WORD).min(LEFT + WIDE));
            if r - l >= 1.0 {
                nodes.push(format!(
                    r#"{{"p":1,"w":1,"cls":"android.widget.TextView","text":"{word}","b":[{},300,{},328],"f":"vVe","a":["tap"]}}"#,
                    l as i32, r as i32
                ));
            }
        }
        let json = format!(
            r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}}],"nodes":[{}]}}"#,
            nodes.join(",")
        );
        RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
    };
    let zones = zones.to_vec();
    let off = Mutex::new(0.0f32);
    let first = draw(0.0);
    fake.on_gesture(move |g| {
        let path = &g.fingers[0];
        let (from, to) = (path.first()?.at, path.last()?.at);
        if zones.iter().any(|z| inside(z, from)) {
            return Some(vec![tree(&["Home screen"])]);
        }
        let moved = from.x - to.x;
        if moved.abs() <= 20.0 {
            return None;
        }
        let mut off = off.lock().unwrap();
        *off = (*off + moved.signum() * (moved.abs() - 16.0)).clamp(0.0, most);
        Some(vec![draw(*off)])
    });
    first
}

/// The search's six drags bound its time (D140); a pull the gesture areas shorten must not shorten how far it
/// looks. With no areas reported (the drags before D264) the strip's last word is found; with the Back areas the
/// pulls are 72 points where they were 96, and the search must still reach it.
#[tokio::test(start_paused = true)]
async fn a_search_along_a_strip_the_back_area_shortens_reaches_as_far_as_before() {
    for zones in [&[][..], &BACK_AREAS[..]] {
        let (source, fake) = FakeSource::with(vec![]);
        let first = reach_strip(&fake, zones);
        fake.set_trees(vec![first]);
        fake.set_gesture_zones(zones);
        let (d, _home) = daemon(source);
        ok(&d, "default", "snapshot", json!({})).await;
        let r = d
            .call("default", "act", tap_text("Lantern"))
            .await
            .unwrap_or_else(|e| panic!("with {} areas: {e:?}", zones.len()));
        assert!(
            r["summary"].as_str().unwrap().contains("then tapped @e"),
            "{r}"
        );
        let dragged = all_drags(&fake);
        assert!(
            !dragged
                .iter()
                .filter(|(from, to)| (from.x - to.x).abs() > 20.0)
                .any(|(from, _)| zones.iter().any(|z| inside(z, *from))),
            "{dragged:?}"
        );
        let taps: Vec<_> = dragged
            .iter()
            .filter(|(from, to)| (from.x - to.x).abs() <= 20.0)
            .collect();
        assert!(
            !taps
                .iter()
                .any(|(at, _)| zones.iter().any(|z| inside(z, *at))),
            "{taps:?}"
        );
    }
}

/// A list of 60 rows that shows 12 and, like the React Native testbed's on the API 37 emulator (15 to 17 rows of the
/// 14 it showed, decision D309), goes on past a screen on each drag up of more than 20 points: 14 rows. A drag down
/// moves it back as far as the finger went. Row 13 is `odd`.
fn flings_past_a_screen(fake: &FakeDevice, odd: &'static str) -> RawTree {
    const ROWS: usize = 60;
    const SHOWN: usize = 12;
    let page = move |at: usize| {
        let labels: Vec<String> = (at..at + SHOWN)
            .map(|n| match n {
                13 => odd.to_string(),
                n => format!("Row {n}"),
            })
            .collect();
        let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
        list_page(&labels, at + SHOWN < ROWS)
    };
    let at = std::sync::atomic::AtomicUsize::new(0);
    fake.on_gesture(move |g| {
        let path = &g.fingers[0];
        let pulled = path.first()?.at.y - path.last()?.at.y;
        if pulled.abs() <= 20.0 {
            return None;
        }
        let was = at.load(std::sync::atomic::Ordering::Relaxed);
        let next = if pulled > 0.0 {
            (was + 14).min(ROWS - SHOWN)
        } else {
            was.saturating_sub((-pulled / 50.0).round() as usize)
        };
        at.store(next, std::sync::atomic::Ordering::Relaxed);
        Some(vec![page(next)])
    });
    page(0)
}

/// Each gesture that moved the finger more than 20 points: `true` when it went up (a scroll down).
fn ways(fake: &FakeDevice) -> Vec<bool> {
    drags(fake).iter().map(|(from, to)| to.y < from.y).collect()
}

#[tokio::test(start_paused = true)]
async fn scroll_until_pulls_back_over_rows_a_drag_carried_past_unread() {
    let (source, fake) = FakeSource::with(vec![]);
    let first = flings_past_a_screen(&fake, "Kestrel");
    fake.set_tree(first);
    let (d, _home) = daemon(source);
    let r = ok(
        &d,
        "default",
        "act",
        scroll(json!({"until": {"text": "Kestrel"}})),
    )
    .await;
    let summary = r["summary"].as_str().unwrap();
    assert!(
        summary.starts_with("scrolled down 1 time to") && summary.contains("\"Kestrel\""),
        "{r}"
    );
    assert_eq!(ways(&fake), [true, false], "a drag, then one pull back");
}

#[tokio::test(start_paused = true)]
async fn a_collecting_scroll_gathers_the_rows_a_drag_carried_past_unread_once_each_in_order() {
    let (source, fake) = FakeSource::with(vec![]);
    let first = flings_past_a_screen(&fake, "Row 13");
    fake.set_tree(first);
    let (d, _home) = daemon(source);
    let r = ok(&d, "default", "act", scroll(json!({"collect": 100}))).await;
    let want: Vec<String> = (0..60).map(|n| format!("cell \"Row {n}\"")).collect();
    assert_eq!(rows(&r), want, "{r}");
    assert!(
        r["summary"]
            .as_str()
            .unwrap()
            .ends_with("scrolls down: the list ended"),
        "{r}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_tap_on_text_a_drag_carried_past_unread_pulls_back_and_taps_it() {
    let (source, fake) = FakeSource::with(vec![]);
    let first = flings_past_a_screen(&fake, "Kestrel");
    fake.set_tree(first);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let r = ok(&d, "default", "act", tap_text("Kestrel")).await;
    let summary = r["summary"].as_str().unwrap();
    assert!(
        summary.starts_with("scrolled down 1 time, then tapped @e")
            && summary.contains("\"Kestrel\""),
        "{r}"
    );
    assert_eq!(ways(&fake), [true, false]);
}

/// A carousel that shows the next card on any drag shares nothing between two reads, and a pull back shows a card
/// neither read had. The search pulls back at most once a drag and goes on.
#[tokio::test(start_paused = true)]
async fn scroll_until_on_a_carousel_that_shares_nothing_pulls_back_at_most_once_a_drag_and_goes_on()
{
    let card = |n: usize| list_page(&[&format!("Card {n}")], true);
    let (source, fake) = FakeSource::with(vec![card(0)]);
    let at = std::sync::atomic::AtomicUsize::new(0);
    fake.on_gesture(move |g| {
        let path = &g.fingers[0];
        let pulled = path.first()?.at.y - path.last()?.at.y;
        if pulled.abs() <= 20.0 {
            return None;
        }
        let next = at.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        Some(vec![card(next)])
    });
    let (d, _home) = daemon(source);
    let r = ok(
        &d,
        "default",
        "act",
        scroll(json!({"until": {"text": "Card 6"}})),
    )
    .await;
    assert!(r["summary"].as_str().unwrap().contains("\"Card 6\""), "{r}");
    let ways = ways(&fake);
    assert!(
        ways.len() <= 6 && ways.windows(2).all(|w| w[0] || w[1]),
        "never two pulls back in a row: {ways:?}"
    );
}

mod jumps {
    use phonedriver_core::device::Shortcut;

    use super::*;

    async fn refused(d: &Daemon, action: Value) -> String {
        let e = err(d, "default", "act", act_with(action)).await;
        format!("{} {}", e.message, e.data)
    }

    fn shortcut(id: &str, name: &str, manifest: bool, rank: i32) -> Shortcut {
        Shortcut {
            id: id.into(),
            name: name.into(),
            long: None,
            enabled: true,
            message: None,
            manifest,
            rank,
        }
    }

    fn clock() -> Vec<Shortcut> {
        vec![
            shortcut("recent", "Recent", false, 0),
            shortcut("timer", "New timer", true, 1),
            shortcut("alarm", "New alarm", true, 0),
            Shortcut {
                long: Some("Delete all alarms".into()),
                ..shortcut("wipe", "Delete all", true, 2)
            },
            Shortcut {
                enabled: false,
                message: Some("Sign in first".into()),
                long: Some("Share the bedtime".into()),
                ..shortcut("share", "Share", true, 3)
            },
            shortcut("saver", "Screen saver", true, 4),
            shortcut("watch", "Stopwatch", true, 5),
            shortcut("world", "World clock", false, 1),
            shortcut("bed", "Bedtime", false, 2),
        ]
    }

    const CLOCK: &str = "com.android.calculator2";

    #[tokio::test(start_paused = true)]
    async fn the_jumps_line_lists_what_can_be_started_as_the_launcher_orders_it() {
        let (source, fake) = installed();
        fake.set_shortcuts(clock());
        let (d, _home) = daemon(source);
        let r = ok(&d, "default", "jumps", json!({"app": "Calculator"})).await;
        assert_eq!(
            r["line"],
            "jumps: New alarm · New timer · Screen saver · Stopwatch · Recent · 2 more"
        );
        fake.set_shortcuts(Vec::new());
        let r = ok(&d, "default", "jumps", json!({"app": "Calculator"})).await;
        assert_eq!(r["line"], Value::Null);
    }

    #[tokio::test(start_paused = true)]
    async fn a_device_that_cannot_list_shortcuts_has_no_jumps_line_and_refuses_a_jump() {
        let (source, fake) = installed();
        let (d, _home) = daemon(source);
        let r = ok(&d, "default", "jumps", json!({"app": "Calculator"})).await;
        assert_eq!(r["line"], Value::Null);
        let e = refused(
            &d,
            json!({"kind": "launch", "app": "Calculator", "restart": true, "jump": "New alarm"}),
        )
        .await;
        assert!(
            e.contains("iOS gives no way to list or start another app's shortcuts"),
            "{e}"
        );
        assert_eq!(
            fake.calls(),
            Vec::<Call>::new(),
            "nothing was stopped or started"
        );
    }

    /// Android drops a shortcut's start, and says nothing, while the app that published it shows no activity.
    #[tokio::test(start_paused = true)]
    async fn a_jump_opens_the_app_unless_it_is_in_front_then_starts_the_shortcut_of_that_name() {
        let (source, fake) = installed();
        fake.set_shortcuts(clock());
        let (d, _home) = daemon(source);
        let r = ok(
            &d,
            "default",
            "act",
            act_with(json!({"kind": "launch", "app": "Calculator", "jump": "new timer"})),
        )
        .await;
        assert_eq!(r["summary"], "launched Calculator at \"New timer\"");
        let opened = Call::Launch(AppId(CLOCK.into()));
        let timer = Call::Shortcut(AppId(CLOCK.into()), "timer".into());
        assert_eq!(fake.calls(), vec![opened.clone(), timer.clone()]);
        ok(
            &d,
            "default",
            "act",
            act_with(json!({"kind": "launch", "app": "Calculator", "jump": "New timer"})),
        )
        .await;
        assert_eq!(fake.calls(), vec![opened, timer.clone(), timer]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_jump_that_is_not_there_is_disabled_or_would_delete_is_refused_with_nothing_done() {
        let (source, fake) = installed();
        fake.set_shortcuts(clock());
        let (d, _home) = daemon(source);
        let jump = |name: &str| json!({"kind": "launch", "app": "Calculator", "restart": true, "jump": name});
        let e = refused(&d, jump("Snooze")).await;
        assert!(e.contains("Calculator has no shortcut \"Snooze\""), "{e}");
        assert!(e.contains("New alarm · New timer"), "{e}");
        let e = refused(&d, jump("Share the bedtime")).await;
        assert!(e.contains("is disabled: Sign in first"), "{e}");
        let e = refused(&d, jump("Delete all alarms")).await;
        assert!(e.contains("deletes something"), "{e}");
        assert!(e.contains("launch Calculator and tap"), "{e}");
        fake.set_shortcuts(Vec::new());
        let e = refused(&d, jump("New alarm")).await;
        assert!(e.contains("Calculator lists no shortcuts"), "{e}");
        assert_eq!(
            fake.calls(),
            Vec::<Call>::new(),
            "nothing was stopped or started"
        );
    }

    /// A cold Calendar on the API 37 emulator was still not visible 2.6 s after its launch, and the start was dropped.
    #[tokio::test(start_paused = true)]
    async fn a_jump_waits_for_a_slow_app_to_be_in_front_before_its_shortcut() {
        let (source, fake) = installed();
        fake.set_shortcuts(clock());
        fake.set_launch_takes(12);
        let (d, _home) = daemon(source);
        ok(
            &d,
            "default",
            "act",
            act_with(json!({"kind": "launch", "app": "Calculator", "jump": "New timer"})),
        )
        .await;
        assert_eq!(
            fake.calls(),
            vec![
                Call::Launch(AppId(CLOCK.into())),
                Call::Shortcut(AppId(CLOCK.into()), "timer".into())
            ]
        );
    }

    /// Android Settings names its shortcut `Wi\u{2011}Fi`, with a hyphen no keyboard types.
    #[tokio::test(start_paused = true)]
    async fn a_name_is_matched_as_a_person_reads_it() {
        let (source, fake) = installed();
        fake.set_shortcuts(vec![shortcut("net", "Wi\u{2011}Fi", true, 0)]);
        let (d, _home) = daemon(source);
        ok(
            &d,
            "default",
            "act",
            act_with(json!({"kind": "launch", "app": "Calculator", "jump": "wi-fi"})),
        )
        .await;
        assert_eq!(
            fake.calls(),
            vec![
                Call::Launch(AppId(CLOCK.into())),
                Call::Shortcut(AppId(CLOCK.into()), "net".into())
            ]
        );
    }

    /// Phone's "New contact" on the API 37 emulator opens the Contacts app's editor; the launch waited for Phone to come
    /// back and answered that it was not in front after 15 s and may have quit at start.
    #[tokio::test(start_paused = true)]
    async fn a_jump_into_another_app_says_which_is_in_front_and_waits_for_nothing() {
        let (source, fake) = installed();
        fake.set_shortcuts(clock());
        fake.set_shortcut_opens(AppId("com.android.settings".into()));
        let (d, _home) = daemon(source);
        let started = tokio::time::Instant::now();
        let r = ok(
            &d,
            "default",
            "act",
            act_with(json!({"kind": "launch", "app": "Calculator", "jump": "New timer"})),
        )
        .await;
        assert_eq!(
            r["summary"],
            "launched Calculator at \"New timer\", and com.android.settings is in front"
        );
        let took = started.elapsed();
        assert!(took < Duration::from_secs(6), "{took:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn a_jump_whose_app_crashed_still_says_so() {
        let (source, fake) = installed();
        fake.set_shortcuts(clock());
        fake.set_shortcut_opens(AppId("com.launcher".into()));
        fake.answer_logs(phonedriver_core::device::LogReply {
            text: String::new(),
            crash: Some("java.lang.IllegalStateException: no config".into()),
            pid: None,
        });
        let (d, _home) = daemon(source);
        let r = ok(
            &d,
            "default",
            "act",
            act_with(json!({"kind": "launch", "app": "Calculator", "jump": "New timer"})),
        )
        .await;
        let summary = r["summary"].as_str().unwrap();
        assert!(summary.contains("Calculator crashed at start"), "{summary}");
    }

    #[tokio::test(start_paused = true)]
    async fn two_shortcuts_of_one_name_are_not_guessed_between() {
        let (source, fake) = installed();
        fake.set_shortcuts(vec![
            Shortcut {
                long: Some("Chat with the first".into()),
                ..shortcut("a", "Sam", false, 0)
            },
            Shortcut {
                long: Some("Chat with the second".into()),
                ..shortcut("b", "Sam", false, 1)
            },
        ]);
        let (d, _home) = daemon(source);
        let e = refused(
            &d,
            json!({"kind": "launch", "app": "Calculator", "jump": "Sam"}),
        )
        .await;
        assert!(
            e.contains("2 shortcuts of Calculator are called \"Sam\""),
            "{e}"
        );
        ok(
            &d,
            "default",
            "act",
            act_with(
                json!({"kind": "launch", "app": "Calculator", "jump": "Chat with the second"}),
            ),
        )
        .await;
        assert_eq!(
            fake.calls(),
            vec![
                Call::Launch(AppId(CLOCK.into())),
                Call::Shortcut(AppId(CLOCK.into()), "b".into())
            ]
        );
    }
}

/// A replay on GitHub's runner stopped on `adb refused `host:transport:emulator-5554`: device offline`: adb had
/// dropped the connection under a step.
mod dropped {
    use super::*;

    fn android(fake: FakeDevice) -> (Arc<FakeSource>, Arc<FakeDevice>) {
        let (source, fake) = FakeSource::of(fake);
        source.devices.lock().unwrap()[0].0.id = "android:emulator-5554".into();
        (source, fake)
    }

    fn gone() -> Error {
        Error::DeviceGone {
            id: "android:emulator-5554".into(),
        }
    }

    fn offline() -> Error {
        Error::Transport {
            detail: "adb refused `host:transport:emulator-5554`: device offline".into(),
        }
    }

    fn restart(restart: bool) -> Value {
        act_with(json!({"kind": "launch", "app": "Calculator", "restart": restart}))
    }

    fn calculator() -> (Arc<FakeSource>, Arc<FakeDevice>) {
        let (source, fake) = android(FakeDevice::new(vec![tree(&["One"])]));
        fake.install(&[("com.android.calculator2", "Calculator")]);
        (source, fake)
    }

    fn launches(fake: &FakeDevice) -> usize {
        fake.calls()
            .iter()
            .filter(|c| matches!(c, Call::Launch(_) | Call::Relaunch(_)))
            .count()
    }

    #[tokio::test(start_paused = true)]
    async fn a_step_that_only_looks_is_run_once_more() {
        for errors in [vec![gone(), gone()], vec![offline()]] {
            let (source, fake) =
                android(FakeDevice::new(vec![tree(&["One"])]).with_screenshot(fake_png()));
            fake.fail_screenshots(errors);
            let (d, _home) = daemon(source);
            let r = ok(&d, "default", "screenshot", json!({})).await;
            assert_eq!(r["width"], 360, "{r}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_step_that_only_looks_is_not_run_a_third_time() {
        let (source, fake) =
            android(FakeDevice::new(vec![tree(&["One"])]).with_screenshot(fake_png()));
        fake.fail_screenshots(vec![offline(), offline()]);
        let (d, _home) = daemon(source);
        let e = err(&d, "default", "screenshot", json!({})).await;
        assert!(format!("{e:?}").contains("device offline"), "{e:?}");
        assert_eq!(fake.order(), ["screenshot", "screenshot"]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_launch_that_restarts_the_app_is_run_once_more() {
        for error in [gone(), offline()] {
            let (source, fake) = calculator();
            fake.fail_launches(vec![error]);
            let (d, _home) = daemon(source);
            ok(&d, "default", "act", restart(true)).await;
            assert_eq!(launches(&fake), 2);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_launch_that_does_not_restart_the_app_is_not_repeated() {
        let (source, fake) = calculator();
        fake.fail_launches(vec![gone()]);
        let (d, _home) = daemon(source);
        let e = err(&d, "default", "act", restart(false)).await;
        assert_eq!(e.code, -32033, "{e:?}");
        assert_eq!(launches(&fake), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_tap_is_not_repeated_and_the_failure_says_it_may_have_landed() {
        let (source, fake) = android(FakeDevice::new(vec![tree(&["One"])]));
        fake.fail_gestures(vec![gone()]);
        let (d, _home) = daemon(source);
        ok(&d, "default", "snapshot", json!({})).await;
        let e = err(&d, "default", "act", tap_point(10.0, 10.0)).await;
        assert_eq!(e.code, -32033, "{e:?}");
        assert!(
            e.message.contains("during this tap")
                && e.message.contains("may or may not have landed"),
            "{e:?}"
        );
        assert!(
            e.data["hint"].as_str().unwrap().contains("snapshot"),
            "{e:?}"
        );
        assert_eq!(fake.calls().len(), 1, "{:?}", fake.calls());
    }

    /// A text field that shows `shows` once text has reached it.
    fn field(
        before: &str,
        password: bool,
        shows: &str,
    ) -> (Arc<Daemon>, Arc<FakeDevice>, tempfile::TempDir) {
        let (source, fake) = android(FakeDevice::new(vec![field_tree(before, password)]));
        let after = field_tree(shows, password);
        fake.on_text(move |t| {
            let emptied = matches!(t, TextInput::SetValue(v) if v.is_empty());
            (!emptied).then(|| vec![after.clone()])
        });
        let (d, home) = daemon(source);
        (d, fake, home)
    }

    fn typing(text: &str, submit: bool) -> Value {
        act_with(json!({"kind": "type", "text": text, "into": {"text": "Field"}, "submit": submit}))
    }

    fn secret(text: &str) -> Value {
        let mut params = typing(text, false);
        params["action"]["secret"] = json!(true);
        params
    }

    fn texts(fake: &FakeDevice) -> usize {
        fake.calls()
            .iter()
            .filter(|c| matches!(c, Call::Text(_)))
            .count()
    }

    fn enters(fake: &FakeDevice) -> usize {
        fake.calls()
            .iter()
            .filter(|c| matches!(c, Call::Key(_)))
            .count()
    }

    #[tokio::test(start_paused = true)]
    async fn text_that_landed_before_the_drop_is_not_typed_again() {
        for error in [gone(), offline()] {
            let (d, fake, _home) = field("", false, "hello");
            fake.drop_after_text(vec![error]);
            let r = ok(&d, "default", "act", typing("hello", false)).await;
            assert_eq!(r["verified"], true, "{r}");
            assert!(
                r["summary"]
                    .as_str()
                    .unwrap()
                    .contains("the field already held the text"),
                "{r}"
            );
            assert_eq!(texts(&fake), 1, "{:?}", fake.calls());
        }
    }

    #[tokio::test(start_paused = true)]
    async fn text_that_did_not_land_is_typed_once_more() {
        let (d, fake, _home) = field("", false, "hello");
        fake.fail_text(vec![gone()]);
        let r = ok(&d, "default", "act", typing("hello", false)).await;
        assert_eq!(r["verified"], true, "{r}");
        assert!(
            r["summary"].as_str().unwrap().contains("typed once more"),
            "{r}"
        );
        assert_eq!(texts(&fake), 1, "{:?}", fake.calls());

        let (d, fake, _home) = field("", false, "hello");
        fake.fail_text(vec![gone(), gone()]);
        let e = err(&d, "default", "act", typing("hello", false)).await;
        assert_eq!(e.code, -32033, "{e:?}");
        assert_eq!(texts(&fake), 0, "{:?}", fake.calls());
    }

    #[tokio::test(start_paused = true)]
    async fn a_type_dropped_at_the_tap_that_focuses_its_field_reads_it_and_types() {
        let (d, fake, _home) = field("", false, "hello");
        fake.fail_gestures(vec![gone()]);
        let r = ok(&d, "default", "act", typing("hello", false)).await;
        assert!(
            r["summary"].as_str().unwrap().contains("typed once more"),
            "{r}"
        );
        assert_eq!(texts(&fake), 1, "{:?}", fake.calls());
    }

    #[tokio::test(start_paused = true)]
    async fn a_field_that_shows_part_of_the_text_ends_the_type() {
        let (d, fake, _home) = field("", false, "hel");
        fake.drop_after_text(vec![gone()]);
        let e = err(&d, "default", "act", typing("hello", false)).await;
        assert_eq!(e.code, -32033, "{e:?}");
        assert!(
            e.message
                .contains("neither the text nor what it held before"),
            "{e:?}"
        );
        assert_eq!(texts(&fake), 1, "{:?}", fake.calls());
    }

    #[tokio::test(start_paused = true)]
    async fn a_password_is_never_typed_twice() {
        let (d, fake, _home) = field("", true, "•••••");
        fake.fail_text(vec![gone()]);
        let e = err(&d, "default", "act", secret("tulip")).await;
        assert_eq!(e.code, -32033, "{e:?}");
        assert!(
            e.message.contains("password") && !e.message.contains("tulip"),
            "{e:?}"
        );
        assert_eq!(texts(&fake), 0, "{:?}", fake.calls());

        let (d, fake, _home) = field("", true, "•••••");
        fake.drop_after_text(vec![gone()]);
        let r = ok(&d, "default", "act", secret("tulip")).await;
        assert!(
            r["summary"]
                .as_str()
                .unwrap()
                .contains("the field already held the text"),
            "{r}"
        );
        assert_eq!(texts(&fake), 1, "{:?}", fake.calls());

        // Five dots beside dots it held before say nothing.
        let (d, fake, _home) = field("•••••", true, "•••••");
        fake.drop_after_text(vec![gone()]);
        let e = err(&d, "default", "act", secret("tulip")).await;
        assert_eq!(e.code, -32033, "{e:?}");

        // Nor do four dots and a letter still showing.
        let (d, fake, _home) = field("", true, "••••p");
        fake.drop_after_text(vec![gone()]);
        let e = err(&d, "default", "act", secret("tulip")).await;
        assert_eq!(e.code, -32033, "{e:?}");
        assert_eq!(texts(&fake), 1, "{:?}", fake.calls());
    }

    /// The screen the device came back with is not the one the Enter was let through on.
    #[tokio::test(start_paused = true)]
    async fn an_enter_still_owed_is_asked_about_on_the_screen_that_came_back() {
        let (source, fake) = android(FakeDevice::new(vec![field_tree("", false)]));
        let paying = RawTree::from_android_json(
            r#"{"windows":[{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}],"nodes":[
            {"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"},
            {"p":0,"w":1,"cls":"android.widget.EditText","text":"hello","desc":"Field","b":[0,100,360,160],"f":"vVeEF","a":["tap","set_text"]},
            {"p":0,"w":1,"cls":"android.widget.Button","text":"Pay €49.99","b":[0,200,360,260],"f":"vVe","a":["tap"]}]}"#,
            Scale { density: 1.0 },
        )
        .unwrap();
        fake.on_text(move |_| Some(vec![paying.clone()]));
        fake.drop_after_text(vec![gone()]);
        let (d, _home) = daemon(source);
        let e = err(&d, "default", "act", typing("hello", true)).await;
        assert_eq!(e.code, -32033, "{e:?}");
        assert!(
            e.message.contains("Enter was not sent") && e.message.contains("Pay €49.99"),
            "{e:?}"
        );
        assert_eq!((texts(&fake), enters(&fake)), (1, 0), "{:?}", fake.calls());
    }

    #[tokio::test(start_paused = true)]
    async fn enter_is_sent_once_after_text_that_landed_and_never_again_once_it_may_have_gone() {
        let (d, fake, _home) = field("", false, "hello");
        fake.drop_after_text(vec![gone()]);
        ok(&d, "default", "act", typing("hello", true)).await;
        assert_eq!((texts(&fake), enters(&fake)), (1, 1), "{:?}", fake.calls());

        let (d, fake, _home) = field("", false, "hello");
        fake.fail_keys(vec![gone()]);
        let e = err(&d, "default", "act", typing("hello", true)).await;
        assert_eq!(e.code, -32033, "{e:?}");
        assert!(e.message.contains("Enter"), "{e:?}");
        assert_eq!((texts(&fake), enters(&fake)), (1, 0), "{:?}", fake.calls());
    }

    /// Takes the one device off the list, and puts it back after `after`.
    fn away(source: &Arc<FakeSource>, after: Option<Duration>) {
        let device = source.devices.lock().unwrap().remove(0);
        let source = source.clone();
        if let Some(after) = after {
            tokio::spawn(async move {
                tokio::time::sleep(after).await;
                source.devices.lock().unwrap().push(device);
            });
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_device_in_use_that_adb_stops_listing_is_waited_for() {
        for params in [json!({"device": "emulator-5554"}), json!({})] {
            let (source, _fake) = android(FakeDevice::new(vec![tree(&["One"])]));
            let (d, _home) = daemon(source.clone());
            ok(&d, "default", "snapshot", params.clone()).await;
            away(&source, Some(Duration::from_secs(2)));
            let began = tokio::time::Instant::now();
            ok(&d, "default", "snapshot", params.clone()).await;
            assert!(began.elapsed() >= Duration::from_secs(2), "{params}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_device_that_stays_away_is_waited_for_once() {
        let (source, _fake) = android(FakeDevice::new(vec![tree(&["One"])]));
        let (d, _home) = daemon(source.clone());
        ok(&d, "default", "snapshot", json!({})).await;
        away(&source, None);
        let began = tokio::time::Instant::now();
        err(&d, "default", "snapshot", json!({})).await;
        assert!(
            began.elapsed() >= Duration::from_secs(10),
            "{:?}",
            began.elapsed()
        );
        assert!(
            began.elapsed() < Duration::from_secs(12),
            "{:?}",
            began.elapsed()
        );
        let again = tokio::time::Instant::now();
        err(&d, "default", "snapshot", json!({})).await;
        assert!(
            again.elapsed() < Duration::from_secs(1),
            "{:?}",
            again.elapsed()
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_device_never_used_is_not_waited_for() {
        let (source, _fake) = android(FakeDevice::new(vec![]));
        away(&source, None);
        let (d, _home) = daemon(source);
        let began = tokio::time::Instant::now();
        for params in [json!({"device": "emulator-5554"}), json!({})] {
            err(&d, "default", "snapshot", params).await;
        }
        assert!(
            began.elapsed() < Duration::from_secs(1),
            "{:?}",
            began.elapsed()
        );
    }
}

const STATUS_BAR: Rect = Rect {
    x: 0.0,
    y: 0.0,
    w: 360.0,
    h: 48.0,
};

/// A web page scrolled so that its Notes field lies half under the status bar.
fn notes_under_the_status_bar(notes: &str, focus_on_notes: bool) -> RawTree {
    let (name_flags, notes_flags) = if focus_on_notes {
        ("vVeE", "vVeEF")
    } else {
        ("vVeEF", "vVeE")
    };
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"com.apple.mobilesafari","bounds":[0,0,360,800]}}],"nodes":[
        {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},
        {{"p":0,"w":1,"cls":"android.webkit.WebView","text":"Order","b":[0,0,360,800],"f":"vVe"}},
        {{"p":1,"w":1,"cls":"android.widget.EditText","text":"{notes}","desc":"Notes","b":[0,2,360,82],"f":"{notes_flags}","a":["tap"]}},
        {{"p":1,"w":1,"cls":"android.widget.EditText","text":"Ada","desc":"Name","b":[0,300,360,360],"f":"{name_flags}","a":["tap"]}}]}}"#
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

/// On an iOS 27 Simulator a textarea half under the status bar was tapped at its middle, which the status bar took:
/// focus stayed on the field below, `type --into` replaced that one's text and answered `verified` (decision D851).
#[tokio::test(start_paused = true)]
async fn a_tap_on_a_field_half_under_the_status_bar_goes_below_the_bar() {
    let (source, fake) = FakeSource::of(
        FakeDevice::new(vec![notes_under_the_status_bar("", false)])
            .with_system_bars(vec![STATUS_BAR]),
    );
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    ok(&d, "default", "act", tap_text("Notes")).await;
    fake.on_gesture(|g| {
        let at = g.fingers[0].first()?.at;
        (at.y > STATUS_BAR.h).then(|| vec![notes_under_the_status_bar("", true)])
    });
    fake.on_text(|_| Some(vec![notes_under_the_status_bar("ring", true)]));
    let params = json!({"action": {"kind": "type", "text": "ring", "into": {"text": "Notes"}}});
    let r = ok(&d, "default", "act", params).await;
    assert_eq!(r["verified"], true, "{r}");
    let starts = starts(&fake);
    assert_eq!(starts.len(), 2, "{starts:?}");
    assert!(
        starts.iter().all(|p| p.y > STATUS_BAR.h && p.y < 82.0),
        "{starts:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn text_is_not_typed_when_a_web_page_kept_focus_on_another_field() {
    let (source, fake) = FakeSource::with(vec![notes_under_the_status_bar("", false)]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let params = json!({"action": {"kind": "type", "text": "ring", "into": {"text": "Notes"}}});
    let e = err(&d, "default", "act", params).await;
    assert_eq!(e.data["code_name"], "refused", "{e:?}");
    assert!(
        e.message.contains("did not take focus") && e.message.contains("so nothing was typed"),
        "{e:?}"
    );
    let calls = fake.calls();
    assert!(
        !calls.iter().any(|c| matches!(c, Call::Text(_))),
        "{calls:?}"
    );
}

/// A form whose Notes field the keyboard covers, with the Name field above it focused.
fn notes_under_the_keyboard(notes: &str) -> RawTree {
    let json = format!(
        r#"{{"windows":[
        {{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}},
        {{"id":2,"type":"input_method","package":"com.google.ime","bounds":[0,500,360,800]}}],
      "nodes":[
        {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},
        {{"p":0,"w":1,"cls":"android.widget.EditText","text":"Ada","desc":"Name","b":[0,100,360,160],"f":"vVeEF","a":["tap","set_text"]}},
        {{"p":0,"w":1,"cls":"android.widget.EditText","text":"{notes}","desc":"Notes","b":[0,600,360,660],"f":"vVeE","a":["tap","set_text"]}},
        {{"p":-1,"w":2,"cls":"android.inputmethodservice.SoftInputWindow","b":[0,500,360,800],"f":"vVe"}}]}}"#
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

fn notes_without_a_keyboard(notes: &str, focused: bool) -> RawTree {
    let flags = if focused { "vVeEF" } else { "vVeE" };
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}}],"nodes":[
        {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},
        {{"p":0,"w":1,"cls":"android.widget.EditText","text":"Ada","desc":"Name","b":[0,100,360,160],"f":"vVeE","a":["tap","set_text"]}},
        {{"p":0,"w":1,"cls":"android.widget.EditText","text":"{notes}","desc":"Notes","b":[0,300,360,360],"f":"{flags}","a":["tap","set_text"]}}]}}"#
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

fn type_into_notes() -> Value {
    json!({"action": {"kind": "type", "text": "ring", "into": {"text": "Notes"}}})
}

/// On an iOS 27 Simulator `type --into` a text area under the keyboard tapped a key, which typed a letter into the
/// field that had focus (decision D852).
#[tokio::test(start_paused = true)]
async fn text_for_a_field_under_the_keyboard_goes_in_once_the_keyboard_is_hidden() {
    let (source, fake) = FakeSource::with(vec![notes_under_the_keyboard("")]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let watch = fake.clone();
    tokio::spawn(async move {
        loop {
            if watch
                .calls()
                .contains(&Call::Button(phonedriver_core::device::Button::Back))
            {
                watch.set_tree(notes_without_a_keyboard("", false));
                watch.push_frame(big_frame(1));
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    });
    fake.on_gesture(|_| Some(vec![notes_without_a_keyboard("", true)]));
    fake.on_text(|_| Some(vec![notes_without_a_keyboard("ring", true)]));
    let r = ok(&d, "default", "act", type_into_notes()).await;
    assert!(
        r["summary"]
            .as_str()
            .unwrap()
            .starts_with("hid the keyboard, then typed"),
        "{r}"
    );
    assert_eq!(r["verified"], true, "{r}");
    let starts = starts(&fake);
    assert_eq!(starts.len(), 1, "{:?}", fake.calls());
    assert_eq!(starts[0].y, 330.0, "{:?}", fake.calls());
}

/// `clear` of a field under the keyboard tapped a key and emptied the field that had focus (decision D886).
#[tokio::test(start_paused = true)]
async fn clearing_a_field_under_the_keyboard_hides_it_first() {
    let (source, fake) = FakeSource::with(vec![notes_under_the_keyboard("ring")]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let watch = fake.clone();
    tokio::spawn(async move {
        loop {
            if watch
                .calls()
                .contains(&Call::Button(phonedriver_core::device::Button::Back))
            {
                watch.set_tree(notes_without_a_keyboard("ring", false));
                watch.push_frame(big_frame(1));
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    });
    fake.on_gesture(|_| Some(vec![notes_without_a_keyboard("ring", true)]));
    fake.on_text(|_| Some(vec![notes_without_a_keyboard("", true)]));
    let params = json!({"action": {"kind": "clear", "target": {"text": "Notes"}}});
    let r = ok(&d, "default", "act", params).await;
    assert!(
        r["summary"]
            .as_str()
            .unwrap()
            .starts_with("hid the keyboard, then cleared"),
        "{r}"
    );
    assert_eq!(r["verified"], true, "{r}");
    let starts = starts(&fake);
    assert_eq!(starts.len(), 1, "{:?}", fake.calls());
    assert_eq!(starts[0].y, 330.0, "{:?}", fake.calls());
}

#[tokio::test(start_paused = true)]
async fn nothing_is_cleared_when_the_tap_left_focus_on_another_field() {
    let (source, fake) = FakeSource::of(
        FakeDevice::new(vec![two_fields_tree("old", false)]).with_id("android:emulator-5554"),
    );
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let params = json!({"action": {"kind": "clear", "target": {"text": "Email"}}});
    let e = err(&d, "default", "act", params).await;
    assert_eq!(e.data["code_name"], "refused", "{e:?}");
    assert!(
        e.message.contains("did not take focus") && e.message.contains("so nothing was cleared"),
        "{e:?}"
    );
    let calls = fake.calls();
    assert!(
        !calls.iter().any(|c| matches!(c, Call::Text(_))),
        "{calls:?}"
    );
}

/// A field in a list from `top` to `bottom`, under a bar that stands on the keyboard as Safari's form bar does: the
/// bar covers y 445 to 490 and the keyboard starts at 500.
fn notes_under_a_bar(keyboard: bool, [top, bottom]: [u32; 2]) -> RawTree {
    let (window, node) = if keyboard {
        (
            r#",{"id":2,"type":"input_method","package":"com.google.ime","bounds":[0,500,360,800]}"#,
            r#",{"p":-1,"w":2,"cls":"android.inputmethodservice.SoftInputWindow","b":[0,500,360,800],"f":"vVe"}"#,
        )
    } else {
        ("", "")
    };
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}}{window}],"nodes":[
        {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},
        {{"p":0,"w":1,"cls":"androidx.recyclerview.widget.RecyclerView","b":[0,90,360,500],"f":"vVeS","a":["scroll_down"]}},
        {{"p":1,"w":1,"cls":"android.widget.EditText","text":"old","desc":"Notes","b":[0,{top},360,{bottom}],"f":"vVeE","a":["tap","set_text"]}},
        {{"p":0,"w":1,"cls":"androidx.appcompat.widget.Toolbar","desc":"Toolbar","b":[0,445,360,500],"f":"vVe"}}{node}]}}"#
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

fn clear_notes() -> Value {
    json!({"action": {"kind": "clear", "target": {"text": "Notes"}}})
}

/// On an iOS 27 Simulator `clear` of a field under Safari's form bar tapped the bar, which hid the keyboard, and
/// nothing was cleared (decision D886).
#[tokio::test(start_paused = true)]
async fn a_field_under_the_keyboards_bar_is_reached_once_the_keyboard_is_hidden() {
    // The second field's middle is under the keyboard, and the middle of what is above the keyboard is under the bar.
    for (params, value, verb, field) in [
        (type_into_notes(), "ring", "typed", [440, 490]),
        (clear_notes(), "", "cleared", [440, 490]),
        (type_into_notes(), "ring", "typed", [465, 540]),
    ] {
        let (source, fake) = FakeSource::with(vec![notes_under_a_bar(true, field)]);
        let (d, _home) = daemon(source);
        ok(&d, "default", "snapshot", json!({})).await;
        let watch = fake.clone();
        tokio::spawn(async move {
            loop {
                if watch
                    .calls()
                    .contains(&Call::Button(phonedriver_core::device::Button::Back))
                {
                    watch.set_tree(notes_without_a_keyboard("old", false));
                    watch.push_frame(big_frame(1));
                    return;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        });
        fake.on_gesture(|_| Some(vec![notes_without_a_keyboard("old", true)]));
        fake.on_text(move |_| Some(vec![notes_without_a_keyboard(value, true)]));
        let r = ok(&d, "default", "act", params).await;
        let summary = r["summary"].as_str().unwrap();
        assert!(
            summary.starts_with(&format!("hid the keyboard, then {verb}")),
            "{r}"
        );
        let starts = starts(&fake);
        assert_eq!(starts.len(), 1, "{:?}", fake.calls());
        assert_eq!(starts[0].y, 330.0, "{:?}", fake.calls());
    }
}

#[tokio::test(start_paused = true)]
async fn a_field_under_a_bar_that_floats_is_not_tapped_by_type_or_clear() {
    for params in [type_into_notes(), clear_notes()] {
        let (source, fake) = FakeSource::with(vec![notes_under_a_bar(false, [440, 490])]);
        let (d, _home) = daemon(source);
        ok(&d, "default", "snapshot", json!({})).await;
        let e = err(&d, "default", "act", params).await;
        assert_eq!(e.code, -32009, "{e:?}");
        assert!(e.message.contains("under the Toolbar"), "{}", e.message);
        assert!(fake.calls().is_empty(), "{:?}", fake.calls());
    }
}

/// A field under the keyboard in a list, with a bar over it at the bottom of the screen that the keyboard hides too.
fn notes_over_a_low_bar(keyboard: bool) -> RawTree {
    let (window, node) = if keyboard {
        (
            r#",{"id":2,"type":"input_method","package":"com.google.ime","bounds":[0,500,360,800]}"#,
            r#",{"p":-1,"w":2,"cls":"android.inputmethodservice.SoftInputWindow","b":[0,500,360,800],"f":"vVe"}"#,
        )
    } else {
        ("", "")
    };
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}}{window}],"nodes":[
        {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},
        {{"p":0,"w":1,"cls":"androidx.recyclerview.widget.RecyclerView","b":[0,90,360,800],"f":"vVeS","a":["scroll_down"]}},
        {{"p":1,"w":1,"cls":"android.widget.EditText","text":"old","desc":"Notes","b":[0,520,360,560],"f":"vVeE","a":["tap","set_text"]}},
        {{"p":0,"w":1,"cls":"androidx.appcompat.widget.Toolbar","desc":"Toolbar","b":[0,510,360,570],"f":"vVe"}}{node}]}}"#
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

/// The keyboard went for a field under it and a bar still lay over the field: the refusal read as if nothing had
/// happened to the screen.
#[tokio::test(start_paused = true)]
async fn a_refusal_under_a_bar_says_the_keyboard_was_hidden_for_it() {
    for params in [tap_text("Notes"), type_into_notes(), clear_notes()] {
        let (source, fake) = FakeSource::with(vec![notes_over_a_low_bar(true)]);
        let (d, _home) = daemon(source);
        ok(&d, "default", "snapshot", json!({})).await;
        let watch = fake.clone();
        tokio::spawn(async move {
            loop {
                if watch
                    .calls()
                    .contains(&Call::Button(phonedriver_core::device::Button::Back))
                {
                    watch.set_tree(notes_over_a_low_bar(false));
                    watch.push_frame(big_frame(1));
                    return;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        });
        let e = err(&d, "default", "act", params).await;
        assert_eq!(e.code, -32009, "{e:?}");
        assert!(
            e.message.starts_with("hid the keyboard, but @")
                && e.message.ends_with("is under the Toolbar"),
            "{}",
            e.message
        );
        assert_eq!(e.data["hid_keyboard"], true, "{e:?}");
        assert_eq!(
            fake.calls(),
            [Call::Button(phonedriver_core::device::Button::Back)]
        );
    }
}

/// A field that holds text prints as `textbox "keep"`, and `tap "keep"` answered only that nothing matched.
#[tokio::test(start_paused = true)]
async fn a_miss_on_text_a_field_holds_names_the_field() {
    let json = r#"{"windows":[{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}],"nodes":[
        {"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"},
        {"p":0,"w":1,"cls":"android.widget.EditText","hint":"Open field","text":"keep","b":[0,100,360,150],"f":"vVeE","a":["tap","set_text"]},
        {"p":0,"w":1,"cls":"android.widget.EditText","hint":"PIN","text":"4321","b":[0,200,360,250],"f":"vVeEP","a":["tap","set_text"]},
        {"p":0,"w":1,"cls":"android.widget.Button","text":"Save","b":[0,300,360,350],"f":"vVe","a":["tap"]}]}"#;
    let tree = RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap();
    let (source, fake) = FakeSource::with(vec![tree]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let e = err(&d, "default", "act", tap_text("Keep")).await;
    assert_eq!(e.data["code_name"], "not_found", "{e:?}");
    let hint = e.data["hint"].as_str().unwrap();
    assert!(
        hint.starts_with("A field holds that text: @e1 textbox \"keep\"."),
        "{hint}"
    );
    assert!(hint.contains("`type --into @e1`"), "{hint}");
    for miss in ["4321", "nowhere"] {
        let e = err(&d, "default", "act", tap_text(miss)).await;
        let hint = e.data["hint"].as_str().unwrap();
        assert!(!hint.contains("A field holds"), "{miss}: {hint}");
    }
    assert!(fake.calls().is_empty(), "{:?}", fake.calls());
}

#[tokio::test(start_paused = true)]
async fn text_for_a_field_still_under_the_keyboard_is_not_typed_and_nothing_is_tapped() {
    let (source, fake) = FakeSource::with(vec![notes_under_the_keyboard("")]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let e = err(&d, "default", "act", type_into_notes()).await;
    assert_eq!(e.data["behind_keyboard"], true, "{e:?}");
    assert_eq!(
        fake.calls(),
        [Call::Button(phonedriver_core::device::Button::Back)],
        "it tried to hide the keyboard, which stayed, and neither tapped nor typed"
    );
}

#[tokio::test(start_paused = true)]
async fn health_on_a_screen_that_stopped_drawing_says_it_is_still_and_not_off() {
    let (source, fake) = FakeSource::with(vec![tree(&["One"])]);
    let (d, _home) = daemon(source);
    fake.push_frame(big_frame(1));
    let r = ok(&d, "doctor", "health", json!({})).await;
    assert!(r["frames_ms"].is_null(), "{r}");
    assert_eq!(r["still"], true, "{r}");
    fake.set_screen(screen(false, false, false));
    let r = ok(&d, "doctor", "health", json!({})).await;
    assert_ne!(
        r["still"], true,
        "a screen that is off is not called still: {r}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_launch_that_leaves_the_apps_own_search_screen_in_front_is_the_app_in_front() {
    let settings = AppId("com.android.settings".into());
    let search = AppId("com.google.android.settings.intelligence".into());
    let (source, fake) = FakeSource::with(vec![tree(&["Search settings"])]);
    fake.install(&[("com.android.settings", "Settings")]);
    fake.set_foreground(Some(search.clone()));
    fake.set_launch_takes(10_000);
    fake.set_shows_within(settings, search);
    let (d, _home) = daemon(source);
    let r = ok(
        &d,
        "default",
        "act",
        act_with(json!({"kind": "launch", "app": "Settings"})),
    )
    .await;
    let summary = r["summary"].as_str().unwrap();
    assert!(
        summary.starts_with("launched Settings") && !summary.contains("not in front"),
        "{summary}"
    );
}

fn web_order_form(date: &str) -> RawTree {
    let date = if date.is_empty() {
        String::new()
    } else {
        format!(r#""text":"{date}","#)
    };
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"com.android.chrome","bounds":[0,0,1080,2424]}}],"nodes":[
        {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,1080,2424],"f":"vVe"}},
        {{"p":0,"w":1,"cls":"android.webkit.WebView","text":"Order form","b":[0,289,1080,2361],"f":"vVeF"}},
        {{"p":1,"w":1,"cls":"android.view.View","text":"Size","b":[21,619,102,672],"f":"vVe"}},
        {{"p":1,"w":1,"cls":"android.view.View","hint":"Size","id":"size","rd":"menu pop up button","text":"Medium","b":[21,669,207,722],"f":"vVex","a":["tap"]}},
        {{"p":1,"w":1,"cls":"android.view.View","text":"Delivery date","b":[21,766,291,819],"f":"vVe"}},
        {{"p":1,"w":1,"cls":"android.widget.DatePicker","hint":"Delivery date","id":"date","rd":"date picker",{date}"b":[21,816,388,877],"f":"vVeF","a":["tap"]}},
        {{"p":1,"w":1,"cls":"android.widget.CheckBox","id":"news","text":"Send me news","b":[28,1134,76,1181],"f":"vVe","a":["tap"]}},
        {{"p":1,"w":1,"cls":"android.widget.Button","text":"Pay","b":[21,1236,320,1297],"f":"vV","a":["tap"]}}]}}"#
    );
    RawTree::from_android_json(&json, Scale { density: 2.625 }).unwrap()
}

#[tokio::test(start_paused = true)]
async fn a_web_select_and_a_web_date_field_read_as_what_they_hold_and_not_as_their_names() {
    let (source, fake) = FakeSource::with(vec![web_order_form("2026-12-18")]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    for (field, holds) in [("Size", "Medium"), ("Delivery date", "2026-12-18")] {
        let r = ok(
            &d,
            "default",
            "check",
            json!({"target": {"text": field}, "equals": holds}),
        )
        .await;
        assert!(r.to_string().contains(holds), "{r}");
        let r = ok(
            &d,
            "default",
            "act",
            act_with(
                json!({"kind": "set", "fields": [{"field": {"text": field}, "value": holds}]}),
            ),
        )
        .await;
        assert_eq!(r["fields"][0]["already"], true, "{field}: {r}");
    }
    assert!(fake.calls().is_empty(), "{:?}", fake.calls());
}

#[tokio::test(start_paused = true)]
async fn an_empty_web_date_field_does_not_read_as_its_name() {
    let (source, _fake) = FakeSource::with(vec![web_order_form("")]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let e = err(
        &d,
        "default",
        "check",
        json!({"target": {"text": "Delivery date"}, "equals": "Delivery date"}),
    )
    .await;
    assert!(!e.message.contains("= \"Delivery date\""), "{e:?}");
}

#[tokio::test(start_paused = true)]
async fn the_screen_a_failed_call_comes_back_with_keeps_a_web_checkbox_read_from_the_picture() {
    let white = phonedriver_video::frame_store::Frame::from_i420(
        412,
        924,
        vec![235; 412 * 924],
        vec![128; 412 * 924 / 4],
        vec![128; 412 * 924 / 4],
    );
    let picture = phonedriver_core::device::Image {
        width: 412,
        height: 924,
        format: phonedriver_core::device::ImageFormat::Png,
        bytes: phonedriver_video::image::encode_png(&white, 1.0).unwrap(),
    };
    let (source, _fake) =
        FakeSource::of(FakeDevice::new(vec![web_order_form("")]).with_screenshot(picture));
    let (d, _home) = daemon(source);
    let first = ok(&d, "default", "snapshot", json!({})).await;
    assert!(
        first["text"]
            .as_str()
            .unwrap()
            .contains("checkbox \"Send me news\" off"),
        "{first}"
    );
    let e = err(
        &d,
        "default",
        "act",
        act_with(json!({"kind": "set", "fields": [{"field": {"text": "Receipt"}, "value": "on"}]})),
    )
    .await;
    let screen = e.data["screen"].as_str().unwrap_or_default();
    assert!(!screen.contains("Send me news"), "set: {screen}");
    let r = ok(
        &d,
        "default",
        "batch",
        json!({"steps": [{"kind": "tap", "target": {"text": "Receipt"}}]}),
    )
    .await;
    assert!(
        !r["observation"]["text"]
            .to_string()
            .contains("Send me news"),
        "batch: {r}"
    );
    let r = ok(
        &d,
        "default",
        "wait",
        json!({"condition": {"appears": {"role": null, "text": "Pay"}}, "timeout_ms": 100}),
    )
    .await;
    assert!(
        !r["observation"]["text"]
            .to_string()
            .contains("Send me news"),
        "wait: {r}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_straight_apostrophe_finds_a_button_named_with_a_curly_one() {
    let (source, fake) = FakeSource::with(vec![tree(&["Don\u{2019}t allow"])]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    ok(&d, "default", "act", tap_text("Don't allow")).await;
    assert_eq!(fake.calls().len(), 1, "{:?}", fake.calls());
}

#[tokio::test(start_paused = true)]
async fn a_tap_on_text_a_field_holds_says_to_use_the_field_and_scrolls_nowhere() {
    let json = r#"{"windows":[{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}],"nodes":[
        {"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"},
        {"p":0,"w":1,"cls":"androidx.recyclerview.widget.RecyclerView","b":[0,90,360,800],"f":"vVeS","a":["scroll_down"]},
        {"p":1,"w":1,"cls":"android.widget.EditText","hint":"Greeting","text":"hello","b":[0,100,360,150],"f":"vVeE","a":["tap","set_text"]},
        {"p":1,"w":1,"cls":"android.widget.Button","text":"Save","b":[0,300,360,350],"f":"vVe","a":["tap"]}]}"#;
    let tree = RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap();
    let (source, fake) = FakeSource::with(vec![tree]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let e = err(&d, "default", "act", tap_text("hello")).await;
    let hint = e.data["hint"].as_str().unwrap();
    assert!(
        hint.starts_with("A field holds that text") && !hint.contains("scroll"),
        "{hint}"
    );
    assert!(fake.calls().is_empty(), "{:?}", fake.calls());
}

#[tokio::test(start_paused = true)]
async fn net_clean_where_only_a_web_pages_requests_are_seen_checks_nothing_on_a_native_screen() {
    let (source, fake) =
        FakeSource::of(FakeDevice::new(vec![tree(&["One"])]).with_requests_from_pages_only());
    let (d, _home) = daemon(source);
    let e = err(&d, "default", "assert", json!({"that": "net-clean"})).await;
    assert!(
        e.message.contains("no web page") && e.message.contains("Nothing was checked"),
        "{}",
        e.message
    );
    fake.set_tree(web_order_form(""));
    let r = ok(&d, "default", "assert", json!({"that": "net-clean"})).await;
    assert!(r["summary"].as_str().unwrap().contains("0 seen"), "{r}");
}

/// A list row with a button drawn over its middle, and a Save button, all with the drawing order Android reports.
fn under_buttons(chat: [u32; 4]) -> RawTree {
    let [x0, y0, x1, y1] = chat;
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}}],"nodes":[
        {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},
        {{"p":0,"w":1,"z":1,"cls":"android.widget.Button","text":"Order 12","b":[0,500,360,600],"f":"vVe","a":["tap"]}},
        {{"p":0,"w":1,"z":2,"cls":"android.widget.EditText","hint":"Promo code","b":[40,640,320,690],"f":"vVeE","a":["tap","set_text"]}},
        {{"p":0,"w":1,"z":3,"cls":"android.widget.Button","text":"Chat","b":[{x0},{y0},{x1},{y1}],"f":"vVe","a":["tap"]}}]}}"#
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

#[tokio::test(start_paused = true)]
async fn a_tap_by_name_goes_to_the_part_of_a_row_that_a_button_drawn_over_it_leaves_clear() {
    let (source, fake) = FakeSource::with(vec![under_buttons([100, 520, 260, 580])]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    ok(&d, "default", "act", tap_text("Order 12")).await;
    let at = starts(&fake)[0];
    assert!((500.0..600.0).contains(&at.y), "{at:?}");
    assert!(
        !((100.0..=260.0).contains(&at.x) && (520.0..=580.0).contains(&at.y)),
        "{at:?} is on the button over the row"
    );
}

#[tokio::test(start_paused = true)]
async fn a_tap_by_name_on_what_a_button_covers_whole_is_refused_and_names_the_button() {
    let into = json!({"action": {"kind": "type", "text": "TEN", "into": {"text": "Promo code"}}});
    let clear = json!({"action": {"kind": "clear", "target": {"text": "Promo code"}}});
    for params in [tap_text("Promo code"), into, clear] {
        let (source, fake) = FakeSource::with(vec![under_buttons([0, 620, 360, 720])]);
        let (d, _home) = daemon(source);
        ok(&d, "default", "snapshot", json!({})).await;
        let e = err(&d, "default", "act", params).await;
        assert_eq!(e.code, -32009, "{e:?}");
        assert!(
            e.message.ends_with("is under the Chat button"),
            "{}",
            e.message
        );
        assert_eq!(e.data["scroll_hint"], "down", "{e:?}");
        let hint = e.data["hint"].as_str().unwrap_or_default();
        assert!(
            hint.ends_with("where nothing scrolls, it stays covered until that goes."),
            "{hint}"
        );
        assert!(fake.calls().is_empty(), "{:?}", fake.calls());
    }
}

/// The region that closes an iOS sheet or popover covers the screen, the popup included: its middle lies on the
/// popup (a half-height sheet's blank space, a date popover's days).
#[tokio::test(start_paused = true)]
async fn a_tap_on_the_view_that_closes_a_popup_lands_beside_the_popup() {
    for (popup, above) in [
        ([158.0, 593.0, 244.0, 655.0], true),
        ([60.0, 90.0, 340.0, 420.0], false),
    ] {
        let nodes = vec![
            json!({"p": -1, "cls": "XCUIElementTypeApplication", "b": [0, 0, 402, 874], "f": "vVe"}),
            json!({"p": 0, "cls": "XCUIElementTypeOther", "id": "PopoverDismissRegion", "text": "dismiss popup", "b": [0, 0, 402, 874], "f": "vVe", "a": ["tap"]}),
            json!({"p": 0, "cls": "XCUIElementTypeButton", "text": "Close sheet", "b": popup, "f": "vVe", "a": ["tap"]}),
        ];
        let mut tree = RawTree::from_ios_json(&json!({ "nodes": nodes }).to_string()).unwrap();
        tree.windows.push(phonedriver_core::raw::RawWindow {
            title: None,
            id: 0,
            kind: "application".into(),
            package: Some("com.example".into()),
            layer: 0,
            bounds: Rect {
                x: 0.0,
                y: 0.0,
                w: 402.0,
                h: 874.0,
            },
        });
        let (source, fake) = FakeSource::with(vec![tree]);
        let (d, _home) = daemon(source);
        ok(&d, "default", "snapshot", json!({})).await;
        ok(&d, "default", "act", tap_text("dismiss popup")).await;
        let at = starts(&fake)[0];
        assert!(at.x <= 5.0 && (150.0..=720.0).contains(&at.y), "{at:?}");
        assert_eq!(at.y < popup[1], above, "{at:?}");
        assert_eq!(at.y > popup[3], !above, "{at:?}");
    }
}

/// An iOS tree has no drawing order, so the Simulator's hit test says which of two is on top.
#[tokio::test(start_paused = true)]
async fn with_no_drawing_order_a_hit_test_says_whether_a_view_over_a_button_gets_its_tap() {
    let nodes = vec![
        json!({"p": -1, "cls": "XCUIElementTypeApplication", "b": [0, 0, 402, 874], "f": "vVe"}),
        json!({"p": 0, "cls": "XCUIElementTypeButton", "text": "Save", "b": [100, 400, 300, 460], "f": "vVe", "a": ["tap"]}),
        json!({"p": 0, "cls": "XCUIElementTypeButton", "text": "Upgrade", "b": [0, 380, 402, 500], "f": "vVe", "a": ["tap"]}),
    ];
    let mut tree = RawTree::from_ios_json(&json!({ "nodes": nodes }).to_string()).unwrap();
    tree.windows.push(phonedriver_core::raw::RawWindow {
        title: None,
        id: 0,
        kind: "application".into(),
        package: Some("com.example".into()),
        layer: 0,
        bounds: Rect {
            x: 0.0,
            y: 0.0,
            w: 402.0,
            h: 874.0,
        },
    });
    for (hit, covered) in [
        ([0.0, 380.0, 402.0, 120.0], true),
        ([100.0, 400.0, 200.0, 60.0], false),
    ] {
        let (source, fake) = FakeSource::with(vec![tree.clone()]);
        let [x, y, w, h] = hit;
        fake.set_hit(Rect { x, y, w, h });
        let (d, _home) = daemon(source);
        ok(&d, "default", "snapshot", json!({})).await;
        match covered {
            true => {
                let e = err(&d, "default", "act", tap_text("Save")).await;
                assert_eq!(e.code, -32009, "{e:?}");
                assert!(
                    e.message.ends_with("is under the Upgrade button"),
                    "{}",
                    e.message
                );
                assert!(fake.calls().is_empty(), "{:?}", fake.calls());
            }
            false => {
                ok(&d, "default", "act", tap_text("Save")).await;
                assert_eq!(starts(&fake)[0].y, 430.0, "{:?}", fake.calls());
            }
        }
    }
}

/// The SDKs hand a script the two streams apart; `output` keeps them merged for a reader, and a reply that was not
/// asked for them carries them once only.
#[tokio::test(start_paused = true)]
async fn a_shell_call_that_asks_for_streams_gets_them_apart_within_the_same_head() {
    let (source, fake) = FakeSource::with(vec![tree(&["One"])]);
    let (d, _home) = daemon(source);
    fake.answer_shell(phonedriver_core::device::ShellReply {
        exit: 3,
        stdout: "one\r\ntwo\nthree\n".into(),
        stderr: "bad\nworse\n".into(),
        timed_out: false,
    });
    let asked = json!({"command": "ls", "settle": false, "streams": true});
    let r = ok(&d, "default", "shell", asked).await;
    assert_eq!(r["exit"], 3, "{r}");
    assert_eq!(r["stdout"], "one\ntwo\nthree", "{r}");
    assert_eq!(r["stderr"], "bad\nworse", "{r}");
    assert_eq!(r["output"], "one\ntwo\nthree\nstderr:\nbad\nworse", "{r}");
    let cut = json!({"command": "ls", "settle": false, "streams": true, "head": 5});
    let r = ok(&d, "default", "shell", cut).await;
    assert_eq!(
        (&r["stdout"], &r["stderr"], &r["omitted"]),
        (&json!("one\ntwo\nthree"), &json!("bad"), &json!(1)),
        "{r}"
    );
    let r = ok(
        &d,
        "default",
        "shell",
        json!({"command": "ls", "settle": false}),
    )
    .await;
    assert!(
        r.get("stdout").is_none() && r.get("stderr").is_none(),
        "{r}"
    );
}

/// What `check` read comes as fields too, so that a script never takes it out of the summary's words.
#[tokio::test(start_paused = true)]
async fn a_check_replies_with_what_it_read_as_fields() {
    let (source, _fake) = FakeSource::with(vec![receipt("€24.99")]);
    let (d, _home) = daemon(source);
    let r = ok(
        &d,
        "default",
        "check",
        json!({"target": {"text": "Total"}, "as": "price_a"}),
    )
    .await;
    assert_eq!(
        r["reading"],
        json!({"label": "Total", "value": "€24.99"}),
        "{r}"
    );
    let r = ok(&d, "default", "check", json!({"target": {"text": "One"}})).await;
    assert_eq!(r["reading"], json!({"label": "One", "value": null}), "{r}");
}

/// Both SDKs are held to `packaging/sdk/wire.json` by their own tests; this holds the daemon to it. A call may fail
/// on the fake phone, but never because the method or a parameter is not one the daemon takes.
#[tokio::test(start_paused = true)]
async fn the_daemon_takes_every_request_the_sdks_send() {
    let spec: Value =
        serde_json::from_str(include_str!("../../../packaging/sdk/wire.json")).unwrap();
    let (source, _fake) = FakeSource::with(vec![receipt("€24.99")]);
    let (d, _home) = daemon(source);
    ok(&d, "sdk", "snapshot", json!({"elements": true})).await;
    let cwd = std::env::current_dir().unwrap();
    let cwd = cwd.to_str().unwrap();
    let mut refused = Vec::new();
    for case in spec["cases"].as_array().unwrap() {
        for send in case["sends"].as_array().unwrap() {
            let method = send[0].as_str().unwrap();
            let params: Value = serde_json::from_str(&send[1].to_string().replace(
                "$CWD",
                &serde_json::to_string(cwd).unwrap().replace('"', ""),
            ))
            .unwrap();
            if let Err(e) = d.call("sdk", method, params.clone()).await
                && matches!(e.code, -32601 | -32602)
            {
                refused.push(format!("{method} {params}: {}", e.message));
            }
        }
    }
    assert!(refused.is_empty(), "{}", refused.join("\n"));
}

fn card_code_tree(code: &str, focused: bool, paid: bool) -> RawTree {
    let flags = if focused { "vVeEF" } else { "vVeE" };
    let button = if paid { "Paid" } else { "Pay" };
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}}],"nodes":[
        {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},
        {{"p":0,"w":1,"cls":"android.widget.EditText","text":"{code}","desc":"Security code","b":[0,100,360,160],"f":"{flags}","a":["tap","set_text"]}},
        {{"p":0,"w":1,"cls":"android.widget.Button","text":"{button}","b":[0,300,360,360],"f":"vVe","a":["tap"]}}]}}"#
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

fn files_holding(home: &Path, text: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut stack = vec![home.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if std::fs::read(&path).is_ok_and(|b| String::from_utf8_lossy(&b).contains(text))
            {
                found.push(path.display().to_string());
            }
        }
    }
    found
}

#[tokio::test(start_paused = true)]
async fn a_three_character_card_code_typed_as_a_secret_is_in_no_later_reply_and_no_file() {
    let code = "7Qz";
    let (source, fake) = FakeSource::polled(vec![card_code_tree("", true, false)]);
    fake.on_text(|t| {
        use phonedriver_core::device::TextInput;
        let (TextInput::Paste(v)
        | TextInput::PasteSecret(v)
        | TextInput::SetValue(v)
        | TextInput::SetSecret(v)
        | TextInput::Keystrokes(v)) = t;
        Some(vec![card_code_tree(v, true, false)])
    });
    fake.on_gesture(move |_| Some(vec![card_code_tree("7Qz", false, true)]));
    let (d, home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let typed = ok(
        &d,
        "default",
        "act",
        json!({"action": {"kind": "type", "text": code, "into": {"text": "Security code"}, "secret": true}}),
    )
    .await;
    assert!(
        !typed.to_string().contains(code),
        "the type reply holds the code"
    );
    let mut later = Vec::new();
    for (method, params) in [
        (
            "act",
            json!({"action": {"kind": "tap", "target": {"text": "Pay"}}}),
        ),
        ("snapshot", json!({"elements": true})),
        ("find", json!({"text": "Security code"})),
        ("check", json!({"target": {"text": "Security code"}})),
        (
            "check",
            json!({"target": {"text": "Security code"}, "equals": "000"}),
        ),
    ] {
        later.push(format!(
            "{method}: {:?}",
            d.call("default", method, params).await
        ));
    }
    later.push(format!(
        "{:?}",
        d.call("other", "snapshot", json!({})).await
    ));
    for reply in &later {
        assert!(
            !reply.contains(code),
            "a later reply holds the code: {}",
            reply.replace(code, "<the code>")
        );
    }
    assert_eq!(files_holding(home.path(), code), Vec::<String>::new());
}
