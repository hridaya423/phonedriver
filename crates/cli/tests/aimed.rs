//! Decision D362: a touch lands on the screen it was aimed at. When another app, an incoming call's screen or a call's
//! banner is where the touch would go, nothing is sent and the reply says what took the screen.

use crate::fakes::OneDevice;

use std::sync::Arc;

use phonedriver::daemon::rpc::RpcError;
use phonedriver::daemon::{Config, Daemon};
use phonedriver_core::device::{AppId, DeviceEvent, ScreenState};
use phonedriver_core::error::Error;
use phonedriver_core::geometry::Scale;
use phonedriver_core::raw::RawTree;
use phonedriver_core::testing::{Call, FakeDevice};
use serde_json::{Value, json};

const ROW: &str = r#""cls":"android.widget.TextView""#;

fn nodes(window: i32, labels: &[&str]) -> String {
    labels
        .iter()
        .enumerate()
        .map(|(i, l)| {
            let top = 100 + 50 * i as i32;
            format!(
                r#",{{"p":1,"w":{window},{ROW},"text":"{l}","b":[0,{top},360,{}],"f":"vVe"}}"#,
                top + 50
            )
        })
        .collect()
}

fn screen_of(windows: &str, window: i32, labels: &[&str], extra: &str) -> RawTree {
    let json = format!(
        r#"{{"windows":[{windows}],"nodes":[
        {{"p":-1,"w":{window},"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},
        {{"p":0,"w":{window},"cls":"androidx.recyclerview.widget.RecyclerView","b":[0,100,360,700],"f":"vVeS","a":["scroll_down"],"coll":{{"rows":1000,"cols":1}}}}{}{extra}]}}"#,
        nodes(window, labels)
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

fn app(package: &str, labels: &[&str]) -> RawTree {
    screen_of(
        &format!(r#"{{"id":1,"type":"application","package":"{package}","bounds":[0,0,360,800]}}"#),
        1,
        labels,
        "",
    )
}

fn call_buttons(window: i32, parent: i32, bounds: [i32; 4]) -> String {
    let [x0, y0, x1, y1] = bounds;
    let mid = (x0 + x1) / 2;
    format!(
        r#",{{"p":{parent},"w":{window},"cls":"android.widget.Button","text":"Decline","b":[{x0},{y0},{},{y1}],"f":"vVe","a":["tap"]}},
           {{"p":{parent},"w":{window},"cls":"android.widget.Button","text":"Answer","b":[{},{y0},{x1},{y1}],"f":"vVe","a":["tap"]}}"#,
        mid - 5,
        mid + 5
    )
}

fn call_screen(package: &str) -> RawTree {
    screen_of(
        &format!(r#"{{"id":1,"type":"application","package":"{package}","bounds":[0,0,360,800]}}"#),
        1,
        &["Incoming voice call"],
        &call_buttons(1, 0, [20, 600, 340, 700]),
    )
}

fn with_banner(labels: &[&str]) -> RawTree {
    let windows = r#"{"id":9,"type":"system","package":"com.android.systemui","layer":2,"bounds":[10,30,350,120]},
        {"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}"#;
    let json = format!(
        r#"{{"windows":[{windows}],"nodes":[
        {{"p":-1,"w":9,"cls":"android.widget.FrameLayout","b":[10,30,350,120],"f":"vVe"}}{},
        {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},
        {{"p":-1,"w":1,"cls":"androidx.recyclerview.widget.RecyclerView","b":[0,100,360,700],"f":"vVeS","a":["scroll_down"],"coll":{{"rows":1000,"cols":1}}}}{}]}}"#,
        call_buttons(9, 0, [20, 40, 340, 110]),
        labels
            .iter()
            .enumerate()
            .map(|(i, l)| {
                let top = 300 + 50 * i as i32;
                format!(
                    r#",{{"p":3,"w":1,{ROW},"text":"{l}","b":[0,{top},360,{}],"f":"vVe","a":["tap"]}}"#,
                    top + 50
                )
            })
            .collect::<String>()
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

fn setup(trees: Vec<RawTree>) -> (Arc<Daemon>, Arc<FakeDevice>, tempfile::TempDir) {
    let fake = Arc::new(FakeDevice::new(trees));
    let home = tempfile::tempdir().unwrap();
    let d = Daemon::new(
        Arc::new(OneDevice(fake.clone())),
        Config {
            home: home.path().to_path_buf(),
        },
    );
    (d, fake, home)
}

fn scroll_until(text: &str) -> Value {
    json!({"action": {"kind": "scroll", "direction": "down", "until": {"text": text}}})
}

fn tap_at(x: f32, y: f32) -> Value {
    json!({"action": {"kind": "tap", "target": {"point": {"x": x, "y": y}}}})
}

async fn act(d: &Daemon, params: Value) -> Result<Value, RpcError> {
    d.call("default", "act", params).await
}

fn sent(fake: &FakeDevice) -> usize {
    fake.calls()
        .iter()
        .filter(|c| matches!(c, Call::Gesture(_)))
        .count()
        + fake.scrolls()
}

#[tokio::test(start_paused = true)]
async fn a_search_that_finds_another_app_in_front_sends_no_more_drags_and_says_so() {
    let (d, fake, _home) = setup(vec![
        app("com.example", &["Row 0", "Row 1"]),
        app("com.example", &["Row 5", "Row 6"]),
        app("com.other.app", &["Home"]),
    ]);
    let e = act(&d, scroll_until("Never there")).await.unwrap_err();
    assert_eq!(
        e.message,
        "another app took the screen (com.other.app); nothing more was sent"
    );
    assert!(
        e.data["hint"]
            .as_str()
            .is_some_and(|h| h.contains("same command again")),
        "{e:?}"
    );
    assert_eq!(fake.scrolls(), 2, "{:?}", fake.calls());
}

/// D562: the launcher the device reports as its home was named by its package.
#[tokio::test(start_paused = true)]
async fn the_app_the_device_reports_as_its_home_is_named_the_home_screen() {
    let (d, fake, _home) = setup(vec![
        app("com.example", &["Row 0", "Row 1"]),
        app("com.example", &["Row 5", "Row 6"]),
        app("com.vendor.launcher", &["Home"]),
    ]);
    fake.set_home(Some(AppId("com.vendor.launcher".into())));
    let e = act(&d, scroll_until("Never there")).await.unwrap_err();
    assert_eq!(
        e.message,
        "another app took the screen (the home screen); nothing more was sent"
    );
    let snapshot = d.call("default", "snapshot", json!({})).await.unwrap();
    let text = snapshot["text"].as_str().unwrap();
    assert!(
        text.contains("app com.vendor.launcher (the home screen)"),
        "{text}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_search_that_finds_a_call_screen_in_front_says_an_incoming_call_and_sends_nothing_more() {
    let (d, fake, _home) = setup(vec![
        app("com.example", &["Row 0", "Row 1"]),
        app("com.example", &["Row 5", "Row 6"]),
        call_screen("com.chat.app"),
    ]);
    let e = act(&d, scroll_until("Never there")).await.unwrap_err();
    assert_eq!(
        e.message,
        "an incoming call took the screen (com.chat.app); nothing more was sent"
    );
    assert_eq!(fake.scrolls(), 2, "{:?}", fake.calls());
}

#[tokio::test(start_paused = true)]
async fn the_apps_own_call_screen_is_a_call_though_the_package_is_the_same() {
    let (d, fake, _home) = setup(vec![
        app("com.chat.app", &["Row 0", "Row 1"]),
        app("com.chat.app", &["Row 5", "Row 6"]),
        call_screen("com.chat.app"),
    ]);
    let e = act(&d, scroll_until("Never there")).await.unwrap_err();
    assert!(
        e.message
            .starts_with("an incoming call took the screen (com.chat.app)"),
        "{e:?}"
    );
    assert_eq!(fake.scrolls(), 2);
}

#[tokio::test(start_paused = true)]
async fn a_tap_after_a_window_change_reads_the_front_and_sends_nothing_on_a_call() {
    let (d, fake, _home) = setup(vec![
        app("com.example", &["Row 0", "Row 1"]),
        call_screen("com.chat.app"),
    ]);
    fake.emit_during_next_tree(DeviceEvent::WindowChanged {
        package: Some("com.chat.app".into()),
    });
    let e = act(
        &d,
        json!({"action": {"kind": "tap", "target": {"text": "Row 1"}}}),
    )
    .await
    .unwrap_err();
    assert_eq!(
        e.message,
        "an incoming call took the screen (com.chat.app); nothing was sent"
    );
    assert_eq!(sent(&fake), 0, "{:?}", fake.calls());
}

#[tokio::test(start_paused = true)]
async fn a_tap_on_a_quiet_screen_reads_the_tree_once_and_is_sent() {
    let (d, fake, _home) = setup(vec![app("com.example", &["Row 0", "Row 1"])]);
    let before = fake.tree_reads();
    act(
        &d,
        json!({"action": {"kind": "tap", "target": {"text": "Row 1"}}, "settle": false}),
    )
    .await
    .unwrap();
    assert_eq!(sent(&fake), 1);
    assert_eq!(fake.tree_reads() - before, 1);
}

#[tokio::test(start_paused = true)]
async fn a_point_tap_on_a_call_screen_is_refused_though_it_names_no_control() {
    let (d, fake, _home) = setup(vec![call_screen("com.chat.app")]);
    d.call("default", "snapshot", json!({})).await.unwrap();
    let e = act(&d, tap_at(100.0, 650.0)).await.unwrap_err();
    assert!(
        e.message.starts_with("an incoming call took the screen"),
        "{e:?}"
    );
    assert_eq!(sent(&fake), 0);
}

#[tokio::test(start_paused = true)]
async fn a_tap_on_the_banner_is_not_sent_and_one_beside_it_is() {
    let (d, fake, _home) = setup(vec![with_banner(&["Row A", "Row B"])]);
    let e = act(&d, tap_at(100.0, 60.0)).await.unwrap_err();
    assert_eq!(
        e.message,
        "an incoming call took the screen (System UI); nothing was sent"
    );
    assert_eq!(sent(&fake), 0);
    act(&d, tap_at(100.0, 330.0)).await.unwrap();
    assert_eq!(sent(&fake), 1);
}

#[tokio::test(start_paused = true)]
async fn a_swipe_across_the_banner_is_not_sent_and_one_below_it_is() {
    let (d, fake, _home) = setup(vec![with_banner(&["Row A", "Row B"])]);
    let stroke = |from: f32, to: f32| {
        json!({"action": {"kind": "gesture", "fingers": [[
            {"x": 180.0, "y": from, "t_ms": 0},
            {"x": 180.0, "y": (from + to) / 2.0, "t_ms": 100},
            {"x": 180.0, "y": to, "t_ms": 200}]]}})
    };
    let e = act(&d, stroke(500.0, 20.0)).await.unwrap_err();
    assert!(
        e.message.starts_with("an incoming call took the screen"),
        "{e:?}"
    );
    assert_eq!(sent(&fake), 0);
    act(&d, stroke(600.0, 300.0)).await.unwrap();
    assert_eq!(sent(&fake), 1);
}

#[tokio::test(start_paused = true)]
async fn a_swipe_by_points_goes_into_a_system_ui_panel_that_was_open_when_the_call_began() {
    let windows = r#"{"id":9,"type":"system","package":"com.android.systemui","layer":2,"bounds":[0,0,360,800]},
        {"id":1,"type":"application","package":"com.android.launcher3","bounds":[0,0,360,800]}"#;
    let shade = screen_of(
        windows,
        1,
        &["Phone"],
        r#",{"p":-1,"w":9,"cls":"android.widget.TextView","text":"Wi-Fi","b":[10,30,350,120],"f":"vVe"}"#,
    );
    let (d, fake, _home) = setup(vec![shade]);
    d.call("default", "snapshot", json!({})).await.unwrap();
    act(
        &d,
        json!({"action": {"kind": "gesture", "fingers": [[
            {"x": 180.0, "y": 780.0, "t_ms": 0},
            {"x": 180.0, "y": 500.0, "t_ms": 100},
            {"x": 180.0, "y": 200.0, "t_ms": 200}]]}}),
    )
    .await
    .unwrap();
    assert_eq!(sent(&fake), 1);
    let e = act(
        &d,
        json!({"action": {"kind": "tap", "target": {"text": "Phone"}}}),
    )
    .await
    .unwrap_err();
    assert!(e.message.contains("took the screen (System UI)"), "{e:?}");
    assert_eq!(sent(&fake), 1);
}

#[tokio::test(start_paused = true)]
async fn a_tap_that_opens_another_app_is_sent_and_the_next_step_aims_at_that_app() {
    let (d, fake, _home) = setup(vec![
        app("com.example", &["Open it"]),
        app("com.example", &["Open it"]),
        app("com.other.app", &["Welcome"]),
    ]);
    let tap = |text: &str| json!({"kind": "tap", "target": {"text": text}});
    d.call("default", "snapshot", json!({})).await.unwrap();
    let r = d
        .call("default", "batch", json!({"steps": [tap("Open it")]}))
        .await
        .unwrap();
    assert!(r["ok"].as_bool().unwrap_or(true), "{r}");
    fake.set_tree(app("com.other.app", &["Welcome"]));
    act(
        &d,
        json!({"action": {"kind": "tap", "target": {"text": "Welcome"}}}),
    )
    .await
    .unwrap();
    assert_eq!(sent(&fake), 2);
}

#[tokio::test(start_paused = true)]
async fn a_keyboard_a_permission_dialog_and_a_popup_of_the_app_do_not_stop_a_search() {
    let over = |extra_windows: &str, extra_nodes: &str| {
        screen_of(
            &format!(
                r#"{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}}{extra_windows}"#
            ),
            1,
            &["Row 5", "Row 6"],
            extra_nodes,
        )
    };
    let keyboard = over(
        r#",{"id":5,"type":"input_method","package":"com.google.android.inputmethod.latin","layer":1,"bounds":[0,500,360,800]}"#,
        "",
    );
    let permission = over(
        r#",{"id":6,"type":"system","package":"com.google.android.permissioncontroller","layer":1,"bounds":[40,300,320,500]}"#,
        r#",{"p":-1,"w":6,"cls":"android.widget.TextView","id":"com.google.android.permissioncontroller:id/permission_message","text":"Allow Example to send notifications?","b":[40,300,320,360],"f":"vVe"}"#,
    );
    let popup = over(
        r#",{"id":7,"type":"application","package":"com.example","layer":1,"bounds":[40,300,320,500]}"#,
        "",
    );
    let (d, fake, _home) = setup(vec![
        app("com.example", &["Row 0", "Row 1"]),
        keyboard,
        permission,
        popup,
        app("com.example", &["Row 9", "Row 10"]),
    ]);
    let r = act(&d, scroll_until("Row 10")).await;
    assert!(r.is_ok(), "{r:?}");
    assert!(fake.scrolls() >= 3, "{:?}", fake.calls());
}

fn wait_for(text: &str, ms: u64) -> Value {
    json!({"condition": {"appears": {"text": text}}, "timeout_ms": ms})
}

#[tokio::test(start_paused = true)]
async fn a_wait_that_ends_with_another_app_in_front_says_it_left_and_sends_nothing() {
    let (d, fake, _home) = setup(vec![
        app("com.example", &["Row 0", "Row 1"]),
        app("com.other.app", &["Home"]),
    ]);
    let e = d
        .call("default", "wait", wait_for("Never there", 300))
        .await
        .unwrap_err();
    assert!(
        e.message
            .contains("another app took the screen (com.other.app)"),
        "{e:?}"
    );
    assert!(e.message.contains("timed out"), "{e:?}");
    assert_eq!(sent(&fake), 0);
}

#[tokio::test(start_paused = true)]
async fn a_wait_that_ends_with_a_call_in_front_says_an_incoming_call() {
    let (d, _fake, _home) = setup(vec![
        app("com.example", &["Row 0", "Row 1"]),
        call_screen("com.chat.app"),
    ]);
    let e = d
        .call("default", "wait", wait_for("Never there", 300))
        .await
        .unwrap_err();
    assert!(
        e.message
            .contains("an incoming call took the screen (com.chat.app)"),
        "{e:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_wait_that_ends_in_the_app_it_began_in_is_a_plain_timeout() {
    let (d, _fake, _home) = setup(vec![app("com.example", &["Row 0", "Row 1"])]);
    let e = d
        .call("default", "wait", wait_for("Never there", 300))
        .await
        .unwrap_err();
    assert!(!e.message.contains("took the screen"), "{e:?}");
}

fn card_over(package: &str, labels: &[&str]) -> RawTree {
    let windows = format!(
        r#"{{"id":9,"type":"system","package":"{package}","layer":2,"bounds":[10,30,350,120]}},
        {{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}}"#
    );
    let json = format!(
        r#"{{"windows":[{windows}],"nodes":[
        {{"p":-1,"w":9,"cls":"android.widget.FrameLayout","b":[10,30,350,120],"f":"vVe"}},
        {{"p":0,"w":9,"cls":"android.widget.TextView","text":"Time's up","b":[20,40,340,80],"f":"vVe"}},
        {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}}{}]}}"#,
        labels
            .iter()
            .enumerate()
            .map(|(i, l)| {
                let top = 300 + 50 * i as i32;
                format!(
                    r#",{{"p":2,"w":1,{ROW},"text":"{l}","b":[0,{top},360,{}],"f":"vVe","a":["tap"]}}"#,
                    top + 50
                )
            })
            .collect::<String>()
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

#[tokio::test(start_paused = true)]
async fn a_scroll_on_a_call_screen_with_the_lock_screen_over_it_says_an_incoming_call() {
    let windows = r#"{"id":9,"type":"system","package":"com.android.systemui","layer":3,"bounds":[0,0,360,800]},
        {"id":1,"type":"application","package":"com.android.dialer","bounds":[0,0,360,800]}"#;
    let (d, fake, _home) = setup(vec![screen_of(
        windows,
        1,
        &["Incoming call"],
        &call_buttons(1, 0, [20, 600, 340, 700]),
    )]);
    let e = act(
        &d,
        json!({"action": {"kind": "scroll", "direction": "down"}}),
    )
    .await
    .unwrap_err();
    assert!(
        e.message
            .starts_with("an incoming call took the screen (com.android.dialer)"),
        "{e:?}"
    );
    assert_eq!(sent(&fake), 0);
}

#[tokio::test(start_paused = true)]
async fn a_snapshot_says_when_a_window_of_another_app_is_over_part_of_the_screen() {
    let (d, _fake, _home) = setup(vec![card_over("com.android.deskclock", &["Row A"])]);
    let r = d.call("default", "snapshot", json!({})).await.unwrap();
    let text = r["text"].as_str().unwrap();
    assert!(
        text.contains("hint: another app (com.android.deskclock) is over part of this screen"),
        "{text}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_snapshot_names_a_call_banner_over_the_screen_as_an_incoming_call() {
    let (d, _fake, _home) = setup(vec![with_banner(&["Row A"])]);
    let r = d.call("default", "snapshot", json!({})).await.unwrap();
    let text = r["text"].as_str().unwrap();
    assert!(
        text.contains("hint: an incoming call (System UI) is over part of this screen"),
        "{text}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_snapshot_of_a_screen_with_nothing_over_it_has_no_such_hint() {
    let (d, _fake, _home) = setup(vec![app("com.example", &["Row A"])]);
    let r = d.call("default", "snapshot", json!({})).await.unwrap();
    assert!(!r["text"].as_str().unwrap().contains("is over part of"));
}

#[tokio::test(start_paused = true)]
async fn a_touch_the_device_refuses_for_a_window_that_appeared_is_run_again_once_and_lands() {
    let (d, fake, _home) = setup(vec![app("com.example", &["Row 0", "Row 1"])]);
    fake.refuse_aimed_touches(1);
    act(
        &d,
        json!({"action": {"kind": "tap", "target": {"text": "Row 1"}}, "settle": false}),
    )
    .await
    .unwrap();
    assert_eq!(sent(&fake), 1, "{:?}", fake.calls());
    let aims = fake.aims();
    assert_eq!(aims.first(), Some(&None), "{aims:?}");
    assert_eq!(
        aims.iter()
            .filter(|a| a.as_deref() == Some(&[1][..]))
            .count(),
        2,
        "{aims:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_touch_the_device_refuses_twice_ends_saying_a_window_appeared_and_nothing_was_sent() {
    let (d, fake, _home) = setup(vec![app("com.example", &["Row 0", "Row 1"])]);
    fake.refuse_aimed_touches(2);
    let e = act(
        &d,
        json!({"action": {"kind": "tap", "target": {"text": "Row 1"}}, "settle": false}),
    )
    .await
    .unwrap_err();
    assert_eq!(
        e.message,
        "a window appeared over the touch; nothing was sent"
    );
    assert!(
        e.data["hint"]
            .as_str()
            .is_some_and(|h| h.contains("run the same command again")),
        "{e:?}"
    );
    assert_eq!(sent(&fake), 0);
}

#[tokio::test(start_paused = true)]
async fn a_later_drag_of_a_search_the_device_refuses_ends_saying_nothing_more_was_sent() {
    let (d, fake, _home) = setup(vec![
        app("com.example", &["Row 0", "Row 1"]),
        app("com.example", &["Row 5", "Row 6"]),
        app("com.example", &["Row 9", "Row 10"]),
    ]);
    let f = fake.clone();
    fake.on_gesture(move |_| {
        f.refuse_aimed_touches(1);
        None
    });
    let e = act(&d, scroll_until("Never there")).await.unwrap_err();
    assert_eq!(
        e.message,
        "a window appeared over the touch; nothing more was sent"
    );
    assert_eq!(fake.scrolls(), 1, "{:?}", fake.calls());
}

fn rejected() -> Error {
    Error::Transport {
        detail: "the agent could not run gesture: java.lang.IllegalStateException: the system rejected an input event".into(),
    }
}

#[tokio::test(start_paused = true)]
async fn a_drag_the_device_rejects_as_another_app_comes_in_front_says_what_took_the_screen() {
    let (d, fake, _home) = setup(vec![app("com.example", &["Row 0", "Row 1"])]);
    fake.on_gesture(|_| Some(vec![app("com.other.app", &["Home"])]));
    fake.fail_gestures(vec![rejected()]);
    let e = act(&d, scroll_until("Never there")).await.unwrap_err();
    assert_eq!(
        e.message,
        "another app took the screen (com.other.app); nothing more was sent"
    );
}

#[tokio::test(start_paused = true)]
async fn a_drag_the_device_rejects_with_the_app_still_in_front_keeps_the_devices_words() {
    let (d, fake, _home) = setup(vec![app("com.example", &["Row 0", "Row 1"])]);
    fake.fail_gestures(vec![rejected()]);
    let e = act(&d, scroll_until("Never there")).await.unwrap_err();
    assert!(
        e.message.contains("the system rejected an input event"),
        "{e:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_rejected_drag_waits_for_an_app_switch_still_under_way() {
    let (d, fake, _home) = setup(vec![app("com.example", &["Row 0", "Row 1"])]);
    fake.on_gesture(|_| {
        Some(vec![
            app("com.example", &["Row 0", "Row 1"]),
            app("com.example", &["Row 0", "Row 1"]),
            app("com.other.app", &["Home"]),
        ])
    });
    fake.fail_gestures(vec![rejected()]);
    let e = act(&d, scroll_until("Never there")).await.unwrap_err();
    assert_eq!(
        e.message,
        "another app took the screen (com.other.app); nothing more was sent"
    );
}

async fn tap_text(d: &Daemon, text: &str) -> RpcError {
    act(
        d,
        json!({"action": {"kind": "tap", "target": {"text": text}}}),
    )
    .await
    .unwrap_err()
}

#[tokio::test(start_paused = true)]
async fn a_target_that_is_not_found_under_a_system_window_names_the_window() {
    let (d, fake, _home) = setup(vec![card_over("com.android.systemui", &["Row 0"])]);
    let e = tap_text(&d, "Text").await;
    assert_eq!(
        e.message,
        "no element matches \"Text\"; a System UI banner covers the top of the screen, so the element may be under it: wait or dismiss it"
    );
    assert!(
        e.data["hint"]
            .as_str()
            .is_some_and(|h| h.contains("once it is gone")),
        "{e:?}"
    );
    assert_eq!(sent(&fake), 0, "{:?}", fake.calls());
}

#[tokio::test(start_paused = true)]
async fn a_target_that_is_not_found_under_a_calls_banner_says_a_call() {
    let (d, _fake, _home) = setup(vec![with_banner(&["Row 0"])]);
    let e = tap_text(&d, "Text").await;
    assert_eq!(
        e.message,
        "no element matches \"Text\"; an incoming call's banner covers the top of the screen, so the element may be under it: wait or dismiss it"
    );
}

#[tokio::test(start_paused = true)]
async fn a_target_that_is_not_found_with_nothing_over_the_app_says_only_that() {
    let (d, _fake, _home) = setup(vec![app("com.example", &["Row 0"])]);
    let e = tap_text(&d, "Text").await;
    assert_eq!(e.message, "no element matches \"Text\"");
}

#[tokio::test(start_paused = true)]
async fn a_search_whose_screen_turns_off_says_so_sends_nothing_more_and_the_next_call_works() {
    let (d, fake, _home) = setup(vec![app("com.example", &["Row 0", "Row 1"])]);
    let device = Arc::downgrade(&fake);
    fake.on_gesture(move |_| {
        let device = device.upgrade()?;
        if device.scrolls() == 1 {
            device.set_screen(power(false));
            device.emit(DeviceEvent::Locked(true));
        }
        None
    });
    let e = act(&d, scroll_until("Never there")).await.unwrap_err();
    assert!(e.message.starts_with("the screen turned off"), "{e:?}");
    assert_eq!(fake.scrolls(), 1, "{:?}", fake.calls());
    fake.set_screen(power(true));
    fake.emit(DeviceEvent::Locked(false));
    act(&d, tap_at(100.0, 120.0)).await.unwrap();
    assert_eq!(sent(&fake), 3, "{:?}", fake.calls());
}

fn power(on: bool) -> ScreenState {
    ScreenState {
        on,
        locked: !on,
        secure: false,
        focused: on,
        assumed: false,
    }
}
