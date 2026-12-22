//! Settle timing on scripted frames and the testbed’s Settle and Busy tabs.

#![allow(dead_code)]

use crate::fakes;
use crate::rig;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use fakes::{OneDevice, tree};
use phonedriver::daemon::trace::TraceOptions;
use phonedriver::daemon::{Config, Daemon};
use phonedriver_core::device::{DeviceEvent, FrameRef};
use phonedriver_core::geometry::Rect;
use phonedriver_core::raw::RawTree;
use phonedriver_core::testing::{Call, FakeDevice};
use rig::*;
use serde_json::{Value, json};

/// The third row `fakes::tree` lays out under two others, and a banner well below it.
const THIRD_ROW: Rect = Rect {
    x: 0.0,
    y: 300.0,
    w: 360.0,
    h: 60.0,
};

const BANNER: Rect = Rect {
    x: 0.0,
    y: 600.0,
    w: 360.0,
    h: 150.0,
};

#[tokio::test]
#[ignore = "needs PHONEDRIVER_TEST_DEVICE"]
async fn a_screen_that_opens_700_ms_after_the_tap_is_in_the_reply_with_a_wider_first_change_window()
{
    let rig = Rig::new().await;
    rig.tab("settle").await;
    let r = rig.json(&["--expect-change", "1500", "tap", "Slow open"]);
    assert_eq!(r["changed"], true, "{r}");
    assert_eq!(r["observation"]["kind"], "full", "{r}");
    assert!(
        r["observation"]["text"]
            .as_str()
            .unwrap()
            .contains("Second screen"),
        "{r}"
    );
    assert_eq!(r["settled"], true, "{r}");
    rig.tab("settle").await;
}

#[tokio::test]
#[ignore = "needs PHONEDRIVER_TEST_DEVICE"]
async fn a_ticker_does_not_keep_the_busy_tab_from_settling() {
    let rig = Rig::new().await;
    rig.tab("busy").await;
    rig.ok(&["snapshot"]);
    tokio::time::sleep(Duration::from_millis(400)).await;
    let r = rig.json(&["snapshot"]);
    let text = r["text"].as_str().unwrap();
    assert!(text.contains("Spinning"), "{text}");
    assert_eq!(r["settled"], true, "{text}");
    assert!(r["settle_ms"].as_u64().unwrap() < 300, "{text}");
    assert_eq!(r["loading"], true, "{text}");
    assert!(text.lines().nth(1).unwrap().contains("loading"), "{text}");
}

fn setup(first: RawTree) -> (Arc<Daemon>, Arc<FakeDevice>, tempfile::TempDir) {
    let fake = Arc::new(FakeDevice::new(vec![first]));
    let home = tempfile::tempdir().unwrap();
    let d = Daemon::new(
        Arc::new(OneDevice(fake.clone())),
        Config {
            home: home.path().to_path_buf(),
        },
    );
    (d, fake, home)
}

thread_local! {
    static FRAMES: std::cell::Cell<u64> = const { std::cell::Cell::new(1) };
}

fn frame(over: Rect) -> FrameRef {
    let seq = FRAMES.with(|n| n.replace(n.get() + 1));
    FrameRef {
        seq,
        shown_by: None,
        device_us: None,
        changed_area_pt2: over.w * over.h,
        changed_box: Some(over),
    }
}

/// A frame over `place` every 50 ms, from `from` ms after the call until `until`.
fn moving(fake: &Arc<FakeDevice>, place: Rect, from: u64, until: u64) {
    let fake = fake.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(from)).await;
        let mut at = from;
        while at < until {
            fake.push_frame(frame(place));
            tokio::time::sleep(Duration::from_millis(50)).await;
            at += 50;
        }
    });
}

/// The next screen, and a frame that draws the row it adds, `after` ms from the call.
fn arrives(fake: &Arc<FakeDevice>, next: RawTree, place: Option<Rect>, after: u64) {
    let fake = fake.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(after)).await;
        fake.set_tree(next);
        if let Some(place) = place {
            fake.push_frame(frame(place));
        }
    });
}

/// A window change, `after` ms from the call: it says the screen changed and not where.
fn window_changes(fake: &Arc<FakeDevice>, after: u64) {
    let fake = fake.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(after)).await;
        fake.emit(DeviceEvent::WindowChanged { package: None });
    });
}

fn tap_then(next: Value) -> Value {
    json!({"action": {"kind": "tap", "target": {"point": {"x": 10.0, "y": 10.0}}}, "next": next})
}

fn third() -> Value {
    json!({"target": {"text": "Three"}, "on": {"app": "com.example", "over": false}})
}

/// A tap at a point, with no next step: the reply is the settle's own answer, and there is nothing on the screen
/// before the tap for D127 to look for.
fn tap_at(x: f32, y: f32) -> Value {
    json!({"action": {"kind": "tap", "target": {"point": {"x": x, "y": y}}}})
}

async fn act(d: &Daemon, params: Value) -> (Value, Duration) {
    let began = tokio::time::Instant::now();
    let r = d
        .call("default", "act", params)
        .await
        .unwrap_or_else(|e| panic!("act failed: {e:?}"));
    (r, began.elapsed())
}

async fn seen(d: &Daemon) {
    d.call("default", "snapshot", json!({})).await.unwrap();
}

/// The row is drawn at 100 ms and its own quiet is 250 ms, so the pair of reads that agree on it is 15 ms short of
/// that quiet at 325 ms. The step ends there, at 350 ms, instead of at the read that came back at 425 ms: a banner
/// moving below the row keeps the whole screen from ever going quiet, so nothing else was watching that quiet.
#[tokio::test(start_paused = true)]
async fn a_target_whose_own_quiet_has_come_ends_the_step_before_the_next_read() {
    let (d, fake, _home) = setup(tree(&["One", "Two"]));
    seen(&d).await;
    arrives(&fake, tree(&["One", "Two", "Three"]), Some(THIRD_ROW), 100);
    moving(&fake, BANNER, 25, 20_000);
    let before = fake.tree_reads();
    let (r, took) = act(&d, tap_then(third())).await;
    assert_eq!(r["settled"], true, "{r}");
    assert_eq!(r["changed"], true, "{r}");
    assert!(
        r["observation"]["text"]
            .as_str()
            .unwrap()
            .contains("\"Three\""),
        "{r}"
    );
    let settle = r["settle_ms"].as_u64().unwrap();
    assert!((330..=380).contains(&settle), "settled at {settle} ms: {r}");
    assert!(took < Duration::from_millis(400), "{took:?}: {r}");
    let reads = fake.tree_reads() - before;
    assert!(reads <= 5, "{reads} reads: {r}");
}

/// A window change at 340 ms, 10 ms before that quiet, says the screen changed and not where, so it counts as drawn
/// over the target of the two reads that agreed on it: the step does not end on them and waits for the screen's own
/// quiet instead, which the window change put at 590 ms.
#[tokio::test(start_paused = true)]
async fn a_window_change_before_the_targets_quiet_keeps_the_step_open() {
    let (d, fake, _home) = setup(tree(&["One", "Two"]));
    seen(&d).await;
    arrives(&fake, tree(&["One", "Two", "Three"]), Some(THIRD_ROW), 100);
    window_changes(&fake, 340);
    let (r, took) = act(&d, tap_then(third())).await;
    assert_eq!(r["settled"], true, "{r}");
    assert!(
        r["observation"]["text"]
            .as_str()
            .unwrap()
            .contains("\"Three\""),
        "{r}"
    );
    let settle = r["settle_ms"].as_u64().unwrap();
    assert!((560..=620).contains(&settle), "settled at {settle} ms: {r}");
    assert!(took < Duration::from_millis(700), "{took:?}: {r}");
}

#[tokio::test(start_paused = true)]
async fn a_read_in_flight_when_the_screen_goes_quiet_does_not_hold_the_reply() {
    let (d, fake, _home) = setup(tree(&["One", "Two"]));
    seen(&d).await;
    let later = Arc::downgrade(&fake);
    fake.on_gesture(move |_| {
        let later = later.upgrade().unwrap();
        later.stall_trees(Duration::from_secs(16));
        later.push_frame(frame(THIRD_ROW));
        Some(vec![tree(&["One", "Two", "Three"])])
    });
    let began = tokio::time::Instant::now();
    let error = d
        .call("default", "act", tap_at(10.0, 10.0))
        .await
        .unwrap_err();
    let took = began.elapsed();
    assert_eq!(error.code, -32033, "{error:?}");
    assert!(took < Duration::from_secs(6), "{took:?}");
    assert_eq!(
        fake.calls()
            .iter()
            .filter(|c| matches!(c, Call::Gesture(_)))
            .count(),
        1
    );
}

/// A settle of a screen nothing has said changed, traced: the reply's own `tree` phase is what a read of the screen
/// costs it, and every read here costs 100 ms.
fn traced(first: RawTree) -> (Arc<Daemon>, Arc<FakeDevice>, tempfile::TempDir) {
    let fake = Arc::new(FakeDevice::new(vec![first]));
    let home = tempfile::tempdir().unwrap();
    let d = Daemon::with_trace(
        Arc::new(OneDevice(fake.clone())),
        Config {
            home: home.path().to_path_buf(),
        },
        TraceOptions {
            full: true,
            screens: false,
        },
    );
    (d, fake, home)
}

/// What the one `act` call in the trace held in the phase named, in ms. A phase the line does not carry is an error,
/// not a zero: the assertions here are about a phase that has to be there.
fn phase(home: &Path, name: &str) -> f64 {
    let mut lines = Vec::new();
    for entry in std::fs::read_dir(home.join("traces"))
        .into_iter()
        .flatten()
        .flatten()
    {
        let text = std::fs::read_to_string(entry.path()).unwrap_or_default();
        lines.extend(
            text.lines()
                .map(|line| serde_json::from_str::<Value>(line).unwrap()),
        );
    }
    let call = lines
        .iter()
        .find(|line| line["method"] == json!("act"))
        .unwrap_or_else(|| panic!("no act call in the trace: {lines:?}"));
    call["phases"][name]
        .as_f64()
        .unwrap_or_else(|| panic!("no {name} phase on the call: {call}"))
}

/// A tap that draws nothing is answered from the read its settle already made of that unchanged screen: the reply's
/// own `tree` phase is under the 100 ms a read costs here, so the call makes no read after the quiet — the settle's
/// read of the still screen, made while the quiet ran, is the reply's.
#[tokio::test(start_paused = true)]
async fn a_tap_that_changes_nothing_is_answered_from_the_read_the_settle_already_made() {
    let (d, fake, home) = traced(tree(&["One", "Two", "Three"]));
    seen(&d).await;
    fake.stall_trees(Duration::from_millis(100));
    let (r, _) = act(&d, tap_at(10.0, 10.0)).await;
    assert_eq!(r["settled"], true, "{r}");
    assert_eq!(r["changed"], false, "{r}");
    let tree = phase(home.path(), "tree");
    assert!(
        tree < 100.0,
        "the reply read the tree again: {tree} ms: {r}"
    );
}

/// A frame nobody saw after that read is missing evidence, not a screen: the read is put away and the reply reads the
/// screen after the quiet — a phase of at least one read — so the row that came between them is in it.
#[tokio::test(start_paused = true)]
async fn a_frame_the_daemon_never_saw_after_the_settles_read_takes_it_away() {
    let (d, fake, home) = traced(tree(&["One", "Two", "Three"]));
    seen(&d).await;
    fake.stall_trees(Duration::from_millis(100));
    let later = fake.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(420)).await;
        later.set_tree(tree(&["One", "Two", "Three", "Four"]));
        later.push_frame(FrameRef {
            seq: FRAMES.with(|n| n.replace(n.get() + 5)),
            shown_by: None,
            device_us: None,
            changed_area_pt2: 0.0,
            changed_box: None,
        });
    });
    let (r, _) = act(&d, tap_at(10.0, 10.0)).await;
    assert_eq!(r["settled"], true, "{r}");
    assert!(
        r["observation"]["text"]
            .as_str()
            .unwrap()
            .contains("\"Four\""),
        "the reply is the screen after the quiet, with the row the frames missed: {r}"
    );
    let tree = phase(home.path(), "tree");
    assert!(
        tree >= 100.0,
        "the reply used the read a lost frame took away: {tree} ms: {r}"
    );
}
