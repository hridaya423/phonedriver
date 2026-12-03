use std::sync::Arc;
use std::time::Duration;

use phonedriver::daemon::{Config, Daemon};
use phonedriver_core::device::{Capabilities, LogReply};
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
