//! Decision D238 as properties of the real daemon over the fake device: once the person stops the agent on the phone,
//! no input reaches the device, whatever the batch and whenever the stop comes, until a person resumes it.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use phonedriver::client::{Client, Failure};
use phonedriver::daemon::{Config, Daemon, rpc::RpcError};
use phonedriver_core::device::{
    App, AppId, Button, ClipboardOp, Device, DeviceEvent, DeviceInfo, FrameRef, Gesture, Image,
    Key, Quality, TextInput, Url,
};
use phonedriver_core::error::Error;
use phonedriver_core::raw::RawTree;
use phonedriver_core::testing::{Call, FakeDevice};
use proptest::prelude::*;
use serde_json::{Value, json};

use crate::fakes::{OneDevice, tree};

const LABELS: [&str; 5] = ["One", "Two", "Three", "Four", "Five"];

#[derive(Clone, Copy, Debug)]
enum When {
    /// During the n-th input, counting from 1: it was already on its way.
    Input(usize),
    /// During the n-th screen read, between inputs.
    Read(usize),
}

/// The fake device with a person's hand on its volume key: it sends the stop once, at `when`.
struct Pressed {
    fake: Arc<FakeDevice>,
    when: Option<When>,
    inputs: AtomicUsize,
    reads: AtomicUsize,
    /// How many inputs the device had taken when the stop was sent.
    at_stop: Mutex<Option<usize>>,
}

impl Pressed {
    fn new(when: Option<When>) -> Arc<Pressed> {
        Self::showing(when, tree(&LABELS))
    }

    fn showing(when: Option<When>, shown: RawTree) -> Arc<Pressed> {
        Arc::new(Pressed {
            fake: Arc::new(FakeDevice::new(vec![shown])),
            when,
            inputs: AtomicUsize::new(0),
            reads: AtomicUsize::new(0),
            at_stop: Mutex::new(None),
        })
    }

    fn press(&self) {
        let mut at = self.at_stop.lock().unwrap();
        if at.is_none() {
            *at = Some(self.inputs.load(Ordering::SeqCst));
            self.fake.emit(DeviceEvent::Stopped {
                at: "14:02:07".into(),
            });
        }
    }

    fn input(&self) {
        let n = self.inputs.fetch_add(1, Ordering::SeqCst) + 1;
        if matches!(self.when, Some(When::Input(k)) if k == n) {
            self.press();
        }
    }

    fn taken(&self) -> usize {
        self.fake
            .calls()
            .iter()
            .filter(|c| {
                matches!(
                    c,
                    Call::Gesture(_) | Call::Key(_) | Call::Button(_) | Call::Text(_)
                )
            })
            .count()
    }
}

#[async_trait]
impl Device for Pressed {
    fn info(&self) -> &DeviceInfo {
        self.fake.info()
    }
    async fn tree(&self) -> Result<RawTree, Error> {
        let n = self.reads.fetch_add(1, Ordering::SeqCst) + 1;
        if matches!(self.when, Some(When::Read(k)) if k == n) {
            self.press();
        }
        self.fake.tree().await
    }
    fn frames(&self) -> Option<tokio::sync::watch::Receiver<FrameRef>> {
        self.fake.frames()
    }
    async fn screenshot(&self, q: Quality) -> Result<Image, Error> {
        self.fake.screenshot(q).await
    }
    fn events(&self) -> tokio::sync::broadcast::Receiver<DeviceEvent> {
        self.fake.events()
    }
    async fn gesture(&self, g: Gesture) -> Result<(), Error> {
        self.fake.gesture(g).await?;
        self.input();
        Ok(())
    }
    async fn key(&self, k: Key) -> Result<(), Error> {
        self.fake.key(k).await?;
        self.input();
        Ok(())
    }
    async fn button(&self, b: Button) -> Result<(), Error> {
        self.fake.button(b).await?;
        self.input();
        Ok(())
    }
    async fn open_url(&self, u: &Url, app: Option<&AppId>) -> Result<Option<AppId>, Error> {
        self.fake.open_url(u, app).await
    }
    async fn text(&self, t: TextInput) -> Result<(), Error> {
        self.fake.text(t).await?;
        self.input();
        Ok(())
    }
    async fn clipboard(&self, op: ClipboardOp) -> Result<Option<String>, Error> {
        self.fake.clipboard(op).await
    }
    async fn apps(&self) -> Result<Vec<App>, Error> {
        self.fake.apps().await
    }
    async fn launch(&self, app: &AppId, fresh: bool) -> Result<(), Error> {
        self.fake.launch(app, fresh).await
    }
    async fn foreground(&self) -> Result<Option<AppId>, Error> {
        self.fake.foreground().await
    }
}

fn daemon_at(device: Arc<dyn Device>, home: &std::path::Path) -> Arc<Daemon> {
    Daemon::new(
        Arc::new(OneDevice(device)),
        Config {
            home: home.to_path_buf(),
        },
    )
}

fn three_fields() -> RawTree {
    let field = |label: &str, top: i32| {
        format!(
            r#"{{"p":0,"w":1,"cls":"android.widget.EditText","desc":"{label}","b":[0,{top},360,{}],"f":"vVeEF","a":["tap","set_text"]}}"#,
            top + 60
        )
    };
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}}],"nodes":[{{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},{},{},{}]}}"#,
        field("Name", 100),
        field("City", 200),
        field("Code", 300)
    );
    RawTree::from_android_json(&json, phonedriver_core::geometry::Scale { density: 1.0 }).unwrap()
}

fn tap(label: &str) -> Value {
    json!({"kind": "tap", "target": {"text": label}})
}

fn stopped(e: &RpcError) -> bool {
    e.code == -32031 && e.data["code_name"] == "user_stopped"
}

async fn press_now(d: &Daemon, device: &Pressed) {
    d.call("agent", "snapshot", json!({})).await.unwrap();
    device.press();
}

#[tokio::test(start_paused = true)]
async fn a_stop_on_the_phone_fails_every_later_call_from_any_agent_with_user_stopped() {
    let home = tempfile::tempdir().unwrap();
    let device = Pressed::new(None);
    let d = daemon_at(device.clone(), home.path());
    d.call("agent", "act", json!({"action": tap("One")}))
        .await
        .unwrap();
    device.press();
    for (session, method, params) in [
        ("agent", "act", json!({"action": tap("Two")})),
        ("agent", "snapshot", json!({})),
        ("other", "act", json!({"action": tap("Three")})),
        ("other", "batch", json!({"steps": [tap("Four")]})),
    ] {
        let e = d.call(session, method, params).await.unwrap_err();
        assert!(stopped(&e), "{method} from {session}: {e:?}");
        assert_eq!(
            e.message,
            "the person stopped the agent on the phone (Volume Down twice, 14:02:07)"
        );
        assert_eq!(
            e.data["hint"],
            "Nothing was sent after the stop. Only the person can allow more: phonedriver resume"
        );
    }
    assert_eq!(device.taken(), 1, "{:?}", device.fake.calls());
    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    let devices = d.call("agent", "devices", json!({})).await.unwrap();
    assert!(devices[0]["leased_by"].is_null(), "{devices}");
    d.call("agent", "release", json!({})).await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn a_batch_that_was_running_answers_with_the_steps_it_did_and_that_it_was_stopped() {
    let home = tempfile::tempdir().unwrap();
    let device = Pressed::new(Some(When::Input(2)));
    let d = daemon_at(device.clone(), home.path());
    let steps: Vec<Value> = LABELS.iter().map(|l| tap(l)).collect();
    let r = d
        .call("agent", "batch", json!({"steps": steps}))
        .await
        .unwrap();
    assert_eq!(r["ok"], false, "{r}");
    assert_eq!(r["steps"].as_array().unwrap().len(), 2, "{r}");
    assert_eq!(r["failed"]["step"], 3, "{r}");
    assert_eq!(
        r["failed"]["error"]["data"]["code_name"], "user_stopped",
        "{r}"
    );
    assert_eq!(device.taken(), 2, "{:?}", device.fake.calls());
}

#[tokio::test(start_paused = true)]
async fn a_set_does_not_touch_its_next_field_after_the_stop() {
    let home = tempfile::tempdir().unwrap();
    let device = Pressed::showing(Some(When::Input(1)), three_fields());
    let d = daemon_at(device.clone(), home.path());
    d.call("agent", "snapshot", json!({})).await.unwrap();
    let r = d
        .call(
            "agent",
            "act",
            json!({"action": {"kind": "set", "fields": [
                {"field": {"text": "Name"}, "value": "Ada"},
                {"field": {"text": "City"}, "value": "London"},
                {"field": {"text": "Code"}, "value": "N1"}
            ]}}),
        )
        .await;
    assert!(
        matches!(&r, Err(e) if stopped(e)) || r.as_ref().is_ok_and(|v| v["stopped"].is_object()),
        "{r:?}"
    );
    assert_eq!(device.taken(), 1, "{:?}", device.fake.calls());
}

#[tokio::test(start_paused = true)]
async fn only_resume_lifts_the_stop_and_an_agent_cannot_send_it() {
    let s = crate::watch::served(Pressed::new(None) as Arc<dyn Device>).await;
    let mut page = Client::connect_to_as(&s.path, "live-page", "live")
        .await
        .unwrap();
    page.call("stop", json!({"device": "fake:1", "at": "09:15:00"}))
        .await
        .unwrap();
    let mut agent = Client::connect_to_as(&s.path, "mcp-agent", "mcp")
        .await
        .unwrap();
    let e = match agent.call("snapshot", json!({})).await {
        Err(Failure::Rpc(e)) => e,
        other => panic!("{other:?}"),
    };
    assert_eq!(
        e.message,
        "the person stopped the agent on the live page (09:15:00)"
    );
    let refused = agent.call("resume", json!({"device": "fake:1"})).await;
    assert!(
        matches!(&refused, Err(Failure::Rpc(e)) if e.code == -32025 && e.message.contains("only the person resumes")),
        "{refused:?}"
    );
    assert!(agent.call("snapshot", json!({})).await.is_err());
    let resumed = page
        .call("resume", json!({"device": "fake:1"}))
        .await
        .unwrap();
    assert_eq!(resumed["resumed"], true, "{resumed}");
    assert_eq!(resumed["on"], "page");
    agent.call("snapshot", json!({})).await.unwrap();
    let again = page
        .call("resume", json!({"device": "fake:1"}))
        .await
        .unwrap();
    assert_eq!(again["resumed"], false, "{again}");
}

#[tokio::test(start_paused = true)]
async fn a_stop_outlives_a_daemon_restart_and_a_reconnect() {
    let home = tempfile::tempdir().unwrap();
    let device = Pressed::new(None);
    let first = daemon_at(device.clone(), home.path());
    press_now(&first, &device).await;
    assert!(stopped(
        &first
            .call("agent", "snapshot", json!({}))
            .await
            .unwrap_err()
    ));
    first.shutdown();
    drop(first);
    let replugged = Pressed::new(None);
    let second = daemon_at(replugged.clone(), home.path());
    let e = second
        .call("agent", "act", json!({"action": tap("One")}))
        .await
        .unwrap_err();
    assert!(stopped(&e), "{e:?}");
    assert!(
        e.message.ends_with("(Volume Down twice, 14:02:07)"),
        "{e:?}"
    );
    assert_eq!(replugged.taken(), 0);
    second.call("person", "resume", json!({})).await.unwrap();
    assert!(!home.path().join("stopped.json").exists());
    second
        .call("agent", "act", json!({"action": tap("One")}))
        .await
        .unwrap();
    assert_eq!(replugged.taken(), 1);
}

#[test]
fn resume_with_no_terminal_is_refused_before_it_reaches_the_daemon() {
    let home = tempfile::tempdir().unwrap();
    let out = assert_cmd::Command::cargo_bin("phonedriver")
        .unwrap()
        .env("PHONEDRIVER_HOME", home.path())
        .arg("resume")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr
            .contains("only the person resumes a stopped agent, and this command has no terminal"),
        "{stderr}"
    );
    assert!(!home.path().join("run").exists(), "a daemon was started");
}

#[derive(Clone, Copy, Debug)]
enum Gen {
    Tap(usize),
    Point,
    Swipe,
    Back,
    Type,
    Wait,
}

impl Gen {
    fn json(self) -> Value {
        match self {
            Gen::Tap(i) => tap(LABELS[i]),
            Gen::Point => json!({"kind": "tap", "target": {"point": {"x": 20.0, "y": 650.0}}}),
            Gen::Swipe => json!({"kind": "swipe", "direction": "up"}),
            Gen::Back => json!({"kind": "press", "key": "back"}),
            Gen::Type => json!({"kind": "type", "text": "hi"}),
            Gen::Wait => json!({"kind": "wait", "condition": {"settled": true}}),
        }
    }
}

fn step() -> impl Strategy<Value = Gen> {
    prop_oneof![
        4 => (0..LABELS.len()).prop_map(Gen::Tap),
        2 => Just(Gen::Point),
        2 => Just(Gen::Swipe),
        2 => Just(Gen::Back),
        1 => Just(Gen::Type),
        1 => Just(Gen::Wait),
    ]
}

fn when() -> impl Strategy<Value = When> {
    prop_oneof![
        (1..12usize).prop_map(When::Input),
        (1..15usize).prop_map(When::Read)
    ]
}

static HALTED: AtomicUsize = AtomicUsize::new(0);

proptest! {
    #![proptest_config(ProptestConfig { cases: 128, ..ProptestConfig::default() })]

    #[test]
    fn no_input_after_the_stop_reaches_the_device(steps in prop::collection::vec(step(), 1..10), when in when()) {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .start_paused(true)
            .build()
            .unwrap();
        rt.block_on(async {
            let home = tempfile::tempdir().unwrap();
            let device = Pressed::new(Some(when));
            let d = daemon_at(device.clone(), home.path());
            d.call("agent", "snapshot", json!({})).await.unwrap();
            let batch: Vec<Value> = steps.iter().map(|s| s.json()).collect();
            let r = d.call("agent", "batch", json!({"steps": batch})).await;
            let at_stop = *device.at_stop.lock().unwrap();
            let taken = device.taken();
            match at_stop {
                Some(at) => {
                    prop_assert_eq!(taken, at, "inputs after the stop reached the device: {:?}", device.fake.calls());
                    let ended = match &r {
                        Ok(v) => v["failed"]["error"]["data"]["code_name"].clone(),
                        Err(e) => e.data["code_name"].clone(),
                    };
                    if ended == "user_stopped" {
                        HALTED.fetch_add(1, Ordering::Relaxed);
                    }
                    eprintln!("coverage: batches halted by the stop {}", HALTED.load(Ordering::Relaxed));
                    let after = d.call("agent", "act", json!({"action": tap("One")})).await;
                    prop_assert!(matches!(&after, Err(e) if stopped(e)), "{after:?}");
                    prop_assert_eq!(device.taken(), at);
                }
                None => prop_assert!(r.is_ok(), "{r:?}"),
            }
            Ok(())
        })?;
    }
}

#[tokio::test(start_paused = true)]
async fn the_person_at_the_computer_is_told_once_and_devices_and_watchers_say_it() {
    let home = tempfile::tempdir().unwrap();
    let device = Pressed::new(None);
    let d = daemon_at(device.clone(), home.path());
    let told = Arc::new(Mutex::new(Vec::new()));
    let sink = told.clone();
    d.notify_with(move |n| sink.lock().unwrap().push(n.body.clone()));
    press_now(&d, &device).await;
    device.fake.emit(DeviceEvent::Stopped {
        at: "14:02:08".into(),
    });
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert_eq!(
        *told.lock().unwrap(),
        [
            "Fake: you pressed Volume Down twice, so the agent is stopped. Run phonedriver resume to let it go on."
        ]
    );
    let devices = d.call("agent", "devices", json!({})).await.unwrap();
    assert_eq!(
        devices[0]["stopped"],
        json!({"on": "phone", "at": "14:02:07"}),
        "{devices}"
    );
    let watched = d.call("page", "watch", json!({})).await.unwrap();
    assert_eq!(
        watched["stopped"],
        json!([{"kind": "stopped", "device": "fake:1", "stopped": true, "on": "phone", "at": "14:02:07"}])
    );
    d.call("person", "resume", json!({})).await.unwrap();
    let devices = d.call("agent", "devices", json!({})).await.unwrap();
    assert!(devices[0].get("stopped").is_none(), "{devices}");
}

#[test]
fn the_error_of_the_stop_names_where_and_when() {
    let e = Error::UserStopped {
        on: phonedriver_core::error::StoppedOn::Page,
        at: "09:15:00".into(),
    };
    assert_eq!(
        e.to_string(),
        "the person stopped the agent on the live page (09:15:00)"
    );
}
