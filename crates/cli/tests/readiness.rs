//! Decision D127: a replayed step ends on the next step's target, once that target has appeared and is still,
//! instead of waiting for the whole screen to go quiet. Every case where it must not is here too.

use crate::fakes;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use fakes::{OneDevice, tree};
use phonedriver::daemon::trace::TraceOptions;
use phonedriver::daemon::{Config, Daemon};
use phonedriver_core::device::FrameRef;
use phonedriver_core::geometry::{Rect, Scale};
use phonedriver_core::raw::RawTree;
use phonedriver_core::testing::FakeDevice;
use serde_json::{Value, json};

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

fn tap_then(next: Value) -> Value {
    json!({"action": {"kind": "tap", "target": {"point": {"x": 10.0, "y": 10.0}}}, "next": next})
}

fn third() -> Value {
    json!({"target": {"text": "Three"}, "on": {"app": "com.example", "over": false}})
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

#[tokio::test(start_paused = true)]
async fn a_step_ends_on_its_next_target_while_a_banner_elsewhere_keeps_moving() {
    let (d, fake, _home) = setup(tree(&["One", "Two"]));
    seen(&d).await;
    arrives(&fake, tree(&["One", "Two", "Three"]), Some(THIRD_ROW), 100);
    moving(&fake, BANNER, 25, 20_000);
    let (r, took) = act(&d, tap_then(third())).await;
    assert!(took < Duration::from_secs(1), "{took:?} {r}");
    assert!(took >= Duration::from_millis(350), "{took:?} {r}");
    assert_eq!(r["settled"], true, "{r}");
    assert_eq!(r["changed"], true, "{r}");
    assert!(
        r["observation"]["text"]
            .as_str()
            .unwrap()
            .contains("\"Three\""),
        "{r}"
    );
}

/// The target is in the tree and then goes on sliding: a tap sent now would land where it no longer is.
#[tokio::test(start_paused = true)]
async fn a_next_target_that_appears_and_goes_on_moving_is_waited_for_until_it_is_still() {
    let (d, fake, _home) = setup(tree(&["One", "Two"]));
    seen(&d).await;
    let lower = Rect {
        y: 400.0,
        ..THIRD_ROW
    };
    arrives(&fake, tree(&["One", "Two", "", "Three"]), Some(lower), 100);
    let both = Rect {
        y: 300.0,
        h: 160.0,
        ..THIRD_ROW
    };
    moving(&fake, both, 160, 900);
    arrives(&fake, tree(&["One", "Two", "Three"]), Some(both), 900);
    moving(&fake, BANNER, 25, 20_000);
    let (r, took) = act(&d, tap_then(third())).await;
    assert!(took >= Duration::from_millis(1150), "{took:?} {r}");
    assert!(took < Duration::from_secs(2), "{took:?} {r}");
    let (tapped, _) = act(
        &d,
        json!({"action": {"kind": "tap", "target": {"text": "Three"}}}),
    )
    .await;
    assert!(
        tapped["summary"].as_str().unwrap().contains("\"Three\""),
        "{tapped}"
    );
    let landed = fake
        .calls()
        .iter()
        .rev()
        .find_map(|c| match c {
            phonedriver_core::testing::Call::Gesture(g) => g.fingers[0].first().map(|p| p.at.y),
            _ => None,
        })
        .unwrap();
    assert!((300.0..=360.0).contains(&landed), "tapped at y {landed}");
}

fn screen(nodes: &[String]) -> RawTree {
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}}],"nodes":[{{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},{}]}}"#,
        nodes.join(",")
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

fn button(label: &str, top: i32) -> String {
    format!(
        r#"{{"p":0,"w":1,"cls":"android.widget.Button","text":"{label}","b":[0,{top},360,{}],"f":"vVe","a":["tap"]}}"#,
        top + 60
    )
}

const SPINNER: &str =
    r#"{"p":0,"w":1,"cls":"android.widget.ProgressBar","b":[160,700,200,740],"f":"vVe"}"#;

fn last_tap_y(fake: &FakeDevice) -> f32 {
    fake.calls()
        .iter()
        .rev()
        .find_map(|c| match c {
            phonedriver_core::testing::Call::Gesture(g) => g.fingers[0].first().map(|p| p.at.y),
            _ => None,
        })
        .unwrap()
}

/// A spinner says the page is not all there: what loads next can push the row somewhere else. The reply waits for
/// it as it did, and the next step taps the row where it ended up.
#[tokio::test(start_paused = true)]
async fn a_spinner_on_the_page_is_waited_for_and_the_next_tap_lands_where_the_row_went() {
    let (d, fake, _home) = setup(tree(&["One", "Two"]));
    seen(&d).await;
    let loading = screen(&[
        button("One", 100),
        button("Three", 300),
        SPINNER.to_string(),
    ]);
    arrives(&fake, loading, Some(THIRD_ROW), 100);
    let loaded = screen(&[
        button("One", 100),
        button("Two", 200),
        button("New", 300),
        button("Three", 400),
    ]);
    arrives(&fake, loaded, None, 2_000);
    let (r, took) = act(&d, tap_then(third())).await;
    assert!(took >= Duration::from_secs(2), "{took:?} {r}");
    act(
        &d,
        json!({"action": {"kind": "tap", "target": {"text": "Three"}}}),
    )
    .await;
    let landed = last_tap_y(&fake);
    assert!((400.0..=460.0).contains(&landed), "tapped at y {landed}");
}

fn form(value: &str) -> RawTree {
    screen(&[
        format!(
            r#"{{"p":0,"w":1,"cls":"android.widget.EditText","text":"{value}","desc":"Field","b":[0,100,360,160],"f":"vVeEF","a":["tap","set_text"]}}"#
        ),
        button("Three", 300),
    ])
}

/// Typed text is checked on the tree the reply is built from. The field fills a letter a read while the next
/// step's button sits still, so two reads that agree on the button do not say the text has landed.
#[tokio::test(start_paused = true)]
async fn typed_text_is_verified_on_reads_that_agree_as_a_whole_whatever_the_next_step_is() {
    let (d, fake, _home) = setup(form(""));
    seen(&d).await;
    let drawn = fake.clone();
    fake.on_text(move |_| {
        drawn.push_frame(frame(THIRD_ROW));
        Some(vec![
            form("h"),
            form("he"),
            form("hel"),
            form("hell"),
            form("hello"),
        ])
    });
    let (r, _) = act(
        &d,
        json!({
            "action": {"kind": "type", "into": {"text": "Field"}, "text": "hello"},
            "next": third()
        }),
    )
    .await;
    assert_eq!(r["verified"], true, "{r}");
}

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

/// Every line the trace wrote under `home`.
fn lines(home: &Path) -> Vec<Value> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(home.join("traces"))
        .into_iter()
        .flatten()
        .flatten()
    {
        let text = std::fs::read_to_string(entry.path()).unwrap_or_default();
        out.extend(text.lines().map(|line| serde_json::from_str(line).unwrap()));
    }
    out
}

/// A frame the channel never handed over: two frame numbers went by unseen, and where they drew is not known.
fn skipped(fake: &Arc<FakeDevice>, place: Rect, after: u64) {
    let fake = fake.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(after)).await;
        let seq = FRAMES.with(|n| n.replace(n.get() + 3));
        fake.push_frame(FrameRef {
            seq,
            shown_by: None,
            device_us: None,
            changed_area_pt2: place.w * place.h,
            changed_box: Some(place),
        });
    });
}

/// A frame lost over the next target after a read already held it puts off the end on that target: what drew there
/// is unknown, so the target's quiet counts from the loss.
#[tokio::test(start_paused = true)]
async fn a_frame_lost_over_the_next_target_puts_off_the_end_on_it() {
    let (d, fake, _home) = setup(tree(&["One", "Two"]));
    seen(&d).await;
    arrives(&fake, tree(&["One", "Two", "Three"]), Some(THIRD_ROW), 100);
    moving(&fake, BANNER, 25, 20_000);
    skipped(&fake, THIRD_ROW, 200);
    let (r, took) = act(&d, tap_then(third())).await;
    assert!(took >= Duration::from_millis(420), "{took:?} {r}");
    assert_eq!(r["changed"], true, "{r}");
}

/// The reply's own read is in hand when it goes on to `stabilize`, and the interval that separates the two reads
/// counts from the read it already made, not from the moment that read returned: a read's own duration is not
/// waited for twice (the settle's own reads are spaced from `looked_at` for the same reason). Frames are off here,
/// so the settle reads nothing and the reply makes both reads. Every read takes 200 ms, so the phase holds that read
/// once and nothing more: under it means a read was skipped, and a phase that is absent is no pass at all.
#[tokio::test(start_paused = true)]
async fn a_reply_does_not_wait_again_for_the_tree_read_it_already_made() {
    let (d, fake, home) = traced(form(""));
    seen(&d).await;
    fake.stall_trees(Duration::from_millis(200));
    fake.on_text(|_| Some(vec![form("hello")]));
    let (r, _) = act(
        &d,
        json!({"action": {"kind": "type", "into": {"text": "Field"}, "text": "hello"}}),
    )
    .await;
    assert_eq!(r["verified"], true, "{r}");
    assert_eq!(r["settled"], true, "{r}");
    let line = lines(home.path())
        .into_iter()
        .find(|line| line["method"] == "act")
        .unwrap_or_else(|| panic!("the trace kept no act line"));
    let ms = line["phases"]["stabilize"]
        .as_f64()
        .unwrap_or_else(|| panic!("no numeric stabilize phase: {line}"));
    assert!(ms >= 200.0, "{line}");
    assert!(ms < 210.0, "{line}");
}
