use crate::fakes::tree;
use crate::replay::{login, run, run_env, served_from};

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use phonedriver::daemon::{DeviceSource, Listed};
use phonedriver_core::device::{Capabilities, Device, DeviceCore};
use phonedriver_core::error::Error;
use phonedriver_core::testing::FakeDevice;
use serde_json::{Value, json};

pub(crate) struct Phones(pub(crate) Vec<(&'static str, Arc<FakeDevice>)>);

#[async_trait]
impl DeviceSource for Phones {
    async fn list(&self) -> Result<Vec<Listed>, Error> {
        Ok(self
            .0
            .iter()
            .map(|(id, fake)| Listed {
                id: (*id).into(),
                model: "Fake".into(),
                os: None,
                tier: "fake".into(),
                capabilities: fake.info().capabilities,
            })
            .collect())
    }
    async fn connect(&self, id: &str) -> Result<Arc<dyn Device>, Error> {
        let fake = self.0.iter().find(|(d, _)| *d == id).unwrap().1.clone();
        Ok(fake)
    }
}

pub(crate) type Log = Arc<Mutex<Vec<String>>>;

/// Alice's phone sends: a tap on "Send" puts "see you at 6" on Bob's. Every tap on either phone is logged by who
/// made it and what it hit.
pub(crate) fn chat() -> (Arc<FakeDevice>, Arc<FakeDevice>, Log) {
    let alice =
        Arc::new(FakeDevice::new(vec![tree(&["Chat", "Send"])]).lacking(Capabilities::FRAMES));
    let bob = Arc::new(FakeDevice::new(vec![tree(&["Chat"])]).lacking(Capabilities::FRAMES));
    let log: Log = Arc::default();
    let (l, b) = (log.clone(), bob.clone());
    alice.on_gesture(move |g| {
        let y = g.fingers.first()?.first()?.at.y;
        let hit = if y >= 200.0 { "Send" } else { "Chat" };
        l.lock().unwrap().push(format!("alice {hit}"));
        if hit == "Send" {
            b.set_tree(tree(&["Chat", "see you at 6", "Place order"]));
        }
        None
    });
    let l = log.clone();
    bob.on_gesture(move |g| {
        let y = g.fingers.first()?.first()?.at.y;
        let hit = match y as i32 {
            0..200 => "Chat",
            200..300 => "see you at 6",
            _ => "Place order",
        };
        l.lock().unwrap().push(format!("bob {hit}"));
        None
    });
    (alice, bob, log)
}

pub(crate) fn tap(who: &str, text: &str) -> Value {
    json!({"as": who, "method": "act", "params": {"action": {"kind": "tap", "target": {"text": text}}}})
}

pub(crate) fn wait(who: &str, text: &str) -> Value {
    json!({"as": who, "method": "wait", "params": {"condition": {"appears": {"text": text}}, "timeout_ms": 500}})
}

pub(crate) fn write(dir: &std::path::Path, name: &str, steps: &[Value]) -> String {
    let path = dir.join(name);
    let text: String = steps.iter().map(|s| format!("{s}\n")).collect();
    std::fs::write(&path, text).unwrap();
    path.to_str().unwrap().to_string()
}

pub(crate) fn the_chat() -> Vec<Value> {
    vec![
        tap("alice", "Send"),
        wait("bob", "see you at 6"),
        tap("bob", "see you at 6"),
        tap("alice", "Chat"),
    ]
}

#[tokio::test(flavor = "multi_thread")]
async fn a_scene_runs_each_step_on_its_persons_phone_in_the_files_order() {
    let (alice, bob, log) = chat();
    let (home, socket) =
        served_from(Arc::new(Phones(vec![("fake:1", alice), ("fake:2", bob)]))).await;
    let file = write(home.path(), "chat.steps", &the_chat());
    let (ok, shown) = run(
        &home,
        &socket,
        &[
            "replay",
            &file,
            "--as",
            "alice=fake:1",
            "--as",
            "bob=fake:2",
        ],
    )
    .await;
    assert!(ok, "{shown}");
    assert_eq!(
        *log.lock().unwrap(),
        ["alice Send", "bob see you at 6", "alice Chat"],
        "{shown}"
    );
    assert!(
        shown.starts_with("replayed 4 steps on 2 devices in "),
        "{shown}"
    );
    let lines: Vec<&str> = shown.lines().collect();
    assert!(lines[1].starts_with("1. alice  tapped"), "{shown}");
    assert!(lines[2].starts_with("2. bob    "), "{shown}");
    assert!(lines[3].starts_with("3. bob    tapped"), "{shown}");
    assert!(shown.contains("\nscreen now (alice):\n"), "{shown}");
}

/// The wait on Bob's phone starts when its turn comes: in the other order there is nothing to see yet.
#[tokio::test(flavor = "multi_thread")]
async fn a_wait_on_the_second_phone_sees_what_the_first_caused_only_after_it() {
    let (alice, bob, log) = chat();
    let (home, socket) =
        served_from(Arc::new(Phones(vec![("fake:1", alice), ("fake:2", bob)]))).await;
    let early = write(
        home.path(),
        "early.steps",
        &[wait("bob", "see you at 6"), tap("alice", "Send")],
    );
    let (ok, shown) = run(
        &home,
        &socket,
        &[
            "replay",
            &early,
            "--as",
            "alice=fake:1",
            "--as",
            "bob=fake:2",
        ],
    )
    .await;
    assert!(!ok, "{shown}");
    assert!(log.lock().unwrap().is_empty(), "{shown}");
    let file = write(home.path(), "chat.steps", &the_chat()[..2]);
    let (ok, shown) = run(
        &home,
        &socket,
        &[
            "replay",
            &file,
            "--as",
            "alice=fake:1",
            "--as",
            "bob=fake:2",
        ],
    )
    .await;
    assert!(ok, "{shown}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_guard_asks_before_a_tap_that_spends_money_on_the_second_phone() {
    let (alice, bob, log) = chat();
    let (home, socket) =
        served_from(Arc::new(Phones(vec![("fake:1", alice), ("fake:2", bob)]))).await;
    let file = write(
        home.path(),
        "buy.steps",
        &[
            tap("alice", "Send"),
            wait("bob", "Place order"),
            tap("bob", "Place order"),
        ],
    );
    let (ok, shown) = run(
        &home,
        &socket,
        &[
            "replay",
            &file,
            "--as",
            "alice=fake:1",
            "--as",
            "bob=fake:2",
        ],
    )
    .await;
    assert!(!ok, "{shown}");
    assert!(
        shown.contains("step 3 of 3 (bob: tap \"Place order\")"),
        "{shown}"
    );
    assert_eq!(*log.lock().unwrap(), ["alice Send"], "{shown}");
}

#[tokio::test(flavor = "multi_thread")]
async fn each_person_types_their_own_secret_and_a_missing_one_stops_the_scene_before_it_starts() {
    let (alice, alice_form) = login();
    let (bob, bob_form) = login();
    let (home, socket) =
        served_from(Arc::new(Phones(vec![("fake:1", alice), ("fake:2", bob)]))).await;
    let set = |who: &str, var: &str| {
        json!({"as": who, "method": "act", "params": {"action": {"kind": "set", "fields": [
            {"field": {"text": "Password"}, "secret": true, "secret_env": var},
        ]}}})
    };
    let file = write(
        home.path(),
        "login.steps",
        &[
            set("alice", "PHONEDRIVER_SECRET_1"),
            set("bob", "PHONEDRIVER_SECRET_2"),
        ],
    );
    let args = [
        "replay",
        &file,
        "--as",
        "alice=fake:1",
        "--as",
        "bob=fake:2",
    ];
    let (ok, shown) = run_env(
        &home,
        &socket,
        &[("PHONEDRIVER_SECRET_1", "alice-pass-1")],
        &args,
    )
    .await;
    assert!(!ok, "{shown}");
    assert!(
        shown.contains("no step ran") && shown.contains("PHONEDRIVER_SECRET_2 is not set"),
        "{shown}"
    );
    assert!(!shown.contains("alice-pass-1"), "{shown}");
    assert_eq!(alice_form.lock().unwrap().password, "");

    let (ok, shown) = run_env(
        &home,
        &socket,
        &[
            ("PHONEDRIVER_SECRET_1", "alice-pass-1"),
            ("PHONEDRIVER_SECRET_2", "bob-pass-2"),
        ],
        &args,
    )
    .await;
    assert!(ok, "{shown}");
    assert!(
        !shown.contains("alice-pass-1") && !shown.contains("bob-pass-2"),
        "{shown}"
    );
    assert_eq!(alice_form.lock().unwrap().password, "alice-pass-1");
    assert_eq!(bob_form.lock().unwrap().password, "bob-pass-2");
}

fn together(steps: &[Value]) -> Value {
    json!({ "together": steps })
}

const BOTH: [&str; 4] = ["--as", "alice=fake:1", "--as", "bob=fake:2"];

/// Two phones whose taps each wait, up to 5 s, for the other phone's tap to start: a tap that saw the other one
/// logs `met`, one that waited alone logs `alone`. Steps run one after the other log `alone` twice.
fn meeting() -> (Arc<FakeDevice>, Arc<FakeDevice>, Log) {
    let alice =
        Arc::new(FakeDevice::new(vec![tree(&["Chat", "Send"])]).lacking(Capabilities::FRAMES));
    let bob = Arc::new(FakeDevice::new(vec![tree(&["Chat"])]).lacking(Capabilities::FRAMES));
    let log: Log = Arc::default();
    let met = Arc::new((Mutex::new(0u32), std::sync::Condvar::new()));
    for (who, fake) in [("alice", &alice), ("bob", &bob)] {
        let (log, met) = (log.clone(), met.clone());
        fake.on_gesture(move |_| {
            let (count, arrived) = &*met;
            let mut n = count.lock().unwrap();
            *n += 1;
            arrived.notify_all();
            let (n, _) = arrived
                .wait_timeout_while(n, std::time::Duration::from_secs(5), |n| *n < 2)
                .unwrap();
            let seen = if *n >= 2 { "met" } else { "alone" };
            log.lock().unwrap().push(format!("{who} {seen}"));
            None
        });
    }
    (alice, bob, log)
}

/// The steps of a `together` block run at once, each on its person's phone (decision D1141).
#[tokio::test(flavor = "multi_thread")]
async fn the_steps_of_a_together_block_run_at_once_on_their_persons_phones() {
    let (alice, bob, log) = meeting();
    let (home, socket) =
        served_from(Arc::new(Phones(vec![("fake:1", alice), ("fake:2", bob)]))).await;
    let file = write(
        home.path(),
        "both.steps",
        &[
            together(&[tap("alice", "Send"), tap("bob", "Chat")]),
            tap("alice", "Chat"),
        ],
    );
    let (ok, shown) = run(&home, &socket, &[&["replay", &file][..], &BOTH].concat()).await;
    assert!(ok, "{shown}");
    let mut block = log.lock().unwrap()[..2].to_vec();
    block.sort();
    assert_eq!(block, ["alice met", "bob met"], "{shown}");
    let lines: Vec<&str> = shown.lines().collect();
    assert!(
        shown.starts_with("replayed 2 steps on 2 devices in "),
        "{shown}"
    );
    assert!(
        lines[1].starts_with("1. together: 2 steps at once"),
        "{shown}"
    );
    assert!(lines[2].starts_with("   alice  tapped"), "{shown}");
    assert!(lines[3].starts_with("   bob    tapped"), "{shown}");
    assert!(lines[4].starts_with("2. alice  tapped"), "{shown}");
}
