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

/// A lone frame at `at`, whose tree the device only sets `lag` later and with no frame after it: what a device does
/// when its encoder runs ahead of the tree it announced, and what no read at the frame itself can find.
fn screen_that_lags(
    fake: Arc<FakeDevice>,
    at: u64,
    lag: u64,
    tree: RawTree,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(at)).await;
        fake.push_frame(big_frame(1));
        tokio::time::sleep(Duration::from_millis(lag)).await;
        fake.set_tree(tree);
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
async fn a_target_that_is_gone_still_waits_out_the_pause_its_burst_is_given() {
    let (d, fake, _home) = daemon(FakeDevice::new(vec![tree(&["One", "Two"])]));
    let driver = screen(fake.clone(), vec![(200, Some(tree(&["One"])))]);
    let (took, r) = timed(
        &d,
        json!({"condition": {"gone": {"text": "Two"}}, "timeout_ms": 2000}),
    )
    .await;
    driver.await.unwrap();
    let r = r.unwrap();
    assert_eq!(reads(&r), 2, "{r}");
    assert_eq!(
        took,
        Duration::from_millis(300),
        "a wait for something to go is read after the pause, as before: {r}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_burst_is_read_once_a_pause_and_the_change_after_it_is_not_missed() {
    let (d, fake, _home) = daemon(FakeDevice::new(vec![tree(&["One"])]));
    let mut script: Vec<(u64, Option<RawTree>)> = (1..=20).map(|i| (i * 10, None)).collect();
    script.push((250, Some(tree(&["One", "Two"]))));
    let driver = screen(fake.clone(), script);
    let (took, r) = timed(
        &d,
        json!({"condition": {"appears": {"text": "Two"}}, "timeout_ms": 2000}),
    )
    .await;
    driver.await.unwrap();
    let r = r.unwrap();
    let said = reads(&r);
    assert!(
        said <= 6,
        "twenty frames over 200 ms cost one read a pause, not one each: {said} reads, {r}"
    );
    assert!(
        took >= Duration::from_millis(250),
        "nothing was on screen before the change at 250 ms: {took:?}, {r}"
    );
    assert!(
        took <= Duration::from_millis(350),
        "the change was read within one pause of arriving: {took:?}, {r}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_change_after_a_burst_is_read_at_once() {
    let (d, fake, _home) = daemon(FakeDevice::new(vec![tree(&["One"])]));
    let mut script: Vec<(u64, Option<RawTree>)> = vec![(20, None), (40, None), (60, None)];
    script.push((500, Some(tree(&["One", "Two"]))));
    let driver = screen(fake.clone(), script);
    let (took, r) = timed(
        &d,
        json!({"condition": {"appears": {"text": "Two"}}, "timeout_ms": 2000}),
    )
    .await;
    driver.await.unwrap();
    let r = r.unwrap();
    assert_eq!(
        reads(&r),
        5,
        "three frames and one change cost four reads and the change's: {r}"
    );
    assert_eq!(
        took,
        Duration::from_millis(500),
        "the change after the burst is read as it arrives: {r}"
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

#[tokio::test(start_paused = true)]
async fn a_lone_frame_whose_tree_lands_after_it_is_still_read_at_the_pause() {
    let (d, fake, _home) = daemon(FakeDevice::new(vec![tree(&["One"])]));
    let driver = screen_that_lags(fake.clone(), 200, 40, tree(&["One", "Two"]));
    let (took, r) = timed(
        &d,
        json!({"condition": {"appears": {"text": "Two"}}, "timeout_ms": 2000}),
    )
    .await;
    driver.await.unwrap();
    let r =
        r.expect("a tree 40 ms behind its frame is read at the pause, not left to the deadline");
    assert_eq!(
        reads(&r),
        3,
        "the read at 200 ms finds the old tree, and the wait reads once more at the pause: {r}"
    );
    assert_eq!(
        took,
        Duration::from_millis(300),
        "the read owed after a leading edge is at the pause the change was given: {r}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_lone_frame_does_not_make_the_wait_read_after_read_to_its_deadline() {
    let (d, fake, _home) = daemon(FakeDevice::new(vec![tree(&["One"])]));
    let driver = screen_that_lags(fake.clone(), 200, 40, tree(&["One"]));
    let before = fake.tree_reads();
    let (took, r) = timed(
        &d,
        json!({"condition": {"appears": {"text": "Two"}}, "timeout_ms": 1000}),
    )
    .await;
    driver.await.unwrap();
    let made = fake.tree_reads() - before;
    assert!(
        r.is_err(),
        "Two never appeared: a tree that does not change cannot be read into appearing"
    );
    assert!(
        made <= 5,
        "one frame cost {made} tree reads over a second: the read owed is one, not one a pause"
    );
    assert_eq!(took, Duration::from_millis(1000), "the deadline held");
}

#[tokio::test(start_paused = true)]
async fn the_read_owed_after_a_leading_edge_does_not_outlive_the_deadline() {
    let (d, fake, _home) = daemon(FakeDevice::new(vec![tree(&["One"])]));
    let driver = screen_that_lags(fake.clone(), 200, 85, tree(&["One", "Two"]));
    let (took, r) = timed(
        &d,
        json!({"condition": {"appears": {"text": "Two"}}, "timeout_ms": 250}),
    )
    .await;
    driver.await.unwrap();
    let e = r.expect_err("the read owed at 300 ms is past a deadline of 250 ms that came first");
    assert_eq!(e.code, -32013, "{e:?}");
    assert!(
        e.message.contains("timed out after 250 ms"),
        "{:?}",
        e.message
    );
    assert_eq!(took, Duration::from_millis(250), "the deadline held");
}
