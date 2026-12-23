//! Decision D362: a touch lands on the screen it was aimed at. When another app, an incoming call's screen or a call's
//! banner is where the touch would go, nothing is sent and the reply says what took the screen.

use crate::fakes::OneDevice;

use std::sync::Arc;

use phonedriver::daemon::rpc::RpcError;
use phonedriver::daemon::{Config, Daemon};
use phonedriver_core::device::DeviceEvent;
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
