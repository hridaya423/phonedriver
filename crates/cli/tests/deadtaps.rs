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

fn page_screen() -> RawTree {
    let rows: String = (0..8)
        .map(|i| {
            format!(
                r#",{{"p":0,"w":1,"cls":"XCUIElementTypeButton","text":"Row {i}","b":[0,{},360,{}],"f":"vVe","a":["tap"]}}"#,
                100 + i * 60,
                150 + i * 60
            )
        })
        .collect();
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800],"layer":1}}],"nodes":[
        {{"p":-1,"w":1,"cls":"XCUIElementTypeApplication","b":[0,0,360,800],"f":"vVe"}},
        {{"p":0,"w":1,"cls":"XCUIElementTypeButton","text":"B1","b":[0,20,360,60],"f":"vVe","a":["tap"]}}{rows}]}}"#
    );
    RawTree::from_ios_json(&json).unwrap()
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

/// The tap draws and changes the tree, `after` ms into the action.
fn answers(fake: &Arc<FakeDevice>, after: u64, title: &str) {
    let (fake, title) = (fake.clone(), title.to_string());
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(after)).await;
        fake.set_tree(screen(&title));
        frame(&fake, 40.0);
    });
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
async fn a_tap_that_draws_its_change_keeps_its_reply() {
    let (d, fake, _home) = setup("sim:DEAD");
    started(&d, &fake).await;
    changes_by_itself(&fake, "Settings").await;
    answers(&fake, 30, "Saved");
    let r = tap(&d, "B1").await;
    assert_eq!(r["changed"], true, "{r}");
    assert!(r.get("nochange").is_none(), "{r}");
    assert!(r.get("untouched").is_none(), "{r}");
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

#[tokio::test(start_paused = true)]
async fn a_tap_that_draws_ends_the_suspicion() {
    let (d, fake, _home) = setup("sim:DEAD");
    started(&d, &fake).await;
    tap(&d, "B1").await;
    tap(&d, "B2").await;
    answers(&fake, 30, "Saved");
    let drew = tap(&d, "B3").await;
    assert!(drew.get("untouched").is_none(), "{drew}");
    let next = tap(&d, "B4").await;
    assert!(next.get("untouched").is_none(), "{next}");
}

#[tokio::test(start_paused = true)]
async fn the_same_element_tapped_again_and_again_is_an_app_that_ignores_it() {
    let (d, fake, _home) = setup("sim:DEAD");
    started(&d, &fake).await;
    for _ in 0..4 {
        let r = tap(&d, "B1").await;
        assert!(r.get("untouched").is_none(), "{r}");
    }
}

#[tokio::test(start_paused = true)]
async fn an_android_device_keeps_its_replies() {
    let (d, fake, _home) = setup("android:emulator-5554");
    started(&d, &fake).await;
    changes_by_itself(&fake, "Settings").await;
    let r = tap(&d, "B1").await;
    assert_eq!(r["changed"], true, "{r}");
    assert!(r.get("nochange").is_none(), "{r}");
    tap(&d, "B2").await;
    let three = tap(&d, "B3").await;
    assert!(three.get("untouched").is_none(), "{three}");
}

/// The app adds an element to its tree and draws nothing, as Settings added a `Toolbar` group (decision D260).
#[tokio::test(start_paused = true)]
async fn a_tree_change_with_nothing_drawn_is_shown_and_not_credited_to_the_tap() {
    let (d, fake, _home) = setup("sim:DEAD");
    started(&d, &fake).await;
    fake.set_tree(screen("Toolbar"));
    let one = tap(&d, "B1").await;
    assert_eq!(one["changed"], false, "{one}");
    assert_eq!(one["nochange"], json!({"reason": "undrawn"}), "{one}");
    assert!(
        one["observation"]["text"]
            .as_str()
            .unwrap()
            .contains("Toolbar"),
        "{one}"
    );
    tap(&d, "B2").await;
    let three = tap(&d, "B3").await;
    assert_eq!(three["untouched"]["taps"], 3, "{three}");
}

/// The screen draws by itself from before the tap until after it, as Settings on its first launch (decision D260).
#[tokio::test(start_paused = true)]
async fn a_tap_on_a_screen_already_changing_says_so_and_leaves_the_count_alone() {
    let (d, fake, _home) = setup("sim:DEAD");
    started(&d, &fake).await;
    tap(&d, "B1").await;
    tap(&d, "B2").await;
    let drawing = {
        let fake = fake.clone();
        tokio::spawn(async move {
            fake.set_tree(screen("Settings"));
            for _ in 0..90 {
                frame(&fake, 800.0);
                tokio::time::sleep(Duration::from_millis(16)).await;
            }
        })
    };
    tokio::time::sleep(Duration::from_millis(200)).await;
    let moving = tap(&d, "B3").await;
    assert_eq!(moving["moving"], true, "{moving}");
    assert!(moving.get("untouched").is_none(), "{moving}");
    drawing.await.unwrap();
    tokio::time::sleep(Duration::from_millis(400)).await;
    let next = tap(&d, "B4").await;
    assert_eq!(next["untouched"]["taps"], 3, "{next}");
}

fn web_page() -> RawTree {
    let json = r#"{"windows":[{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800],"layer":1}],"nodes":[
        {"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"},
        {"p":0,"w":1,"cls":"android.webkit.WebView","text":"Details","b":[0,0,360,700],"f":"vVe"},
        {"p":1,"w":1,"cls":"android.widget.TextView","text":"A second page","b":[0,20,360,60],"f":"vVe"}]}"#;
    RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap()
}

async fn back_on(first: RawTree) -> Value {
    let fake = Arc::new(
        FakeDevice::new(vec![first])
            .with_motion()
            .with_id("sim:DEAD")
            .with_back_via("edge-swipe"),
    );
    let home = tempfile::tempdir().unwrap();
    let d = Daemon::new(
        Arc::new(OneDevice(fake.clone())),
        Config {
            home: home.path().to_path_buf(),
        },
    );
    started(&d, &fake).await;
    d.call(
        "default",
        "act",
        json!({"action": {"kind": "press", "key": "back"}}),
    )
    .await
    .unwrap()
}

/// `back` with no back button sends an edge swipe, which a web view on an iOS 26.5 Simulator does not go back from
/// (decision D260).
#[tokio::test(start_paused = true)]
async fn a_back_swipe_over_a_web_view_that_changed_nothing_says_what_to_do_instead() {
    let r = back_on(web_page()).await;
    assert_eq!(r["summary"], "pressed back via edge-swipe", "{r}");
    assert_eq!(r["nochange"], json!({"reason": "web_back"}), "{r}");
    let native = back_on(screen("Home")).await;
    assert!(native.get("nochange").is_none(), "{native}");
}

/// A region that moves without end, as the testbed's loop screen, is named in `animating`; the reply does not say
/// again that the screen was already changing (decision D270).
#[tokio::test(start_paused = true)]
async fn a_screen_that_never_stops_moving_is_named_animating_and_not_already_changing() {
    let (d, fake, _home) = setup("sim:DEAD");
    started(&d, &fake).await;
    let drawing = {
        let fake = fake.clone();
        tokio::spawn(async move {
            for _ in 0..400 {
                frame(&fake, 300.0);
                tokio::time::sleep(Duration::from_millis(16)).await;
            }
        })
    };
    tokio::time::sleep(Duration::from_millis(500)).await;
    let press = {
        let fake = fake.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(30)).await;
            frame(&fake, 460.0);
        })
    };
    let r = tap(&d, "B4").await;
    press.await.unwrap();
    drawing.abort();
    assert!(!r["animating"].as_array().unwrap().is_empty(), "{r}");
    assert_eq!(r["changed"], true, "{r}");
    assert!(r.get("moving").is_none(), "{r}");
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

/// A tap in the status bar is answered by what is drawn there (decision D277).
#[tokio::test(start_paused = true)]
async fn a_tap_in_the_status_bar_counts_what_it_draws_there() {
    let (d, fake, _home) = setup("sim:DEAD");
    started(&d, &fake).await;
    let tick = fake.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(60)).await;
        frame(&tick, 32.0);
    });
    let r = d
        .call(
            "default",
            "act",
            json!({"action": {"kind": "tap", "target": {"point": {"x": 180.0, "y": 20.0}}}}),
        )
        .await
        .unwrap();
    assert_eq!(r["changed"], true, "{r}");
}

/// A tap whose only drawing is a navigation title at y 32 to 56, with `bars` as the device's.
async fn title_tap(bars: Vec<Rect>) -> Value {
    let fake = Arc::new(
        FakeDevice::new(vec![screen("Home")])
            .with_motion()
            .with_id("sim:IPAD")
            .with_system_bars(bars),
    );
    let home = tempfile::tempdir().unwrap();
    let d = Daemon::new(
        Arc::new(OneDevice(fake.clone())),
        Config {
            home: home.path().to_path_buf(),
        },
    );
    started(&d, &fake).await;
    let title = fake.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(80)).await;
        title.set_tree(screen("Renamed"));
        frame_of(
            &title,
            Rect {
                x: 100.0,
                y: 32.0,
                w: 160.0,
                h: 24.0,
            },
        );
    });
    tap(&d, "B1").await
}

/// An iPad's status bar is 24 points and its navigation bar starts under it: a tap that changes only the title is
/// the app's answer, drawn and credited (decision D283).
#[tokio::test(start_paused = true)]
async fn a_tap_that_changes_only_a_title_under_an_ipad_s_status_bar_is_credited() {
    let ipad = Rect {
        x: 0.0,
        y: 0.0,
        w: 360.0,
        h: 24.0,
    };
    let r = title_tap(vec![ipad]).await;
    assert_eq!(r["changed"], true, "{r}");
    assert!(r.get("nochange").is_none(), "{r}");
}

fn web_screen(readable: bool) -> RawTree {
    let field = if readable { r#""text":"Name","# } else { "" };
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800],"layer":1}}],"nodes":[
        {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},
        {{"p":0,"w":1,"cls":"android.webkit.WebView","b":[0,40,360,700],"f":"vVe"}},
        {{"p":1,"w":1,"cls":"android.widget.EditText",{field}"b":[16,100,344,140],"f":"vVe","a":["tap"]}},
        {{"p":0,"w":1,"cls":"android.widget.Button","text":"Taps","b":[0,740,90,800],"f":"vVe","a":["tap"]}}]}}"#
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

fn web_setup(id: &str, lags: bool) -> (Arc<Daemon>, Arc<FakeDevice>, tempfile::TempDir) {
    let fake = FakeDevice::new(vec![screen("Home")])
        .with_motion()
        .with_id(id);
    let fake = Arc::new(if lags { fake.with_web_page_lag() } else { fake });
    let home = tempfile::tempdir().unwrap();
    let d = Daemon::new(
        Arc::new(OneDevice(fake.clone())),
        Config {
            home: home.path().to_path_buf(),
        },
    );
    (d, fake, home)
}

/// The snapshot's text and how long it took.
async fn timed_snapshot(d: &Daemon) -> (String, Duration) {
    let t = tokio::time::Instant::now();
    let r = d.call("default", "snapshot", json!({})).await.unwrap();
    (
        r["text"].as_str().unwrap_or_default().to_string(),
        t.elapsed(),
    )
}

const UNREADABLE: &str = "the web view has no readable text";

/// The runner's first read after accessibility came on held the web view with nothing readable in it, and the page a
/// moment later (decisions D277, D283): on a device whose pages lag, the snapshot waits for it.
#[tokio::test(start_paused = true)]
async fn a_snapshot_of_a_web_view_whose_page_is_not_readable_yet_waits_for_it() {
    let (d, fake, _home) = web_setup("sim:WEB", true);
    started(&d, &fake).await;
    fake.set_trees(vec![web_screen(false), web_screen(false), web_screen(true)]);
    let (text, _) = timed_snapshot(&d).await;
    assert!(text.contains("\"Name\""), "{text}");
    assert!(!text.contains(UNREADABLE), "{text}");
}

/// A page that is one picture never gets text: the first snapshot waits once and says so, and coming back to the
/// page later in the session does not wait again (decision D283).
#[tokio::test(start_paused = true)]
async fn a_web_view_that_never_gets_text_is_waited_for_once_in_its_app() {
    let (d, fake, _home) = web_setup("sim:WEB", true);
    started(&d, &fake).await;
    fake.set_tree(web_screen(false));
    let (first, waited) = timed_snapshot(&d).await;
    assert!(first.contains(UNREADABLE), "{first}");
    assert!(waited >= Duration::from_secs(3), "{waited:?}");
    fake.set_tree(screen("Taps"));
    let (away, _) = timed_snapshot(&d).await;
    assert!(!away.contains(UNREADABLE), "{away}");
    fake.set_tree(web_screen(false));
    let (back, waited) = timed_snapshot(&d).await;
    assert!(back.contains(UNREADABLE), "{back}");
    assert!(waited < Duration::from_secs(1), "{waited:?}");
}

/// Only a device that says its pages lag waits: an Android device's empty web view answers at once, with no line
/// (decision D283).
#[tokio::test(start_paused = true)]
async fn an_android_device_s_empty_web_view_answers_at_once() {
    let (d, fake, _home) = web_setup("emulator-5554", false);
    started(&d, &fake).await;
    fake.set_tree(web_screen(false));
    let (text, took) = timed_snapshot(&d).await;
    assert!(!text.contains(UNREADABLE), "{text}");
    assert!(took < Duration::from_secs(1), "{took:?}");
}

fn springboard() -> RawTree {
    let json = r#"{"windows":[{"id":1,"type":"application","package":"com.apple.springboard","bounds":[0,0,360,800],"layer":1}],"nodes":[
        {"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"},
        {"p":0,"w":1,"cls":"android.widget.Button","text":"Contacts","b":[20,100,100,180],"f":"vVe","a":["tap"]},
        {"p":0,"w":1,"cls":"android.widget.Button","text":"Testbed","b":[120,100,200,180],"f":"vVe","a":["tap"]}]}"#;
    RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap()
}

/// `press home` with a tree that names the app being left until `flips_ms` after the press, while the screen draws
/// the home animation for 600 ms.
async fn home_press(id: &str, flips_ms: u64) -> Value {
    let (d, fake, _home) = setup(id);
    started(&d, &fake).await;
    let drawing = fake.clone();
    tokio::spawn(async move {
        for _ in 0..12 {
            tokio::time::sleep(Duration::from_millis(50)).await;
            frame(&drawing, 800.0);
        }
    });
    let flipping = fake.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(flips_ms)).await;
        flipping.set_tree(springboard());
    });
    d.call(
        "default",
        "act",
        json!({"action": {"kind": "press", "key": "home"}}),
    )
    .await
    .unwrap()
}

/// On an iPhone 17 Pro Simulator (iOS 26.5) the runner named Contacts the app in front for 1.0 to 1.2 s after a home
/// press whose animation had ended, and 3 of 30 replies said `no element changed` over the home screen (decision
/// D295).
#[tokio::test(start_paused = true)]
async fn a_home_press_on_a_simulator_waits_for_the_tree_to_leave_the_app() {
    let r = home_press("sim:HOME", 1200).await;
    assert_eq!(
        r["observation"]["header"]["app"]["id"], "com.apple.springboard",
        "{r}"
    );
    assert_eq!(r["changed"], true, "{r}");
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

/// A launch of the app already in front changes nothing, and waits as long as a tap on a control that drew nothing
/// (decisions D258, D293).
#[tokio::test(start_paused = true)]
async fn a_simulator_launch_of_the_app_in_front_waits_as_long_as_a_dead_tap() {
    let r = launch("sim:FRONT", true, false).await;
    let waited = r["settle_ms"].as_u64().unwrap();
    assert!((1250..3000).contains(&waited), "{r}");
}

/// On the API 37 emulator a launch of Contacts back onto its permission dialog waited out the 3 s window in 29 of 30
/// (decision D289).
#[tokio::test(start_paused = true)]
async fn an_android_emulator_launch_ends_on_the_drawing_it_made_while_it_ran() {
    let r = launch("android:emulator-5554", false, true).await;
    assert_eq!(
        r["observation"]["header"]["app"]["id"], "com.example",
        "{r}"
    );
    assert_eq!(r["changed"], true, "{r}");
    assert!(r["settle_ms"].as_u64().unwrap() < 1500, "{r}");
}

/// On the API 37 emulator every launch of the testbed, Settings and Contacts already in front waited out the 3 s
/// window, 30 of 30 each (decision D289).
#[tokio::test(start_paused = true)]
async fn an_android_emulator_launch_of_the_app_in_front_waits_as_long_as_a_dead_tap() {
    let r = launch("android:emulator-5554", true, false).await;
    let waited = r["settle_ms"].as_u64().unwrap();
    assert!((1250..3000).contains(&waited), "{r}");
}

/// The app's window with nothing in it yet: Flutter builds its accessibility tree after its first frame.
fn hollow() -> RawTree {
    let json = r#"{"windows":[{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800],"layer":1}],"nodes":[
        {"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}]}"#;
    RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap()
}

/// A launch whose app draws while it starts and lists its elements `listed` after the launch began, or never.
async fn launch_listing(id: &str, listed: Option<Duration>) -> Value {
    let (d, fake, _home) = setup(id);
    fake.install(&[("com.example", "Example")]);
    started(&d, &fake).await;
    fake.set_tree(springboard());
    fake.on_launch(|_| Some(vec![hollow()]));
    fake.launch_lasts(Duration::from_millis(700));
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
    if let Some(after) = listed {
        let late = fake.clone();
        tokio::spawn(async move {
            tokio::time::sleep(after).await;
            late.set_tree(screen("Home"));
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

/// On the API 37 emulator 8 of 20 cold launches of the Flutter testbed answered `launched … · new screen` with no
/// element, against 2 of 20 before D289: the launch's drawing had gone quiet, its tree was read for 7 s before Flutter
/// listed anything, and a snapshot 1.5 s later listed 13 (decision D289).
#[tokio::test(start_paused = true)]
async fn an_android_emulator_launch_waits_for_the_app_to_list_what_it_drew() {
    let r = launch_listing("android:emulator-5554", Some(Duration::from_millis(6000))).await;
    let text = r["observation"]["text"].as_str().unwrap_or_default();
    assert!(text.contains("button \"B1\""), "{r}");
}

/// An app that never lists an element, a game or a canvas, answers as it did before D289, after the same window.
#[tokio::test(start_paused = true)]
async fn an_android_emulator_launch_of_an_app_that_lists_nothing_answers_as_a_phone_does() {
    let emulator = launch_listing("android:emulator-5554", None).await;
    let phone = launch_listing("android:R58M123", None).await;
    assert_eq!(emulator["summary"], phone["summary"], "{emulator}\n{phone}");
    assert_eq!(
        emulator["observation"]["elements"], phone["observation"]["elements"],
        "{emulator}\n{phone}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_launch_on_a_physical_android_phone_keeps_its_window() {
    let r = launch("android:R58M123", true, false).await;
    assert!(r["settle_ms"].as_u64().unwrap() >= 3000, "{r}");
}

/// The first alert after the frame stream began: the Simulator's screen buffer did not show the alert's box, and the
/// tree has it in front (D358).
#[tokio::test(start_paused = true)]
async fn an_alert_the_tree_put_in_front_is_not_called_undrawn() {
    let (d, fake, _home) = setup("sim:DEAD");
    started(&d, &fake).await;
    fake.set_tree(alert_screen());
    let one = tap(&d, "B1").await;
    assert_ne!(one["nochange"], json!({"reason": "undrawn"}), "{one}");
    assert_eq!(one["changed"], true, "{one}");
    assert!(one.get("untouched").is_none(), "{one}");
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

/// The Simulator's tree stays stale for a while after a sheet's pixels are gone, and two reads agree on the stale
/// screen: Contacts' `Done` listed the sheet half torn down 7 times in 15 under load.
#[tokio::test(start_paused = true)]
async fn a_tap_made_inside_a_sheet_is_answered_with_the_screen_the_tree_ends_on() {
    let fake = Arc::new(
        FakeDevice::new(vec![sheet_screen()])
            .with_motion()
            .with_id("sim:DEAD")
            .with_system_bars(vec![STATUS_BAR]),
    );
    let home = tempfile::tempdir().unwrap();
    let d = Daemon::new(
        Arc::new(OneDevice(fake.clone())),
        Config {
            home: home.path().to_path_buf(),
        },
    );
    started(&d, &fake).await;
    let f = fake.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(30)).await;
        f.set_tree(screen("Half"));
        frame(&f, 600.0);
        tokio::time::sleep(Duration::from_millis(900)).await;
        f.set_tree(screen("Final"));
    });
    let r = tap(&d, "B1").await;
    let text = r["observation"]["text"].as_str().unwrap();
    assert!(text.contains("Final"), "{text}");
}

fn pushed_list(selected: bool, pushed: bool) -> RawTree {
    let flags = if selected { "vVes" } else { "vVe" };
    let mut nodes = vec![
        r#"{"p":-1,"w":1,"cls":"XCUIElementTypeApplication","b":[0,0,360,800],"f":"vVe"}"#
            .to_string(),
        format!(
            r#"{{"p":0,"w":1,"cls":"XCUIElementTypeButton","text":"B1","b":[0,100,360,160],"f":"{flags}","a":["tap"]}}"#
        ),
    ];
    for i in 2..=5 {
        nodes.push(format!(
            r#"{{"p":0,"w":1,"cls":"XCUIElementTypeButton","text":"B{i}","b":[0,{},360,{}],"f":"vVe","a":["tap"]}}"#,
            100 + i * 60,
            160 + i * 60
        ));
    }
    if pushed {
        for t in ["Back", "Title"] {
            nodes.push(format!(
                r#"{{"p":0,"w":1,"cls":"XCUIElementTypeButton","text":"{t}","b":[0,0,100,40],"f":"vVe","a":["tap"]}}"#
            ));
        }
    }
    RawTree::from_ios_json(&format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800],"layer":1}}],"nodes":[{}]}}"#,
        nodes.join(",")
    ))
    .unwrap()
}

/// The app was stalled while the tap landed, so its page was pushed after the screen buffer stopped changing: the
/// tapped control is selected in the tree and the page's elements are there (a replayed `tap General` in CI, D530).
#[tokio::test(start_paused = true)]
async fn a_tap_whose_own_control_changed_in_the_tree_is_not_called_undrawn() {
    let (d, fake, _home) = setup("sim:DEAD");
    fake.set_tree(pushed_list(false, false));
    started(&d, &fake).await;
    fake.set_tree(pushed_list(true, true));
    let r = tap(&d, "B1").await;
    assert_eq!(r["observation"]["kind"], "diff", "{r}");
    assert_eq!(r["changed"], true, "{r}");
    assert_ne!(r["nochange"], json!({"reason": "undrawn"}), "{r}");
    assert!(r["nochange"].is_null(), "{r}");
}

/// A cold runner's frames come late, or the Simulator's screen buffer does not show a page that was pushed: a tree that
/// shows a new screen is believed over the frames (a replayed `tap General` in CI: `it changed nothing this time`).
#[tokio::test(start_paused = true)]
async fn a_new_screen_the_tree_shows_is_not_called_undrawn() {
    let (d, fake, _home) = setup("sim:DEAD");
    started(&d, &fake).await;
    fake.set_tree(page_screen());
    let one = tap(&d, "B1").await;
    assert_eq!(one["changed"], true, "{one}");
    assert_ne!(one["nochange"], json!({"reason": "undrawn"}), "{one}");
    assert_eq!(one["observation"]["kind"], "full", "{one}");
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
