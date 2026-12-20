//! Decision D357: on an iPhone or a Simulator, which raises no window events, the app in front is asked for before
//! each touch, and a touch is sent only into the app the call was aimed at.

use crate::fakes::OneDevice;

use std::sync::Arc;

use phonedriver::daemon::rpc::RpcError;
use phonedriver::daemon::{Config, Daemon};
use phonedriver_core::device::{AppExit, AppId, Capabilities, DeviceApps, TextInput};
use phonedriver_core::error::{Error, Op};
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

/// Decision D1313: a replacement the field does not take by a value set still lands, through keys.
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
