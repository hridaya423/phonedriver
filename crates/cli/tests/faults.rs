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
