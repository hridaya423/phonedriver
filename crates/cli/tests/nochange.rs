//! Decision D222: a tap that changed nothing the tree shows says why, when the tree and the frames show it, and says
//! nothing more when they do not.

use crate::fakes::OneDevice;

use std::sync::Arc;
use std::time::Duration;

use phonedriver::daemon::{Config, Daemon};
use phonedriver_core::device::{AppId, FrameRef};
use phonedriver_core::geometry::{Rect, Scale};
use phonedriver_core::motion::{Cells, Picture};
use phonedriver_core::raw::RawTree;
use phonedriver_core::testing::FakeDevice;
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
const CANVAS: Rect = Rect {
    x: 100.0,
    y: 400.0,
    w: 100.0,
    h: 100.0,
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

fn setup(first: RawTree) -> (Arc<Daemon>, Arc<FakeDevice>, tempfile::TempDir) {
    setup_on(first, "fake:1".into())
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

#[tokio::test(start_paused = true)]
async fn a_dead_button_that_draws_its_press_says_the_app_drew_the_press_and_nothing_more() {
    let (d, fake, _home) = setup(screen(&[], None));
    started(&d, &fake).await;
    draws(&fake, 30, press(DEAD), None);
    let r = tap(&d, json!({"text": "Dead"})).await;
    assert_eq!(r["nochange"], json!({"reason": "pressed"}), "{r}");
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

#[tokio::test(start_paused = true)]
async fn on_a_simulator_a_sheet_that_rises_a_second_after_the_press_is_in_the_reply() {
    let (d, fake, _home) = setup_on(screen(&[], None), "sim:SHEET".into());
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

/// A sheet that starts to rise 900 ms into a tap that drew nothing at all, as the iOS testbed's `Quiet 600` behind
/// a control without press feedback (decision D258).
fn sheet_after_nothing(fake: &Arc<FakeDevice>) {
    let sheet = node(
        "android.widget.TextView",
        "Delayed sheet",
        [0, 700, 360, 760],
        "vVe",
        false,
        9,
    );
    draws(
        fake,
        900,
        vec![
            vec![(ELSEWHERE, 140)],
            vec![(ELSEWHERE, 180)],
            vec![(ELSEWHERE, 180)],
        ],
        Some(screen(&[sheet], None)),
    );
}

#[tokio::test(start_paused = true)]
async fn on_a_simulator_a_control_that_draws_no_press_waits_for_its_late_sheet() {
    let (d, fake, _home) = setup_on(screen(&[], None), "sim:SHEET".into());
    started(&d, &fake).await;
    sheet_after_nothing(&fake);
    let r = tap(&d, json!({"text": "Dead"})).await;
    assert!(
        r["observation"]["text"]
            .as_str()
            .unwrap()
            .contains("Delayed sheet"),
        "{r}"
    );
}

/// The home indicator redraws 80 ms into a tap on a control that draws no press, the status bar's clock turns over at
/// 450 ms, and the control's sheet rises at 900 ms: the testbed's `Quiet 600` answered at 707 ms without its sheet so
/// (decision D270).
#[tokio::test(start_paused = true)]
async fn on_a_simulator_a_clock_tick_during_the_tap_does_not_end_the_wait_for_its_late_sheet() {
    let fake = Arc::new(
        FakeDevice::new(vec![screen(&[], None)])
            .with_motion()
            .with_id("sim:SHEET")
            .with_system_bars(vec![
                Rect {
                    x: 0.0,
                    y: 0.0,
                    w: 360.0,
                    h: 40.0,
                },
                Rect {
                    x: 0.0,
                    y: 766.0,
                    w: 360.0,
                    h: 34.0,
                },
            ]),
    );
    let home = tempfile::tempdir().unwrap();
    let d = Daemon::new(
        Arc::new(OneDevice(fake.clone())),
        Config {
            home: home.path().to_path_buf(),
        },
    );
    started(&d, &fake).await;
    let indicator = Rect {
        x: 116.0,
        y: 784.0,
        w: 128.0,
        h: 8.0,
    };
    draws(&fake, 80, vec![vec![(indicator, 140)]], None);
    let clock = Rect {
        x: 20.0,
        y: 14.0,
        w: 50.0,
        h: 20.0,
    };
    draws(&fake, 450, vec![vec![(clock, 140)]], None);
    sheet_after_nothing(&fake);
    let r = tap(&d, json!({"text": "Dead"})).await;
    assert!(
        r["observation"]["text"]
            .as_str()
            .unwrap()
            .contains("Delayed sheet"),
        "{r}"
    );
}

#[tokio::test(start_paused = true)]
async fn on_a_simulator_a_tap_on_blank_space_keeps_its_timing() {
    let (d, fake, _home) = setup_on(screen(&[], None), "sim:SHEET".into());
    started(&d, &fake).await;
    sheet_after_nothing(&fake);
    let r = tap(&d, json!({"point": {"x": 180.0, "y": 730.0}})).await;
    assert_eq!(r["changed"], false, "{r}");
    assert!(r["settle_ms"].as_u64().unwrap() < 700, "{r}");
}

#[tokio::test(start_paused = true)]
async fn on_a_simulator_a_control_that_drew_nothing_says_how_long_it_watched() {
    let (d, fake, _home) = setup_on(screen(&[], None), "sim:SHEET".into());
    started(&d, &fake).await;
    let r = tap(&d, json!({"text": "Dead"})).await;
    assert_eq!(r["changed"], false, "{r}");
    assert!(r.get("nochange").is_none(), "{r}");
    assert!(r["settle_ms"].as_u64().unwrap() >= 1200, "{r}");
}

#[tokio::test(start_paused = true)]
async fn on_a_simulator_a_press_that_nothing_follows_says_how_long_it_watched() {
    let (d, fake, _home) = setup_on(screen(&[], None), "sim:SHEET".into());
    started(&d, &fake).await;
    draws(&fake, 30, press(DEAD), None);
    let r = tap(&d, json!({"text": "Dead"})).await;
    assert_eq!(r["nochange"], json!({"reason": "pressed"}), "{r}");
    assert!(r["settle_ms"].as_u64().unwrap() >= 1000, "{r}");
}

#[tokio::test(start_paused = true)]
async fn elsewhere_a_press_that_nothing_follows_in_the_window_says_so_without_promising_more() {
    let (d, fake, _home) = setup(screen(&[], None));
    started(&d, &fake).await;
    sheet_after_the_press(&fake);
    let r = tap(&d, json!({"text": "Dead"})).await;
    assert_eq!(r["nochange"], json!({"reason": "pressed"}), "{r}");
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

/// A sheet that hitches while it rises: the app's first frames of it come, then nothing for longer than the settle's
/// quiet while the app builds the rest, and the title is in the tree long before the button (D361).
fn sheet_that_hitches(fake: &Arc<FakeDevice>, hitch_ms: u64) {
    let title = node(
        "android.widget.TextView",
        "Delayed sheet",
        [0, 700, 360, 740],
        "vVe",
        false,
        9,
    );
    let button = node(
        "android.widget.Button",
        "Close sheet",
        [0, 740, 360, 790],
        "vVe",
        true,
        10,
    );
    draws(fake, 30, press(DEAD), None);
    draws(
        fake,
        1000,
        vec![
            vec![(ELSEWHERE, 140)],
            vec![(ELSEWHERE, 160)],
            vec![(ELSEWHERE, 180)],
        ],
        Some(screen(std::slice::from_ref(&title), None)),
    );
    draws(
        fake,
        1000 + hitch_ms,
        vec![
            vec![(ELSEWHERE, 120)],
            vec![(ELSEWHERE, 160)],
            vec![(ELSEWHERE, 180)],
        ],
        Some(screen(&[title, button], None)),
    );
}

#[tokio::test(start_paused = true)]
async fn on_android_a_sheet_that_hitches_while_it_rises_is_listed_whole() {
    let (d, fake, _home) = setup_on(screen(&[], None), EMULATOR.into());
    started(&d, &fake).await;
    sheet_that_hitches(&fake, 400);
    let r = tap(&d, json!({"text": "Dead"})).await;
    let text = r["observation"]["text"].as_str().unwrap();
    assert!(
        text.contains("Delayed sheet") && text.contains("Close sheet"),
        "{r}"
    );
}

#[tokio::test(start_paused = true)]
async fn on_android_a_screen_that_keeps_changing_without_frames_says_it_is_still_animating() {
    let (d, fake, _home) = setup_on(screen(&[], None), EMULATOR.into());
    started(&d, &fake).await;
    draws(&fake, 30, press(DEAD), None);
    for i in 0..30u64 {
        let moving = node(
            "android.widget.TextView",
            "Delayed sheet",
            [0, 700 + i as i32, 360, 740 + i as i32],
            "vVe",
            false,
            9,
        );
        let frames = if i == 0 {
            vec![vec![(ELSEWHERE, 120)], vec![(ELSEWHERE, 180)]]
        } else {
            vec![]
        };
        draws(&fake, 1000 + i * 100, frames, Some(screen(&[moving], None)));
    }
    let r = tap(&d, json!({"text": "Dead"})).await;
    assert!(
        r["observation"]["text"]
            .as_str()
            .unwrap()
            .contains("Delayed sheet"),
        "{r}"
    );
    assert_eq!(r["settled"], false, "{r}");
}

#[tokio::test(start_paused = true)]
async fn on_android_a_control_that_draws_no_press_waits_for_its_late_sheet() {
    let (d, fake, _home) = setup_on(screen(&[], None), EMULATOR.into());
    started(&d, &fake).await;
    sheet_after_nothing(&fake);
    let r = tap(&d, json!({"text": "Dead"})).await;
    assert!(
        r["observation"]["text"]
            .as_str()
            .unwrap()
            .contains("Delayed sheet"),
        "{r}"
    );
}

#[tokio::test(start_paused = true)]
async fn on_android_a_press_the_settle_did_not_count_still_waits_for_its_late_sheet() {
    let (d, fake, _home) = setup_on(screen(&[], None), EMULATOR.into());
    started(&d, &fake).await;
    draws_shown(&fake, 30, press(DEAD), None, true);
    sheet_after_nothing(&fake);
    let r = tap(&d, json!({"text": "Dead"})).await;
    assert!(
        r["observation"]["text"]
            .as_str()
            .unwrap()
            .contains("Delayed sheet"),
        "{r}"
    );
}

#[tokio::test(start_paused = true)]
async fn on_android_a_tap_on_blank_space_keeps_its_timing() {
    let (d, fake, _home) = setup_on(screen(&[], None), EMULATOR.into());
    started(&d, &fake).await;
    sheet_after_nothing(&fake);
    let r = tap(&d, json!({"point": {"x": 180.0, "y": 730.0}})).await;
    assert_eq!(r["changed"], false, "{r}");
    assert!(r["settle_ms"].as_u64().unwrap() < 700, "{r}");
}

#[tokio::test(start_paused = true)]
async fn on_android_a_control_that_drew_nothing_says_how_long_it_watched() {
    let (d, fake, _home) = setup_on(screen(&[], None), EMULATOR.into());
    started(&d, &fake).await;
    let r = tap(&d, json!({"text": "Dead"})).await;
    assert_eq!(r["changed"], false, "{r}");
    assert!(r.get("nochange").is_none(), "{r}");
    assert!(r["settle_ms"].as_u64().unwrap() >= 1200, "{r}");
}

#[tokio::test(start_paused = true)]
async fn on_android_the_observation_counts_the_time_watched_as_the_reply_does() {
    let (d, fake, _home) = setup_on(screen(&[], None), EMULATOR.into());
    started(&d, &fake).await;
    let r = tap(&d, json!({"text": "Dead"})).await;
    assert_eq!(r["observation"]["settle_ms"], r["settle_ms"], "{r}");
}

#[tokio::test(start_paused = true)]
async fn on_android_a_press_that_nothing_follows_says_how_long_it_watched() {
    let (d, fake, _home) = setup_on(screen(&[], None), EMULATOR.into());
    started(&d, &fake).await;
    draws(&fake, 30, press(DEAD), None);
    let r = tap(&d, json!({"text": "Dead"})).await;
    assert_eq!(r["nochange"], json!({"reason": "pressed"}), "{r}");
    assert!(r["settle_ms"].as_u64().unwrap() >= 1200, "{r}");
}

/// A sheet whose first frame comes `at` ms into the tap.
fn sheet_at(fake: &Arc<FakeDevice>, at: u64) {
    let sheet = node(
        "android.widget.TextView",
        "Delayed sheet",
        [0, 700, 360, 760],
        "vVe",
        false,
        9,
    );
    draws(
        fake,
        at,
        vec![
            vec![(ELSEWHERE, 140)],
            vec![(ELSEWHERE, 180)],
            vec![(ELSEWHERE, 180)],
        ],
        Some(screen(&[sheet], None)),
    );
}

/// On the API 37 emulator under load the press's frames reached the daemon 1.3 to 2.5 s after the tap, which the
/// app logged within 80 ms: after the first window, inside the late wait (D296).
const LATE_PRESS_MS: u64 = 700;

#[tokio::test(start_paused = true)]
async fn on_android_a_press_drawn_after_the_first_window_is_no_change() {
    let (d, fake, _home) = setup_on(screen(&[], None), EMULATOR.into());
    started(&d, &fake).await;
    draws(&fake, LATE_PRESS_MS, press(DEAD), None);
    let r = tap(&d, json!({"text": "Dead"})).await;
    assert_eq!(r["changed"], false, "{r}");
    assert_eq!(r["observation"]["changed"], false, "{r}");
    assert_eq!(r["nochange"], json!({"reason": "pressed"}), "{r}");
}

/// Pixels alone cannot tell a ripple still showing in a video that lags from a control that redrew itself: both say
/// what they drew.
#[tokio::test(start_paused = true)]
async fn on_android_a_late_press_still_drawn_when_the_wait_ends_says_what_it_drew() {
    let (d, fake, _home) = setup_on(screen(&[], None), EMULATOR.into());
    started(&d, &fake).await;
    draws(
        &fake,
        LATE_PRESS_MS,
        vec![vec![(DEAD, 140)], vec![(DEAD, 180)]],
        None,
    );
    let r = tap(&d, json!({"text": "Dead"})).await;
    assert_eq!(r["nochange"]["reason"], "drew", "{r}");
}

#[tokio::test(start_paused = true)]
async fn on_android_a_press_counted_in_the_first_window_with_nothing_after_is_no_change() {
    let (d, fake, _home) = setup_on(screen(&[], None), EMULATOR.into());
    started(&d, &fake).await;
    draws(&fake, 30, press(DEAD), None);
    let r = tap(&d, json!({"text": "Dead"})).await;
    assert_eq!(r["changed"], false, "{r}");
    assert_eq!(r["observation"]["changed"], false, "{r}");
    assert_eq!(r["nochange"], json!({"reason": "pressed"}), "{r}");
}

#[tokio::test(start_paused = true)]
async fn on_android_a_canvas_that_draws_after_the_first_window_and_stays_drawn_gives_the_area() {
    let (d, fake, _home) = setup_on(screen(&[], None), EMULATOR.into());
    started(&d, &fake).await;
    draws(&fake, LATE_PRESS_MS, vec![vec![(CANVAS, 200)]], None);
    let r = tap(&d, json!({"text": "Canvas"})).await;
    assert_eq!(r["nochange"]["reason"], "drew", "{r}");
    assert_eq!(r["nochange"]["area_pt2"], 10_000.0, "{r}");
}

#[tokio::test(start_paused = true)]
async fn on_android_a_sheet_that_rises_while_a_late_press_fades_is_in_the_reply() {
    let (d, fake, _home) = setup_on(screen(&[], None), EMULATOR.into());
    started(&d, &fake).await;
    draws(&fake, LATE_PRESS_MS, press(DEAD), None);
    sheet_at(&fake, LATE_PRESS_MS + 60);
    let r = tap(&d, json!({"text": "Dead"})).await;
    assert_eq!(r["changed"], true, "{r}");
    assert!(r.get("nochange").is_none(), "{r}");
    assert!(
        r["observation"]["text"]
            .as_str()
            .unwrap()
            .contains("Delayed sheet"),
        "{r}"
    );
}

#[tokio::test(start_paused = true)]
async fn on_android_a_sheet_that_rises_after_a_late_press_faded_is_in_the_reply() {
    let (d, fake, _home) = setup_on(screen(&[], None), EMULATOR.into());
    started(&d, &fake).await;
    draws(&fake, LATE_PRESS_MS, press(DEAD), None);
    sheet_at(&fake, 1150);
    let r = tap(&d, json!({"text": "Dead"})).await;
    assert_eq!(r["changed"], true, "{r}");
    assert!(
        r["observation"]["text"]
            .as_str()
            .unwrap()
            .contains("Delayed sheet"),
        "{r}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_pressed_button_that_then_changes_the_screen_has_no_reason() {
    let (d, fake, _home) = setup(screen(&[], None));
    started(&d, &fake).await;
    let done = node(
        "android.widget.TextView",
        "Saved",
        [0, 700, 360, 760],
        "vVe",
        false,
        9,
    );
    draws(&fake, 30, press(DEAD), Some(screen(&[done], None)));
    let r = tap(&d, json!({"text": "Dead"})).await;
    assert!(r.get("nochange").is_none(), "{r}");
    assert!(
        r["observation"]["text"].as_str().unwrap().contains("Saved"),
        "{r}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_tap_at_a_disabled_button_says_it_is_disabled() {
    let (d, fake, _home) = setup(screen(&[], None));
    started(&d, &fake).await;
    let r = tap(&d, json!({"point": {"x": 180.0, "y": 230.0}})).await;
    assert_eq!(r["nochange"]["reason"], "disabled", "{r}");
    assert!(r["nochange"]["ref"].is_string(), "{r}");
}

#[tokio::test(start_paused = true)]
async fn a_button_drawn_under_a_tappable_cover_is_not_tapped_by_name() {
    let (d, fake, _home) = setup(screen(&[], None));
    started(&d, &fake).await;
    let e = d
        .call(
            "default",
            "act",
            json!({"action": {"kind": "tap", "target": {"text": "Covered"}}}),
        )
        .await
        .expect_err("covered");
    assert!(
        e.message.contains("under the Cookie notice"),
        "{}",
        e.message
    );
}

#[tokio::test(start_paused = true)]
async fn a_button_under_a_tappable_cover_names_the_cover() {
    let mut nodes = screen(&[], None);
    for n in &mut nodes.nodes {
        if n.label.as_deref() == Some("Cookie notice") {
            n.drawing = Some(2);
        }
    }
    let (d, fake, _home) = setup(nodes);
    started(&d, &fake).await;
    let r = tap(&d, json!({"text": "Covered"})).await;
    assert_eq!(r["nochange"]["reason"], "covered", "{r}");
    assert_eq!(r["nochange"]["label"], "Cookie notice", "{r}");
}

#[tokio::test(start_paused = true)]
async fn a_button_under_a_cover_that_takes_no_taps_is_not_covered() {
    let (d, fake, _home) = setup(screen(&[], None));
    started(&d, &fake).await;
    let r = tap(&d, json!({"text": "Under glass"})).await;
    assert!(r.get("nochange").is_none(), "{r}");
    assert_eq!(r["changed"], false, "{r}");
}

#[tokio::test(start_paused = true)]
async fn a_canvas_that_changes_only_pixels_gives_the_area_as_a_receipt() {
    let (d, fake, _home) = setup(screen(&[], None));
    started(&d, &fake).await;
    draws(&fake, 30, vec![vec![(CANVAS, 200)]], None);
    let r = tap(&d, json!({"text": "Canvas"})).await;
    assert_eq!(r["nochange"]["reason"], "drew", "{r}");
    assert_eq!(r["nochange"]["area_pt2"], 10_000.0, "{r}");
}

#[tokio::test(start_paused = true)]
async fn pixels_that_change_outside_the_element_too_give_no_reason() {
    let (d, fake, _home) = setup(screen(&[], None));
    started(&d, &fake).await;
    draws(&fake, 30, vec![vec![(CANVAS, 200), (ELSEWHERE, 200)]], None);
    let r = tap(&d, json!({"text": "Canvas"})).await;
    assert!(r.get("nochange").is_none(), "{r}");
}

#[tokio::test(start_paused = true)]
async fn a_tap_while_the_system_says_the_app_is_not_responding_quotes_it() {
    let (d, fake, _home) = setup(screen(&[], Some("Testbed isn't responding")));
    started(&d, &fake).await;
    let r = tap(&d, json!({"text": "Dead"})).await;
    assert_eq!(
        r["nochange"],
        json!({"reason": "not_responding", "said": "Testbed isn't responding"}),
        "{r}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_tap_with_nothing_to_show_keeps_the_reply_it_had() {
    let (d, fake, _home) = setup(screen(&[], None));
    started(&d, &fake).await;
    let r = tap(&d, json!({"text": "Dead"})).await;
    assert!(r.get("nochange").is_none(), "{r}");
    assert_eq!(r["changed"], false, "{r}");
}

fn page_of(package: &str, text: &str) -> RawTree {
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"{package}","bounds":[0,0,360,800],"layer":1}}],"nodes":[{{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},{{"p":0,"w":1,"cls":"android.widget.TextView","text":"{text}","b":[0,100,360,160],"f":"vVe"}}]}}"#
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

async fn open_from_another_app(arrives_at: Option<u64>) -> Value {
    let (d, fake, _home) = setup_on(screen(&[], None), EMULATOR.into());
    fake.set_foreground(Some(AppId("com.example".into())));
    fake.set_url_handler(Some(AppId("org.browser".into())));
    started(&d, &fake).await;
    if let Some(at) = arrives_at {
        draws(
            &fake,
            at,
            vec![vec![(ELSEWHERE, 150)]],
            Some(page_of("org.browser", "Example Domain")),
        );
    }
    d.call(
        "default",
        "act",
        json!({"action": {"kind": "open", "url": "https://example.com"}}),
    )
    .await
    .unwrap_or_else(|e| panic!("act failed: {e:?}"))
}

/// A link opened from another app: the app that handles it drew 5 s after the call, and the reply listed the app that
/// was in front before it (D511).
#[tokio::test(start_paused = true)]
async fn on_android_an_open_waits_for_the_app_that_handles_the_link_to_draw() {
    let r = open_from_another_app(Some(5000)).await;
    let text = r["observation"]["text"].as_str().unwrap();
    assert!(text.contains("Example Domain"), "{r}");
    assert!(!r["summary"].as_str().unwrap().contains("not drawn"), "{r}");
}

#[tokio::test(start_paused = true)]
async fn on_android_an_open_whose_app_never_draws_says_the_old_app_is_still_shown() {
    let r = open_from_another_app(None).await;
    let summary = r["summary"].as_str().unwrap();
    assert!(
        summary.contains("org.browser has not drawn yet")
            && summary.contains("com.example is still shown"),
        "{r}"
    );
}

/// Decision D1188: a batch step that changed nothing says why, in the words a single tap uses.
#[tokio::test(start_paused = true)]
async fn a_batch_step_that_changed_nothing_says_why_as_a_tap_does() {
    let mut nodes = screen(&[], None);
    for n in &mut nodes.nodes {
        if n.label.as_deref() == Some("Cookie notice") {
            n.drawing = Some(2);
        }
    }
    let (d, fake, _home) = setup(nodes);
    started(&d, &fake).await;
    let r = d
        .call(
            "default",
            "batch",
            json!({"steps": [
                {"kind": "tap", "target": {"text": "Covered"}},
                {"kind": "tap", "target": {"point": {"x": 180.0, "y": 230.0}}},
            ]}),
        )
        .await
        .unwrap_or_else(|e| panic!("batch failed: {e:?}"));
    assert_eq!(r["steps"][0]["nochange"]["reason"], "covered", "{r}");
    assert_eq!(r["steps"][0]["nochange"]["label"], "Cookie notice", "{r}");
    assert_eq!(r["steps"][1]["nochange"]["reason"], "disabled", "{r}");
}
