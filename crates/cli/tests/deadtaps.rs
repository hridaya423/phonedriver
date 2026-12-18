//! Decision D246: on a Simulator, whose frames come from its screen buffer, a tap after which nothing was drawn
//! claims no change, and several such taps in a row on different elements name the suspicion that touches are not
//! arriving.

use crate::fakes::OneDevice;

use std::sync::Arc;
use std::time::Duration;

use phonedriver::daemon::{Config, Daemon};
use phonedriver_core::device::FrameRef;
use phonedriver_core::geometry::{Rect, Scale};
use phonedriver_core::motion::{Cells, Picture};
use phonedriver_core::raw::RawTree;
use phonedriver_core::testing::FakeDevice;
use serde_json::{Value, json};

fn screen(title: &str) -> RawTree {
    let button = |text: &str, y: i32| {
        format!(
            r#"{{"p":0,"w":1,"cls":"android.widget.Button","text":"{text}","b":[0,{y},360,{}],"f":"vVe","a":["tap"]}}"#,
            y + 60
        )
    };
    let nodes = [
        r#"{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}"#
            .to_string(),
        format!(
            r#"{{"p":0,"w":1,"cls":"android.widget.TextView","text":"{title}","b":[0,20,360,60],"f":"vVe"}}"#
        ),
        button("B1", 100),
        button("B2", 200),
        button("B3", 300),
        button("B4", 400),
    ];
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800],"layer":1}}],"nodes":[{}]}}"#,
        nodes.join(",")
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

fn alert_screen() -> RawTree {
    let json = r#"{"windows":[{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800],"layer":1}],"nodes":[
        {"p":-1,"w":1,"cls":"XCUIElementTypeApplication","b":[0,0,360,800],"f":"vVe"},
        {"p":0,"w":1,"cls":"XCUIElementTypeAlert","text":"Testbed alert","b":[40,300,320,500],"f":"vVe"},
        {"p":1,"w":1,"cls":"XCUIElementTypeButton","text":"B1","b":[200,420,320,480],"f":"vVe","a":["tap"]}]}"#;
    RawTree::from_ios_json(json).unwrap()
}

fn sheet_screen() -> RawTree {
    let json = r#"{"windows":[{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800],"layer":1}],"nodes":[
        {"p":-1,"w":1,"cls":"XCUIElementTypeApplication","b":[0,0,360,800],"f":"vVe"},
        {"p":0,"w":1,"cls":"XCUIElementTypeOther","text":"dismiss popup","b":[0,0,360,800],"f":"vVe"},
        {"p":1,"w":1,"cls":"XCUIElementTypeButton","text":"B1","b":[100,420,260,480],"f":"vVe","a":["tap"]}]}"#;
    RawTree::from_ios_json(json).unwrap()
}

fn setup(id: &str) -> (Arc<Daemon>, Arc<FakeDevice>, tempfile::TempDir) {
    let fake = Arc::new(
        FakeDevice::new(vec![screen("Home")])
            .with_motion()
            .with_id(id)
            .with_system_bars(vec![STATUS_BAR]),
    );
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

const COLS: usize = 90;

const STATUS_BAR: Rect = Rect {
    x: 0.0,
    y: 0.0,
    w: 360.0,
    h: 40.0,
};
const ROWS: usize = 200;

/// The frame store's part: shows a picture whose rows above `rows_pt` points changed to the tracker, then the frame.
fn frame(fake: &FakeDevice, rows_pt: f32) {
    frame_of(
        fake,
        Rect {
            x: 0.0,
            y: 0.0,
            w: 360.0,
            h: rows_pt,
        },
    );
}

/// A frame in which `changed` changed.
fn frame_of(fake: &FakeDevice, changed: Rect) {
    let cells = Cells::of_rect(COLS, ROWS, 4.0, changed);
    let level = SEQ.with(|n| (n.get() * 40 % 200) as u8);
    let tracker = fake.tracker().unwrap();
    tracker.show(Arc::new(Picture {
        cols: COLS,
        rows: ROWS,
        sample_pt: 4.0,
        luma: (0..COLS * ROWS)
            .map(|i| {
                if cells.get(i % COLS, i / COLS) {
                    level
                } else {
                    100
                }
            })
            .collect(),
    }));
    tracker.observe(&cells);
    let area = cells.count() as f32 * 16.0;
    fake.push_frame(FrameRef {
        seq: SEQ.with(|n| n.replace(n.get() + 1)),
        shown_by: None,
        device_us: None,
        changed_area_pt2: area,
        changed_box: (area > 0.0).then_some(changed),
    });
}

async fn started(d: &Daemon, fake: &FakeDevice) {
    frame(fake, 0.0);
    frame(fake, 0.0);
    d.call("default", "snapshot", json!({})).await.unwrap();
}

async fn tap(d: &Daemon, text: &str) -> Value {
    d.call(
        "default",
        "act",
        json!({"action": {"kind": "tap", "target": {"text": text}}}),
    )
    .await
    .unwrap_or_else(|e| panic!("act failed: {e:?}"))
}

/// The screen changes by itself between two calls, as an app the agent did not start comes to the front.
async fn changes_by_itself(fake: &Arc<FakeDevice>, title: &str) {
    fake.set_tree(screen(title));
    frame(fake, 800.0);
    tokio::time::sleep(Duration::from_millis(400)).await;
}

#[tokio::test(start_paused = true)]
async fn a_tap_after_which_nothing_was_drawn_does_not_claim_the_change_that_came_before_it() {
    let (d, fake, _home) = setup("sim:DEAD");
    started(&d, &fake).await;
    changes_by_itself(&fake, "Settings").await;
    let r = tap(&d, "B1").await;
    assert_eq!(r["changed"], false, "{r}");
    assert_eq!(r["nochange"], json!({"reason": "before"}), "{r}");
    assert!(
        r["observation"]["text"]
            .as_str()
            .unwrap()
            .contains("Settings"),
        "{r}"
    );
}

#[tokio::test(start_paused = true)]
async fn three_taps_on_different_elements_that_draw_nothing_name_the_suspicion_on_the_third() {
    let (d, fake, _home) = setup("sim:DEAD");
    started(&d, &fake).await;
    let one = tap(&d, "B1").await;
    let two = tap(&d, "B2").await;
    let three = tap(&d, "B3").await;
    assert!(one.get("untouched").is_none(), "{one}");
    assert!(two.get("untouched").is_none(), "{two}");
    assert_eq!(
        three["untouched"],
        json!({"taps": 3, "device": "sim:DEAD"}),
        "{three}"
    );
    let four = tap(&d, "B4").await;
    assert_eq!(four["untouched"]["taps"], 4, "{four}");
}

/// The status bar's clock turns over during a tap the Simulator dropped: run 2's tap 2 of D270's final gates answered
/// `no element changed` so (decision D277).
#[tokio::test(start_paused = true)]
async fn a_change_wholly_inside_the_status_bar_is_not_the_taps() {
    let (d, fake, _home) = setup("sim:DEAD");
    started(&d, &fake).await;
    let tick = fake.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(400)).await;
        frame(&tick, 32.0);
    });
    let r = tap(&d, "B1").await;
    assert_eq!(r["changed"], false, "{r}");
}

fn springboard() -> RawTree {
    let json = r#"{"windows":[{"id":1,"type":"application","package":"com.apple.springboard","bounds":[0,0,360,800],"layer":1}],"nodes":[
        {"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"},
        {"p":0,"w":1,"cls":"android.widget.Button","text":"Contacts","b":[20,100,100,180],"f":"vVe","a":["tap"]},
        {"p":0,"w":1,"cls":"android.widget.Button","text":"Testbed","b":[120,100,200,180],"f":"vVe","a":["tap"]}]}"#;
    RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap()
}

/// A launch of `com.example` back onto the screen the agent last saw, whose `simctl launch` lasts 700 ms. Unless
/// `in_front`, the app had quit and the home screen was up. With `drawn`, the screen draws the app coming up for the
/// launch's first 600 ms and is still after.
async fn launch(id: &str, in_front: bool, drawn: bool) -> Value {
    let (d, fake, _home) = setup(id);
    fake.install(&[("com.example", "Example")]);
    if in_front {
        use phonedriver_core::device::DeviceApps as _;
        fake.launch(
            &phonedriver_core::device::AppId("com.example".into()),
            false,
        )
        .await
        .unwrap();
    }
    started(&d, &fake).await;
    if !in_front {
        fake.set_tree(springboard());
    }
    fake.on_launch(|_| Some(vec![screen("Home")]));
    fake.launch_lasts(Duration::from_millis(700));
    if drawn {
        let drawing = fake.clone();
        tokio::spawn(async move {
            for _ in 0..12 {
                tokio::time::sleep(Duration::from_millis(50)).await;
                frame(&drawing, 800.0);
            }
            for _ in 0..4 {
                tokio::time::sleep(Duration::from_millis(50)).await;
                frame(&drawing, 0.0);
            }
        });
    }
    d.call(
        "default",
        "act",
        json!({"action": {"kind": "launch", "app": "Example"}}),
    )
    .await
    .unwrap()
}

/// On an iPhone 17 Pro Simulator (iOS 26.5) a launch back onto the screen last seen waited out its 3 s window: the app
/// drew while `simctl launch` ran and its content was read, those frames never reached the settle, and the tree was
/// the one the agent had (decision D293).
#[tokio::test(start_paused = true)]
async fn a_simulator_launch_ends_on_the_drawing_it_made_while_it_ran() {
    let r = launch("sim:LAUNCH", false, true).await;
    assert_eq!(
        r["observation"]["header"]["app"]["id"], "com.example",
        "{r}"
    );
    assert_eq!(r["changed"], true, "{r}");
    assert!(r["settle_ms"].as_u64().unwrap() < 1500, "{r}");
}

/// A sheet or alert takes a touch only after it has been presented: the reply to the tap that put it up comes later than
/// one that put up an ordinary screen (350 ms here).
#[tokio::test(start_paused = true)]
async fn a_tap_that_puts_up_a_modal_replies_only_after_it_takes_touches() {
    async fn took(next: RawTree) -> Duration {
        let (d, fake, _home) = setup("sim:DEAD");
        started(&d, &fake).await;
        let (f, at) = (fake.clone(), tokio::time::Instant::now());
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(30)).await;
            f.set_tree(next);
            frame(&f, 40.0);
        });
        tap(&d, "B1").await;
        at.elapsed()
    }
    let plain = took(screen("Saved")).await;
    for modal in [alert_screen(), sheet_screen()] {
        let with = took(modal).await;
        assert!(
            with >= Duration::from_millis(1900),
            "{with:?}, 1.55 s without the wait"
        );
        assert!(plain < Duration::from_millis(1000), "{plain:?}");
    }
}

fn form(error: bool, email: &str) -> RawTree {
    let mut nodes = vec![
        r#"{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}"#
            .to_string(),
        format!(
            r#"{{"p":0,"w":1,"cls":"android.widget.EditText","desc":"Email","text":"{email}","b":[0,100,360,160],"f":"vVeEF","a":["tap"]}}"#
        ),
        r#"{"p":0,"w":1,"cls":"android.widget.Button","text":"Create","b":[0,300,360,360],"f":"vVe","a":["tap"]}"#
            .to_string(),
    ];
    if error {
        nodes.push(
            r#"{"p":0,"w":1,"cls":"android.widget.TextView","text":"Enter an email","b":[0,200,360,240],"f":"vVe"}"#
                .to_string(),
        );
    }
    RawTree::from_android_json(
        &format!(
            r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800],"layer":1}}],"nodes":[{}]}}"#,
            nodes.join(",")
        ),
        Scale { density: 1.0 },
    )
    .unwrap()
}

async fn batch(d: &Daemon, steps: Value) -> Value {
    d.call("default", "batch", json!({"steps": steps}))
        .await
        .unwrap_or_else(|e| panic!("batch failed: {e:?}"))
}

/// A step that typed something the screen shows, then a tap the app drew a press for and answered with nothing: the
/// batch's own diff is not empty, so the tap's step carries the mark.
#[tokio::test(start_paused = true)]
async fn a_dead_tap_after_a_step_that_changed_the_screen_is_marked_on_its_own_step() {
    let fake = Arc::new(
        FakeDevice::new(vec![form(true, "")])
            .with_motion()
            .with_id("android:emulator-5554"),
    );
    let home = tempfile::tempdir().unwrap();
    let d = Daemon::new(
        Arc::new(OneDevice(fake.clone())),
        Config {
            home: home.path().to_path_buf(),
        },
    );
    started(&d, &fake).await;
    let weak = Arc::downgrade(&fake);
    fake.on_gesture(move |_| {
        let fake = weak.upgrade()?;
        frame(&fake, 40.0);
        None
    });
    fake.on_text(|_| Some(vec![form(false, "a@b.co")]));
    let r = batch(
        &d,
        json!([
            {"kind": "type", "text": "a@b.co", "into": {"text": "Email"}},
            {"kind": "tap", "target": {"text": "Create"}},
        ]),
    )
    .await;
    assert_eq!(r["steps"][0]["redrawn"], Value::Null, "{r}");
    assert_eq!(r["steps"][1]["redrawn"], true, "{r}");
    assert!(
        !r["observation"]["text"].as_str().unwrap().is_empty(),
        "{r}"
    );
}

fn page(name: &str, labels: [&str; 4]) -> RawTree {
    let mut nodes = vec![
        r#"{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}"#
            .to_string(),
        format!(
            r#"{{"p":0,"w":1,"cls":"android.widget.TextView","text":"{name}","b":[0,20,360,60],"f":"vVe"}}"#
        ),
    ];
    for (i, l) in labels.iter().enumerate() {
        nodes.push(format!(
            r#"{{"p":0,"w":1,"cls":"android.widget.Button","text":"{l}","b":[0,{},360,{}],"f":"vVe","a":["tap"]}}"#,
            100 + i * 100,
            160 + i * 100
        ));
    }
    RawTree::from_android_json(
        &format!(
            r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800],"layer":1}}],"nodes":[{}]}}"#,
            nodes.join(",")
        ),
        Scale { density: 1.0 },
    )
    .unwrap()
}

const A: [&str; 4] = ["Apple", "Apricot", "Avocado", "Almond"];
const B: [&str; 4] = ["Banana", "Blueberry", "Beet", "Brioche"];
const C: [&str; 4] = ["Cherry", "Cocoa", "Carrot", "Cashew"];

/// A batch of two taps shows the agent only the screen it ended on: the screen in the middle was never seen, so a
/// later back to it is a screen the agent has not been shown whole, not "back".
#[tokio::test(start_paused = true)]
async fn a_screen_only_a_batch_passed_through_is_not_told_as_back() {
    let fake = Arc::new(
        FakeDevice::new(vec![page("A", A)])
            .with_motion()
            .with_id("android:emulator-5554"),
    );
    let home = tempfile::tempdir().unwrap();
    let d = Daemon::new(
        Arc::new(OneDevice(fake.clone())),
        Config {
            home: home.path().to_path_buf(),
        },
    );
    started(&d, &fake).await;
    let weak = Arc::downgrade(&fake);
    let taps = std::sync::atomic::AtomicUsize::new(0);
    fake.on_gesture(move |_| {
        let fake = weak.upgrade()?;
        frame(&fake, 40.0);
        match taps.fetch_add(1, std::sync::atomic::Ordering::SeqCst) {
            0 => Some(vec![page("B", B)]),
            1 => Some(vec![page("C", C)]),
            _ => None,
        }
    });
    let r = batch(
        &d,
        json!([
            {"kind": "tap", "target": {"text": "Apple"}},
            {"kind": "tap", "target": {"text": "Banana"}},
        ]),
    )
    .await;
    assert_eq!(r["observation"]["kind"], "full", "{r}");
    fake.set_tree(page("B", B));
    frame(&fake, 800.0);
    tokio::time::sleep(Duration::from_millis(400)).await;
    let back = d
        .call(
            "default",
            "act",
            json!({"action": {"kind": "press", "key": "back"}}),
        )
        .await
        .unwrap();
    let text = back["observation"]["text"].as_str().unwrap();
    assert_eq!(back["observation"]["kind"], "full", "{back}");
    assert!(!text.contains("is back"), "{back}");
    assert!(text.contains("Banana"), "{back}");
}
