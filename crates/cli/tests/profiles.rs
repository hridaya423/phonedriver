use crate::replay::{run, served_from};
use crate::scenes::{tap, write};

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use phonedriver::daemon::{Config, Daemon, DeviceSource, Listed};
use phonedriver_core::device::{AppId, Device, DeviceCore, DeviceEvent};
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

#[tokio::test]
async fn a_profile_reply_says_when_it_is_a_work_profile() {
    let carol = Arc::new(
        FakeDevice::new(vec![tree(&["Chat"])])
            .on_hidden_display(8)
            .with_work_profiles(),
    );
    let (d, _home) = daemon(vec![("fake:1+c", carol)]);
    let made = new_profile(&d, "one", "fake:1+c").await;
    assert_eq!(made["managed"], true, "{made}");
}

#[tokio::test]
async fn release_by_the_lanes_holder_removes_its_profile_and_nobody_elses_release_does() {
    let bob = lane("Chat");
    let (d, _home) = daemon(vec![("fake:1+b", bob.clone())]);
    new_profile(&d, "one", "fake:1+b").await;

    d.call("two", "release", json!({"device": "fake:1+b"}))
        .await
        .unwrap();
    assert!(bob.profile().is_some(), "another session's release");

    let released = d
        .call("one", "release", json!({"device": "fake:1+b"}))
        .await
        .unwrap();
    assert_eq!(
        released["profiles_removed"],
        json!([{"device": "fake:1+b", "user": 10}]),
        "{released}"
    );
    assert!(bob.profile().is_none());
}

#[tokio::test]
async fn release_of_every_device_removes_each_profile_the_session_holds() {
    let (a, b) = (lane("A"), lane("B"));
    let (d, _home) = daemon(vec![("fake:1+a", a.clone()), ("fake:1+b", b.clone())]);
    new_profile(&d, "one", "fake:1+a").await;
    new_profile(&d, "one", "fake:1+b").await;

    let released = d.call("one", "release", json!({})).await.unwrap();
    assert_eq!(
        released["profiles_removed"].as_array().map(Vec::len),
        Some(2),
        "{released}"
    );
    assert!(a.profile().is_none() && b.profile().is_none());
}

#[tokio::test]
async fn a_daemon_that_stops_removes_the_profiles_first() {
    let bob = lane("Chat");
    let (d, _home) = daemon(vec![("fake:1+b", bob.clone())]);
    new_profile(&d, "one", "fake:1+b").await;

    let stopped = d.call("two", "shutdown", json!({})).await.unwrap();
    assert!(bob.profile().is_none(), "{stopped}");
    assert_eq!(
        stopped["profiles_removed"],
        json!([{"device": "fake:1+b", "user": 10}]),
        "{stopped}"
    );
}

/// Longer than a lease lasts without a call.
const LAPSE: Duration = Duration::from_secs(700);

#[tokio::test(start_paused = true)]
async fn a_lapsed_lease_keeps_the_profile_until_its_holder_releases_the_lane() {
    let bob = lane("Chat");
    let (d, _home) = daemon(vec![("fake:1+b", bob.clone())]);
    new_profile(&d, "one", "fake:1+b").await;
    tokio::time::sleep(LAPSE).await;
    assert!(bob.profile().is_some(), "the lapse alone");

    let release = json!({"device": "fake:1+b"});
    d.call("two", "release", release.clone()).await.unwrap();
    assert!(bob.profile().is_some(), "another session's release");
    let released = d.call("one", "release", release).await.unwrap();
    assert_eq!(
        released["profiles_removed"],
        json!([{"device": "fake:1+b", "user": 10}]),
        "{released}"
    );
    assert!(bob.profile().is_none());
}

#[tokio::test(start_paused = true)]
async fn a_daemon_that_stops_removes_the_profile_of_a_lapsed_lane() {
    let bob = lane("Chat");
    let (d, _home) = daemon(vec![("fake:1+b", bob.clone())]);
    new_profile(&d, "one", "fake:1+b").await;
    tokio::time::sleep(LAPSE).await;

    let stopped = d.call("two", "shutdown", json!({})).await.unwrap();
    assert!(bob.profile().is_none(), "{stopped}");
    assert_eq!(
        stopped["profiles_removed"],
        json!([{"device": "fake:1+b", "user": 10}]),
        "{stopped}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_lane_that_lost_its_connection_still_has_its_profile_removed_at_release() {
    let bob = lane("Chat");
    let (d, _home) = daemon(vec![("fake:1+b", bob.clone())]);
    new_profile(&d, "one", "fake:1+b").await;
    bob.emit(DeviceEvent::Gone);
    tokio::time::sleep(Duration::from_secs(1)).await;

    let released = d
        .call("one", "release", json!({"device": "fake:1+b"}))
        .await
        .unwrap();
    assert!(bob.profile().is_none(), "{released}");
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

#[tokio::test(start_paused = true)]
async fn a_daemon_stopped_while_a_profile_takes_too_long_says_one_may_be_left() {
    let (_bob, d, _making, _home) = being_made(Duration::from_secs(3600)).await;

    let stopped = d.call("two", "shutdown", json!({})).await.unwrap();
    let left = &stopped["profiles_left"][0];
    assert_eq!(left["device"], "fake:1+b", "{stopped}");
}

#[tokio::test]
async fn profile_rm_takes_the_lanes_profile_and_says_when_there_is_none() {
    let bob = lane("Chat");
    let (d, _home) = daemon(vec![("fake:1+b", bob.clone())]);
    new_profile(&d, "one", "fake:1+b").await;

    let rm = json!({"device": "fake:1+b", "action": "rm"});
    let gone = d.call("one", "profile", rm.clone()).await.unwrap();
    assert_eq!(gone["removed"], 10, "{gone}");
    assert!(bob.profile().is_none());
    let none = d.call("one", "profile", rm).await.unwrap();
    assert!(none["removed"].is_null(), "{none}");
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

#[tokio::test]
async fn a_device_without_user_profiles_refuses() {
    let (d, _home) = daemon(vec![(
        "fake:1+a",
        Arc::new(FakeDevice::new(vec![tree(&["x"])]).on_hidden_display(7)),
    )]);
    let e = d
        .call(
            "one",
            "profile",
            json!({"device": "fake:1+a", "action": "new", "apps": []}),
        )
        .await
        .unwrap_err();
    assert!(e.message.contains("user profiles"), "{e:?}");
}

/// A `profile new` that was refused set nothing up, so a lane it was the first call on is let go again, with its
/// hidden display (D890).
#[tokio::test]
async fn a_refused_profile_new_lets_go_of_the_lane_it_took() {
    let bare = || Arc::new(FakeDevice::new(vec![tree(&["x"])]).on_hidden_display(7));
    let (d, _home) = daemon(vec![("fake:1+a", bare()), ("fake:1+b", bare())]);
    let ask = |lane: &str| json!({"device": lane, "action": "new", "apps": []});
    let look = |lane: &str| json!({"device": lane});

    d.call("one", "profile", ask("fake:1+a")).await.unwrap_err();
    let list = d.call("one", "devices", json!({})).await.unwrap();
    let held = list
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["id"] == "fake:1+a");
    let kept = |e: &Value| !e["leased_by"].is_null() || e["connected"] == json!(true);
    assert!(!held.is_some_and(kept), "{list}");
    d.call("two", "snapshot", look("fake:1+a")).await.unwrap();

    d.call("one", "snapshot", look("fake:1+b")).await.unwrap();
    d.call("one", "profile", ask("fake:1+b")).await.unwrap_err();
    let busy = d
        .call("two", "snapshot", look("fake:1+b"))
        .await
        .unwrap_err();
    assert!(busy.message.contains("one"), "{busy:?}");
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
async fn a_scene_with_a_profile_makes_it_before_step_1_and_removes_it_when_it_ends() {
    let (alice, bob, source) = scene_phones();
    let (home, socket) = served_from(source).await;
    let file = write(
        home.path(),
        "chat.steps",
        &[tap("alice", "Chat"), tap("bob", "Chat")],
    );
    let mut args = vec!["replay", file.as_str()];
    args.extend(PEOPLE);

    let (ok, out) = run(&home, &socket, &args).await;
    assert!(ok, "{out}");
    assert!(out.contains("bob runs as Android user 10"), "{out}");
    assert!(out.contains("removed Android user 10"), "{out}");
    assert_eq!(
        bob.calls().first(),
        Some(&Call::ProfileNew(vec![AppId(APP.into())])),
        "{:?}",
        bob.calls()
    );
    assert_eq!(bob.calls().last(), Some(&Call::ProfileRemove));
    assert!(bob.profile().is_none());
    assert!(alice.profile().is_none());
}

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

#[tokio::test(flavor = "multi_thread")]
async fn a_scene_profile_for_a_name_the_file_does_not_use_is_refused_before_anything_is_made() {
    let (_alice, bob, source) = scene_phones();
    let (home, socket) = served_from(source).await;
    let file = write(home.path(), "chat.steps", &[tap("bob", "Chat")]);
    let (ok, out) = run(
        &home,
        &socket,
        &[
            "replay",
            file.as_str(),
            "--as",
            "bob=fake:1+b",
            "--profile",
            "carol=com.example.chat",
        ],
    )
    .await;
    assert!(!ok, "{out}");
    assert!(out.contains("carol"), "{out}");
    assert!(bob.calls().is_empty(), "{:?}", bob.calls());
}

async fn until(what: impl Fn() -> bool) {
    let began = std::time::Instant::now();
    while !what() {
        assert!(began.elapsed() < Duration::from_secs(20), "did not happen");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}
