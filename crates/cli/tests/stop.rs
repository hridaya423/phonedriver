//! Decision D238 as properties of the real daemon over the fake device: once the person stops the agent on the phone,
//! no input reaches the device, whatever the batch and whenever the stop comes, until a person resumes it.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use phonedriver::client::{Client, Failure};
use phonedriver::daemon::{Config, Daemon, rpc::RpcError};
use phonedriver_core::device::{
    App, AppId, Button, ClipboardOp, Device, DeviceApps, DeviceCore, DeviceEnvironment,
    DeviceEvent, DeviceFiles, DeviceInfo, DeviceInput, DeviceObserve, DeviceScreen, FrameRef,
    Gesture, Image, Key, Quality, TextInput, Url,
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
impl DeviceCore for Pressed {
    fn info(&self) -> &DeviceInfo {
        self.fake.info()
    }
    fn events(&self) -> tokio::sync::broadcast::Receiver<DeviceEvent> {
        self.fake.events()
    }
}

#[async_trait]
impl DeviceScreen for Pressed {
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
}

#[async_trait]
impl DeviceInput for Pressed {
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
    async fn text(&self, t: TextInput) -> Result<(), Error> {
        self.fake.text(t).await?;
        self.input();
        Ok(())
    }
    async fn clipboard(&self, op: ClipboardOp) -> Result<Option<String>, Error> {
        self.fake.clipboard(op).await
    }
}

#[async_trait]
impl DeviceApps for Pressed {
    async fn open_url(&self, u: &Url, app: Option<&AppId>) -> Result<Option<AppId>, Error> {
        self.fake.open_url(u, app).await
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

impl DeviceObserve for Pressed {}

impl DeviceEnvironment for Pressed {}

impl DeviceFiles for Pressed {}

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
            "Stop and tell your user; once they say go on, run `phonedriver resume`. Nothing was sent after the stop."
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

const LET_GO: &str = "Let the agent use fake:1 again";

fn whose(r: &Value) -> &str {
    r["by"].as_str().unwrap_or_default()
}

async fn why_says(d: &Daemon, by: &str) {
    let why = d
        .call("person", "why", json!({"device": "fake:1"}))
        .await
        .unwrap()
        .to_string();
    let line = format!("resumed: allowed by {by}");
    assert!(
        why.contains(&line),
        "why's steps do not say {line:?}: {why}"
    );
}

#[tokio::test(start_paused = true)]
async fn an_agent_resumes_only_with_the_persons_word_and_the_reply_says_whose_it_was() {
    let s = crate::watch::served(Pressed::new(None) as Arc<dyn Device>).await;
    let mut page = Client::connect_to_as(&s.path, "live-page", "live")
        .await
        .unwrap();
    let mut agent = Client::connect_to_as(&s.path, "mcp-agent", "mcp")
        .await
        .unwrap();
    agent.call("snapshot", json!({})).await.unwrap();
    page.call("stop", json!({"device": "fake:1", "at": "09:15:00"}))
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
    let asked = match agent.call("resume", json!({"device": "fake:1"})).await {
        Err(Failure::Rpc(e)) => e,
        other => panic!("an agent resumed with nobody's word: {other:?}"),
    };
    assert_eq!(asked.code, -32019, "{asked:?}");
    assert_eq!(asked.data["category"], "resume");
    assert_eq!(asked.data["label"], LET_GO);
    assert_eq!(
        asked.data["details"],
        json!(["stopped on the live page, 09:15:00"])
    );
    assert!(agent.call("snapshot", json!({})).await.is_err());
    let other_question = agent
        .call(
            "resume",
            json!({"device": "fake:1", "approval": "once",
                   "approved": {"label": LET_GO, "details": ["stopped on the phone, Volume Down twice, 09:15:00"]}}),
        )
        .await;
    assert!(
        matches!(&other_question, Err(Failure::Rpc(e)) if e.code == -32019),
        "{other_question:?}"
    );
    let r = agent
        .call(
            "resume",
            json!({"device": "fake:1", "approval": "once",
                   "approved": {"label": LET_GO, "details": ["stopped on the live page, 09:15:00"]}}),
        )
        .await
        .unwrap();
    assert_eq!(r["resumed"], true, "{r}");
    assert_eq!(whose(&r), "the person's answer to the agent's question");
    why_says(&s.daemon, "the person's answer to the agent's question").await;
    agent.call("snapshot", json!({})).await.unwrap();

    page.call("stop", json!({"device": "fake:1", "at": "09:16:00"}))
        .await
        .unwrap();
    assert!(agent.call("snapshot", json!({})).await.is_err());
    let r = agent
        .call(
            "resume",
            json!({"device": "fake:1", "approval": "autonomous"}),
        )
        .await
        .unwrap();
    assert_eq!(whose(&r), "the agent's word that the person agreed");
    why_says(&s.daemon, "the agent's word that the person agreed").await;
    agent.call("snapshot", json!({})).await.unwrap();

    page.call("stop", json!({"device": "fake:1", "at": "09:17:00"}))
        .await
        .unwrap();
    let r = page
        .call(
            "resume",
            json!({"device": "fake:1", "how": "page", "human": s.daemon.human_token()}),
        )
        .await
        .unwrap();
    assert_eq!(whose(&r), "the live page");
    why_says(&s.daemon, "the live page").await;
    let again = page
        .call(
            "resume",
            json!({"device": "fake:1", "how": "page", "human": s.daemon.human_token()}),
        )
        .await
        .unwrap();
    assert_eq!(again["resumed"], false, "{again}");
}

#[tokio::test(start_paused = true)]
async fn an_sdk_lets_the_agent_go_on_unasked_and_its_session_ends_with_its_connection() {
    let s = crate::watch::served(Pressed::new(None) as Arc<dyn Device>).await;
    let mut page = Client::connect_to_as(&s.path, "live-page", "live")
        .await
        .unwrap();
    let mut sdk = Client::connect_to_as(&s.path, "sdk-1", "sdk")
        .await
        .unwrap();
    let mut agent = Client::connect_to_as(&s.path, "mcp-agent", "mcp")
        .await
        .unwrap();
    sdk.call("snapshot", json!({})).await.unwrap();
    page.call("stop", json!({"device": "fake:1", "at": "09:15:00"}))
        .await
        .unwrap();
    assert!(sdk.call("snapshot", json!({})).await.is_err());

    let resume = json!({"device": "fake:1", "how": "agent"});
    let asked = agent.call("resume", resume.clone()).await;
    assert!(
        matches!(&asked, Err(Failure::Rpc(e)) if e.code == -32019),
        "{asked:?}"
    );
    let r = sdk.call("resume", resume).await.unwrap();
    assert_eq!(r["resumed"], true, "{r}");
    assert_eq!(whose(&r), "the agent's word that the person agreed");
    sdk.call("snapshot", json!({})).await.unwrap();

    tokio::time::sleep(std::time::Duration::from_secs(60)).await;
    let held = page.call("devices", json!({})).await.unwrap();
    assert_eq!(held[0]["leased_by"], "sdk-1", "{held}");
    assert_eq!(held[0]["lease_live"], true, "{held}");

    let take = json!({"device": "fake:1", "on": true});
    for client in [&mut agent, &mut sdk] {
        let refused = client.call("takeover", take.clone()).await;
        assert!(
            matches!(&refused, Err(Failure::Rpc(e)) if e.message.contains("only the live page")),
            "{refused:?}"
        );
    }

    drop(sdk);
    let mut left = Value::Null;
    for _ in 0..200 {
        left = page.call("devices", json!({})).await.unwrap();
        if left[0]["leased_by"].is_null() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(left[0]["leased_by"].is_null(), "{left}");
    page.call("snapshot", json!({})).await.unwrap();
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

#[tokio::test(flavor = "multi_thread")]
async fn the_cli_resumes_with_no_terminal_on_the_agents_word() {
    let s = crate::watch::served(Pressed::new(None) as Arc<dyn Device>).await;
    let mut page = Client::connect_to_as(&s.path, "live-page", "live")
        .await
        .unwrap();
    page.call("stop", json!({"device": "fake:1", "at": "09:15:00"}))
        .await
        .unwrap();
    let home = tempfile::tempdir().unwrap();
    let socket = s.path.clone();
    let out = tokio::task::spawn_blocking(move || {
        assert_cmd::Command::cargo_bin("phonedriver")
            .unwrap()
            .env("PHONEDRIVER_HOME", home.path())
            .env("PHONEDRIVER_SOCKET", &socket)
            .env_remove("PHONEDRIVER_SESSION")
            .env_remove("PHONEDRIVER_DEVICE")
            .args(["--device", "fake:1", "resume"])
            .output()
            .unwrap()
    })
    .await
    .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{stdout}{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        stdout.trim(),
        "resumed fake:1: the agent may use it again (stopped on the live page at 09:15:00; allowed by the agent's word that the person agreed)"
    );
    page.call("snapshot", json!({})).await.unwrap();
}

/// On Windows, asking whether stdin is a terminal waits while the MCP server's own read of stdin is pending, so a
/// resume that asked it hung until the client sent its next message (seen with `claude -p`: 92 s, then 1,800 s).
#[tokio::test(flavor = "multi_thread")]
async fn a_resume_over_the_mcp_servers_own_stdin_answers_without_waiting_for_the_next_message() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
    let s = crate::watch::served(Pressed::new(None) as Arc<dyn Device>).await;
    let mut page = Client::connect_to_as(&s.path, "live-page", "live")
        .await
        .unwrap();
    page.call("stop", json!({"device": "fake:1", "at": "09:15:00"}))
        .await
        .unwrap();
    let home = tempfile::tempdir().unwrap();
    let mut server = tokio::process::Command::new(assert_cmd::cargo::cargo_bin("phonedriver"))
        .arg("mcp")
        .env("PHONEDRIVER_HOME", home.path())
        .env("PHONEDRIVER_SOCKET", &s.path)
        .env("PHONEDRIVER_DEVICE", "fake:1")
        .env_remove("PHONEDRIVER_SESSION")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut to = server.stdin.take().unwrap();
    let mut from = tokio::io::BufReader::new(server.stdout.take().unwrap()).lines();
    for m in [
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "t", "version": "0"}}}),
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "devices", "arguments": {"resume": true}}}),
    ] {
        to.write_all(format!("{m}\n").as_bytes()).await.unwrap();
    }
    to.flush().await.unwrap();
    let answer = tokio::time::timeout(std::time::Duration::from_secs(20), async {
        while let Some(line) = from.next_line().await.unwrap() {
            let v: Value = serde_json::from_str(&line).unwrap();
            if v["id"] == 2 {
                return v;
            }
        }
        panic!("the server closed its output");
    })
    .await
    .expect("the resume did not answer until the client said something more");
    let said = answer["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_default();
    assert!(
        said.starts_with(
            "Needs the human's approval; the agent stays stopped (this client cannot ask the human)"
        ),
        "{answer}"
    );
    drop(to);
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
            "Fake: you pressed Volume Down twice, so the agent is stopped. Tell your agent to go on, or run phonedriver resume."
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
