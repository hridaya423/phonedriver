//! `wait` reads the tree when the screen changes: at once for what it looks for, once for each burst otherwise, and
//! once more for a tree that lands after the frame that announced it — one read, never one a pause.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use phonedriver::daemon::rpc::RpcError;
use phonedriver::daemon::{Config, Daemon, DeviceSource, Listed};
use phonedriver_core::device::{Device, DeviceCore, DeviceEvent, FrameRef};
use phonedriver_core::error::Error;
use phonedriver_core::geometry::{Rect, Scale};
use phonedriver_core::raw::RawTree;
use phonedriver_core::testing::FakeDevice;
use serde_json::{Value, json};
use tokio::time::Instant;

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

struct One {
    fake: Arc<FakeDevice>,
    listed: Listed,
}

#[async_trait]
impl DeviceSource for One {
    async fn list(&self) -> Result<Vec<Listed>, Error> {
        Ok(vec![self.listed.clone()])
    }

    async fn connect(&self, _id: &str) -> Result<Arc<dyn Device>, Error> {
        Ok(self.fake.clone() as Arc<dyn Device>)
    }
}

fn daemon(fake: FakeDevice) -> (Arc<Daemon>, Arc<FakeDevice>, tempfile::TempDir) {
    let home = tempfile::tempdir().unwrap();
    let listed = Listed {
        id: "fake:1".into(),
        model: "Fake".into(),
        os: Some("FakeOS 1".into()),
        tier: "fake".into(),
        capabilities: fake.info().capabilities,
    };
    let fake = Arc::new(fake);
    let source = Arc::new(One {
        fake: fake.clone(),
        listed,
    });
    let d = Daemon::new(
        source,
        Config {
            home: home.path().to_path_buf(),
        },
    );
    (d, fake, home)
}

/// At each time the device sends a frame, and, where the screen changed, sets the tree that frame shows: a tree set
/// before its frame is what a read after that frame finds.
fn screen(
    fake: Arc<FakeDevice>,
    script: Vec<(u64, Option<RawTree>)>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut last = 0;
        for (i, (ms, changed)) in script.into_iter().enumerate() {
            tokio::time::sleep(Duration::from_millis(ms - last)).await;
            last = ms;
            if let Some(tree) = changed {
                fake.set_tree(tree);
            }
            fake.push_frame(big_frame(i as u64 + 1));
        }
    })
}

/// Runs a `wait` and gives how long it took, with the tree reads the reply says it made.
async fn timed(d: &Daemon, params: Value) -> (Duration, Result<Value, RpcError>) {
    let began = Instant::now();
    let r = d.call("default", "wait", params).await;
    (began.elapsed(), r)
}

fn reads(r: &Value) -> u32 {
    let summary = r["summary"].as_str().unwrap_or_default();
    summary
        .split("after ")
        .nth(1)
        .and_then(|said| said.split(' ').next())
        .and_then(|n| n.parse().ok())
        .unwrap_or_else(|| panic!("no tree reads in {summary:?}"))
}

#[tokio::test(start_paused = true)]
async fn a_target_that_appears_is_read_when_the_change_arrives_and_not_a_pause_later() {
    let (d, fake, _home) = daemon(FakeDevice::new(vec![tree(&["One"])]));
    let driver = screen(fake.clone(), vec![(200, Some(tree(&["One", "Two"])))]);
    let (took, r) = timed(
        &d,
        json!({"condition": {"appears": {"text": "Two"}}, "timeout_ms": 2000}),
    )
    .await;
    driver.await.unwrap();
    let r = r.unwrap();
    assert_eq!(reads(&r), 2, "{r}");
    assert_eq!(
        took,
        Duration::from_millis(200),
        "the change is read as it arrives: {r}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_wait_that_times_out_keeps_its_deadline_while_frames_keep_coming() {
    let (d, fake, _home) = daemon(FakeDevice::new(vec![tree(&["One"])]));
    let script: Vec<(u64, Option<RawTree>)> = (1..=60).map(|i| (i * 10, None)).collect();
    let driver = screen(fake.clone(), script);
    let (took, r) = timed(
        &d,
        json!({"condition": {"appears": {"text": "Two"}}, "timeout_ms": 300}),
    )
    .await;
    driver.await.unwrap();
    let e = r.expect_err("Two never appeared");
    assert_eq!(e.code, -32013, "{e:?}");
    assert!(
        e.message.contains("timed out after 300 ms"),
        "{:?}",
        e.message
    );
    assert_eq!(took, Duration::from_millis(300), "the deadline held");
}

#[tokio::test(start_paused = true)]
async fn a_change_the_channel_dropped_keeps_the_whole_pause_and_is_still_read() {
    let (d, fake, _home) = daemon(FakeDevice::new(vec![tree(&["One"])]));
    let flipper = fake.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(40)).await;
        flipper.set_tree(tree(&["One", "Two"]));
        for _ in 0..70 {
            flipper.emit(DeviceEvent::WindowChanged { package: None });
        }
    });
    let (took, r) = timed(
        &d,
        json!({"condition": {"appears": {"text": "Two"}}, "timeout_ms": 5000}),
    )
    .await;
    let r = r.unwrap();
    assert_eq!(reads(&r), 2, "{r}");
    assert_eq!(
        took,
        Duration::from_millis(140),
        "the 70 events a channel of 64 dropped keep the whole pause, not the rest of it: {r}"
    );
}
