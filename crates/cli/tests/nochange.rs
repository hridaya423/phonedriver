//! Decision D222: a tap that changed nothing the tree shows says why, when the tree and the frames show it, and says
//! nothing more when they do not.

use crate::fakes::OneDevice;

use std::sync::Arc;
use std::time::Duration;

use phonedriver::daemon::{Config, Daemon};
use phonedriver_core::device::FrameRef;
use phonedriver_core::geometry::{Rect, Scale};
use phonedriver_core::motion::{Cells, Picture};
use phonedriver_core::raw::RawTree;
use phonedriver_core::testing::{Call, FakeDevice};
use serde_json::{Value, json};

const COLS: usize = 90;
const ROWS: usize = 200;
const FLAT: u8 = 100;

const DEAD: Rect = Rect {
    x: 0.0,
    y: 100.0,
    w: 360.0,
    h: 60.0,
};
const ELSEWHERE: Rect = Rect {
    x: 0.0,
    y: 700.0,
    w: 360.0,
    h: 60.0,
};

fn node(cls: &str, text: &str, b: [i32; 4], f: &str, tap: bool, z: u32) -> String {
    let text = if text.is_empty() {
        String::new()
    } else {
        format!(r#","text":"{text}""#)
    };
    let tap = if tap { r#","a":["tap"]"# } else { "" };
    format!(
        r#"{{"p":0,"w":1,"cls":"{cls}"{text},"b":[{},{},{},{}],"f":"{f}"{tap},"z":{z}}}"#,
        b[0], b[1], b[2], b[3]
    )
}

/// The testbed's `nochange` tab: a dead button, a disabled one, one under a tappable cover, one under a cover that
/// takes no taps, and a canvas.
fn screen(extra: &[String], system: Option<&str>) -> RawTree {
    let mut nodes = vec![
        r#"{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}"#.to_string(),
        node("android.widget.Button", "Dead", [0, 100, 360, 160], "vVe", true, 0),
        node("android.widget.Button", "Disabled", [0, 200, 360, 260], "vV", false, 1),
        node("android.widget.Button", "Covered", [0, 300, 360, 360], "vVe", true, 2),
        node("android.view.View", "Cookie notice", [0, 280, 360, 380], "vVe", true, 3),
        node("android.widget.Button", "Under glass", [0, 560, 360, 620], "vVe", true, 4),
        node("android.view.View", "", [0, 540, 360, 640], "vVe", false, 5),
        r#"{"p":0,"w":1,"cls":"android.view.View","desc":"Canvas","b":[100,400,200,500],"f":"vVe","a":["tap"],"z":6}"#.to_string(),
    ];
    nodes.extend(extra.iter().cloned());
    let mut windows = vec![
        r#"{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800],"layer":1}"#
            .to_string(),
    ];
    if let Some(said) = system {
        windows.push(r#"{"id":2,"type":"application","package":"android","bounds":[20,300,340,500],"layer":2}"#.to_string());
        let at = nodes.len();
        nodes.push(
            r#"{"p":-1,"w":2,"cls":"android.widget.FrameLayout","b":[20,300,340,500],"f":"vVe"}"#
                .to_string(),
        );
        nodes.push(format!(
            r#"{{"p":{at},"w":2,"cls":"android.widget.TextView","text":"{said}","b":[40,320,320,360],"f":"vVe"}}"#
        ));
    }
    let json = format!(
        r#"{{"windows":[{}],"nodes":[{}]}}"#,
        windows.join(","),
        nodes.join(",")
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

fn setup_on(first: RawTree, id: String) -> (Arc<Daemon>, Arc<FakeDevice>, tempfile::TempDir) {
    let fake = Arc::new(FakeDevice::new(vec![first]).with_motion().with_id(&id));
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

/// The frame store's part: shows the frame's picture to the tracker, then the samples that changed, then the frame.
fn frame(fake: &FakeDevice, painted: &[(Rect, u8)], previous: &[(Rect, u8)]) {
    frame_shown(fake, painted, previous, None);
}

fn frame_shown(
    fake: &FakeDevice,
    painted: &[(Rect, u8)],
    previous: &[(Rect, u8)],
    shown_by: Option<std::time::Instant>,
) {
    let paint = |list: &[(Rect, u8)]| {
        let mut luma = vec![FLAT; COLS * ROWS];
        for (r, level) in list {
            let cells = Cells::of_rect(COLS, ROWS, 4.0, *r);
            for (i, l) in luma.iter_mut().enumerate() {
                if cells.get(i % COLS, i / COLS) {
                    *l = *level;
                }
            }
        }
        luma
    };
    let (now, before) = (paint(painted), paint(previous));
    let mut cells = Cells::new(COLS, ROWS, 4.0);
    for (i, (a, b)) in now.iter().zip(&before).enumerate() {
        if a.abs_diff(*b) > 12 {
            cells.set(i % COLS, i / COLS);
        }
    }
    let area = cells.count() as f32 * 16.0;
    let tracker = fake.tracker().unwrap();
    tracker.show(Arc::new(Picture {
        cols: COLS,
        rows: ROWS,
        sample_pt: 4.0,
        luma: now,
    }));
    tracker.observe(&cells);
    fake.push_frame(FrameRef {
        seq: SEQ.with(|n| n.replace(n.get() + 1)),
        shown_by,
        device_us: None,
        changed_area_pt2: area,
        changed_box: (area > 0.0).then(|| {
            painted
                .iter()
                .chain(previous)
                .map(|(r, _)| *r)
                .reduce(|a, b| a.union(b))
                .unwrap()
        }),
    });
}

/// Frames `after` ms into the action: `steps` pictures 33 ms apart, each against the one before.
fn draws(fake: &Arc<FakeDevice>, after: u64, steps: Vec<Vec<(Rect, u8)>>, next: Option<RawTree>) {
    draws_shown(fake, after, steps, next, false);
}

/// With `early`, each frame is marked shown before the action began, so the settle drops it (decision D269) while
/// the motion tracker still sees it: the React Native button whose press frame came 35 ms into the call and was not
/// counted (decision D298).
fn draws_shown(
    fake: &Arc<FakeDevice>,
    after: u64,
    steps: Vec<Vec<(Rect, u8)>>,
    next: Option<RawTree>,
    early: bool,
) {
    let fake = fake.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(after)).await;
        if let Some(next) = next {
            fake.set_tree(next);
        }
        let mut previous: Vec<(Rect, u8)> = Vec::new();
        for step in steps {
            let shown_by =
                early.then(|| std::time::Instant::now() - std::time::Duration::from_secs(10));
            frame_shown(&fake, &step, &previous, shown_by);
            previous = step;
            tokio::time::sleep(Duration::from_millis(33)).await;
        }
    });
}

async fn started(d: &Daemon, fake: &FakeDevice) {
    frame(fake, &[], &[]);
    frame(fake, &[], &[]);
    d.call("default", "snapshot", json!({})).await.unwrap();
}

async fn tap(d: &Daemon, target: Value) -> Value {
    d.call(
        "default",
        "act",
        json!({"action": {"kind": "tap", "target": target}}),
    )
    .await
    .unwrap_or_else(|e| panic!("act failed: {e:?}"))
}

fn press(region: Rect) -> Vec<Vec<(Rect, u8)>> {
    vec![
        vec![(region, 140)],
        vec![(region, 180)],
        vec![(region, 140)],
        vec![],
    ]
}

/// A sheet that starts to rise 1000 ms into the tap, after the button drew its press and the screen went quiet, as
/// the iOS testbed's `Sheet 1000` (decision D246, amended).
fn sheet_after_the_press(fake: &Arc<FakeDevice>) {
    let sheet = node(
        "android.widget.TextView",
        "Delayed sheet",
        [0, 700, 360, 760],
        "vVe",
        false,
        9,
    );
    draws(fake, 30, press(DEAD), None);
    draws(
        fake,
        1000,
        vec![
            vec![(ELSEWHERE, 140)],
            vec![(ELSEWHERE, 180)],
            vec![(ELSEWHERE, 180)],
        ],
        Some(screen(&[sheet], None)),
    );
}

const EMULATOR: &str = "android:emulator-5554";

#[tokio::test(start_paused = true)]
async fn on_android_a_sheet_that_rises_a_second_after_the_press_is_in_the_reply() {
    let (d, fake, _home) = setup_on(screen(&[], None), EMULATOR.into());
    started(&d, &fake).await;
    sheet_after_the_press(&fake);
    let r = tap(&d, json!({"text": "Dead"})).await;
    assert!(r.get("nochange").is_none(), "{r}");
    assert!(
        r["observation"]["text"]
            .as_str()
            .unwrap()
            .contains("Delayed sheet"),
        "{r}"
    );
}

/// A sheet that was still sliding in when a step's tap went out covers the button a moment later. The tap had reached
/// the button, and `do` swiped and tapped it again (decision D1540).
#[tokio::test(start_paused = true)]
async fn a_step_whose_button_a_sheet_covers_after_the_tap_is_tapped_once() {
    let sheet = |y: i32| {
        screen(
            &[node(
                "android.widget.Button",
                "Close sheet",
                [0, y, 360, y + 200],
                "vVe",
                true,
                9,
            )],
            None,
        )
    };
    let (d, fake, _home) = setup_on(sheet(600), EMULATOR.into());
    fake.on_gesture(move |_| Some(vec![sheet(50)]));
    started(&d, &fake).await;
    let steps = [json!({"kind": "tap", "target": {"text": "Dead"}})];
    d.call("default", "batch", json!({"reach": true, "steps": steps}))
        .await
        .unwrap();
    let gestures = fake
        .calls()
        .into_iter()
        .filter(|c| matches!(c, Call::Gesture(_)))
        .count();
    assert_eq!(gestures, 1);
}
