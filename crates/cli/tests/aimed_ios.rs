//! Decision D357: on an iPhone or a Simulator, which raises no window events, the app in front is asked for before
//! each touch, and a touch is sent only into the app the call was aimed at.

use crate::fakes::OneDevice;

use std::sync::Arc;

use phonedriver::daemon::rpc::RpcError;
use phonedriver::daemon::{Config, Daemon};
use phonedriver_core::device::{AppExit, AppId, Device};
use phonedriver_core::geometry::Scale;
use phonedriver_core::raw::RawTree;
use phonedriver_core::testing::{Call, FakeDevice};
use serde_json::{Value, json};

const HOME: &str = "com.apple.springboard";
const ROW: &str = r#""cls":"android.widget.TextView""#;

fn screen(package: &str, labels: &[&str], alert: bool) -> RawTree {
    let rows: String = labels
        .iter()
        .enumerate()
        .map(|(i, l)| {
            let top = 100 + 50 * i as i32;
            format!(
                r#",{{"p":1,"w":1,{ROW},"text":"{l}","b":[0,{top},360,{}],"f":"vVe","a":["tap"]}}"#,
                top + 50
            )
        })
        .collect();
    let alert_window = if alert {
        r#",{"id":2,"type":"alert","package":"com.apple.springboard","layer":3,"bounds":[40,300,320,500]}"#
    } else {
        ""
    };
    let alert_nodes = if alert {
        r#",{"p":-1,"w":2,"cls":"android.widget.Button","text":"Allow","b":[60,420,300,480],"f":"vVe","a":["tap"]}"#.to_string()
    } else {
        String::new()
    };
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"{package}","bounds":[0,0,360,800]}}{alert_window}],"nodes":[
        {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},
        {{"p":0,"w":1,"cls":"androidx.recyclerview.widget.RecyclerView","b":[0,100,360,700],"f":"vVeS","a":["scroll_down"],"coll":{{"rows":1000,"cols":1}}}}{rows}{alert_nodes}]}}"#
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

fn setup(trees: Vec<RawTree>) -> (Arc<Daemon>, Arc<FakeDevice>, tempfile::TempDir) {
    let fake = Arc::new(FakeDevice::new(trees).with_id("sim:FAKE-UDID"));
    fake.install(&[
        ("com.example", "Example"),
        ("com.other.app", "Other"),
        (HOME, "SpringBoard"),
    ]);
    let home = tempfile::tempdir().unwrap();
    let d = Daemon::new(
        Arc::new(OneDevice(fake.clone())),
        Config {
            home: home.path().to_path_buf(),
        },
    );
    (d, fake, home)
}

async fn front(fake: &FakeDevice, app: &str) {
    fake.launch(&AppId(app.into()), false).await.unwrap();
}

async fn act(d: &Daemon, params: Value) -> Result<Value, RpcError> {
    d.call("default", "act", params).await
}

fn scroll_until(text: &str) -> Value {
    json!({"action": {"kind": "scroll", "direction": "down", "until": {"text": text}}})
}

fn tap(text: &str) -> Value {
    json!({"action": {"kind": "tap", "target": {"text": text}}})
}

fn sent(fake: &FakeDevice) -> usize {
    fake.calls()
        .iter()
        .filter(|c| matches!(c, Call::Gesture(_)))
        .count()
        + fake.scrolls()
}

#[tokio::test(start_paused = true)]
async fn the_home_screen_after_a_crash_is_named_as_that_and_gets_no_swipe() {
    let (d, fake, _home) = setup(vec![
        screen("com.example", &["Row 0", "Row 1"], false),
        screen("com.example", &["Row 5", "Row 6"], false),
        screen(HOME, &["Fitness", "Watch"], false),
    ]);
    front(&fake, "com.example").await;
    let e = act(&d, scroll_until("Never there")).await.unwrap_err();
    assert_eq!(
        e.message,
        "another app took the screen (the home screen); nothing more was sent"
    );
    assert_eq!(fake.scrolls(), 2, "{:?}", fake.calls());
}

#[tokio::test(start_paused = true)]
async fn the_home_screen_after_a_crash_with_a_report_says_the_app_crashed_and_how() {
    let (d, fake, _home) = setup(vec![
        screen("com.example", &["Row 0", "Row 1"], false),
        screen("com.example", &["Row 5", "Row 6"], false),
        screen(HOME, &["Fitness", "Watch"], false),
    ]);
    fake.answer_logs(phonedriver_core::device::LogReply {
        text: String::new(),
        crash: Some("EXC_BREAKPOINT (SIGTRAP) in Feed.reload()".into()),
    });
    front(&fake, "com.example").await;
    let e = act(&d, scroll_until("Never there")).await.unwrap_err();
    assert_eq!(
        e.message,
        "Example crashed (EXC_BREAKPOINT (SIGTRAP) in Feed.reload()); the home screen took the screen; nothing more was sent"
    );
    assert_eq!(fake.scrolls(), 2, "{:?}", fake.calls());
}

fn report(crash: Option<&str>) -> phonedriver_core::device::LogReply {
    phonedriver_core::device::LogReply {
        text: String::new(),
        crash: crash.map(str::to_string),
    }
}

async fn on_the_home_screen_after(
    action: Value,
) -> (Arc<Daemon>, Arc<FakeDevice>, tempfile::TempDir) {
    let (d, fake, home) = setup(vec![screen("com.example", &["Send"], false)]);
    fake.on_gesture(|_| Some(vec![screen(HOME, &["Fitness", "Watch"], false)]));
    fake.answer_logs(report(None));
    front(&fake, "com.example").await;
    d.call("default", "snapshot", json!({})).await.unwrap();
    act(&d, json!({"action": action})).await.unwrap();
    (d, fake, home)
}

const EXIT_WORDS: &str = "exited on SIGTRAP (from the Simulator's log; macOS's report with the function is not written yet)";

async fn sent_with_the_log_saying(
    exit: AppExit,
) -> (Value, Arc<Daemon>, Arc<FakeDevice>, tempfile::TempDir) {
    let (d, fake, home) = setup(vec![screen("com.example", &["Send"], false)]);
    fake.on_gesture(|_| Some(vec![screen(HOME, &["Fitness", "Watch"], false)]));
    fake.answer_logs(report(None));
    fake.answer_exit(exit);
    front(&fake, "com.example").await;
    d.call("default", "snapshot", json!({})).await.unwrap();
    let reply = act(&d, tap("Send")).await.unwrap();
    (reply, d, fake, home)
}

#[tokio::test(start_paused = true)]
async fn a_tap_that_crashes_a_simulator_app_says_so_in_its_own_reply_from_the_log_and_why_adds_the_function()
 {
    let (reply, d, fake, _home) =
        sent_with_the_log_saying(AppExit::Crashed("SIGTRAP".into())).await;
    assert_eq!(
        reply["crashed"],
        json!({"app": "com.example", "what": EXIT_WORDS}),
        "{reply}"
    );
    let late = fake.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(24)).await;
        late.answer_logs(report(Some("EXC_BREAKPOINT (SIGTRAP) in Form.send()")));
    });
    let kept = d.call("person", "why", json!({})).await.unwrap();
    let tapped = kept["calls"].as_array().unwrap().last().unwrap();
    assert_eq!(
        tapped["crashed"]["what"], "EXC_BREAKPOINT (SIGTRAP) in Form.send()",
        "{kept}"
    );
}

#[tokio::test(start_paused = true)]
async fn an_app_the_log_says_lives_or_stopped_without_a_crash_is_neither_called_crashed_nor_waited_for()
 {
    for exit in [AppExit::Alive, AppExit::Ended] {
        let (reply, d, _fake, _home) = sent_with_the_log_saying(exit.clone()).await;
        assert!(reply["crashed"].is_null(), "{exit:?}: {reply}");
        let began = tokio::time::Instant::now();
        let kept = d.call("person", "why", json!({})).await.unwrap();
        assert!(
            began.elapsed() < std::time::Duration::from_secs(1),
            "{exit:?}: {:?}",
            began.elapsed()
        );
        assert!(!kept.to_string().contains("\"crashed\""), "{kept}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_search_the_home_screen_took_names_the_crash_from_the_log_when_no_report_is_there() {
    let (d, fake, _home) = setup(vec![
        screen("com.example", &["Row 0", "Row 1"], false),
        screen("com.example", &["Row 5", "Row 6"], false),
        screen(HOME, &["Fitness", "Watch"], false),
    ]);
    fake.answer_logs(report(None));
    fake.answer_exit(AppExit::Crashed("SIGSEGV".into()));
    front(&fake, "com.example").await;
    let e = act(&d, scroll_until("Never there")).await.unwrap_err();
    assert_eq!(
        e.message,
        "Example crashed (exited on SIGSEGV (from the Simulator's log; macOS's report with the function is not written yet)); the home screen took the screen; nothing more was sent"
    );
}

#[tokio::test(start_paused = true)]
async fn why_waits_for_the_crash_report_a_simulator_writes_after_the_reply() {
    let (d, fake, _home) =
        on_the_home_screen_after(json!({"kind": "tap", "target": {"text": "Send"}})).await;
    let late = fake.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(24)).await;
        late.answer_logs(report(Some("EXC_BREAKPOINT (SIGTRAP) in Form.send()")));
    });
    let kept = d.call("person", "why", json!({})).await.unwrap();
    let tap = kept["calls"].as_array().unwrap().last().unwrap();
    assert_eq!(
        tap["crashed"],
        json!({"app": "com.example", "what": "EXC_BREAKPOINT (SIGTRAP) in Form.send()"}),
        "{kept}"
    );
    assert_eq!(kept["app"]["id"], "com.example", "{kept}");
    let again = tokio::time::Instant::now();
    let kept = d.call("person", "why", json!({})).await.unwrap();
    assert!(again.elapsed() < std::time::Duration::from_secs(1));
    assert!(kept.to_string().contains("Form.send()"), "{kept}");
}

#[tokio::test(start_paused = true)]
async fn why_gives_up_on_a_crash_report_that_never_comes_and_does_not_wait_after_the_home_button() {
    let (d, _fake, _home) =
        on_the_home_screen_after(json!({"kind": "tap", "target": {"text": "Send"}})).await;
    let began = tokio::time::Instant::now();
    let kept = d.call("person", "why", json!({})).await.unwrap();
    let waited = began.elapsed().as_secs();
    assert!((35..=45).contains(&waited), "{waited}");
    assert!(!kept.to_string().contains("\"crashed\""), "{kept}");

    let (d, fake, _home) = setup(vec![
        screen("com.example", &["Send"], false),
        screen(HOME, &["Fitness", "Watch"], false),
    ]);
    fake.answer_logs(report(None));
    front(&fake, "com.example").await;
    d.call("default", "snapshot", json!({})).await.unwrap();
    let r = act(&d, json!({"action": {"kind": "press", "key": "home"}}))
        .await
        .unwrap();
    assert!(r.to_string().contains(HOME), "{r}");
    let began = tokio::time::Instant::now();
    d.call("person", "why", json!({})).await.unwrap();
    assert!(began.elapsed() < std::time::Duration::from_secs(1));
}

#[tokio::test(start_paused = true)]
async fn a_batch_keeps_its_aim_so_a_step_after_a_switch_is_not_sent_even_for_a_name_both_apps_have()
{
    let (d, fake, _home) = setup(vec![
        screen("com.example", &["Row 0", "Row 1"], false),
        screen("com.other.app", &["Row 0", "Row 1"], false),
    ]);
    front(&fake, "com.example").await;
    let steps = ["Row 0", "Row 1", "Row 0"].map(|t| tap(t)["action"].clone());
    let r = d
        .call("default", "batch", json!({"steps": steps}))
        .await
        .unwrap();
    let said = r["failed"]["error"]["message"].as_str().unwrap();
    assert!(
        said.starts_with("another app took the screen (")
            && said.ends_with("); nothing more was sent"),
        "{r}"
    );
    assert_eq!(r["failed"]["step"], 2, "{r}");
    assert_eq!(sent(&fake), 1, "{:?}", fake.calls());
}

#[tokio::test(start_paused = true)]
async fn a_saved_step_is_not_sent_when_another_app_is_in_front_though_the_last_screen_was_its_app()
{
    let (d, fake, _home) = setup(vec![screen("com.example", &["Row 0", "Row 1"], false)]);
    front(&fake, "com.example").await;
    act(&d, tap("Row 0")).await.unwrap();
    front(&fake, "com.other.app").await;
    let mut step = tap("Row 1");
    step["on"] = json!({"app": "com.example", "over": false});
    let e = act(&d, step).await.unwrap_err();
    assert!(
        e.message.starts_with(
            "this step was saved on com.example, and com.other.app is in front; nothing was touched"
        ),
        "{e:?}"
    );
    assert_eq!(sent(&fake), 1, "{:?}", fake.calls());
}

#[tokio::test(start_paused = true)]
async fn the_tap_that_itself_opens_another_app_is_sent_and_the_next_call_aims_at_that_app() {
    let (d, fake, _home) = setup(vec![
        screen("com.example", &["Row 0", "Row 1"], false),
        screen("com.other.app", &["Page", "Back"], false),
    ]);
    front(&fake, "com.example").await;
    act(&d, tap("Row 1")).await.unwrap();
    front(&fake, "com.other.app").await;
    act(&d, tap("Back")).await.unwrap();
    assert_eq!(sent(&fake), 2, "{:?}", fake.calls());
}

#[tokio::test(start_paused = true)]
async fn a_launch_that_leaves_a_system_alert_in_front_names_the_alert_and_not_a_quit() {
    let (d, fake, _home) = setup(vec![screen(HOME, &["Fitness"], true)]);
    front(&fake, HOME).await;
    fake.set_quits_at_launch(true);
    let r = act(&d, json!({"action": {"kind": "launch", "app": "Example"}}))
        .await
        .unwrap();
    let summary = r["summary"].as_str().unwrap();
    assert!(
        summary.contains("but an alert is in front") && summary.contains("Example is not"),
        "{summary}"
    );
    assert!(!summary.contains("quit at start"), "{summary}");
}

#[tokio::test(start_paused = true)]
async fn launch_open_and_home_go_to_the_device_whatever_is_in_front() {
    let (d, fake, _home) = setup(vec![screen(HOME, &["Fitness"], false)]);
    front(&fake, HOME).await;
    act(&d, json!({"action": {"kind": "launch", "app": "Example"}}))
        .await
        .unwrap();
    front(&fake, "com.other.app").await;
    act(&d, json!({"action": {"kind": "press", "key": "home"}}))
        .await
        .unwrap();
}

#[tokio::test(start_paused = true)]
async fn an_alert_the_springboard_hosts_over_the_app_is_answered_not_refused() {
    let (d, fake, _home) = setup(vec![screen("com.example", &["Row 0"], true)]);
    front(&fake, "com.example").await;
    act(&d, tap("Allow")).await.unwrap();
    assert_eq!(sent(&fake), 1, "{:?}", fake.calls());
}

#[tokio::test(start_paused = true)]
async fn the_keyboard_and_the_apps_own_screens_are_not_another_app() {
    let (d, fake, _home) = setup(vec![screen("com.example", &["Row 0", "Row 1"], false)]);
    front(&fake, "com.example").await;
    for text in ["Row 0", "Row 1", "Row 0"] {
        act(&d, tap(text)).await.unwrap();
    }
    assert_eq!(sent(&fake), 3);
}
