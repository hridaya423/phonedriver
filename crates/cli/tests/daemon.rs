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
async fn type_taps_the_field_sets_it_and_verifies_the_text_by_reading_it_back() {
    let (source, fake) = FakeSource::with(vec![
        field_tree("", false),
        field_tree("", false),
        field_tree("héllo 世界", false),
    ]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let r = ok(&d, "default", "act", type_params("héllo 世界", false)).await;
    assert_eq!(r["verified"], true, "{r}");
    assert_eq!(r["via"], "set");
    let calls = fake.calls();
    assert!(matches!(calls[0], Call::Gesture(_)), "{calls:?}");
    assert_eq!(
        calls[1],
        Call::Text(phonedriver_core::device::TextInput::SetValue(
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
        (&into, true, vec![set("mine")], "mine", 0),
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
        Call::Text(phonedriver_core::device::TextInput::SetSecret(
            "hunter2".into()
        ))
    );
    assert!(!format!("{:?}", fake.calls()).contains("hunter2"));
    let trace = trace_text(home.path());
    assert!(trace.contains("\"secret_len\":7"), "{trace}");
    assert!(!trace.contains("hunter2"), "{trace}");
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
        Call::Text(phonedriver_core::device::TextInput::SetSecret(_))
    )));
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
    assert_eq!(calls[1], Call::Text(TextInput::SetValue("07".into())));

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
                Call::Text(phonedriver_core::device::TextInput::SetSecret(_))
            )),
            "{:?}",
            fake.calls()
        );
    }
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

/// The handshake a client gates `check_same` on (0.2.5 task 3): a daemon that can keep the step says so at the top of
/// its `hello` reply, and one older than the step says nothing, so a client can refuse to send it. Everything the
/// reply said before is still there.
#[tokio::test]
async fn a_daemon_that_can_keep_check_same_says_so_in_its_hello_reply() {
    let (source, _) = FakeSource::with(vec![tree(&["One"])]);
    let (d, _home) = daemon(source);
    let r = ok(
        &d,
        "default",
        "hello",
        json!({"version": env!("CARGO_PKG_VERSION"), "client": "test"}),
    )
    .await;
    assert_eq!(r["check_same"], true, "{r}");
    assert_eq!(r["version"], env!("CARGO_PKG_VERSION"), "{r}");
    assert!(r["pid"].as_u64().unwrap() > 0, "{r}");
}

/// A cart whose two buttons change the total as they are pressed: `One` adds a line (€37.48) and `Two` takes it back
/// (€24.99), so one batch can leave the screen as it found it or not.
fn quantity(fake: &FakeDevice) {
    fake.on_gesture(|g| {
        let y = g.fingers.first()?.first()?.at.y;
        Some(vec![match y as i32 {
            200..=259 => receipt("€37.48"),
            300..=359 => receipt("€24.99"),
            _ => return None,
        }])
    });
}

/// Issue #52's other half, 0.2.5 task 3: `check … as` names a reading, and a later step of the same batch holds the
/// screen to it exactly, so "note the total, change the quantity, undo it, the total is back" is one request. The
/// value compared is the screen's on both sides: nothing is folded and nothing comes from the request. The step names
/// the reading it is held to, not the nearest one: a second check of a button that reads no value is passed over.
#[tokio::test(start_paused = true)]
async fn a_check_same_holds_a_later_step_to_the_value_an_earlier_one_read() {
    let (source, fake) = FakeSource::with(vec![receipt("€24.99")]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    quantity(&fake);
    let r = ok(
        &d,
        "default",
        "batch",
        batch(json!([
            {"kind": "check", "target": {"text": "Total"}, "as": "total"},
            {"kind": "check", "target": {"text": "One"}, "as": "button"},
            {"kind": "tap", "target": {"text": "One"}},
            {"kind": "tap", "target": {"text": "Two"}},
            {"kind": "check_same", "target": {"text": "Total"}, "from": "total"},
        ])),
    )
    .await;
    assert_eq!(r["ok"], true, "{r}");
    let steps = r["steps"].as_array().unwrap();
    assert_eq!(steps.len(), 5, "{r}");
    assert_eq!(steps[0]["summary"], "\"Total\" = \"€24.99\" · total", "{r}");
    assert_eq!(steps[1]["summary"], "\"One\" is shown · button", "{r}");
    assert_eq!(
        steps[4]["summary"], "\"Total\" = \"€24.99\" · the same as step 1 read",
        "{r}"
    );
    assert_eq!(tapped_at(&fake).len(), 2, "{r}");
    let saved = ok(&d, "default", "journal", json!({})).await;
    let last = saved["steps"].as_array().unwrap().last().unwrap();
    assert!(
        last["manual"].is_string(),
        "a replay must stop at a step whose reading is gone, not re-run it: {saved}"
    );
    assert!(last["params"].is_null(), "{saved}");
}

/// The wrong result the step exists to catch: the quantity went up and nothing put it back, so the total is not the
/// one step 1 read and the step after the comparison does not run.
#[tokio::test(start_paused = true)]
async fn a_check_same_stops_the_batch_when_the_value_is_not_the_one_the_earlier_step_read() {
    let (source, fake) = FakeSource::with(vec![receipt("€24.99")]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    quantity(&fake);
    let r = ok(
        &d,
        "default",
        "batch",
        batch(json!([
            {"kind": "check", "target": {"text": "Total"}, "as": "total"},
            {"kind": "tap", "target": {"text": "One"}},
            {"kind": "check_same", "target": {"text": "Total"}, "from": "total"},
            {"kind": "tap", "target": {"text": "Two"}},
        ])),
    )
    .await;
    assert_eq!(r["ok"], false, "{r}");
    assert_eq!(r["failed"]["step"], 3, "{r}");
    assert_eq!(
        r["failed"]["error"]["data"]["code_name"], "not_as_expected",
        "{r}"
    );
    assert_eq!(
        r["failed"]["error"]["message"], "\"Total\" shows \"€37.48\", not \"€24.99\"",
        "{r}"
    );
    assert_eq!(r["steps"].as_array().unwrap().len(), 2, "{r}");
    assert_eq!(
        tapped_at(&fake).len(),
        1,
        "the step after the comparison did not run: {r}"
    );
}

/// A `check_same` the daemon cannot keep refuses the whole batch before its first step, so the tap in front of it
/// never happens: an unknown name, a forward reference, a name two checks took, a point, a ninth reading, and a step
/// this daemon would have to guess at.
#[tokio::test(start_paused = true)]
async fn a_check_same_that_cannot_be_kept_refuses_the_batch_before_any_step_runs() {
    let (source, fake) = FakeSource::with(vec![receipt("€24.99")]);
    let (d, _home) = daemon(source);
    let tap = json!({"kind": "tap", "target": {"text": "One"}});
    let check = |name: &str| json!({"kind": "check", "target": {"text": "Total"}, "as": name});
    let same =
        |from: &str| json!({"kind": "check_same", "target": {"text": "Total"}, "from": from});
    let nine: Vec<Value> = (0..9)
        .flat_map(|i| [check(&format!("t{i}")), same(&format!("t{i}"))])
        .collect();
    let mut over_limit = vec![tap.clone()];
    over_limit.extend(nine);
    over_limit.push(same("t8"));
    let point =
        json!({"kind": "check_same", "target": {"point": {"x": 10.0, "y": 10.0}}, "from": "total"});
    let extra = json!({"kind": "check_same", "target": {"text": "Total"}, "from": "total", "equals": "€24.99"});
    let blank = json!({"kind": "check_same", "target": {"text": "Total"}, "from": " "});
    let unnamed = json!({"kind": "check_same", "target": {"text": "Total"}});
    let cases: Vec<(Vec<Value>, &str)> = vec![
        (
            vec![tap.clone(), same("total")],
            "step 2: `from` \"total\" names no earlier `check` of this batch with `as`; no step ran",
        ),
        (
            vec![tap.clone(), same("later"), check("later")],
            "step 2: `from` \"later\" names step 3, which comes after this one, and a `check_same` reads a step before it; no step ran",
        ),
        (
            vec![tap.clone(), check("total"), check("total"), same("total")],
            "step 3: `as` \"total\" names step 2 of this batch too, and a `check_same` reads one reading; no step ran",
        ),
        (
            vec![tap.clone(), check("total"), point],
            "step 3: a check_same reads an element, so its target is a text, an id or a ref, not a point; no step ran",
        ),
        (
            vec![tap.clone(), check("total"), extra],
            "step 3: a check_same step takes only `target` and `from`, not `equals`; no step ran",
        ),
        (
            vec![tap.clone(), check("total"), blank],
            "step 3: a check_same step's `from` is the `as` of an earlier `check` of this batch, and is not empty; no step ran",
        ),
        (
            vec![tap.clone(), check("total"), unnamed],
            "step 3: the check_same step is malformed: missing field `from`; no step ran",
        ),
        (
            over_limit,
            "step 19: a batch holds at most 8 readings for `check_same`, and this one holds another; no step ran",
        ),
    ];
    for (steps, said) in cases {
        let e = err(&d, "default", "batch", batch(json!(steps))).await;
        assert_eq!(e.code, -32602, "{e:?}");
        assert!(e.message.contains(said), "{said:?} not in {:?}", e.message);
        assert!(fake.calls().is_empty(), "{:?}", fake.calls());
        assert_eq!(fake.tree_reads(), 0, "{:?}", fake.calls());
    }
}

/// A reading belongs to the batch that made it: the next call cannot name it, so no value is revived by a retry, a
/// resumed approval or a batch written against an older plan.
#[tokio::test(start_paused = true)]
async fn a_reading_from_one_batch_holds_nothing_in_the_next() {
    let (source, fake) = FakeSource::with(vec![receipt("€24.99")]);
    let (d, _home) = daemon(source);
    let r = ok(
        &d,
        "default",
        "batch",
        batch(json!([{"kind": "check", "target": {"text": "Total"}, "as": "total"}])),
    )
    .await;
    assert_eq!(r["ok"], true, "{r}");
    let e = err(
        &d,
        "default",
        "batch",
        batch(json!([
            {"kind": "tap", "target": {"text": "One"}},
            {"kind": "check_same", "target": {"text": "Total"}, "from": "total"},
        ])),
    )
    .await;
    assert_eq!(e.code, -32602, "{e:?}");
    assert!(
        e.message
            .contains("step 2: `from` \"total\" names no earlier `check`"),
        "{e:?}"
    );
    assert!(
        tapped_at(&fake).is_empty(),
        "the tap in front of it did not run: {:?}",
        fake.calls()
    );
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

fn scroll(extra: Value) -> Value {
    let mut action = json!({"kind": "scroll", "direction": "down"});
    for (k, v) in extra.as_object().unwrap() {
        action[k] = v.clone();
    }
    json!({"action": action})
}

#[tokio::test(start_paused = true)]
async fn scroll_until_stops_when_the_text_shows_and_reports_its_ref() {
    let (source, fake) = FakeSource::with(vec![
        list_tree(&["Row 0", "Row 5"]),
        list_tree(&["Row 5", "Row 6"]),
        list_tree(&["Row 6", "Row 10"]),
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

fn is_fling(call: &Call) -> bool {
    let Call::Gesture(g) = call else {
        panic!("{call:?}")
    };
    g.fingers[0].last().unwrap().t_ms <= 100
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

fn act_with(action: Value) -> Value {
    json!({"action": action})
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
    assert!(
        fake.calls()
            .iter()
            .all(|c| matches!(c, Call::Gesture(g) if g.fingers[0].len() > 2)),
        "the page is dragged, and a tile that stays under the bar is not touched: {:?}",
        fake.calls()
    );
    ok(&d, "default", "act", tap_text("Profile")).await;
    let y = tapped_y(fake.calls().last().unwrap());
    assert!(y > 2210.0 / 2.625, "the bar's own links are tappable: {y}");
}

fn tap_text(text: &str) -> Value {
    json!({"action": {"kind": "tap", "target": {"text": text}}})
}

fn press_key(key: &str) -> Value {
    json!({"action": {"kind": "press", "key": key}})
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
    let (source, fake) = FakeSource::with(vec![screen()]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    let (open, taps) = (fake.clone(), std::sync::atomic::AtomicU64::new(0));
    fake.on_gesture(move |_| {
        let tap = taps.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        open.push_frame(big_frame(tap));
        Some(vec![if tap == 1 { dialog_tree() } else { screen() }])
    });
    let open = ok(&d, "default", "act", tap_point(10.0, 10.0)).await;
    let shown = open["observation"]["text"].as_str().unwrap();
    assert!(shown.contains("Force stop?"), "{shown}");
    let close = ok(&d, "default", "act", tap_point(10.0, 10.0)).await;
    let text = close["observation"]["text"].as_str().unwrap();
    assert_eq!(close["observation"]["kind"], "diff", "{close}");
    assert_eq!(
        text, "the screen before the last one is back, unchanged",
        "{text}"
    );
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

async fn install_apk(d: &Daemon) -> Value {
    ok(
        d,
        "default",
        "app",
        json!({"action": "install", "path": "/tmp/a.apk"}),
    )
    .await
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
/// tap on whatever row is there. With `strip`, a row of tabs that says it scrolls right lies above the list.
struct Reel {
    rows: usize,
    tall: f32,
    strip: bool,
    page: bool,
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
            page: false,
            at: Mutex::new(at),
            pulled: Mutex::new(0.0),
            shortest: Mutex::new(f32::MAX),
        })
    }

    fn with_strip(rows: usize) -> Arc<Reel> {
        Arc::new(Reel {
            rows,
            tall: 80.0,
            strip: true,
            page: false,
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
            page: true,
            at: Mutex::new(0.0),
            pulled: Mutex::new(0.0),
            shortest: Mutex::new(f32::MAX),
        })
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
            let moved = grabbed - up;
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

/// iOS 27's Settings: the toolbar is as large as the screen, and its search field floats over the foot of the list.
fn a_list_under_floating_search(row: u32) -> RawTree {
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}}],"nodes":[
        {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},
        {{"p":0,"w":1,"cls":"androidx.recyclerview.widget.RecyclerView","b":[0,0,360,800],"f":"vVeS","a":["scroll_down"]}},
        {{"p":1,"w":1,"cls":"android.widget.Button","text":"Hotspot","b":[16,{},344,{row}],"f":"vVe","a":["tap"]}},
        {{"p":1,"w":1,"cls":"android.widget.Button","text":"General","b":[16,{row},344,{}],"f":"vVe","a":["tap"]}},
        {{"p":0,"w":1,"cls":"androidx.appcompat.widget.Toolbar","desc":"Toolbar","b":[0,0,360,800],"f":"vVe"}},
        {{"p":4,"w":1,"cls":"android.widget.EditText","desc":"Search","b":[28,734,332,762],"f":"vVeE","a":["tap","set_text"]}}]}}"#,
        row - 56,
        (row + 56).min(800)
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

/// On an iPhone 13 Pro Max a tap on Settings' General did nothing: the row was under the glass around the search field,
/// where the tap found a strip that looked free (decision D1378). Of a row at the screen's edge only 6 points showed, and
/// a drag as long as those asked for left it covered (decision D1391).
#[tokio::test(start_paused = true)]
async fn a_row_under_a_floating_search_field_is_moved_clear_and_tapped_where_it_went() {
    for (row, drags) in [(718, 1), (794, 1), (600, 0)] {
        let (source, fake) = FakeSource::with(vec![a_list_under_floating_search(row)]);
        let (d, _home) = daemon(source);
        ok(&d, "default", "snapshot", json!({})).await;
        fake.on_gesture(move |g| {
            let drag = &g.fingers[0];
            let up = (drag[0].at.y - drag[drag.len() - 1].at.y) as u32;
            (up > 0).then(|| vec![a_list_under_floating_search(row - up)])
        });
        ok(
            &d,
            "default",
            "act",
            json!({"action": {"kind": "tap", "target": {"text": "General"}}}),
        )
        .await;
        let starts = starts(&fake);
        assert_eq!(starts.len(), drags + 1, "{:?}", fake.calls());
        assert!(starts[drags].y + 28.0 <= 700.0, "{:?}", fake.calls());
    }
}

/// The drags that look for a row further down started under the same glass on that phone, so the list never moved and
/// the tap said that nothing matches.
#[tokio::test(start_paused = true)]
async fn a_row_further_down_a_list_under_a_floating_search_field_is_found() {
    let mut without = a_list_under_floating_search(600);
    for n in &mut without.nodes {
        if n.label.as_deref() == Some("General") {
            n.label = Some("Bluetooth".into());
        }
    }
    let (source, fake) = FakeSource::with(vec![without]);
    let (d, _home) = daemon(source);
    ok(&d, "default", "snapshot", json!({})).await;
    fake.on_gesture(|g| {
        let drag = &g.fingers[0];
        (drag.len() > 2 && drag[0].at.y < 712.0).then(|| vec![a_list_under_floating_search(600)])
    });
    ok(
        &d,
        "default",
        "act",
        json!({"action": {"kind": "tap", "target": {"text": "General"}}}),
    )
    .await;
    assert_eq!(starts(&fake).last().unwrap().y, 628.0, "{:?}", fake.calls());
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

/// The 0.2.5 Task 3 spike's departures board (`spikes/025-selection/`): one list that scrolls, one tappable row per
/// service, and the fare in the row's own hint, so which row is the answer is public screen text and changes while
/// a caller is deciding.
const BOARD_APP: &str = "com.example.departures";

fn board(rows: &[(&str, &str)]) -> RawTree {
    let mut nodes = vec![
        r#"{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}"#.to_string(),
        r#"{"p":0,"w":1,"cls":"androidx.recyclerview.widget.RecyclerView","b":[0,100,360,700],"f":"vVeS","a":["scroll_down","scroll_up"],"coll":{"rows":3,"cols":1}}"#
            .to_string(),
    ];
    for (i, (name, fare)) in rows.iter().enumerate() {
        let top = 100 + 100 * i as i32;
        nodes.push(format!(
            r#"{{"p":1,"w":1,"cls":"android.widget.TextView","text":"{name}","hint":"{fare}","b":[0,{top},360,{}],"f":"vVe","a":["tap"],"item":{{"row":{i},"col":0}}}}"#,
            top + 90
        ));
    }
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"{BOARD_APP}","bounds":[0,0,360,800]}}],"nodes":[{}]}}"#,
        nodes.join(",")
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

/// The same app showing one line and no list.
fn title_screen(title: &str) -> RawTree {
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"{BOARD_APP}","bounds":[0,0,360,800]}}],"nodes":[
        {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},
        {{"p":0,"w":1,"cls":"android.widget.TextView","text":"{title}","b":[0,100,360,190],"f":"vVe"}}]}}"#
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

const LEEDS: &str = "Leeds · 11:20";
const YORK: &str = "York · 11:40";

/// The ref the screen this session was shown gave the element with this label.
fn ref_of(shown: &Value, label: &str) -> String {
    shown["elements"]
        .as_array()
        .and_then(|all| all.iter().find(|e| e["label"] == label))
        .and_then(|e| e["ref"].as_str())
        .unwrap_or_else(|| panic!("no element reads {label:?} in {shown}"))
        .to_string()
}

/// Where the one touch the device was sent went, in points.
fn tapped_at(fake: &FakeDevice) -> Vec<Point> {
    fake.calls()
        .iter()
        .filter_map(|c| match c {
            Call::Gesture(g) => g.fingers.first()?.first().map(|p| p.at),
            _ => None,
        })
        .collect()
}

/// Issue: the spike found the guarded arm of 0.2.5 Task 3 wrong in all 12 `stale_price` runs, because a rival row
/// became cheaper while the chosen row stayed as it was, and a `check` of the chosen row's own operands passes.
#[tokio::test(start_paused = true)]
async fn a_check_of_the_chosen_row_passes_while_another_row_of_the_list_became_cheaper() {
    let (source, fake) = FakeSource::with(vec![board(&[
        (LEEDS, "€16.90 each"),
        (YORK, "€17.50 each"),
    ])]);
    let (d, _home) = daemon(source);
    let shown = ok(&d, "s", "snapshot", json!({"elements": true})).await;
    let leeds = ref_of(&shown, LEEDS);
    fake.set_tree(board(&[(LEEDS, "€16.90 each"), (YORK, "€12.00 each")]));
    let r = ok(
        &d,
        "s",
        "batch",
        batch(json!([
            {"kind": "check", "target": {"ref": leeds}, "equals": "€16.90 each"},
            {"kind": "tap", "target": {"ref": leeds}},
        ])),
    )
    .await;
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(r["steps"].as_array().unwrap().len(), 2, "{r}");
    let went = tapped_at(&fake);
    assert_eq!(went.len(), 1, "{r}");
    assert!(went[0].y < 200.0, "the touch went to {}: {r}", went[0].y);
}

/// The guarded tap of 0.2.5 Task 3: a row decided from a screen this session showed it, sent only while that row
/// and every row of its list still read as they read then.
async fn guarded(d: &Daemon, session: &str, shown: &Value, label: &str) -> Value {
    let row = ref_of(shown, label);
    ok(
        d,
        session,
        "batch",
        batch(json!([{"kind": "tap_observed", "row": row}])),
    )
    .await
}

#[tokio::test(start_paused = true)]
async fn a_guarded_tap_lands_on_the_row_while_the_list_reads_as_it_did() {
    let (source, fake) = FakeSource::with(vec![board(&[
        (LEEDS, "€16.90 each"),
        (YORK, "€17.50 each"),
    ])]);
    let (d, _home) = daemon(source);
    let shown = ok(&d, "s", "snapshot", json!({"elements": true})).await;
    let r = guarded(&d, "s", &shown, LEEDS).await;
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(r["steps"].as_array().unwrap().len(), 1, "{r}");
    let went = tapped_at(&fake);
    assert_eq!(went.len(), 1, "{r}");
    assert!(went[0].y < 200.0, "the touch went to {}: {r}", went[0].y);
    let saved = ok(&d, "s", "journal", json!({})).await;
    assert!(
        saved["steps"][0]["manual"].is_string(),
        "a replay must stop at a guarded tap rather than tap the row unguarded: {saved}"
    );
    assert!(saved["steps"][0]["params"].is_null(), "{saved}");
}

/// What the spike's `stale_price` and the other ways the decided screen stops being the screen in front have in
/// common: the touch is not sent, and the reply says what moved. Every case is the same board, read once, moved.
#[tokio::test(start_paused = true)]
async fn a_guarded_tap_sends_nothing_when_the_list_is_not_what_it_read() {
    type Moved = fn(&Arc<FakeDevice>);
    let cheaper: Moved = |fake| {
        fake.set_tree(board(&[(LEEDS, "€16.90 each"), (YORK, "€12.00 each")]));
    };
    let own_row: Moved = |fake| {
        fake.set_tree(board(&[(LEEDS, "€19.90 each"), (YORK, "€17.50 each")]));
    };
    let appeared: Moved = |fake| {
        fake.set_tree(board(&[
            (LEEDS, "€16.90 each"),
            (YORK, "€17.50 each"),
            ("Hull · 12:05", "€9.00 each"),
        ]));
    };
    let list_gone: Moved = |fake| {
        fake.set_tree(title_screen(LEEDS));
    };
    let row_gone: Moved = |fake| {
        fake.set_tree(title_screen("All services"));
    };
    let another_app: Moved = |fake| {
        fake.set_tree(
            RawTree::from_android_json(
                r#"{"windows":[{"id":1,"type":"application","package":"com.example.elsewhere","bounds":[0,0,360,800]}],"nodes":[
        {"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"},
        {"p":0,"w":1,"cls":"android.widget.TextView","text":"Leeds · 11:20","b":[0,100,360,190],"f":"vVe"}]}"#,
                Scale { density: 1.0 },
            )
            .unwrap(),
        );
    };
    for (moved, why, says) in [
        (
            cheaper,
            "another row became cheaper",
            "row 2 of the list reads",
        ),
        (
            own_row,
            "the chosen row's own fare moved",
            "row 1 of the list reads",
        ),
        (
            appeared,
            "a third row appeared",
            "holds 3 rows now and held 2",
        ),
        (
            list_gone,
            "the list is gone",
            "the list the row was read in is not on the screen now; nothing was touched",
        ),
        (row_gone, "the row is gone", "is no longer on screen"),
        (
            another_app,
            "another app is in front",
            "com.example.elsewhere is in front, and the row was read on com.example.departures; nothing was touched",
        ),
    ] {
        let (source, fake) = FakeSource::with(vec![board(&[
            (LEEDS, "€16.90 each"),
            (YORK, "€17.50 each"),
        ])]);
        let (d, _home) = daemon(source);
        let shown = ok(&d, "s", "snapshot", json!({"elements": true})).await;
        moved(&fake);
        let r = guarded(&d, "s", &shown, LEEDS).await;
        assert_eq!(r["ok"], false, "{why}: {r}");
        assert_eq!(r["failed"]["step"], 1, "{why}: {r}");
        let message = r["failed"]["error"]["message"].as_str().unwrap_or_default();
        assert!(message.contains(says), "{why}: {message}");
        assert_eq!(tapped_at(&fake).len(), 0, "{why}: a touch was sent");
    }
}

/// A guarded tap has nothing to hold a row to when the session was shown no whole screen: no read at all, a read
/// with lines left out, or the screen of a session whose last action failed.
#[tokio::test(start_paused = true)]
async fn a_guarded_tap_without_a_whole_screen_in_hand_sends_nothing() {
    let (source, fake) = FakeSource::with(vec![board(&[
        (LEEDS, "€16.90 each"),
        (YORK, "€17.50 each"),
    ])]);
    let (d, _home) = daemon(source);
    let none = ok(
        &d,
        "s",
        "batch",
        batch(json!([{"kind": "tap_observed", "row": "e2"}])),
    )
    .await;
    assert_eq!(none["ok"], false, "{none}");
    assert!(
        none["failed"]["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("no screen of this session is in hand"),
        "{none}"
    );
    let part = ok(
        &d,
        "s",
        "snapshot",
        json!({"max_lines": 1, "elements": true}),
    )
    .await;
    let r = guarded(&d, "s", &part, LEEDS).await;
    assert_eq!(r["ok"], false, "{r}");
    assert!(
        r["failed"]["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("read with lines left out"),
        "{r}"
    );
    assert_eq!(tapped_at(&fake).len(), 0);
}

/// The binding is to the screen this session was shown before the batch began, so a guarded tap after another step
/// would be held to a screen that step moved: it is refused, and the step before it stays done.
#[tokio::test(start_paused = true)]
async fn a_guarded_tap_is_the_first_step_of_its_batch() {
    let (source, fake) = FakeSource::with(vec![board(&[
        (LEEDS, "€16.90 each"),
        (YORK, "€17.50 each"),
    ])]);
    let (d, _home) = daemon(source);
    let shown = ok(&d, "s", "snapshot", json!({"elements": true})).await;
    let row = ref_of(&shown, LEEDS);
    let r = ok(
        &d,
        "s",
        "batch",
        batch(json!([
            {"kind": "check", "target": {"ref": row}},
            {"kind": "tap_observed", "row": row},
        ])),
    )
    .await;
    assert_eq!(r["ok"], false, "{r}");
    assert_eq!(r["failed"]["step"], 2, "{r}");
    assert_eq!(r["steps"].as_array().unwrap().len(), 1, "{r}");
    assert!(
        r["failed"]["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("is the first step of its batch"),
        "{r}"
    );
    assert_eq!(tapped_at(&fake).len(), 0);
}

/// A board whose rows are containers with the service and its fare as children, which is how a list of clickable
/// rows is built. The fare is a control of its own, so the tree keeps it under the row instead of merging its text
/// into it: what a row reads as is everything under it, not the row element's own text alone.
fn wrapped_board(rows: &[(&str, &str)]) -> RawTree {
    let mut nodes = vec![
        r#"{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}"#.to_string(),
        r#"{"p":0,"w":1,"cls":"androidx.recyclerview.widget.RecyclerView","b":[0,100,360,700],"f":"vVeS","a":["scroll_down","scroll_up"],"coll":{"rows":3,"cols":1}}"#
            .to_string(),
    ];
    let mut next = 2;
    for (i, (name, fare)) in rows.iter().enumerate() {
        let row = next;
        next += 3;
        let top = 100 + 100 * i as i32;
        nodes.push(format!(
            r#"{{"p":1,"w":1,"cls":"android.widget.LinearLayout","b":[0,{top},360,{}],"f":"vVe","a":["tap"],"item":{{"row":{i},"col":0}}}}"#,
            top + 90
        ));
        nodes.push(format!(
            r#"{{"p":{row},"w":1,"cls":"android.widget.TextView","text":"{name}","b":[0,{top},200,{}],"f":"vVe"}}"#,
            top + 90
        ));
        nodes.push(format!(
            r#"{{"p":{row},"w":1,"cls":"android.widget.Button","text":"{fare}","b":[200,{top},360,{}],"f":"vVe","a":["tap"]}}"#,
            top + 90
        ));
    }
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"{BOARD_APP}","bounds":[0,0,360,800]}}],"nodes":[{}]}}"#,
        nodes.join(",")
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

/// A row's own element carries no text when the row is a container: the fare that moved is a child's, and the
/// row still has to be refused for it.
#[tokio::test(start_paused = true)]
async fn a_guarded_tap_sends_nothing_when_a_child_of_a_rival_row_changed() {
    let (source, fake) = FakeSource::with(vec![wrapped_board(&[
        (LEEDS, "€16.90 each"),
        (YORK, "€17.50 each"),
    ])]);
    let (d, _home) = daemon(source);
    let shown = ok(&d, "s", "snapshot", json!({"elements": true})).await;
    let leeds = shown["elements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["label"] == LEEDS)
        .map(|e| e["ref"].as_str().unwrap().to_string())
        .expect("the Leeds row's own text is on the screen");
    fake.set_tree(wrapped_board(&[
        (LEEDS, "€16.90 each"),
        (YORK, "€12.00 each"),
    ]));
    let r = ok(
        &d,
        "s",
        "batch",
        batch(json!([{"kind": "tap_observed", "row": leeds}])),
    )
    .await;
    assert_eq!(r["ok"], false, "{r}");
    assert!(
        r["failed"]["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("row 2 of the list reads"),
        "{r}"
    );
    assert_eq!(tapped_at(&fake).len(), 0);
}
