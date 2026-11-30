//! Decisions D153 to D155: motion that was steady before an action is left out of the wait for quiet, and the reply
//! says what it left out. Every case where the mask must give way is here too.

use crate::fakes::OneDevice;

use std::sync::Arc;
use std::time::Duration;

use phonedriver::daemon::{Config, Daemon};
use phonedriver_core::device::{DeviceEvent, FrameRef};
use phonedriver_core::geometry::{Rect, Scale};
use phonedriver_core::motion::Cells;
use phonedriver_core::raw::RawTree;
use phonedriver_core::testing::FakeDevice;
use serde_json::{Value, json};

const COLS: usize = 90;
const ROWS: usize = 200;

const CLIP: Rect = Rect {
    x: 0.0,
    y: 400.0,
    w: 360.0,
    h: 240.0,
};

const LIKE: Rect = Rect {
    x: 0.0,
    y: 100.0,
    w: 360.0,
    h: 60.0,
};

fn screen(like: &str, clip: Option<&str>) -> RawTree {
    let clip = clip.map_or(String::new(), |c| {
        format!(
            r#",{{"p":0,"w":1,"cls":"android.widget.ImageView","desc":"{c}","b":[0,400,360,640],"f":"vVe"}}"#
        )
    });
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}}],"nodes":[
        {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},
        {{"p":0,"w":1,"cls":"android.widget.Button","text":"{like}","b":[0,100,360,160],"f":"vVe","a":["tap"]}}{clip}]}}"#
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

fn setup(first: RawTree) -> (Arc<Daemon>, Arc<FakeDevice>, tempfile::TempDir) {
    let fake = Arc::new(FakeDevice::new(vec![first]).with_motion());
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
    static SEQ: std::cell::Cell<u64> = const { std::cell::Cell::new(1) };
}

fn push(fake: &FakeDevice, changed: &[Rect]) {
    let mut cells = Cells::new(COLS, ROWS, 4.0);
    for r in changed {
        cells.fill(*r);
    }
    let area = cells.count() as f32 * 16.0;
    let bounds = changed.iter().copied().reduce(|a, b| a.union(b));
    fake.tracker().unwrap().observe(&cells);
    fake.push_frame(FrameRef {
        seq: SEQ.with(|n| n.replace(n.get() + 1)),
        shown_by: None,
        device_us: None,
        changed_area_pt2: area,
        changed_box: bounds,
    });
}

/// `pieces` change in every frame, for `until` ms from now, 33 ms apart.
fn playing(fake: &Arc<FakeDevice>, pieces: Vec<Rect>, until: u64) {
    let fake = fake.clone();
    tokio::spawn(async move {
        let mut at = 0;
        while at < until {
            push(&fake, &pieces);
            tokio::time::sleep(Duration::from_millis(33)).await;
            at += 33;
        }
    });
}

/// `extra` changes too, in 3 frames starting `after` ms into the action, and the tree becomes `next`.
fn tap_effect(
    fake: &Arc<FakeDevice>,
    pieces: Vec<Rect>,
    extra: Rect,
    next: Option<RawTree>,
    after: u64,
) {
    let fake = fake.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(after)).await;
        if let Some(next) = next {
            fake.set_tree(next);
        }
        for _ in 0..3 {
            let mut all = pieces.clone();
            all.push(extra);
            push(&fake, &all);
            tokio::time::sleep(Duration::from_millis(33)).await;
        }
    });
}

async fn act(d: &Daemon, params: Value) -> (Value, Duration) {
    let began = tokio::time::Instant::now();
    let r = d
        .call("default", "act", params)
        .await
        .unwrap_or_else(|e| panic!("act failed: {e:?}"));
    (r, began.elapsed())
}

fn tap_like() -> Value {
    json!({"action": {"kind": "tap", "target": {"text": "Like"}}})
}

async fn started(d: &Daemon) {
    d.call("default", "snapshot", json!({})).await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn a_tap_beside_a_playing_clip_returns_in_well_under_the_timeout_and_names_the_clip() {
    let (d, fake, _home) = setup(screen("Like", Some("Clip")));
    started(&d).await;
    playing(&fake, vec![CLIP], 30_000);
    tokio::time::sleep(Duration::from_millis(1_000)).await;
    tap_effect(
        &fake,
        vec![CLIP],
        LIKE,
        Some(screen("Liked", Some("Clip"))),
        100,
    );
    let (r, took) = act(&d, tap_like()).await;
    eprintln!("CLIP took {took:?} settle_ms {}", r["settle_ms"]);
    assert!(r["settle_ms"].as_u64().unwrap() < 600, "{took:?} {r}");
    assert_eq!(r["settled"], true, "{r}");
    assert_eq!(r["changed"], true, "{r}");
    assert!(
        r["observation"]["text"].as_str().unwrap().contains("Liked"),
        "{r}"
    );
    let animating = r["animating"].as_array().expect("animating");
    assert_eq!(animating.len(), 1, "{r}");
    let clip = animating[0]["ref"].as_str().expect("the clip's ref");
    assert!(
        r["observation"]["text"]
            .as_str()
            .unwrap()
            .contains(&format!("@{clip} image \"Clip\"")),
        "{r}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_tap_that_does_nothing_beside_a_playing_clip_says_so_and_names_the_clip() {
    let (d, fake, _home) = setup(screen("Like", Some("Clip")));
    started(&d).await;
    playing(&fake, vec![CLIP], 30_000);
    tokio::time::sleep(Duration::from_millis(1_000)).await;
    let (r, took) = act(&d, tap_like()).await;
    assert!(took < Duration::from_secs(1), "{took:?} {r}");
    assert_eq!(r["settled"], true, "{r}");
    assert_eq!(r["changed"], false, "{r}");
    assert!(r["animating"][0]["ref"].is_string(), "{r}");
}

#[tokio::test(start_paused = true)]
async fn the_same_tap_with_no_clip_playing_has_no_animating_and_the_replies_it_had() {
    let (d, fake, _home) = setup(screen("Like", None));
    started(&d).await;
    tap_effect(&fake, vec![], LIKE, Some(screen("Liked", None)), 100);
    let (r, took) = act(&d, tap_like()).await;
    eprintln!("NO-CLIP took {took:?} settle_ms {}", r["settle_ms"]);
    assert_eq!(r["changed"], true, "{r}");
    assert!(r.get("animating").is_none(), "{r}");
}

#[tokio::test(start_paused = true)]
async fn a_change_on_a_control_the_clip_does_not_move_under_is_seen_with_the_tree_unchanged() {
    let button = Rect {
        x: 120.0,
        y: 480.0,
        w: 120.0,
        h: 80.0,
    };
    let around = vec![
        Rect { h: 80.0, ..CLIP },
        Rect {
            y: 560.0,
            h: 80.0,
            ..CLIP
        },
        Rect {
            y: 480.0,
            w: 120.0,
            h: 80.0,
            ..CLIP
        },
        Rect {
            x: 240.0,
            y: 480.0,
            w: 120.0,
            h: 80.0,
        },
    ];
    let (d, fake, _home) = setup(screen("Like", Some("Clip")));
    started(&d).await;
    playing(&fake, around.clone(), 30_000);
    tokio::time::sleep(Duration::from_millis(1_000)).await;
    tap_effect(&fake, around, button, None, 100);
    let (r, took) = act(&d, tap_like()).await;
    assert_eq!(r["changed"], true, "{r}");
    assert_eq!(r["settled"], true, "{r}");
    assert!(r["settle_ms"].as_u64().unwrap() < 600, "{took:?} {r}");
}

#[tokio::test(start_paused = true)]
async fn a_window_change_under_a_playing_clip_is_seen_and_the_wait_is_as_it_was() {
    let whole = Rect {
        x: 0.0,
        y: 0.0,
        w: 360.0,
        h: 800.0,
    };
    let (d, fake, _home) = setup(screen("Like", Some("Clip")));
    started(&d).await;
    playing(&fake, vec![whole], 30_000);
    tokio::time::sleep(Duration::from_millis(1_000)).await;
    let opener = fake.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(100)).await;
        opener.emit(DeviceEvent::WindowChanged {
            package: Some("com.example".into()),
        });
    });
    let (r, took) = act(&d, tap_like()).await;
    assert_eq!(r["changed"], true, "{r}");
    assert!(took >= Duration::from_secs(5), "{took:?} {r}");
    assert_eq!(r["settled"], false, "{r}");
}

#[tokio::test(start_paused = true)]
async fn a_tap_on_the_clip_itself_is_never_reported_unchanged() {
    let (d, fake, _home) = setup(screen("Like", Some("Clip")));
    started(&d).await;
    playing(&fake, vec![CLIP], 30_000);
    tokio::time::sleep(Duration::from_millis(1_000)).await;
    let (r, _) = act(
        &d,
        json!({"action": {"kind": "tap", "target": {"point": {"x": 180.0, "y": 520.0}}}}),
    )
    .await;
    assert_eq!(r["changed"], true, "{r}");
    assert!(r["settle_ms"].as_u64().unwrap() < 1_000, "{r}");
}
