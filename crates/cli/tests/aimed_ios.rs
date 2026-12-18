//! Decision D357: on an iPhone or a Simulator, which raises no window events, the app in front is asked for before
//! each touch, and a touch is sent only into the app the call was aimed at.

use crate::fakes::OneDevice;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use phonedriver::daemon::rpc::RpcError;
use phonedriver::daemon::{Config, Daemon};
use phonedriver_core::device::{AppExit, AppId, Capabilities, DeviceApps, TextInput};
use phonedriver_core::error::{Error, Op};
use phonedriver_core::geometry::Scale;
use phonedriver_core::raw::RawTree;
use phonedriver_core::testing::{Call, FakeDevice};
use serde_json::{Value, json};

const HOME: &str = "com.apple.springboard";
const SPOTLIGHT: &str = "com.apple.Spotlight";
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
        pid: None,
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
        pid: None,
    }
}

async fn on_the_home_screen_after(
    action: Value,
    still_running: &[&str],
) -> (Arc<Daemon>, Arc<FakeDevice>, tempfile::TempDir) {
    let (d, fake, home) = setup(vec![screen("com.example", &["Send"], false)]);
    fake.set_running(still_running);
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
async fn an_app_the_log_says_lives_or_was_stopped_is_neither_called_crashed_nor_waited_for() {
    for exit in [AppExit::Alive, AppExit::Stopped] {
        let (reply, d, _fake, _home) = sent_with_the_log_saying(exit.clone()).await;
        assert!(reply["crashed"].is_null(), "{exit:?}: {reply}");
        let began = tokio::time::Instant::now();
        let kept = d.call("person", "why", json!({})).await.unwrap();
        assert!(
            began.elapsed() < std::time::Duration::from_secs(1),
            "{exit:?}: {:?}",
            began.elapsed()
        );
        assert!(
            !kept.to_string().contains("\"crashed\""),
            "{exit:?}: {kept}"
        );
    }
}

/// An exit that is no crash signal is left to the process list (D393): the fake lists no process for the app.
#[tokio::test(start_paused = true)]
async fn another_exit_the_log_shows_is_left_to_the_process_list() {
    let (reply, _d, _fake, _home) = sent_with_the_log_saying(AppExit::Ended).await;
    assert_eq!(
        reply["crashed"]["what"],
        "the app's process ended during this step; macOS had written no crash report yet",
        "{reply}"
    );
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
        on_the_home_screen_after(json!({"kind": "tap", "target": {"text": "Send"}}), &[]).await;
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
    for (still_running, said) in [(&["com.example"][..], false), (&[][..], true)] {
        let (d, _fake, _home) = on_the_home_screen_after(
            json!({"kind": "tap", "target": {"text": "Send"}}),
            still_running,
        )
        .await;
        let began = tokio::time::Instant::now();
        let kept = d.call("person", "why", json!({})).await.unwrap();
        let waited = began.elapsed().as_secs();
        assert!((35..=45).contains(&waited), "{waited}");
        assert_eq!(kept.to_string().contains("process ended"), said, "{kept}");
        assert_eq!(kept.to_string().contains("\"crashed\""), said, "{kept}");
    }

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

fn form(package: &str, held: &str) -> RawTree {
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"{package}","bounds":[0,0,360,800]}}],"nodes":[
        {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},
        {{"p":0,"w":1,"cls":"android.widget.EditText","desc":"Name","text":"{held}","b":[0,100,360,150],"f":"vVeEF","a":["tap"]}}]}}"#
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

/// A Simulator: no field's value can be set, so a field is emptied with keys.
fn typing(held: &str) -> (Arc<Daemon>, Arc<FakeDevice>, tempfile::TempDir) {
    let fake = Arc::new(
        FakeDevice::new(vec![form("com.example", held)])
            .with_id("sim:FAKE-UDID")
            .lacking(Capabilities::TEXT_SET),
    );
    fake.install(&[("com.example", "Example"), ("com.other.app", "Other")]);
    let home = tempfile::tempdir().unwrap();
    let d = Daemon::new(
        Arc::new(OneDevice(fake.clone())),
        Config {
            home: home.path().to_path_buf(),
        },
    );
    (d, fake, home)
}

fn another_app_comes_up(fake: &std::sync::Weak<FakeDevice>) -> Option<Vec<RawTree>> {
    fake.upgrade()?
        .set_foreground(Some(AppId("com.other.app".into())));
    Some(vec![form("com.other.app", "Keep me")])
}

fn keyed(fake: &FakeDevice) -> Vec<String> {
    fake.calls()
        .iter()
        .filter_map(|c| match c {
            Call::Text(t) => Some(format!("{t:?}")),
            Call::Key(k) => Some(format!("{k:?}")),
            _ => None,
        })
        .collect()
}

/// The refusal names the other app, by its id until the daemon has read the list of apps.
fn took(message: &str, end: &str) -> bool {
    ["Other", "com.other.app"]
        .iter()
        .any(|app| message == format!("focus moved to {app}; {end}"))
}

/// Decision D566: keys go to whatever has the keyboard, so the app in front is asked for again before each run.
#[tokio::test(start_paused = true)]
async fn nothing_is_typed_or_erased_when_another_app_came_up_after_the_focus_tap() {
    for held in ["", "old text"] {
        let (d, fake, _home) = typing(held);
        front(&fake, "com.example").await;
        let weak = Arc::downgrade(&fake);
        fake.on_gesture(move |_| another_app_comes_up(&weak));
        let e = act(
            &d,
            json!({"action": {"kind": "type", "text": "hunter2", "into": {"text": "Name"}}}),
        )
        .await
        .unwrap_err();
        assert!(took(&e.message, "nothing more was sent"), "{held:?}: {e:?}");
        assert!(keyed(&fake).is_empty(), "{held:?}: {:?}", keyed(&fake));
    }
}

#[tokio::test(start_paused = true)]
async fn the_new_text_and_the_enter_are_not_sent_into_an_app_that_came_up_before_them() {
    for (held, sent_before) in [("old text", 1), ("", 1)] {
        let (d, fake, _home) = typing(held);
        front(&fake, "com.example").await;
        let weak = Arc::downgrade(&fake);
        fake.on_text(move |_| another_app_comes_up(&weak));
        let e = act(
            &d,
            json!({"action": {"kind": "type", "text": "hunter2", "into": {"text": "Name"}, "submit": true}}),
        )
        .await
        .unwrap_err();
        assert!(took(&e.message, "nothing more was sent"), "{held:?}: {e:?}");
        assert_eq!(
            keyed(&fake).len(),
            sent_before,
            "{held:?}: {:?}",
            keyed(&fake)
        );
    }
}

/// A Simulator names the app it is leaving for a moment, so keys sent as another one comes up can reach that one
/// with the app asked for first having answered as before. A field there that holds the text proves nothing.
#[tokio::test(start_paused = true)]
async fn text_found_in_an_app_that_came_up_while_it_was_typed_is_not_called_landed() {
    let (d, fake, _home) = typing("");
    front(&fake, "com.example").await;
    fake.on_text(|_| Some(vec![form("com.other.app", "hunter2")]));
    let r = act(
        &d,
        json!({"action": {"kind": "type", "text": "hunter2", "into": {"text": "Name"}}}),
    )
    .await
    .unwrap();
    assert_eq!(r["verified"], false, "{r:#}");
    assert_eq!(
        r["unverified"]["shows"], "com.other.app came to the front while this was typed",
        "{r:#}"
    );
}

/// A Simulator drops the first modified key after an app starts, so the select-all of a long erase did nothing and
/// its delete took one character.
#[tokio::test(start_paused = true)]
async fn a_long_erase_the_app_took_as_one_delete_is_sent_again() {
    for (left, erases) in [(59, 2), (60, 2), (0, 1)] {
        let (d, fake, _home) = typing(&"x".repeat(60));
        front(&fake, "com.example").await;
        let sent = AtomicUsize::new(0);
        fake.on_text(move |_| {
            let held = match sent.fetch_add(1, Ordering::SeqCst) {
                0 => "x".repeat(left),
                n if n < erases => String::new(),
                _ => "zz".to_string(),
            };
            Some(vec![form("com.example", &held)])
        });
        let r = act(
            &d,
            json!({"action": {"kind": "type", "text": "zz", "into": {"text": "Name"}}}),
        )
        .await
        .unwrap();
        let keyed = keyed(&fake);
        assert_eq!(keyed.len(), erases + 1, "{left}: {keyed:?}");
        if left > 0 {
            assert_eq!(keyed[1], format!("Keystrokes({left} chars)"), "{keyed:?}");
        }
        assert_eq!(r["verified"], true, "{left}: {r:#}");
    }
}

#[tokio::test(start_paused = true)]
async fn the_home_screens_search_opening_spotlight_is_typed_into() {
    let fake = Arc::new(
        FakeDevice::new(vec![form(HOME, "")])
            .with_id("sim:FAKE-UDID")
            .lacking(Capabilities::TEXT_SET),
    );
    fake.install(&[(HOME, "SpringBoard"), (SPOTLIGHT, "Spotlight")]);
    let home = tempfile::tempdir().unwrap();
    let d = Daemon::new(
        Arc::new(OneDevice(fake.clone())),
        Config {
            home: home.path().to_path_buf(),
        },
    );
    front(&fake, HOME).await;
    let weak = Arc::downgrade(&fake);
    fake.on_gesture(move |_| {
        weak.upgrade()?
            .set_foreground(Some(AppId(SPOTLIGHT.into())));
        Some(vec![form(SPOTLIGHT, "")])
    });
    fake.on_text(|_| Some(vec![form(SPOTLIGHT, "safari")]));
    let r = act(
        &d,
        json!({"action": {"kind": "type", "text": "safari", "into": {"text": "Name"}}}),
    )
    .await
    .unwrap();
    assert_eq!(r["verified"], true, "{r:#}");
    assert_eq!(keyed(&fake).len(), 1, "{:?}", keyed(&fake));
}

#[tokio::test(start_paused = true)]
async fn a_key_is_not_pressed_into_another_app_than_the_screen_last_read() {
    let (d, fake, _home) = typing("");
    front(&fake, "com.example").await;
    d.call("default", "snapshot", json!({})).await.unwrap();
    front(&fake, "com.other.app").await;
    fake.set_tree(form("com.other.app", "Keep me"));
    for action in [
        json!({"kind": "press", "key": "enter"}),
        json!({"kind": "type", "text": "hunter2"}),
    ] {
        d.call("default", "snapshot", json!({})).await.unwrap();
        front(&fake, "com.example").await;
        fake.set_tree(form("com.example", ""));
        d.call("default", "snapshot", json!({})).await.unwrap();
        front(&fake, "com.other.app").await;
        fake.set_tree(form("com.other.app", "Keep me"));
        let e = act(&d, json!({"action": action})).await.unwrap_err();
        assert!(took(&e.message, "nothing was sent"), "{action}: {e:?}");
    }
    assert!(keyed(&fake).is_empty(), "{:?}", keyed(&fake));
}

/// A Simulator whose native fields can be set where they are, as simio sets them.
fn setting(held: &str) -> (Arc<Daemon>, Arc<FakeDevice>, tempfile::TempDir) {
    on_a_simulator(
        FakeDevice::new(vec![form("com.example", held)])
            .lacking(Capabilities::TEXT_SET)
            .setting_fields(),
    )
}

fn on_a_simulator(fake: FakeDevice) -> (Arc<Daemon>, Arc<FakeDevice>, tempfile::TempDir) {
    let fake = Arc::new(fake.with_id("sim:FAKE-UDID"));
    fake.install(&[("com.example", "Example"), ("com.other.app", "Other")]);
    let home = tempfile::tempdir().unwrap();
    let d = Daemon::new(
        Arc::new(OneDevice(fake.clone())),
        Config {
            home: home.path().to_path_buf(),
        },
    );
    (d, fake, home)
}

fn fields_set(fake: &FakeDevice) -> Vec<(String, TextInput)> {
    fake.calls()
        .iter()
        .filter_map(|c| match c {
            Call::FieldSet(app, t) => Some((app.0.clone(), t.clone())),
            _ => None,
        })
        .collect()
}

fn type_secret(text: &str) -> Value {
    json!({"action": {"kind": "type", "text": text, "secret": true, "into": {"text": "Name"}}})
}

/// Decision D625: keys go to whatever has the keyboard when they arrive, and a Simulator goes on naming the app it
/// is leaving, so a secret is put on the field of the aimed app itself and no key carries it.
#[tokio::test(start_paused = true)]
async fn a_secret_on_a_simulator_is_set_on_the_aimed_field_and_no_key_carries_it() {
    let (d, fake, _home) = setting("old");
    front(&fake, "com.example").await;
    fake.on_field(|_, _| (Ok(true), Some(vec![form("com.example", "hunter2")])));
    let r = act(&d, type_secret("hunter2")).await.unwrap();
    assert_eq!(r["verified"], true, "{r:#}");
    assert!(!r.to_string().contains("hunter2"), "{r:#}");
    assert!(keyed(&fake).is_empty(), "{:?}", keyed(&fake));
    assert_eq!(
        fields_set(&fake),
        [(
            "com.example".to_string(),
            TextInput::SetSecret("hunter2".into())
        )]
    );
}

#[tokio::test(start_paused = true)]
async fn a_secret_the_aimed_apps_field_does_not_take_is_not_typed_with_keys() {
    let (d, fake, _home) = setting("");
    front(&fake, "com.example").await;
    fake.on_field(|_, _| (Ok(false), None));
    let mut step = type_secret("hunter2");
    step["action"]["submit"] = json!(true);
    let e = act(&d, step).await.unwrap_err();
    assert!(
        e.message.contains("nothing was typed") && !e.message.contains("hunter2"),
        "{e:?}"
    );
    assert!(keyed(&fake).is_empty(), "{:?}", keyed(&fake));
}

#[tokio::test(start_paused = true)]
async fn a_secret_for_an_app_another_came_up_over_is_neither_set_nor_typed() {
    let (d, fake, _home) = setting("");
    front(&fake, "com.example").await;
    let weak = Arc::downgrade(&fake);
    fake.on_gesture(move |_| another_app_comes_up(&weak));
    let e = act(&d, type_secret("hunter2")).await.unwrap_err();
    assert!(took(&e.message, "nothing more was sent"), "{e:?}");
    assert!(keyed(&fake).is_empty(), "{:?}", keyed(&fake));
    assert!(fields_set(&fake).is_empty(), "{:?}", fake.calls());
}

#[tokio::test(start_paused = true)]
async fn the_enter_after_a_set_secret_is_not_pressed_into_another_app() {
    let (d, fake, _home) = setting("");
    front(&fake, "com.example").await;
    let weak = Arc::downgrade(&fake);
    fake.on_field(move |_, _| (Ok(true), another_app_comes_up(&weak)));
    let mut step = type_secret("hunter2");
    step["action"]["submit"] = json!(true);
    let e = act(&d, step).await.unwrap_err();
    assert!(took(&e.message, "nothing more was sent"), "{e:?}");
    assert!(keyed(&fake).is_empty(), "{:?}", keyed(&fake));
}

#[tokio::test(start_paused = true)]
async fn a_secret_with_no_field_to_set_it_on_is_not_typed() {
    let (d, fake, _home) = on_a_simulator(
        FakeDevice::new(vec![screen("com.example", &["Row 0"], false)])
            .lacking(Capabilities::TEXT_SET)
            .setting_fields(),
    );
    front(&fake, "com.example").await;
    d.call("default", "snapshot", json!({})).await.unwrap();
    let e = act(
        &d,
        json!({"action": {"kind": "type", "text": "hunter2", "secret": true}}),
    )
    .await
    .unwrap_err();
    assert!(!e.message.contains("hunter2"), "{e:?}");
    assert!(keyed(&fake).is_empty(), "{:?}", keyed(&fake));
    assert!(fields_set(&fake).is_empty(), "{:?}", fake.calls());
}

#[tokio::test(start_paused = true)]
async fn a_field_that_holds_text_is_emptied_by_setting_it_not_with_deletes() {
    let (d, fake, _home) = setting("old text");
    front(&fake, "com.example").await;
    fake.on_field(|_, _| (Ok(true), Some(vec![form("com.example", "")])));
    fake.on_text(|_| Some(vec![form("com.example", "new")]));
    let r = act(
        &d,
        json!({"action": {"kind": "type", "text": "new", "mode": "paste", "into": {"text": "Name"}}}),
    )
    .await
    .unwrap();
    assert_eq!(r["verified"], true, "{r:#}");
    assert_eq!(keyed(&fake), ["Paste(3 chars)"]);
    assert_eq!(
        fields_set(&fake),
        [(
            "com.example".to_string(),
            TextInput::SetValue(String::new())
        )]
    );
}

/// Decision D1313: a plain replacement into a native field is a value set where the field is, with no key and no
/// wait for the keyboard.
#[tokio::test(start_paused = true)]
async fn a_plain_replacement_into_a_native_field_is_one_value_set_and_no_key() {
    let (d, fake, _home) = setting("old text");
    front(&fake, "com.example").await;
    fake.on_field(|_, t| match t {
        TextInput::SetValue(v) => (Ok(true), Some(vec![form("com.example", v)])),
        t => panic!("{t:?}"),
    });
    let r = act(
        &d,
        json!({"action": {"kind": "type", "text": "new", "into": {"text": "Name"}}}),
    )
    .await
    .unwrap();
    assert_eq!(r["verified"], true, "{r:#}");
    assert!(keyed(&fake).is_empty(), "{:?}", keyed(&fake));
    assert_eq!(
        fields_set(&fake),
        [("com.example".to_string(), TextInput::SetValue("new".into()))]
    );
}

#[tokio::test(start_paused = true)]
async fn a_replacement_the_field_does_not_take_by_set_is_typed_with_keys() {
    for refusal in [
        || Ok(false),
        || {
            Err(Error::Unsupported {
                op: Op::Text,
                reason: "a multi-line text view does not tell its app about a value set on it",
            })
        },
    ] {
        let (d, fake, _home) = setting("old");
        front(&fake, "com.example").await;
        fake.on_field(move |_, _| (refusal(), None));
        fake.on_text(|_| Some(vec![form("com.example", "new")]));
        let r = act(
            &d,
            json!({"action": {"kind": "type", "text": "new", "into": {"text": "Name"}}}),
        )
        .await
        .unwrap();
        assert_eq!(r["verified"], true, "{r:#}");
        assert_eq!(
            fields_set(&fake)[0].1,
            TextInput::SetValue("new".into()),
            "{:?}",
            fields_set(&fake)
        );
        assert_eq!(keyed(&fake).last().unwrap(), "Paste(3 chars)");
    }
}

#[tokio::test(start_paused = true)]
async fn a_chosen_mode_or_text_with_a_return_in_it_stays_on_keys() {
    for step in [
        json!({"kind": "type", "text": "new", "mode": "keys", "into": {"text": "Name"}}),
        json!({"kind": "type", "text": "one\ntwo", "into": {"text": "Name"}}),
    ] {
        let (d, fake, _home) = setting("old");
        front(&fake, "com.example").await;
        fake.on_text(|_| Some(vec![form("com.example", "x")]));
        act(&d, json!({ "action": step })).await.unwrap();
        assert!(
            fields_set(&fake)
                .iter()
                .all(|(_, t)| *t == TextInput::SetValue(String::new())),
            "{step}: {:?}",
            fields_set(&fake)
        );
        assert!(!keyed(&fake).is_empty(), "{step}");
    }
}

/// Decision D626: keys that follow each other fast can all arrive in an app that comes up, so long text goes in
/// runs, and the next is sent only once the field shows the last.
#[tokio::test(start_paused = true)]
async fn long_text_goes_in_runs_of_sixteen_each_sent_after_the_field_shows_the_last() {
    let text = "abcdefghijklmnopqrstuvwxyz0123456789ABCD";
    let (d, fake, _home) = setting("");
    front(&fake, "com.example").await;
    let held = std::sync::Mutex::new(String::new());
    fake.on_text(move |t| {
        let TextInput::Paste(run) = t else {
            panic!("{t:?}")
        };
        assert!(run.chars().count() <= 16, "{run}");
        let mut held = held.lock().unwrap();
        held.push_str(run);
        Some(vec![form("com.example", &held)])
    });
    let r = act(
        &d,
        json!({"action": {"kind": "type", "text": text, "mode": "paste", "into": {"text": "Name"}}}),
    )
    .await
    .unwrap();
    assert_eq!(r["verified"], true, "{r:#}");
    assert_eq!(keyed(&fake).len(), 3, "{:?}", keyed(&fake));
}

#[tokio::test(start_paused = true)]
async fn no_further_run_and_no_enter_follow_a_run_the_field_did_not_show() {
    let text = "abcdefghijklmnopqrstuvwxyz0123456789ABCD";
    let (d, fake, _home) = setting("");
    front(&fake, "com.example").await;
    let e = act(
        &d,
        json!({"action": {"kind": "type", "text": text, "mode": "paste", "into": {"text": "Name"}, "submit": true}}),
    )
    .await
    .unwrap_err();
    assert!(
        e.message.contains("16 of 40 characters were sent")
            && e.message.contains("at most those 16"),
        "{e:?}"
    );
    assert_eq!(keyed(&fake), ["Paste(16 chars)"]);
}

#[tokio::test(start_paused = true)]
async fn a_run_that_another_app_came_up_over_names_that_app_once() {
    let (d, fake, _home) = setting("");
    front(&fake, "com.example").await;
    let weak = Arc::downgrade(&fake);
    fake.on_text(move |_| another_app_comes_up(&weak));
    let e = act(
        &d,
        json!({"action": {"kind": "type", "text": "x".repeat(40), "mode": "paste", "into": {"text": "Name"}}}),
    )
    .await
    .unwrap_err();
    assert!(
        e.message.contains("(com.other.app came to the front)")
            && e.message.contains("16 of 40 characters were sent")
            && !e.message.contains("nothing more was sent"),
        "{e:?}"
    );
    assert_eq!(keyed(&fake), ["Paste(16 chars)"]);
}

/// A UITextView on a Simulator takes a value set on it and never tells its app (seen on the testbed's vertical
/// field, iOS 26.5), so none is set on one.
#[tokio::test(start_paused = true)]
async fn a_view_that_keeps_a_set_value_from_its_app_is_emptied_with_keys_and_takes_no_secret() {
    let never = || {
        Err(Error::Unsupported {
            op: Op::Text,
            reason: "a multi-line text view does not tell its app about a value set on it",
        })
    };
    let (d, fake, _home) = setting("old");
    front(&fake, "com.example").await;
    fake.on_field(move |_, _| (never(), None));
    let e = act(&d, type_secret("hunter2")).await.unwrap_err();
    assert!(
        e.message.starts_with("nothing was typed:")
            && e.message.contains("multi-line")
            && e.message.contains("single-line or password field")
            && e.message.contains("PHONEDRIVER_SIM_SECRET_KEYS=1"),
        "{e:?}"
    );
    assert!(keyed(&fake).is_empty(), "{:?}", keyed(&fake));
    fake.on_text(|t| {
        let now = match t {
            TextInput::Keystrokes(_) => "",
            _ => "new",
        };
        Some(vec![form("com.example", now)])
    });
    let r = act(
        &d,
        json!({"action": {"kind": "type", "text": "new", "into": {"text": "Name"}}}),
    )
    .await
    .unwrap();
    assert_eq!(r["verified"], true, "{r:#}");
    assert_eq!(keyed(&fake), ["Keystrokes(3 chars)", "Paste(3 chars)"]);
}

/// One delete can take a character made of several, as it took `rtl-arabic`'s emoji of four from a field a persona
/// was replacing (iOS 26.5).
#[tokio::test(start_paused = true)]
async fn a_long_erase_that_took_one_emoji_of_several_characters_is_sent_again() {
    let kept = "x".repeat(40);
    let (d, fake, _home) = typing(&format!("{kept}\u{1f469}\u{1f3fd}\u{200d}\u{1f4bb}"));
    front(&fake, "com.example").await;
    let sent = AtomicUsize::new(0);
    fake.on_text(move |_| {
        let held = match sent.fetch_add(1, Ordering::SeqCst) {
            0 => kept.clone(),
            1 => String::new(),
            _ => "zz".to_string(),
        };
        Some(vec![form("com.example", &held)])
    });
    let r = act(
        &d,
        json!({"action": {"kind": "type", "text": "zz", "into": {"text": "Name"}}}),
    )
    .await
    .unwrap();
    assert_eq!(
        keyed(&fake)[1],
        "Keystrokes(40 chars)",
        "{:?}",
        keyed(&fake)
    );
    assert_eq!(r["verified"], true, "{r:#}");
}

/// Text an erase left behind must not count as the first run having arrived.
#[tokio::test(start_paused = true)]
async fn text_an_erase_left_behind_is_not_taken_for_the_run_that_was_sent() {
    let old = "y".repeat(60);
    let (d, fake, _home) = setting(&old);
    front(&fake, "com.example").await;
    fake.on_field(|_, _| (Ok(false), None));
    let e = act(
        &d,
        json!({"action": {"kind": "type", "text": "x".repeat(40), "into": {"text": "Name"}}}),
    )
    .await
    .unwrap_err();
    assert!(e.message.contains("16 of 40 characters were sent"), "{e:?}");
}

/// A deep link can crash the app in front as a tap can; the reply said `opened ... · new screen` over the home
/// screen and `bug` did not name it (the testbed's `putb://<too large a number>`, iOS 26.5).
#[tokio::test(start_paused = true)]
async fn an_address_that_ends_the_app_in_front_says_so_as_a_tap_does() {
    for (still_running, written, said) in [
        (&["com.example"][..], None, None),
        (&[][..], None, Some("process ended")),
        (
            &[][..],
            Some("EXC_BREAKPOINT (SIGTRAP) in Link.open()"),
            Some("Link.open()"),
        ),
    ] {
        let (d, fake, _home) = setup(vec![screen("com.example", &["Send"], false)]);
        front(&fake, "com.example").await;
        fake.set_running(still_running);
        fake.answer_logs(report(None));
        let later = fake.clone();
        fake.on_open(move |_| {
            later.set_trees(vec![screen(HOME, &["Fitness", "Watch"], false)]);
            written.map(str::to_string)
        });
        d.call("default", "snapshot", json!({})).await.unwrap();
        let r = act(
            &d,
            json!({"action": {"kind": "open", "url": "com.example://boom"}}),
        )
        .await
        .unwrap();
        match said {
            Some(said) => assert!(
                r["crashed"]["what"]
                    .as_str()
                    .is_some_and(|w| w.contains(said)),
                "{r:#}"
            ),
            None => assert_eq!(r["crashed"], Value::Null, "{r:#}"),
        }
    }
}

/// A link can start an app that was not in front and crash it before the reply, which showed the home screen alone
/// (the gap D630 left): on a Simulator the app is the one installed app that claims the link's scheme.
#[tokio::test(start_paused = true)]
async fn an_address_that_starts_an_app_and_crashes_it_names_that_app() {
    use phonedriver_core::routes::{Link, Path, Routes};
    let claims = Routes {
        links: vec![Link {
            scheme: "shop".into(),
            host: None,
            path: Path::Any,
            activity: String::new(),
        }],
        exported: Vec::new(),
    };
    let alone = &[("com.example", "Example"), (HOME, "SpringBoard")][..];
    let both = &[("com.example", "Example"), ("com.other.app", "Other")][..];
    for (from, apps, running, url, blamed) in [
        (HOME, alone, &[][..], "shop://boom", Some("com.example")),
        (HOME, alone, &["com.example"][..], "shop://boom", None),
        (
            "com.mail",
            alone,
            &["com.mail"][..],
            "SHOP://boom",
            Some("com.example"),
        ),
        (HOME, alone, &[][..], "mail://boom", None),
        (HOME, both, &[][..], "shop://boom", None),
    ] {
        let fake = Arc::new(
            FakeDevice::new(vec![screen(from, &["Inbox"], false)])
                .with_id("sim:FAKE-UDID")
                .with_routes(claims.clone()),
        );
        fake.install(apps);
        let home = tempfile::tempdir().unwrap();
        let d = Daemon::new(
            Arc::new(OneDevice(fake.clone())),
            Config {
                home: home.path().to_path_buf(),
            },
        );
        fake.set_foreground(Some(AppId(from.into())));
        fake.set_running(running);
        fake.answer_logs(report(None));
        let later = fake.clone();
        fake.on_open(move |_| {
            later.set_trees(vec![screen(HOME, &["Fitness", "Watch"], false)]);
            None
        });
        d.call("default", "snapshot", json!({})).await.unwrap();
        let r = act(&d, json!({"action": {"kind": "open", "url": url}}))
            .await
            .unwrap();
        assert_eq!(
            r["crashed"]["app"].as_str(),
            blamed,
            "{from} {url} running={running:?}: {r:#}"
        );
    }
}
