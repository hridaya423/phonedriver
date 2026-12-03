use std::sync::Arc;
use std::time::Duration;

use phonedriver::daemon::{Config, Daemon};
use phonedriver_core::device::{AppId, Capabilities, LogReply};
use phonedriver_core::fault::Kind;
use phonedriver_core::geometry::Scale;
use phonedriver_core::raw::RawTree;
use phonedriver_core::testing::{Call, FakeDevice};
use serde_json::{Value, json};
use tokio::time::Instant;

use crate::fakes::OneDevice;

const BOOM: &str = "java.lang.IllegalStateException: boom at com.example.Main.onClick(Main.kt:12)";
const WAITING: &str = "Input dispatching timed out";

fn screen(package: &str, labels: &[&str]) -> RawTree {
    let mut nodes = vec![
        r#"{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}"#
            .to_string(),
    ];
    for (i, label) in labels.iter().enumerate() {
        let top = 100 + 100 * i;
        nodes.push(format!(
            r#"{{"p":0,"w":1,"cls":"android.widget.Button","text":"{label}","b":[0,{top},360,{}],"f":"vVe","a":["tap"]}}"#,
            top + 60
        ));
    }
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"{package}","bounds":[0,0,360,800]}}],"nodes":[{}]}}"#,
        nodes.join(",")
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

fn setup(first: RawTree) -> (Arc<Daemon>, Arc<FakeDevice>, tempfile::TempDir) {
    let fake = Arc::new(
        FakeDevice::new(vec![first])
            .lacking(Capabilities::FRAMES)
            .telling_faults(),
    );
    fake.answer_logs(LogReply {
        text: String::new(),
        crash: Some("a crash only the log names".into()),
        pid: None,
    });
    let home = tempfile::tempdir().unwrap();
    let d = Daemon::new(
        Arc::new(OneDevice(fake.clone())),
        Config {
            home: home.path().to_path_buf(),
        },
    );
    (d, fake, home)
}

/// What the app does when it is tapped: the screens that follow, and the fault the device pushes as they appear.
fn on_tap(
    fake: &Arc<FakeDevice>,
    then: Vec<RawTree>,
    fault: Option<(&'static str, Kind, &'static str)>,
) {
    let weak = Arc::downgrade(fake);
    fake.on_gesture(move |_| {
        if let (Some(fake), Some((app, kind, what))) = (weak.upgrade(), fault) {
            fake.fault(app, kind, what);
        }
        Some(then.clone())
    });
}

async fn call(d: &Daemon, method: &str, params: Value) -> Value {
    d.call("default", method, params)
        .await
        .unwrap_or_else(|e| panic!("{method} failed: {e:?}"))
}

async fn tap(d: &Daemon, text: &str) -> Value {
    call(
        d,
        "act",
        json!({"action": {"kind": "tap", "target": {"text": text}}}),
    )
    .await
}

fn log_reads(fake: &FakeDevice) -> usize {
    fake.calls()
        .iter()
        .filter(|c| matches!(c, Call::Logs(..)))
        .count()
}

#[tokio::test(start_paused = true)]
async fn a_pushed_crash_is_named_in_the_taps_own_reply_and_the_log_is_not_read() {
    let (d, fake, _home) = setup(screen("com.example", &["Send"]));
    call(&d, "snapshot", json!({})).await;
    on_tap(
        &fake,
        vec![screen("com.launcher", &["Apps"])],
        Some(("com.example", Kind::Crashed, BOOM)),
    );
    let r = tap(&d, "Send").await;
    assert_eq!(
        r["crashed"],
        json!({"app": "com.example", "what": BOOM}),
        "{r}"
    );
    assert_eq!(log_reads(&fake), 0, "{:?}", fake.calls());
}

#[tokio::test(start_paused = true)]
async fn a_new_screen_under_the_push_reads_no_log_when_nothing_was_pushed() {
    let (d, fake, _home) = setup(screen("com.example", &["Next"]));
    call(&d, "snapshot", json!({})).await;
    tokio::time::sleep(Duration::from_secs(5)).await;
    on_tap(&fake, vec![screen("com.example", &["Page two"])], None);
    let r = tap(&d, "Next").await;
    assert!(r.get("crashed").is_none(), "{r}");
    assert_eq!(log_reads(&fake), 0, "{:?}", fake.calls());
}

/// Another tool can take the controller without the agent hearing of it. Android resumes an activity as one app gives
/// way to another, and tells the controller it holds, so silence across such a change proves nothing.
#[tokio::test(start_paused = true)]
async fn another_apps_screen_with_no_word_from_the_controller_reads_the_log() {
    let (d, fake, _home) = setup(screen("com.example", &["Send"]));
    call(&d, "snapshot", json!({})).await;
    tokio::time::sleep(Duration::from_secs(5)).await;
    on_tap(&fake, vec![screen("com.launcher", &["Apps"])], None);
    let r = tap(&d, "Send").await;
    assert_eq!(r["crashed"]["what"], "a crash only the log names", "{r}");
    assert_eq!(log_reads(&fake), 1, "{:?}", fake.calls());
}

#[tokio::test(start_paused = true)]
async fn another_apps_screen_the_controller_spoke_during_reads_no_log() {
    let (d, fake, _home) = setup(screen("com.example", &["Send"]));
    call(&d, "snapshot", json!({})).await;
    tokio::time::sleep(Duration::from_secs(5)).await;
    let weak = Arc::downgrade(&fake);
    fake.on_gesture(move |_| {
        if let Some(fake) = weak.upgrade() {
            fake.watch_faults(true);
        }
        Some(vec![screen("com.launcher", &["Apps"])])
    });
    let r = tap(&d, "Send").await;
    assert!(r.get("crashed").is_none(), "{r}");
    assert_eq!(log_reads(&fake), 0, "{:?}", fake.calls());
}

#[tokio::test(start_paused = true)]
async fn a_pushed_crash_is_named_though_the_reply_only_diffs() {
    let (d, fake, _home) = setup(screen("com.example", &["Send", "One", "Two", "Three"]));
    call(&d, "snapshot", json!({})).await;
    on_tap(
        &fake,
        vec![screen("com.example", &["Send", "One", "Two", "Sent"])],
        Some(("com.example", Kind::Crashed, BOOM)),
    );
    let r = tap(&d, "Send").await;
    assert_eq!(r["observation"]["kind"], "diff", "{r}");
    assert_eq!(r["crashed"]["what"], BOOM, "{r}");
}

#[tokio::test(start_paused = true)]
async fn while_nothing_is_pushed_the_log_is_read_as_before() {
    let (d, fake, _home) = setup(screen("com.example", &["Send"]));
    fake.watch_faults(false);
    call(&d, "snapshot", json!({})).await;
    on_tap(&fake, vec![screen("com.launcher", &["Apps"])], None);
    let r = tap(&d, "Send").await;
    assert_eq!(r["crashed"]["what"], "a crash only the log names", "{r}");
    assert_eq!(log_reads(&fake), 1);
}

#[tokio::test(start_paused = true)]
async fn a_watch_that_began_during_the_action_does_not_stand_for_its_log() {
    let (d, fake, _home) = setup(screen("com.example", &["Send"]));
    fake.watch_faults(false);
    call(&d, "snapshot", json!({})).await;
    let weak = Arc::downgrade(&fake);
    fake.on_gesture(move |_| {
        if let Some(fake) = weak.upgrade() {
            fake.watch_faults(true);
        }
        Some(vec![screen("com.launcher", &["Apps"])])
    });
    let r = tap(&d, "Send").await;
    assert_eq!(r["crashed"]["what"], "a crash only the log names", "{r}");
}

#[tokio::test(start_paused = true)]
async fn what_was_pushed_between_calls_is_said_once_by_the_next_action() {
    let (d, fake, _home) = setup(screen("com.example", &["Send"]));
    call(&d, "snapshot", json!({})).await;
    tap(&d, "Send").await;
    tokio::time::sleep(Duration::from_secs(5)).await;
    fake.fault("com.example", Kind::NotResponding, WAITING);
    tokio::time::sleep(Duration::from_secs(5)).await;
    let r = tap(&d, "Send").await;
    assert_eq!(
        r["crashed"],
        json!({"app": "com.example", "what": WAITING, "not_responding": true, "earlier": true}),
        "{r}"
    );
    let r = tap(&d, "Send").await;
    assert!(r.get("crashed").is_none(), "{r}");
}

#[tokio::test(start_paused = true)]
async fn another_apps_fault_is_not_named() {
    let (d, fake, _home) = setup(screen("com.example", &["Send"]));
    call(&d, "snapshot", json!({})).await;
    tokio::time::sleep(Duration::from_secs(5)).await;
    on_tap(
        &fake,
        vec![screen("com.example", &["Sent"])],
        Some(("com.other", Kind::Crashed, BOOM)),
    );
    let r = tap(&d, "Send").await;
    assert!(r.get("crashed").is_none(), "{r}");
}

/// The device says the app stopped answering `after` the call begins, while every read of the screen hangs, as reads
/// of an app whose main thread is blocked do.
fn stops_answering(fake: &Arc<FakeDevice>, after: Duration) -> tokio::task::JoinHandle<()> {
    let fake = fake.clone();
    tokio::spawn(async move {
        tokio::time::sleep(after).await;
        fake.fault("com.example", Kind::NotResponding, WAITING);
    })
}

#[tokio::test(start_paused = true)]
async fn an_app_declared_unanswering_ends_the_wait_for_the_taps_reply() {
    let (d, fake, _home) = setup(screen("com.example", &["Export now"]));
    call(&d, "snapshot", json!({})).await;
    let weak = Arc::downgrade(&fake);
    fake.on_gesture(move |_| {
        if let Some(fake) = weak.upgrade() {
            fake.stall_trees(Duration::from_secs(25));
        }
        None
    });
    let began = Instant::now();
    let declared = stops_answering(&fake, Duration::from_secs(3));
    let r = tap(&d, "Export now").await;
    declared.await.unwrap();
    let took = began.elapsed();
    assert!(took < Duration::from_millis(3100), "{took:?} {r}");
    assert_eq!(
        r["crashed"],
        json!({"app": "com.example", "what": WAITING, "not_responding": true}),
        "{r}"
    );
    assert!(r["summary"].as_str().unwrap().starts_with("tapped"), "{r}");
}

#[tokio::test(start_paused = true)]
async fn an_app_declared_unanswering_ends_a_wait() {
    let (d, fake, _home) = setup(screen("com.example", &["Export now"]));
    call(&d, "snapshot", json!({})).await;
    let began = Instant::now();
    let declared = stops_answering(&fake, Duration::from_secs(2));
    let e = d
        .call(
            "default",
            "wait",
            json!({"condition": {"appears": {"text": "Done"}}, "timeout_ms": 20000}),
        )
        .await
        .expect_err("the wait cannot be met");
    declared.await.unwrap();
    assert!(
        began.elapsed() < Duration::from_millis(2100),
        "{:?}",
        began.elapsed()
    );
    assert_eq!(
        e.message,
        format!("com.example stopped answering while this waited: {WAITING}")
    );
    assert!(
        e.data["hint"]
            .as_str()
            .unwrap()
            .contains("isn't responding"),
        "{e:?}"
    );
    let r = tap(&d, "Export now").await;
    assert!(r.get("crashed").is_none(), "the wait said it: {r}");
}

#[tokio::test(start_paused = true)]
async fn a_batch_sends_nothing_after_the_step_whose_app_stopped_answering() {
    let (d, fake, _home) = setup(screen("com.example", &["Export now", "Cancel"]));
    call(&d, "snapshot", json!({})).await;
    let weak = Arc::downgrade(&fake);
    fake.on_gesture(move |_| {
        if let Some(fake) = weak.upgrade() {
            fake.stall_trees(Duration::from_secs(8));
        }
        None
    });
    let declared = stops_answering(&fake, Duration::from_secs(3));
    let began = Instant::now();
    let r = call(
        &d,
        "batch",
        json!({"steps": [
            {"kind": "tap", "target": {"text": "Export now"}},
            {"kind": "tap", "target": {"text": "Cancel"}},
        ]}),
    )
    .await;
    declared.await.unwrap();
    let took = began.elapsed();
    assert!(took < Duration::from_millis(3100), "{took:?} {r}");
    assert_eq!(
        r["steps"][0]["crashed"],
        json!({"app": "com.example", "what": WAITING, "not_responding": true}),
        "{r}"
    );
    assert_eq!(r["ok"], false, "{r}");
    assert_eq!(r["failed"]["step"], 2, "{r}");
    assert!(
        r["failed"]["error"]["message"]
            .as_str()
            .unwrap()
            .contains("not run, because com.example stopped answering during step 1"),
        "{r}"
    );
    assert!(
        r["steps"][0]["summary"]
            .as_str()
            .unwrap()
            .ends_with(&format!("not responding: {WAITING}")),
        "{r}"
    );
    let taps = fake
        .calls()
        .iter()
        .filter(|c| matches!(c, Call::Gesture(_)))
        .count();
    assert_eq!(taps, 1);
}

fn blocks_at_the_tap(fake: &Arc<FakeDevice>) {
    let weak = Arc::downgrade(fake);
    fake.on_gesture(move |_| {
        if let Some(fake) = weak.upgrade() {
            fake.stall_trees(Duration::from_secs(25));
        }
        None
    });
}

#[tokio::test(start_paused = true)]
async fn a_set_whose_app_stopped_answering_reads_it_no_further() {
    let (d, fake, _home) = setup(screen("com.example", &["Export now", "Cancel"]));
    call(&d, "snapshot", json!({})).await;
    blocks_at_the_tap(&fake);
    let declared = stops_answering(&fake, Duration::from_secs(3));
    let began = Instant::now();
    let e = d
        .call(
            "default",
            "act",
            json!({"action": {"kind": "set", "fields": [
                {"field": {"text": "Export now"}, "value": "on"},
                {"field": {"text": "Cancel"}, "value": "on"},
            ]}}),
        )
        .await
        .expect_err("the set stops");
    declared.await.unwrap();
    let took = began.elapsed();
    assert!(took < Duration::from_millis(3100), "{took:?} {e:?}");
    assert!(e.message.contains("stopped answering"), "{e:?}");
    assert_eq!(e.data["fault"]["not_responding"], true, "{e:?}");
}

#[tokio::test(start_paused = true)]
async fn a_wait_in_a_batch_whose_app_stopped_answering_ends_the_batch_without_a_read() {
    let (d, fake, _home) = setup(screen("com.example", &["Export now"]));
    call(&d, "snapshot", json!({})).await;
    fake.stall_trees(Duration::from_secs(25));
    let declared = stops_answering(&fake, Duration::from_secs(2));
    let began = Instant::now();
    let r = call(
        &d,
        "batch",
        json!({"steps": [{"kind": "wait", "condition": {"appears": {"text": "Done"}}, "timeout_ms": 20000}]}),
    )
    .await;
    declared.await.unwrap();
    let took = began.elapsed();
    assert!(took < Duration::from_millis(2100), "{took:?} {r}");
    let message = r["failed"]["error"]["message"].as_str().unwrap();
    assert!(
        message.contains("stopped answering while this waited"),
        "{r}"
    );
}

async fn launch(d: &Daemon, app: &str) -> Value {
    call(d, "act", json!({"action": {"kind": "launch", "app": app}})).await
}

fn earlier_crash(app: &str) -> Value {
    json!({"app": app, "what": BOOM, "earlier": true})
}

/// The app crashes while no call is running, and the launcher is what is left.
async fn crashes_between_calls(fake: &FakeDevice) {
    tokio::time::sleep(Duration::from_secs(5)).await;
    fake.fault("com.example", Kind::Crashed, BOOM);
    fake.set_trees(vec![screen("com.launcher", &["Apps"])]);
    tokio::time::sleep(Duration::from_secs(2)).await;
}

#[tokio::test(start_paused = true)]
async fn a_crash_no_reply_has_said_is_said_by_the_launch_that_follows_it() {
    let (d, fake, _home) = setup(screen("com.example", &["Send"]));
    fake.install(&[("com.example", "Example")]);
    call(&d, "snapshot", json!({})).await;
    crashes_between_calls(&fake).await;
    let r = launch(&d, "Example").await;
    assert_eq!(r["crashed"], earlier_crash("com.example"), "{r}");
    let r = call(
        &d,
        "act",
        json!({"action": {"kind": "press", "key": "home"}}),
    )
    .await;
    assert!(r.get("crashed").is_none(), "{r}");
}

#[tokio::test(start_paused = true)]
async fn a_snapshot_does_not_use_up_a_crash() {
    let (d, fake, _home) = setup(screen("com.example", &["Send"]));
    fake.install(&[("com.example", "Example")]);
    call(&d, "snapshot", json!({})).await;
    crashes_between_calls(&fake).await;
    call(&d, "snapshot", json!({})).await;
    let r = launch(&d, "Example").await;
    assert_eq!(r["crashed"], earlier_crash("com.example"), "{r}");
}

#[tokio::test(start_paused = true)]
async fn a_tap_that_fails_after_a_crash_names_it_and_it_is_not_said_again() {
    let (d, fake, _home) = setup(screen("com.example", &["Send"]));
    call(&d, "snapshot", json!({})).await;
    crashes_between_calls(&fake).await;
    let e = d
        .call(
            "default",
            "act",
            json!({"action": {"kind": "tap", "target": {"text": "Send"}}}),
        )
        .await
        .expect_err("the button went with the app");
    assert_eq!(e.data["fault"], earlier_crash("com.example"), "{e:?}");
    let r = call(
        &d,
        "act",
        json!({"action": {"kind": "press", "key": "home"}}),
    )
    .await;
    assert!(r.get("crashed").is_none(), "{r}");
}

#[tokio::test(start_paused = true)]
async fn another_apps_crash_waits_for_an_action_on_that_app() {
    let (d, fake, _home) = setup(screen("com.example", &["Send"]));
    call(&d, "snapshot", json!({})).await;
    tokio::time::sleep(Duration::from_secs(5)).await;
    fake.fault("com.other", Kind::Crashed, BOOM);
    let r = tap(&d, "Send").await;
    assert!(r.get("crashed").is_none(), "{r}");
    fake.set_trees(vec![screen("com.other", &["Go"])]);
    call(&d, "snapshot", json!({})).await;
    let r = tap(&d, "Go").await;
    assert_eq!(r["crashed"], earlier_crash("com.other"), "{r}");
    let r = tap(&d, "Go").await;
    assert!(r.get("crashed").is_none(), "{r}");
}

#[tokio::test(start_paused = true)]
async fn the_action_that_brings_a_crashed_app_forward_says_it() {
    let (d, fake, _home) = setup(screen("com.example", &["Open"]));
    call(&d, "snapshot", json!({})).await;
    tokio::time::sleep(Duration::from_secs(5)).await;
    fake.fault("com.other", Kind::Crashed, BOOM);
    tokio::time::sleep(Duration::from_secs(2)).await;
    let weak = Arc::downgrade(&fake);
    fake.on_gesture(move |_| {
        if let Some(fake) = weak.upgrade() {
            fake.watch_faults(true);
        }
        Some(vec![screen("com.other", &["Go"])])
    });
    let r = tap(&d, "Open").await;
    assert_eq!(r["crashed"], earlier_crash("com.other"), "{r}");
}

#[tokio::test(start_paused = true)]
async fn a_wait_that_says_an_app_stopped_answering_leaves_its_crash_to_be_said() {
    let (d, fake, _home) = setup(screen("com.example", &["Send"]));
    call(&d, "snapshot", json!({})).await;
    tokio::time::sleep(Duration::from_secs(5)).await;
    fake.fault("com.example", Kind::Crashed, BOOM);
    let declared = stops_answering(&fake, Duration::from_secs(2));
    d.call(
        "default",
        "wait",
        json!({"condition": {"appears": {"text": "Done"}}, "timeout_ms": 20000}),
    )
    .await
    .expect_err("the wait cannot be met");
    declared.await.unwrap();
    let r = tap(&d, "Send").await;
    assert_eq!(r["crashed"], earlier_crash("com.example"), "{r}");
}

fn crashes_at_the_first_gesture(fake: &Arc<FakeDevice>) {
    let weak = Arc::downgrade(fake);
    let gestures = std::sync::atomic::AtomicUsize::new(0);
    fake.on_gesture(move |_| {
        if gestures.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0
            && let Some(fake) = weak.upgrade()
        {
            fake.fault("com.example", Kind::Crashed, BOOM);
        }
        Some(vec![screen("com.launcher", &["Apps"])])
    });
}

async fn send_then_back(d: &Daemon) -> Value {
    call(
        d,
        "batch",
        json!({"steps": [
            {"kind": "tap", "target": {"text": "Send"}},
            {"kind": "press", "key": "back"},
        ]}),
    )
    .await
}

#[tokio::test(start_paused = true)]
async fn a_crash_during_a_batch_is_named_by_its_step_and_said_once() {
    let (d, fake, _home) = setup(screen("com.example", &["Send"]));
    call(&d, "snapshot", json!({})).await;
    crashes_at_the_first_gesture(&fake);
    let r = send_then_back(&d).await;
    assert_eq!(
        r["steps"][0]["crashed"],
        json!({"app": "com.example", "what": BOOM}),
        "{r}"
    );
    assert!(r["steps"][1].get("crashed").is_none(), "{r}");
    fake.set_trees(vec![screen("com.example", &["Send"])]);
    call(&d, "snapshot", json!({})).await;
    let r = call(
        &d,
        "act",
        json!({"action": {"kind": "press", "key": "home"}}),
    )
    .await;
    assert!(r.get("crashed").is_none(), "{r}");
}

#[tokio::test(start_paused = true)]
async fn a_batch_names_a_crash_the_log_gave_where_nothing_is_pushed() {
    let (d, fake, _home) = setup(screen("com.example", &["Send"]));
    fake.watch_faults(false);
    call(&d, "snapshot", json!({})).await;
    on_tap(&fake, vec![screen("com.launcher", &["Apps"])], None);
    let r = send_then_back(&d).await;
    assert_eq!(
        r["steps"][0]["crashed"]["what"], "a crash only the log names",
        "{r}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_crash_heard_after_its_step_replied_is_named_under_that_step() {
    let (d, fake, _home) = setup(screen("com.example", &["Send"]));
    call(&d, "snapshot", json!({})).await;
    tokio::time::sleep(Duration::from_secs(5)).await;
    let weak = Arc::downgrade(&fake);
    fake.on_gesture(move |_| {
        if let Some(fake) = weak.upgrade() {
            fake.watch_faults(true);
        }
        let weak = weak.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(3)).await;
            if let Some(fake) = weak.upgrade() {
                fake.fault("com.example", Kind::Crashed, BOOM);
            }
        });
        Some(vec![screen("com.launcher", &["Apps"])])
    });
    let r = call(
        &d,
        "batch",
        json!({"steps": [
            {"kind": "tap", "target": {"text": "Send"}},
            {"kind": "wait", "condition": {"appears": {"text": "Never"}}, "timeout_ms": 5000},
        ]}),
    )
    .await;
    assert_eq!(r["steps"][0]["crashed"]["what"], BOOM, "{}", r["steps"]);
    assert!(
        r["failed"]["error"]["data"].get("fault").is_none(),
        "{}",
        r["failed"]
    );
}

#[tokio::test(start_paused = true)]
async fn a_failed_batch_step_names_a_crash_no_reply_has_said() {
    let (d, fake, _home) = setup(screen("com.example", &["Send"]));
    call(&d, "snapshot", json!({})).await;
    crashes_between_calls(&fake).await;
    let r = call(
        &d,
        "batch",
        json!({"steps": [{"kind": "tap", "target": {"text": "Send"}}]}),
    )
    .await;
    assert_eq!(
        r["failed"]["error"]["data"]["fault"],
        earlier_crash("com.example"),
        "{r}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_crash_named_in_a_failure_has_secrets_taken_out() {
    let (d, fake, _home) = setup(screen("com.example", &["Send"]));
    call(&d, "snapshot", json!({})).await;
    d.call(
        "default",
        "act",
        json!({"action": {"kind": "type", "text": "hunter2-token", "secret": true}}),
    )
    .await
    .ok();
    fake.fault(
        "com.example",
        Kind::Crashed,
        "boom: hunter2-token was refused",
    );
    fake.set_trees(vec![screen("com.launcher", &["Apps"])]);
    let e = d
        .call(
            "default",
            "act",
            json!({"action": {"kind": "tap", "target": {"text": "Nowhere"}}}),
        )
        .await
        .expect_err("no such button");
    assert!(e.data["fault"].is_object(), "{e:?}");
    assert!(!format!("{e:?}").contains("hunter2-token"), "{e:?}");
}

#[tokio::test(start_paused = true)]
async fn a_push_of_a_crash_the_steps_log_read_named_is_not_said_again() {
    let (d, fake, _home) = setup(screen("com.example", &["Send"]));
    call(&d, "snapshot", json!({})).await;
    let weak = Arc::downgrade(&fake);
    fake.on_gesture(move |_| {
        let weak = weak.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(3)).await;
            if let Some(fake) = weak.upgrade() {
                fake.fault("com.example", Kind::Crashed, BOOM);
            }
        });
        Some(vec![screen("com.launcher", &["Apps"])])
    });
    let r = call(
        &d,
        "batch",
        json!({"steps": [
            {"kind": "tap", "target": {"text": "Send"}},
            {"kind": "wait", "condition": {"appears": {"text": "Never"}}, "timeout_ms": 5000},
        ]}),
    )
    .await;
    assert_eq!(
        r["steps"][0]["crashed"]["what"], "a crash only the log names",
        "{r}"
    );
    fake.set_trees(vec![screen("com.example", &["Send"])]);
    call(&d, "snapshot", json!({})).await;
    let r = call(
        &d,
        "act",
        json!({"action": {"kind": "press", "key": "home"}}),
    )
    .await;
    assert!(r.get("crashed").is_none(), "{r}");
}

/// A read of the log answered from what was pushed names no process, so a link opened within the read's reach of a
/// crash a tap had named said that the app stopped during the `open` (D911).
#[tokio::test(start_paused = true)]
async fn a_pushed_crash_the_tap_named_is_not_claimed_by_the_link_opened_next() {
    let (d, fake, _home) = setup(screen("com.example", &["Send"]));
    fake.set_foreground(Some(AppId("com.launcher".into())));
    fake.set_url_handler(Some(AppId("com.example".into())));
    call(&d, "snapshot", json!({})).await;
    on_tap(
        &fake,
        vec![screen("com.launcher", &["Apps"])],
        Some(("com.example", Kind::Crashed, BOOM)),
    );
    let r = tap(&d, "Send").await;
    assert_eq!(r["crashed"]["what"], BOOM, "{r}");
    fake.answer_logs(LogReply {
        text: String::new(),
        crash: Some(BOOM.into()),
        pid: None,
    });
    let open = json!({"action": {"kind": "open", "url": "example://inbox"}});
    let r = call(&d, "act", open.clone()).await;
    assert!(r.get("crashed").is_none(), "{r}");

    fake.fault("com.example", Kind::Crashed, BOOM);
    let r = call(&d, "act", open).await;
    assert_eq!(r["crashed"]["what"], BOOM, "the same words, again: {r}");
}

/// The reply to a link whose app crashes as it starts waited the whole time that app is given to draw (D912).
#[tokio::test(start_paused = true)]
async fn a_link_whose_app_crashes_as_it_starts_is_not_waited_for_to_draw() {
    let (d, fake, _home) = setup(screen("com.launcher", &["Apps"]));
    fake.set_foreground(Some(AppId("com.launcher".into())));
    fake.set_url_handler(Some(AppId("com.example".into())));
    call(&d, "snapshot", json!({})).await;
    fake.on_open(|_| Some(BOOM.to_string()));
    let began = Instant::now();
    let open = json!({"action": {"kind": "open", "url": "example://abc"}});
    let r = call(&d, "act", open).await;
    assert_eq!(r["crashed"]["what"], BOOM, "{r}");
    assert!(
        !r["summary"].as_str().unwrap().contains("once it has"),
        "{r}"
    );
    assert!(
        began.elapsed() < Duration::from_secs(6),
        "{:?}",
        began.elapsed()
    );
}
