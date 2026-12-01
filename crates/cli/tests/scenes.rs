use crate::fakes::tree;
use crate::replay::{login, run, run_env, served_from};

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use phonedriver::daemon::{DeviceSource, Listed};
use phonedriver_core::device::{Capabilities, Device};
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

/// The reply of a file that names nobody, from before scenes, with its time taken out.
const BEFORE_SCENES: &str = "replayed 2 steps in T s
1. tapped @e2 \"Send\"
2. tapped @e1 \"Chat\"
screen now:
device fake:1 · Fake · FakeOS 1 · 360x800pt · portrait
app com.example
@e1 button \"Chat\"
@e2 button \"Send\"";

#[tokio::test(flavor = "multi_thread")]
async fn a_file_that_names_nobody_replays_with_the_same_reply_as_before() {
    let (alice, _, _) = chat();
    let (home, socket) = served_from(Arc::new(Phones(vec![("fake:1", alice)]))).await;
    let plain = |s: Value| {
        let mut s = s;
        s.as_object_mut().unwrap().remove("as");
        s
    };
    let file = write(
        home.path(),
        "one.steps",
        &[plain(tap("alice", "Send")), plain(tap("alice", "Chat"))],
    );
    let (ok, shown) = run(&home, &socket, &["replay", &file]).await;
    assert!(ok, "{shown}");
    let (first, rest) = shown.split_once('\n').unwrap();
    let (head, time) = first.split_once(" in ").unwrap();
    assert!(
        time.ends_with(" s") && time[..time.len() - 2].parse::<f64>().is_ok(),
        "{shown}"
    );
    let timeless = format!("{head} in T s\n{rest}");
    assert_eq!(timeless.trim_end(), BEFORE_SCENES, "{shown}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_scene_is_refused_before_its_first_step_when_its_people_and_devices_do_not_match() {
    let (alice, bob, log) = chat();
    let (home, socket) =
        served_from(Arc::new(Phones(vec![("fake:1", alice), ("fake:2", bob)]))).await;
    let file = write(home.path(), "chat.steps", &the_chat());
    let mut nameless = the_chat();
    nameless[2].as_object_mut().unwrap().remove("as");
    let gap = write(home.path(), "gap.steps", &nameless);
    let plain: Vec<Value> = the_chat()
        .into_iter()
        .map(|mut s| {
            s.as_object_mut().unwrap().remove("as");
            s
        })
        .collect();
    let plain = write(home.path(), "plain.steps", &plain);
    let cases: Vec<(Vec<&str>, &str)> = vec![
        (
            vec!["replay", &file],
            "is a scene of alice and bob: run it with `phonedriver replay",
        ),
        (
            vec!["replay", &file, "--as", "alice=fake:1"],
            "has steps for bob and no `--as` gives it a device",
        ),
        (
            vec![
                "replay",
                &file,
                "--as",
                "alice=fake:1",
                "--as",
                "alice=fake:2",
            ],
            "alice is given twice",
        ),
        (
            vec![
                "replay",
                &file,
                "--as",
                "alice=fake:1",
                "--as",
                "bob=fake:1",
            ],
            "alice and bob are both on fake:1",
        ),
        (
            vec![
                "replay",
                &file,
                "--as",
                "alice=fake:1",
                "--as",
                "bob=fake:9",
            ],
            "--as bob=fake:9",
        ),
        (
            vec![
                "replay",
                &file,
                "--as",
                "alice=fake:1",
                "--as",
                "bob=fake:2",
                "--as",
                "carol=fake:3",
            ],
            "has no step for carol",
        ),
        (
            vec![
                "replay",
                &plain,
                "--as",
                "alice=fake:1",
                "--as",
                "bob=fake:2",
            ],
            "names nobody, so `--as` binds no one",
        ),
        (
            vec![
                "--device",
                "fake:1",
                "replay",
                &file,
                "--as",
                "alice=fake:1",
                "--as",
                "bob=fake:2",
            ],
            "leave out `--device`",
        ),
        (
            vec!["replay", &gap, "--as", "alice=fake:1", "--as", "bob=fake:2"],
            "line 3 of",
        ),
    ];
    for (args, says) in cases {
        let (ok, shown) = run(&home, &socket, &args).await;
        assert!(!ok, "{args:?}: {shown}");
        assert!(
            shown.contains(says),
            "{args:?} should say {says:?}: {shown}"
        );
        assert!(
            log.lock().unwrap().is_empty(),
            "{args:?} ran a step: {shown}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_person_given_a_device_that_is_not_there_is_told_to_change_that_pair_and_not_to_pass_device()
 {
    let (alice, bob, _log) = chat();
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
            "bob=fake:9",
        ],
    )
    .await;
    assert!(!ok, "{shown}");
    let hint = shown.lines().find(|l| l.starts_with("hint:")).unwrap();
    assert!(
        hint.starts_with("hint: Give bob one of the connected devices instead: fake:1, fake:2"),
        "{shown}"
    );
    assert!(
        !hint.contains("--device") && !hint.contains("PHONEDRIVER_DEVICE"),
        "a scene reads no --device and no PHONEDRIVER_DEVICE: {shown}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_step_names_the_person_and_the_phone_shows_its_screen_and_how_to_go_on() {
    let (alice, bob, log) = chat();
    let (home, socket) =
        served_from(Arc::new(Phones(vec![("fake:1", alice), ("fake:2", bob)]))).await;
    let mut steps = the_chat();
    steps[1] = wait("bob", "{{msg:see you at 7}}");
    let file = write(home.path(), "chat.steps", &steps);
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
            "--var",
            "msg=lunch at 7",
        ],
    )
    .await;
    assert!(!ok, "{shown}");
    assert!(
        shown.contains("step 2 of 4 (bob: wait \"lunch at 7\") failed on fake:2"),
        "{shown}"
    );
    assert!(shown.contains("1. alice  tapped"), "{shown}");
    let screen = shown.split("screen now:").nth(1).unwrap();
    assert!(
        screen.contains("see you at 6") && !screen.contains("Send"),
        "Bob's screen: {shown}"
    );
    let hint = shown.lines().find(|l| l.starts_with("hint:")).unwrap();
    assert!(
        hint.contains(&format!(
            "`phonedriver replay {file} --as alice=fake:1 --as bob=fake:2 --from 3`"
        )),
        "{hint}"
    );
    assert!(!hint.contains("lunch") && !hint.contains("--var"), "{hint}");
    assert_eq!(*log.lock().unwrap(), ["alice Send"]);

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
            "--from",
            "3",
        ],
    )
    .await;
    assert!(ok, "{shown}");
    assert!(
        shown.starts_with("replayed 2 steps on 2 devices"),
        "{shown}"
    );
    assert_eq!(
        *log.lock().unwrap(),
        ["alice Send", "bob see you at 6", "alice Chat"]
    );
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

#[tokio::test(flavor = "multi_thread")]
async fn save_with_two_people_writes_one_scene_in_the_order_the_steps_were_done() {
    let (alice, bob, log) = chat();
    let (home, socket) =
        served_from(Arc::new(Phones(vec![("fake:1", alice), ("fake:2", bob)]))).await;
    for args in [
        ["--device", "fake:1", "snapshot", "--json"],
        ["--device", "fake:2", "snapshot", "--json"],
        ["--device", "fake:1", "tap", "Send"],
        ["--device", "fake:2", "wait", "see you at 6"],
        ["--device", "fake:2", "tap", "see you at 6"],
        ["--device", "fake:1", "tap", "Chat"],
    ] {
        let (ok, shown) = run(&home, &socket, &args).await;
        assert!(ok, "{args:?}: {shown}");
    }
    let file = home.path().join("chat.steps");
    let file = file.to_str().unwrap();
    let (ok, shown) = run(&home, &socket, &["save", file, "--as", "alice=fake:1"]).await;
    assert!(!ok && shown.contains("two or more devices"), "{shown}");
    let (ok, shown) = run(
        &home,
        &socket,
        &[
            "save",
            "paths/com.example/chat.steps",
            "--as",
            "alice=fake:1",
            "--as",
            "bob=fake:2",
        ],
    )
    .await;
    assert!(!ok && shown.contains("not a path"), "{shown}");

    let (ok, shown) = run(
        &home,
        &socket,
        &["save", file, "--as", "alice=fake:1", "--as", "bob=fake:2"],
    )
    .await;
    assert!(ok, "{shown}");
    assert!(shown.contains("1. alice: tap \"Send\""), "{shown}");
    assert!(
        shown.contains(&format!(
            "replay the scene with `phonedriver replay {file} --as alice=fake:1 --as bob=fake:2`"
        )),
        "{shown}"
    );
    let text = std::fs::read_to_string(file).unwrap();
    let who: Vec<String> = text
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap()["as"].to_string())
        .collect();
    assert_eq!(
        who,
        ["\"alice\"", "\"bob\"", "\"bob\"", "\"alice\""],
        "{text}"
    );
    assert!(!text.contains("order"), "{text}");

    log.lock().unwrap().clear();
    let (ok, shown) = run(
        &home,
        &socket,
        &["replay", file, "--as", "alice=fake:1", "--as", "bob=fake:2"],
    )
    .await;
    assert!(ok, "{shown}");
    assert_eq!(
        *log.lock().unwrap(),
        ["alice Send", "bob see you at 6", "alice Chat"],
        "{shown}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_scenes_devices_come_from_as_and_not_from_phonedriver_device() {
    let (alice, bob, log) = chat();
    let (home, socket) =
        served_from(Arc::new(Phones(vec![("fake:1", alice), ("fake:2", bob)]))).await;
    let file = write(home.path(), "chat.steps", &the_chat());
    let (ok, shown) = run_env(
        &home,
        &socket,
        &[("PHONEDRIVER_DEVICE", "fake:2")],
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
}
