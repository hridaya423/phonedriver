use crate::replay::{run, served_from};
use crate::scenes::{tap, write};

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use phonedriver::daemon::{Config, Daemon, DeviceSource, Listed};
use phonedriver_core::device::{AppId, Device, DeviceCore};
use phonedriver_core::error::Error;
use phonedriver_core::testing::{Call, FakeDevice};
use serde_json::{Value, json};

use crate::fakes::tree;

const APP: &str = "com.example.chat";

fn lane(text: &str) -> Arc<FakeDevice> {
    Arc::new(
        FakeDevice::new(vec![tree(&[text])])
            .on_hidden_display(7)
            .with_profiles(),
    )
}

/// Lists each device without a lane once, as adb does, and connects any of its lanes.
struct Lanes(Vec<(&'static str, Arc<FakeDevice>)>);

#[async_trait]
impl DeviceSource for Lanes {
    async fn list(&self) -> Result<Vec<Listed>, Error> {
        let mut seen: Vec<Listed> = Vec::new();
        for (id, fake) in &self.0 {
            let base = phonedriver_core::device::lane_of(id).0;
            if seen.iter().all(|l| l.id != base) {
                seen.push(Listed {
                    id: base.into(),
                    model: "Fake".into(),
                    os: None,
                    tier: "fake".into(),
                    capabilities: fake.info().capabilities,
                });
            }
        }
        Ok(seen)
    }
    async fn connect(&self, id: &str) -> Result<Arc<dyn Device>, Error> {
        Ok(self.0.iter().find(|(d, _)| *d == id).unwrap().1.clone())
    }
    async fn connect_on(
        &self,
        id: &str,
        _display: phonedriver_core::device::DisplayMode,
    ) -> Result<Arc<dyn Device>, Error> {
        self.connect(id).await
    }
}

fn daemon(phones: Vec<(&'static str, Arc<FakeDevice>)>) -> (Arc<Daemon>, tempfile::TempDir) {
    let source: Arc<dyn DeviceSource> = Arc::new(Lanes(phones));
    let home = tempfile::tempdir().unwrap();
    let d = Daemon::new(
        source,
        Config {
            home: home.path().to_path_buf(),
        },
    );
    (d, home)
}

async fn new_profile(d: &Daemon, session: &str, device: &str) -> Value {
    d.call(
        session,
        "profile",
        json!({"device": device, "action": "new", "apps": [APP]}),
    )
    .await
    .unwrap_or_else(|e| panic!("profile new on {device}: {e:?}"))
}

#[tokio::test]
async fn a_profile_made_on_a_lane_is_named_in_the_reply_and_in_the_device_list() {
    let bob = lane("Chat");
    let (d, _home) = daemon(vec![("fake:1+b", bob.clone())]);

    let made = new_profile(&d, "one", "fake:1+b").await;
    assert_eq!(made["device"], "fake:1+b", "{made}");
    assert_eq!(made["user"], 10, "{made}");
    assert_eq!(made["made"], true, "{made}");
    assert_eq!(bob.calls(), vec![Call::ProfileNew(vec![AppId(APP.into())])]);

    let opened = d
        .call(
            "one",
            "act",
            json!({"device": "fake:1+b", "action": {"kind": "open", "url": "chat://inbox"}}),
        )
        .await
        .unwrap();
    assert!(
        opened
            .to_string()
            .contains("opened chat://inbox as Android user 10"),
        "{opened}"
    );

    let again = new_profile(&d, "one", "fake:1+b").await;
    assert_eq!(again["made"], false, "{again}");

    let list = d.call("one", "devices", json!({})).await.unwrap();
    let entry = list
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["id"] == "fake:1+b")
        .unwrap_or_else(|| panic!("{list}"));
    assert_eq!(entry["profile"], 10, "{list}");
}

/// Starts `profile new` on a device that takes `takes` to make it, and returns once it is being made.
async fn being_made(
    takes: Duration,
) -> (
    Arc<FakeDevice>,
    Arc<Daemon>,
    tokio::task::JoinHandle<Value>,
    tempfile::TempDir,
) {
    let bob = lane("Chat");
    bob.set_profile_new_takes(takes);
    let (d, home) = daemon(vec![("fake:1+b", bob.clone())]);
    let maker = d.clone();
    let making = tokio::spawn(async move { new_profile(&maker, "one", "fake:1+b").await });
    tokio::time::sleep(Duration::from_secs(1)).await;
    (bob, d, making, home)
}

#[tokio::test(start_paused = true)]
async fn a_daemon_stopped_while_a_profile_is_being_made_waits_and_removes_it() {
    let (bob, d, making, _home) = being_made(Duration::from_secs(300)).await;

    let stopped = d.call("two", "shutdown", json!({})).await.unwrap();
    assert_eq!(
        stopped["profiles_removed"],
        json!([{"device": "fake:1+b", "user": 10}]),
        "{stopped}"
    );
    assert!(bob.profile().is_none());
    making.await.unwrap();
}

#[tokio::test]
async fn a_profile_is_refused_off_a_lane_and_on_a_phone_without_the_opt_in() {
    let main = lane("Main");
    let phone = lane("Phone");
    let (d, _home) = daemon(vec![
        ("fake:1", main.clone()),
        ("android:R000TEST+b", phone.clone()),
    ]);

    let off = d
        .call(
            "one",
            "profile",
            json!({"device": "fake:1", "action": "new", "apps": [APP]}),
        )
        .await
        .unwrap_err();
    assert!(off.message.contains("goes on a lane"), "{off:?}");
    assert!(main.calls().is_empty(), "{:?}", main.calls());

    let ask = json!({"device": "android:R000TEST+b", "action": "new", "apps": [APP]});
    let refused = d.call("one", "profile", ask.clone()).await.unwrap_err();
    assert!(refused.message.contains("--on-phone"), "{refused:?}");
    assert!(phone.calls().is_empty(), "{:?}", phone.calls());

    let mut opted = ask;
    opted["on_phone"] = json!(true);
    let made = d.call("one", "profile", opted).await.unwrap();
    assert_eq!(made["made"], true, "{made}");
}

fn scene_phones() -> (Arc<FakeDevice>, Arc<FakeDevice>, Arc<dyn DeviceSource>) {
    let alice = lane("Chat");
    let bob = lane("Chat");
    let source = Arc::new(Lanes(vec![
        ("fake:1+a", alice.clone()),
        ("fake:1+b", bob.clone()),
    ]));
    (alice, bob, source)
}

const PEOPLE: [&str; 6] = [
    "--as",
    "alice=fake:1+a",
    "--as",
    "bob=fake:1+b",
    "--profile",
    "bob=com.example.chat",
];

#[tokio::test(flavor = "multi_thread")]
async fn a_scene_that_fails_or_is_killed_still_removes_its_profile() {
    let (_alice, bob, source) = scene_phones();
    let (home, socket) = served_from(source).await;
    let failing = write(
        home.path(),
        "fails.steps",
        &[tap("bob", "Chat"), tap("bob", "No such button")],
    );
    let mut args = vec!["replay", failing.as_str(), "--as", "bob=fake:1+b"];
    args.extend(&PEOPLE[4..]);
    let (ok, out) = run(&home, &socket, &args).await;
    assert!(!ok, "{out}");
    assert!(bob.profile().is_none(), "{out}");

    let slow = write(
        home.path(),
        "waits.steps",
        &[
            json!({"as": "bob", "method": "wait", "params": {"condition": {"appears": {"text": "never"}}, "timeout_ms": 60000}}),
        ],
    );
    let mut child = std::process::Command::new(assert_cmd::cargo::cargo_bin("phonedriver"))
        .env("PHONEDRIVER_HOME", home.path())
        .env("PHONEDRIVER_SOCKET", &socket)
        .env_remove("PHONEDRIVER_DEVICE")
        .env_remove("PHONEDRIVER_SESSION")
        .args(["replay", slow.as_str(), "--as", "bob=fake:1+b"])
        .args(&PEOPLE[4..])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    until(|| bob.profile().is_some()).await;
    child.kill().unwrap();
    child.wait().unwrap();
    until(|| bob.profile().is_none()).await;
}

async fn until(what: impl Fn() -> bool) {
    let began = std::time::Instant::now();
    while !what() {
        assert!(began.elapsed() < Duration::from_secs(20), "did not happen");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}
