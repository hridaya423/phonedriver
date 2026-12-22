//! Decision D127: a replayed step ends on the next step's target, once that target has appeared and is still,
//! instead of waiting for the whole screen to go quiet. Every case where it must not is here too.

use crate::fakes;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use fakes::{OneDevice, tree};
use phonedriver::daemon::trace::TraceOptions;
use phonedriver::daemon::{Config, Daemon};
use phonedriver_core::device::{DeviceEvent, FrameRef};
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

/// The settle records that carry a shadow, out of the trace's lines: experiment A of 0.2.5 task 5, which reaches
/// nothing but `--trace-full`.
fn shadows(home: &Path) -> Vec<Value> {
    lines(home)
        .into_iter()
        .flat_map(|line| line["settles"].as_array().cloned().unwrap_or_default())
        .filter(|settle| settle.get("shadow_next").is_some())
        .collect()
}

fn one_shadow(home: &Path, next: bool) -> Value {
    let found: Vec<Value> = shadows(home)
        .into_iter()
        .filter(|s| s["shadow_next"] == json!(next))
        .collect();
    assert_eq!(found.len(), 1, "{found:?}");
    found.into_iter().next().unwrap()
}

/// The hint and the time the settle ran on after it are one interval, and it ends where the settle did.
fn hint_and_later(shadow: &Value) -> (f64, f64) {
    let hint = shadow["shadow_hint_ms"]
        .as_f64()
        .unwrap_or_else(|| panic!("{shadow}"));
    let later = shadow["shadow_later_ms"]
        .as_f64()
        .unwrap_or_else(|| panic!("{shadow}"));
    let ended = shadow["ended_ms"].as_f64().unwrap();
    assert!((hint + later - ended).abs() <= 0.2, "{shadow}");
    assert!(later >= 0.0, "{shadow}");
    (hint, later)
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

/// One window change, `after` ms from now, landing in whatever read is then in flight.
fn window_change(fake: &Arc<FakeDevice>, after: u64) {
    let fake = fake.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(after)).await;
        fake.emit_during_next_tree(DeviceEvent::WindowChanged { package: None });
    });
}

/// A window change while the reads are in flight, from now until `until`.
fn changing(fake: &Arc<FakeDevice>, until: u64) {
    let fake = fake.clone();
    tokio::spawn(async move {
        let mut at = 0;
        while at < until {
            fake.emit_during_next_tree(DeviceEvent::WindowChanged { package: None });
            tokio::time::sleep(Duration::from_millis(100)).await;
            at += 100;
        }
    });
}

/// What experiment A is for: a read the settle already took found the next step's target with a frame behind it
/// before the wait ended, and the trace says how much of the wait ran on after it. The reply is what it was.
#[tokio::test(start_paused = true)]
async fn the_trace_times_the_earliest_read_in_hand_against_the_whole_wait() {
    let (d, fake, home) = traced(tree(&["One", "Two"]));
    seen(&d).await;
    arrives(&fake, tree(&["One", "Two", "Three"]), Some(THIRD_ROW), 100);
    moving(&fake, BANNER, 25, 20_000);
    let (r, took) = act(&d, tap_then(third())).await;
    assert!(took < Duration::from_secs(1), "{took:?} {r}");
    assert_eq!(r["changed"], true, "{r}");
    let shadow = one_shadow(home.path(), true);
    assert_eq!(shadow["shadow_lost"], false, "{shadow}");
    assert_eq!(shadow["shadow_raced"], false, "{shadow}");
    hint_and_later(&shadow);
}

/// The evidence is in hand when the tree came back, not when the read went out: a read that takes 400 ms is not in
/// hand 150 ms after it went out, so a hint that early can only be the read's start.
#[tokio::test(start_paused = true)]
async fn a_hint_is_the_read_returning_not_the_moment_it_began() {
    let (d, fake, home) = traced(tree(&["One", "Two"]));
    seen(&d).await;
    fake.stall_trees(Duration::from_millis(400));
    arrives(&fake, tree(&["One", "Two", "Three"]), Some(THIRD_ROW), 100);
    moving(&fake, BANNER, 25, 900);
    let (r, took) = act(&d, tap_then(third())).await;
    assert!(took < Duration::from_secs(4), "{took:?} {r}");
    assert_eq!(r["changed"], true, "{r}");
    let shadow = one_shadow(home.path(), true);
    let (hint, _) = hint_and_later(&shadow);
    assert!(hint >= 400.0, "{shadow}");
}

/// A frame nobody saw is missing evidence, not a change: the settle that would have counted a read on it says so,
/// and leaves no time to compare.
#[tokio::test(start_paused = true)]
async fn a_frame_the_daemon_never_saw_leaves_no_hint() {
    let (d, fake, home) = traced(tree(&["One", "Two"]));
    seen(&d).await;
    arrives(&fake, tree(&["One", "Two", "Three"]), Some(THIRD_ROW), 100);
    moving(&fake, BANNER, 25, 20_000);
    skipped(&fake, THIRD_ROW, 60);
    let (r, took) = act(&d, tap_then(third())).await;
    assert!(took < Duration::from_secs(1), "{took:?} {r}");
    let shadow = one_shadow(home.path(), true);
    assert_eq!(shadow["shadow_lost"], true, "{shadow}");
    assert_eq!(shadow["shadow_why"], "loss", "{shadow}");
    assert_eq!(shadow["shadow_hint_ms"], Value::Null, "{shadow}");
    assert_eq!(shadow["shadow_later_ms"], Value::Null, "{shadow}");
}

/// A read that a window change went through may be of the screen before it: it holds the target and is still no
/// hint, however well the target itself is placed.
#[tokio::test(start_paused = true)]
async fn a_change_through_the_read_that_held_the_target_leaves_no_hint() {
    let (d, fake, home) = traced(tree(&["One", "Two"]));
    seen(&d).await;
    fake.stall_trees(Duration::from_millis(150));
    arrives(&fake, tree(&["One", "Two", "Three"]), Some(THIRD_ROW), 100);
    moving(&fake, BANNER, 25, 20_000);
    changing(&fake, 20_000);
    let (r, _) = act(&d, tap_then(third())).await;
    assert_eq!(r["changed"], true, "{r}");
    let shadow = one_shadow(home.path(), true);
    assert_eq!(shadow["shadow_raced"], true, "{shadow}");
    assert_eq!(shadow["shadow_why"], "raced", "{shadow}");
    assert_eq!(shadow["shadow_hint_ms"], Value::Null, "{shadow}");
    assert_eq!(shadow["shadow_later_ms"], Value::Null, "{shadow}");
}

/// A frame lost after the settle had already held the target takes away what came after it, not what was in hand:
/// the hint stays, and the interval it would otherwise have shown does not. The loss is 75 ms after that read
/// returned and 150 ms before the target's own quiet would have ended the settle on its own, so neither the loss nor
/// the quiet is what the other is timed against (decision D1332); the step ends no sooner than the quiet the lost
/// frame puts at 450 ms, which is what says the loss was not ignored.
#[tokio::test(start_paused = true)]
async fn a_loss_after_the_hint_keeps_the_hint_and_takes_the_interval() {
    let (d, fake, home) = traced(tree(&["One", "Two"]));
    seen(&d).await;
    arrives(&fake, tree(&["One", "Two", "Three"]), Some(THIRD_ROW), 100);
    moving(&fake, BANNER, 25, 20_000);
    skipped(&fake, THIRD_ROW, 200);
    let (r, _) = act(&d, tap_then(third())).await;
    assert_eq!(r["changed"], true, "{r}");
    let shadow = one_shadow(home.path(), true);
    let settle = shadow["settle_ms"].as_f64().unwrap();
    assert!(
        settle >= 420.0,
        "the target's own quiet is 350 ms and the lost frame is 250 ms before the quiet it puts on its own: a settle \
         that ended there would have ignored the loss ({settle} ms): {shadow}"
    );
    assert_eq!(shadow["shadow_lost"], true, "{shadow}");
    assert!(shadow["shadow_hint_ms"].as_f64().is_some(), "{shadow}");
    assert_eq!(shadow["shadow_later_ms"], Value::Null, "{shadow}");
}

/// A target that was on the screen before the action is still evidence once the action has drawn something of its
/// own: what the step needs is a screen that showed the action, not a frame over the control it happens to touch next.
#[tokio::test(start_paused = true)]
async fn a_next_target_that_was_already_there_counts_once_the_action_has_drawn() {
    let (d, fake, home) = traced(tree(&["One", "Two"]));
    seen(&d).await;
    let added = Rect {
        y: 400.0,
        ..THIRD_ROW
    };
    arrives(&fake, tree(&["One", "Two", "New"]), Some(added), 100);
    let (r, _) = act(&d, tap_then(json!({"target": {"text": "Two"}}))).await;
    assert_eq!(r["changed"], true, "{r}");
    let shadow = one_shadow(home.path(), true);
    assert_eq!(shadow["shadow_lost"], false, "{shadow}");
    hint_and_later(&shadow);
}

/// A step with no next target is not eligible, and the trace says which of the reasons it was.
#[tokio::test(start_paused = true)]
async fn a_step_with_no_next_target_is_recorded_as_ineligible() {
    let (d, fake, home) = traced(tree(&["One", "Two"]));
    seen(&d).await;
    moving(&fake, BANNER, 25, 20_000);
    act(
        &d,
        json!({"action": {"kind": "tap", "target": {"text": "One"}}}),
    )
    .await;
    let shadow = one_shadow(home.path(), false);
    assert_eq!(shadow["shadow_why"], "no_next", "{shadow}");
    assert_eq!(shadow["shadow_hint_ms"], Value::Null, "{shadow}");
}

/// The shadow is the trace's, and only a `--trace-full` trace holds one: a daemon without it keeps no settle record
/// at all, so none of the shadow is built for its settles, and the reply is the one a full trace's reply carries.
#[tokio::test(start_paused = true)]
async fn a_shadow_reaches_only_a_full_trace_and_never_the_reply() {
    let (plain, plain_fake, plain_home) = setup(tree(&["One", "Two"]));
    seen(&plain).await;
    arrives(
        &plain_fake,
        tree(&["One", "Two", "Three"]),
        Some(THIRD_ROW),
        100,
    );
    moving(&plain_fake, BANNER, 25, 300);
    let (plain_reply, _) = act(&plain, tap_then(third())).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    let kept = lines(plain_home.path());
    assert!(!kept.is_empty(), "the default trace wrote nothing");
    assert!(
        kept.iter().all(|line| line.get("settles").is_none()),
        "{kept:?}"
    );
    assert_eq!(plain_reply["changed"], true, "{plain_reply}");

    let (d, fake, home) = traced(tree(&["One", "Two"]));
    seen(&d).await;
    arrives(&fake, tree(&["One", "Two", "Three"]), Some(THIRD_ROW), 100);
    moving(&fake, BANNER, 25, 20_000);
    let (reply, _) = act(&d, tap_then(third())).await;
    hint_and_later(&one_shadow(home.path(), true));
    let keys = |v: &Value| {
        v.as_object()
            .map(|o| o.keys().cloned().collect::<Vec<String>>())
            .unwrap_or_default()
    };
    assert!(
        keys(&plain_reply).iter().all(|k| !k.starts_with("shadow")),
        "{plain_reply}"
    );
    assert_eq!(keys(&plain_reply), keys(&reply), "{plain_reply} {reply}");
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
