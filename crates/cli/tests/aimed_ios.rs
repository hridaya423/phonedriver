//! Decision D357: on an iPhone or a Simulator, which raises no window events, the app in front is asked for before
//! each touch, and a touch is sent only into the app the call was aimed at.

use crate::fakes::OneDevice;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use phonedriver::daemon::rpc::RpcError;
use phonedriver::daemon::{Config, Daemon};
use phonedriver_core::device::{AppExit, AppId, Capabilities, Device};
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
        .any(|app| message == format!("another app took the screen ({app}); {end}"))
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
    for (left, erases) in [(59, 2), (0, 1)] {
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
            assert_eq!(keyed[1], "Keystrokes(59 chars)", "{keyed:?}");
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
