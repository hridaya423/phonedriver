use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use phonedriver::daemon::rpc::RpcError;
use phonedriver::daemon::{Booted, Config, Daemon, DeviceSource, Listed, named};
use phonedriver_core::device::{
    AppId, Capabilities, Device, DeviceApps, DeviceCore, FieldWindow, FrameRef, TextInput,
};
use phonedriver_core::error::{DeviceSummary, Error};
use phonedriver_core::geometry::{Point, Rect, Scale};
use phonedriver_core::raw::RawTree;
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
    assert_eq!(r["check_same"], true, "{r}");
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

#[tokio::test(start_paused = true)]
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

#[tokio::test(start_paused = true)]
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

#[tokio::test(start_paused = true)]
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

#[tokio::test]
async fn a_held_connection_does_not_delay_new_clients_after_idle_expiry() {
    use phonedriver::{client::Client, daemon::socket};

    let (source, _) = FakeSource::with(vec![]);
    let (d, home) = daemon(source);
    let path = local_socket(home.path(), "idle");
    let listener = socket::listen(&path).await.unwrap();
    let serving = tokio::spawn(d.clone().serve_on(listener));
    let held = Client::connect_to(&path, "held").await.unwrap();

    tokio::time::pause();
    tokio::time::sleep(Duration::from_millis(900_100)).await;
    tokio::time::resume();
    let next = tokio::time::timeout(
        Duration::from_millis(500),
        Client::connect_to(&path, "next"),
    )
    .await
    .expect("idle recheck blocked accept")
    .unwrap();

    drop((held, next));
    d.shutdown();
    serving.await.unwrap().unwrap();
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
        let started = tokio::time::Instant::now();
        let reply = rpc(&path, "s", "snapshot", json!({})).await;
        assert!(reply.get("result").is_some(), "{reply}");
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the next call waited {:?} behind a {method} nobody was listening to",
            started.elapsed()
        );
    }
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

fn act_with(action: Value) -> Value {
    json!({"action": action})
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

#[cfg(unix)]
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

fn tap_text(text: &str) -> Value {
    json!({"action": {"kind": "tap", "target": {"text": text}}})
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

fn app_call(action: &str, app: &str) -> Value {
    json!({"action": action, "app": app})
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
