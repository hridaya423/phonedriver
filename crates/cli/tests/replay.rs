use crate::fakes;

use std::path::PathBuf;
use std::sync::Arc;

use assert_cmd::Command;
use async_trait::async_trait;
use fakes::tree;
use phonedriver::daemon::{Config, Daemon, DeviceSource, Listed};
use phonedriver_core::device::{Capabilities, Device, DeviceCore, Image, ImageFormat, TextInput};
use phonedriver_core::error::Error;
use phonedriver_core::geometry::Scale;
use phonedriver_core::raw::RawTree;
use phonedriver_core::testing::{Call, FakeDevice};
use serde_json::{Value, json};

struct One(Arc<FakeDevice>);

#[async_trait]
impl DeviceSource for One {
    async fn list(&self) -> Result<Vec<Listed>, Error> {
        Ok(vec![Listed {
            id: self.0.info().id.clone(),
            model: "Fake".into(),
            os: None,
            tier: "fake".into(),
            capabilities: self.0.info().capabilities,
        }])
    }
    async fn connect(&self, _id: &str) -> Result<Arc<dyn Device>, Error> {
        Ok(self.0.clone())
    }
}

fn field(value: &str) -> RawTree {
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}}],"nodes":[
        {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},
        {{"p":0,"w":1,"cls":"android.widget.EditText","text":"{value}","desc":"Field","b":[0,100,360,160],"f":"vVeEF","a":["tap","set_text"]}}]}}"#
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

fn setup(trees: Vec<RawTree>) -> (Arc<Daemon>, Arc<FakeDevice>, tempfile::TempDir) {
    let fake = Arc::new(FakeDevice::new(trees).lacking(Capabilities::FRAMES));
    let home = tempfile::tempdir().unwrap();
    let d = Daemon::new(
        Arc::new(One(fake.clone())),
        Config {
            home: home.path().to_path_buf(),
        },
    );
    (d, fake, home)
}

async fn ok(d: &Daemon, method: &str, params: Value) -> Value {
    d.call("default", method, params)
        .await
        .unwrap_or_else(|e| panic!("{method} failed: {e:?}"))
}

fn tap_ref(r: &str) -> Value {
    json!({"action": {"kind": "tap", "target": {"ref": r}}})
}

#[tokio::test(start_paused = true)]
async fn the_journal_holds_each_action_that_worked_with_a_target_that_outlives_its_ref() {
    let (d, _fake, _home) = setup(vec![tree(&["One", "Two"])]);
    ok(&d, "snapshot", json!({})).await;
    ok(&d, "act", tap_ref("e1")).await;
    ok(
        &d,
        "act",
        json!({"action": {"kind": "tap", "target": {"text": "Two"}}}),
    )
    .await;
    d.call(
        "default",
        "act",
        json!({"action": {"kind": "tap", "target": {"text": "Nowhere"}}}),
    )
    .await
    .expect_err("no such element");
    ok(
        &d,
        "act",
        json!({"action": {"kind": "press", "key": "back"}}),
    )
    .await;

    let saved = ok(&d, "journal", json!({})).await;
    let steps = saved["steps"].as_array().unwrap();
    assert_eq!(steps.len(), 3, "{saved}");
    assert_eq!(
        steps[0],
        json!({
            "method": "act",
            "params": {"action": {"kind": "tap", "target": {"text": "One", "role": "button"}, "count": null, "long": null}},
            "summary": "tapped @e1 \"One\"",
            "changed": false,
            "on": {"app": "com.example", "over": false},
            "near": {"role": "button", "i": 0, "before": null, "after": "Two", "siblings": ["One", "Two"]},
        })
    );
    assert_eq!(
        steps[1]["params"]["action"]["target"],
        json!({"text": "Two", "role": null})
    );
    assert_eq!(
        steps[2]["params"]["action"],
        json!({"kind": "press", "key": "back"})
    );
    assert_eq!(saved["over"], false);
    assert_eq!(ok(&d, "journal", json!({})).await["steps"], json!([]));
}

#[tokio::test(start_paused = true)]
async fn a_typed_secret_is_a_step_with_its_text_left_out() {
    let (d, _fake, _home) = setup(vec![field(""), field(""), field("hunter2")]);
    ok(&d, "snapshot", json!({})).await;
    ok(
        &d,
        "act",
        json!({"action": {"kind": "type", "text": "hunter2", "into": {"ref": "e1"}, "secret": true}}),
    )
    .await;
    let saved = ok(&d, "journal", json!({})).await;
    assert!(!saved.to_string().contains("hunter2"), "{saved}");
    let step = &saved["steps"][0];
    assert_eq!(step["method"], "act", "{step}");
    let action = &step["params"]["action"];
    assert_eq!(action["kind"], "type", "{step}");
    assert_eq!(action["secret"], true, "{step}");
    assert!(action.get("text").is_none(), "{step}");
    assert_eq!(action["into"]["text"], "Field", "{step}");
}

/// Kept with the mask in the secret's place, the step replayed as written: the Simulator's testbed was opened with a
/// link that read `token=•••`, and the replay said it worked (decision D749).
#[tokio::test(start_paused = true)]
async fn a_step_that_carried_a_secret_outside_what_was_typed_is_left_to_a_person() {
    let (d, _fake, _home) = setup(vec![field(""), field(""), field("hunter2")]);
    ok(&d, "snapshot", json!({})).await;
    ok(
        &d,
        "act",
        json!({"action": {"kind": "type", "text": "hunter2", "into": {"ref": "e1"}, "secret": true}}),
    )
    .await;
    ok(
        &d,
        "act",
        json!({"action": {"kind": "open", "url": "https://example.com/?token=hunter2"}}),
    )
    .await;
    ok(&d, "shell", json!({"command": "echo hunter2"})).await;
    ok(
        &d,
        "act",
        json!({"action": {"kind": "open", "url": "https://example.com/"}}),
    )
    .await;
    let kept = ok(&d, "why", json!({})).await;
    let saved = ok(&d, "journal", json!({})).await;
    for steps in [
        saved["steps"].as_array().unwrap().clone(),
        kept["steps"]
            .as_array()
            .unwrap()
            .iter()
            .map(|k| k["step"].clone())
            .collect(),
    ] {
        let steps: Vec<&Value> = steps.iter().filter(|s| s["method"] != "snapshot").collect();
        assert_eq!(steps.len(), 4, "{steps:?}");
        for left in &steps[1..3] {
            let what = left["manual"].as_str().unwrap_or_else(|| panic!("{left}"));
            assert!(what.contains("--secret") && what.contains("•••"), "{what}");
            assert!(left["params"].is_null(), "{left}");
        }
        assert_eq!(steps[3]["params"]["action"]["url"], "https://example.com/");
        assert!(!json!(steps).to_string().contains("hunter2"), "{steps:?}");
    }
}

/// A daemon on its own socket for the `phonedriver` binary to talk to, as `cli.rs` serves one.
async fn served(fake: Arc<FakeDevice>) -> (tempfile::TempDir, PathBuf) {
    served_from(Arc::new(One(fake))).await
}

pub(crate) async fn served_from(source: Arc<dyn DeviceSource>) -> (tempfile::TempDir, PathBuf) {
    let home = tempfile::tempdir().unwrap();
    let daemon = Daemon::new(
        source,
        Config {
            home: home.path().to_path_buf(),
        },
    );
    let socket = if cfg!(windows) {
        PathBuf::from(format!(
            r"\\.\pipe\phonedriver-test-{}-{}-replay",
            std::process::id(),
            home.path().file_name().unwrap().to_string_lossy()
        ))
    } else {
        home.path().join("run").join("d.sock")
    };
    let listener = phonedriver::daemon::socket::listen(&socket).await.unwrap();
    tokio::spawn(daemon.serve_on(listener));
    (home, socket)
}

/// Runs the CLI against that daemon: whether it succeeded, and what it printed (stdout and stderr).
pub(crate) async fn run(
    home: &tempfile::TempDir,
    socket: &PathBuf,
    args: &[&str],
) -> (bool, String) {
    let mut c = Command::cargo_bin("phonedriver").unwrap();
    c.env("PHONEDRIVER_HOME", home.path())
        .env("PHONEDRIVER_SOCKET", socket)
        .env_remove("PHONEDRIVER_SESSION")
        .env_remove("PHONEDRIVER_DEVICE")
        .env_remove("PHONEDRIVER_SECRET")
        .args(args);
    let out = tokio::task::spawn_blocking(move || c.output().unwrap())
        .await
        .unwrap();
    let shown = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    (out.status.success(), shown)
}

/// A saved `type --submit` sent Enter before anything could tell the text was wrong, and a field that closes on Enter
/// leaves the verdict unknown, so the replay went on. A replay checks the text first and sends Enter only after.
#[tokio::test(flavor = "multi_thread")]
async fn a_replayed_type_and_submit_whose_text_did_not_land_sends_no_enter() {
    let fake = Arc::new(FakeDevice::new(vec![field("")]).lacking(Capabilities::FRAMES));
    fake.on_text(|t| match t {
        TextInput::Paste(v) | TextInput::SetValue(v) | TextInput::Keystrokes(v)
            if v == "0655555552" =>
        {
            Some(vec![field("+10655555552")])
        }
        _ => None,
    });
    let (home, socket) = served(fake.clone()).await;
    let steps = home.path().join("search.steps");
    let typed = json!({"method": "act", "params": {"action": {"kind": "type", "text": "0655555552", "into": {"text": "Field", "role": "text_field"}, "submit": true}}, "summary": "typed into @e1"});
    std::fs::write(&steps, format!("{typed}\n")).unwrap();

    let (succeeded, shown) = run(&home, &socket, &["replay", steps.to_str().unwrap()]).await;
    assert!(!succeeded, "the field holds +10655555552: {shown}");
    assert!(shown.contains("+10655555552"), "{shown}");
    let enters = fake
        .calls()
        .into_iter()
        .filter(|c| {
            matches!(
                c,
                phonedriver_core::testing::Call::Key(phonedriver_core::device::Key::Enter)
            )
        })
        .count();
    assert_eq!(enters, 0, "Enter went out with the wrong text: {shown}");
}

/// A dialog window over the app, inset from the screen's edges as Android draws one (`real_dialog.json`).
fn dialog_over(labels: &[&str]) -> RawTree {
    let nodes: Vec<String> = std::iter::once(
        r#"{"p":-1,"w":2,"cls":"android.widget.FrameLayout","b":[20,300,340,500],"f":"vVe"}"#
            .to_string(),
    )
    .chain(labels.iter().enumerate().map(|(i, l)| {
        let top = 320 + 60 * i as i32;
        format!(
            r#"{{"p":0,"w":2,"cls":"android.widget.Button","text":"{l}","b":[40,{top},320,{}],"f":"vVe","a":["tap"]}}"#,
            top + 50
        )
    }))
    .collect();
    let json = format!(
        r#"{{"windows":[{{"id":2,"type":"application","package":"com.example","bounds":[20,300,340,500]}}],"nodes":[{}]}}"#,
        nodes.join(",")
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_replayed_step_stops_before_touching_a_dialog_that_was_not_in_front_when_it_was_saved() {
    let fake =
        Arc::new(FakeDevice::new(vec![dialog_over(&["OK", "One"])]).lacking(Capabilities::FRAMES));
    let (home, socket) = served(fake.clone()).await;
    let steps = home.path().join("tap.steps");
    let tap = json!({"method": "act", "params": {"action": {"kind": "tap", "target": {"text": "One"}}}, "summary": "tapped \"One\"", "on": {"app": "com.example", "over": false}});
    std::fs::write(&steps, format!("{tap}\n")).unwrap();

    let (replayed, shown) = run(&home, &socket, &["replay", steps.to_str().unwrap()]).await;
    assert!(!replayed, "{shown}");
    assert!(shown.contains("dialog"), "{shown}");
    assert!(
        !fake
            .calls()
            .iter()
            .any(|c| matches!(c, phonedriver_core::testing::Call::Gesture(_))),
        "the tap went out: {shown}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_replayed_step_saved_in_another_app_stops_before_touching_this_one() {
    let fake = Arc::new(FakeDevice::new(vec![tree(&["One"])]).lacking(Capabilities::FRAMES));
    let (home, socket) = served(fake.clone()).await;
    let steps = home.path().join("tap.steps");
    let tap = json!({"method": "act", "params": {"action": {"kind": "tap", "target": {"text": "One"}}}, "summary": "tapped \"One\"", "on": {"app": "com.other", "over": false}});
    std::fs::write(&steps, format!("{tap}\n")).unwrap();

    let (replayed, shown) = run(&home, &socket, &["replay", steps.to_str().unwrap()]).await;
    assert!(!replayed, "{shown}");
    assert!(shown.contains("com.other"), "{shown}");
    assert!(
        !fake
            .calls()
            .iter()
            .any(|c| matches!(c, phonedriver_core::testing::Call::Gesture(_))),
        "the tap went out: {shown}"
    );
}

/// A page with a title, as a settings screen draws one: a heading over its rows.
fn page(title: &str, rows: &[&str]) -> RawTree {
    let mut nodes = vec![
        r#"{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}"#
            .to_string(),
        format!(
            r#"{{"p":0,"w":1,"cls":"android.widget.TextView","text":"{title}","b":[0,40,360,90],"f":"vVeH"}}"#
        ),
    ];
    for (i, row) in rows.iter().enumerate() {
        let top = 100 + 100 * i as i32;
        nodes.push(format!(
            r#"{{"p":0,"w":1,"cls":"android.widget.Button","text":"{row}","b":[0,{top},360,{}],"f":"vVe","a":["tap"]}}"#,
            top + 60
        ));
    }
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}}],"nodes":[{}]}}"#,
        nodes.join(",")
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

/// The CLI run in `folder`, where `paths/` is looked for.
async fn run_in(
    folder: &std::path::Path,
    home: &tempfile::TempDir,
    socket: &PathBuf,
    args: &[&str],
) -> (bool, String) {
    let mut c = Command::cargo_bin("phonedriver").unwrap();
    c.current_dir(folder)
        .env("PHONEDRIVER_HOME", home.path())
        .env("PHONEDRIVER_SOCKET", socket)
        .env_remove("PHONEDRIVER_SESSION")
        .env_remove("PHONEDRIVER_DEVICE")
        .env_remove("PHONEDRIVER_SECRET")
        .args(args);
    let out = tokio::task::spawn_blocking(move || c.output().unwrap())
        .await
        .unwrap();
    let shown = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    (out.status.success(), shown)
}

fn settings_to(arrives: &'static str) -> Arc<FakeDevice> {
    let fake = Arc::new(
        FakeDevice::new(vec![page("Settings", &["Network"])]).lacking(Capabilities::FRAMES),
    );
    fake.install(&[("com.example", "Example")]);
    fake.on_gesture(move |_| Some(vec![page(arrives, &["Home net"])]));
    fake
}

const TO_WIFI: &str = concat!(
    r#"{"method":"act","params":{"action":{"kind":"tap","target":{"text":"Network"}}},"summary":"tapped \"Network\"","changed":true,"on":{"app":"com.example","over":false}}"#,
    "\n",
    r#"{"landmark":true,"method":"wait","params":{"condition":{"appears":{"role":"heading","text":"Wi-Fi"}},"timeout_ms":400}}"#,
    "\n"
);

/// Decision D131. Shown `paths: internet · replay paths/…/<name>.steps` after it had launched Settings, an agent
/// tapped its way: by then the path was a second call that started the app again. `launch` takes the path, by the
/// app's id or its name, so arriving is the first call.
#[tokio::test(flavor = "multi_thread")]
async fn launch_with_a_path_opens_the_app_goes_down_it_and_answers_with_where_it_arrived() {
    for app in ["com.example", "Example"] {
        let fake = settings_to("Wi-Fi");
        let (home, socket) = served(fake.clone()).await;
        let folder = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(folder.path().join("paths/com.example")).unwrap();
        std::fs::write(folder.path().join("paths/com.example/wifi.steps"), TO_WIFI).unwrap();

        let (arrived, shown) = run_in(
            folder.path(),
            &home,
            &socket,
            &["launch", app, "--path", "wifi"],
        )
        .await;
        assert!(arrived, "{shown}");
        assert!(shown.starts_with("arrived at \"Wi-Fi\""), "{shown}");
        assert!(shown.contains("\"Home net\""), "{shown}");
        let calls = fake.calls();
        let opened = calls
            .iter()
            .position(|c| matches!(c, phonedriver_core::testing::Call::Launch(_)));
        let tapped = calls
            .iter()
            .position(|c| matches!(c, phonedriver_core::testing::Call::Gesture(_)));
        assert!(
            opened.is_some() && opened < tapped,
            "the file holds no launch, so the app is opened first: {calls:?}"
        );
    }
}

pub(crate) struct Login {
    name: String,
    dark: bool,
    pub(crate) password: String,
    focus: usize,
}

impl Login {
    fn tree(&self) -> RawTree {
        let rows = [
            (
                "android.widget.EditText",
                "Name",
                self.name.as_str(),
                "vVeE",
            ),
            ("android.widget.Switch", "Dark theme", "", "vVec"),
            (
                "android.widget.EditText",
                "Password",
                self.password.as_str(),
                "vVeEP",
            ),
        ];
        let mut nodes = vec![
            json!({"p": -1, "w": 1, "cls": "android.widget.FrameLayout", "b": [0, 0, 360, 800], "f": "vVe"}),
        ];
        for (i, (class, label, text, flags)) in rows.iter().enumerate() {
            let top = 100.0 + 100.0 * i as f32;
            let mut flags = flags.to_string();
            if i == 1 && self.dark {
                flags.push('C');
            }
            if i == self.focus && *class == "android.widget.EditText" {
                flags.push('F');
            }
            let mut n = json!({"p": 0, "w": 1, "cls": class, "b": [0.0, top, 360.0, top + 60.0], "f": flags, "a": ["tap"]});
            if *class == "android.widget.EditText" {
                n["desc"] = json!(label);
                n["text"] = json!(text);
                n["a"] = json!(["tap", "set_text"]);
            } else {
                n["text"] = json!(label);
            }
            nodes.push(n);
        }
        let whole = json!({
            "windows": [{"id": 1, "type": "application", "package": "com.example", "bounds": [0, 0, 360, 800]}],
            "nodes": nodes,
        });
        RawTree::from_android_json(&whole.to_string(), Scale { density: 1.0 }).unwrap()
    }
}

pub(crate) fn login() -> (Arc<FakeDevice>, Arc<std::sync::Mutex<Login>>) {
    let form = Arc::new(std::sync::Mutex::new(Login {
        name: String::new(),
        dark: false,
        password: String::new(),
        focus: 9,
    }));
    let fake =
        Arc::new(FakeDevice::new(vec![form.lock().unwrap().tree()]).lacking(Capabilities::FRAMES));
    let f = form.clone();
    fake.on_gesture(move |g| {
        let at = g.fingers.first()?.first()?.at;
        let mut form = f.lock().unwrap();
        let row = ((at.y - 100.0) / 100.0).floor() as usize;
        match row {
            1 => form.dark = !form.dark,
            0 | 2 => form.focus = row,
            _ => {}
        }
        Some(vec![form.tree()])
    });
    let f = form.clone();
    fake.on_text(move |t| {
        let (TextInput::Paste(text)
        | TextInput::PasteSecret(text)
        | TextInput::SetValue(text)
        | TextInput::SetSecret(text)
        | TextInput::Keystrokes(text)) = t;
        let mut form = f.lock().unwrap();
        match form.focus {
            0 => form.name = text.clone(),
            2 => form.password = text.clone(),
            _ => {}
        }
        Some(vec![form.tree()])
    });
    (fake, form)
}

pub(crate) async fn run_env(
    home: &tempfile::TempDir,
    socket: &PathBuf,
    env: &[(&str, &str)],
    args: &[&str],
) -> (bool, String) {
    let mut c = Command::cargo_bin("phonedriver").unwrap();
    c.env("PHONEDRIVER_HOME", home.path())
        .env("PHONEDRIVER_SOCKET", socket)
        .env_remove("PHONEDRIVER_SESSION")
        .env_remove("PHONEDRIVER_DEVICE")
        .env_remove("PHONEDRIVER_SECRET")
        .args(args);
    for (k, v) in env {
        c.env(k, v);
    }
    let out = tokio::task::spawn_blocking(move || c.output().unwrap())
        .await
        .unwrap();
    let shown = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    (out.status.success(), shown)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_secret_field_of_a_set_is_saved_as_the_variable_it_is_read_from_and_replayed_from_it() {
    let (fake, form) = login();
    let (home, socket) = served(fake.clone()).await;
    let (ok, shown) = run_env(
        &home,
        &socket,
        &[("PHONEDRIVER_SECRET", "hunter2-hunter2")],
        &["set", "Name=Ada", "--secret", "Password"],
    )
    .await;
    assert!(ok, "{shown}");
    assert!(!shown.contains("hunter2"), "{shown}");
    assert_eq!(form.lock().unwrap().password, "hunter2-hunter2");
    let steps = home.path().join("secret.steps");
    let (ok, shown) = run(&home, &socket, &["save", steps.to_str().unwrap()]).await;
    assert!(ok, "{shown}");
    assert!(
        shown.contains("PHONEDRIVER_SECRET_1") && !shown.contains("hunter2"),
        "{shown}"
    );
    let saved = std::fs::read_to_string(&steps).unwrap();
    assert!(!saved.contains("hunter2"), "{saved}");
    let step: Value = serde_json::from_str(saved.trim()).unwrap();
    let secret_field = &step["params"]["action"]["fields"][1];
    assert_eq!(secret_field["secret"], true, "{saved}");
    assert_eq!(
        secret_field["secret_env"], "PHONEDRIVER_SECRET_1",
        "{saved}"
    );

    {
        let mut f = form.lock().unwrap();
        f.name.clear();
        f.password.clear();
        fake.set_tree(f.tree());
    }
    let (ok, shown) = run(&home, &socket, &["replay", steps.to_str().unwrap()]).await;
    assert!(!ok, "{shown}");
    assert!(shown.contains("PHONEDRIVER_SECRET_1"), "{shown}");
    assert_eq!(form.lock().unwrap().password, "");
    let (ok, shown) = run_env(
        &home,
        &socket,
        &[("PHONEDRIVER_SECRET_1", "hunter2-hunter2")],
        &["replay", steps.to_str().unwrap()],
    )
    .await;
    assert!(ok, "{shown}");
    assert!(!shown.contains("hunter2"), "{shown}");
    {
        let f = form.lock().unwrap();
        assert_eq!(
            (f.name.as_str(), f.password.as_str()),
            ("Ada", "hunter2-hunter2")
        );
    }

    let other = saved.replace("PHONEDRIVER_SECRET_1", "HOME");
    std::fs::write(&steps, other).unwrap();
    let (ok, shown) = run_env(
        &home,
        &socket,
        &[("HOME", "/root")],
        &["replay", steps.to_str().unwrap()],
    )
    .await;
    assert!(!ok && shown.contains("must begin"), "{shown}");
}

/// Decision D502: `bug` hands the run on as one folder (or as Markdown), with the steps that replay it, the screen
/// now and the failed requests, and no typed secret, no device id and no folder of this computer in any of it.
#[tokio::test(flavor = "multi_thread")]
async fn bug_writes_the_report_the_steps_and_the_screen_and_no_secret() {
    let (fake, _form) = login();
    fake.install(&[("com.example", "Example")]);
    fake.set_app_build("4.37.1 (437001)");
    let (home, socket) = served(fake.clone()).await;
    for args in [
        &["launch", "com.example", "--restart"][..],
        &["type", "Ada", "--into", "Name"],
        &["tap", "Dark theme"],
    ] {
        let (ok, shown) = run(&home, &socket, args).await;
        assert!(ok, "{args:?}: {shown}");
    }
    let (ok, shown) = run_env(
        &home,
        &socket,
        &[("PHONEDRIVER_SECRET", "hunter2-hunter2")],
        &["type", "--secret", "--into", "Password"],
    )
    .await;
    assert!(ok, "{shown}");

    let (ok, md) = run(&home, &socket, &["bug", "--md"]).await;
    assert!(ok, "{md}");
    assert!(md.starts_with("# Bug report: Example\n"), "{md}");
    assert!(
        md.contains("App: Example (com.example), build 4.37.1 (437001)"),
        "{md}"
    );
    assert!(md.contains("## The screen now"), "{md}");
    assert!(
        md.contains("source: none:"),
        "a fake device gives no source lines: {md}"
    );
    assert!(md.contains("## Steps file"), "{md}");
    assert!(md.contains("PHONEDRIVER_SECRET_1"), "{md}");

    let away = tempfile::tempdir().unwrap();
    let out = away.path().join("FOLDERz9q4");
    let (ok, shown) = run(
        &home,
        &socket,
        &["bug", "-o", out.to_str().unwrap(), "--last", "2"],
    )
    .await;
    assert!(ok, "{shown}");
    assert!(shown.contains("nothing was sent anywhere"), "{shown}");
    let (page, steps) = report_in(&out);
    assert_eq!(steps.lines().count(), 2, "the last two steps: {steps}");
    assert_eq!(
        page_data(&page)["script"],
        steps.as_str(),
        "the page holds the steps too"
    );
    assert!(
        page_data(&page)["report"]
            .as_str()
            .unwrap()
            .contains("phonedriver replay bug-"),
        "{page}"
    );
    let home_path = home.path().to_string_lossy().to_string();
    for (what, kept) in [("page", &page), ("steps", &steps), ("markdown", &md)] {
        for private in ["hunter2", "FOLDERz9q4", home_path.as_str()] {
            assert!(
                !kept.contains(private),
                "the {what} holds {private}:\n{kept}"
            );
        }
    }
}

/// The page and the steps file `bug -o <folder>` wrote into it, which is all it wrote.
fn report_in(folder: &std::path::Path) -> (String, String) {
    let mut names: Vec<String> = std::fs::read_dir(folder)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    let [page, steps] = &names[..] else {
        panic!("a page and a steps file: {names:?}");
    };
    assert!(
        page.starts_with("bug-") && page.ends_with(".html"),
        "{names:?}"
    );
    assert_eq!(steps, &page.replace(".html", ".steps"));
    (
        std::fs::read_to_string(folder.join(page)).unwrap(),
        std::fs::read_to_string(folder.join(steps)).unwrap(),
    )
}

/// The data a `bug` page holds.
fn page_data(html: &str) -> Value {
    let data = html
        .split_once("<script id=\"why-data\" type=\"application/json\">")
        .unwrap()
        .1;
    serde_json::from_str(data.split_once("</script>").unwrap().0).unwrap()
}

/// A device listed under its own id, as an Android phone is `android:<serial>`.
struct Itself(Arc<FakeDevice>);

#[async_trait]
impl DeviceSource for Itself {
    async fn list(&self) -> Result<Vec<Listed>, Error> {
        let info = self.0.info();
        Ok(vec![Listed {
            id: info.id.clone(),
            model: info.model.clone(),
            os: Some(info.os.clone()),
            tier: "fake".into(),
            capabilities: info.capabilities,
        }])
    }
    async fn connect(&self, _id: &str) -> Result<Arc<dyn Device>, Error> {
        Ok(self.0.clone())
    }
}

/// A report is made to be handed on, so a name its owner gave the device is nowhere in it: a Simulator goes by its
/// device type (a report from a named Simulator said `Device: <that name>, iOS 26.5`).
#[tokio::test(flavor = "multi_thread")]
async fn what_why_and_bug_write_holds_no_name_a_person_gave_the_device() {
    const NAME: &str = "Quillon's test phone";
    for released in [false, true] {
        let fake = Arc::new(
            FakeDevice::new(vec![field("")])
                .with_id("sim:FAKE-UDID")
                .given_name(NAME, "iPhone 17 Simulator"),
        );
        fake.install(&[("com.example", "Example")]);
        let (home, socket) = served_from(Arc::new(Itself(fake.clone()))).await;
        for args in [
            &["launch", "com.example", "--restart"][..],
            &["tap", "Field"],
        ] {
            let (ok, shown) = run(&home, &socket, args).await;
            assert!(ok, "{args:?}: {shown}");
        }
        if released {
            let (ok, shown) = run(&home, &socket, &["release"]).await;
            assert!(ok, "{shown}");
        }
        let away = tempfile::tempdir().unwrap();
        let page = away.path().join("run.html");
        let (ok, shown) = run(
            &home,
            &socket,
            &["bug", "--html", "-o", page.to_str().unwrap()],
        )
        .await;
        assert!(ok, "{shown}");
        let mut written = vec![
            std::fs::read_to_string(&page).unwrap(),
            std::fs::read_to_string(away.path().join("run.steps")).unwrap(),
        ];
        let (ok, md) = run(&home, &socket, &["bug", "--md"]).await;
        assert!(ok, "{md}");
        assert!(md.contains("Device: iPhone 17 Simulator, "), "{md}");
        written.push(md);
        let report = away.path().join("report");
        let (ok, shown) = run(&home, &socket, &["bug", "-o", report.to_str().unwrap()]).await;
        assert!(ok, "{shown}");
        let (in_folder, steps) = report_in(&report);
        written.extend([in_folder, steps]);
        for kept in written {
            assert!(!kept.contains("Quillon"), "released={released}:\n{kept}");
        }
    }
}

/// A Simulator's app that was just restarted can drop the first touch: nothing is drawn and the tree is as it was. A
/// replayed tap whose saved step changed the screen is sent once more then; a second tap that also changes nothing
/// still stops the replay, and a device that is not a Simulator is not tapped twice (D531).
#[tokio::test(flavor = "multi_thread")]
async fn a_replayed_tap_a_simulator_dropped_is_sent_once_more_and_only_once() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let mut wrong = Vec::new();
    for (id, drops, passes) in [
        ("sim:0EF08F28", 1, true),
        ("sim:0EF08F28", 2, false),
        ("emu:1", 1, false),
    ] {
        let fake = Arc::new(FakeDevice::new(vec![tree(&["One", "Two"])]).with_id(id));
        let dropped = Arc::new(AtomicUsize::new(0));
        fake.on_gesture({
            let dropped = dropped.clone();
            move |_| {
                if dropped.load(Ordering::SeqCst) > 0 {
                    dropped.fetch_sub(1, Ordering::SeqCst);
                    return None;
                }
                Some(vec![tree(&["One", "Two", "Three"])])
            }
        });
        let (home, socket) = served(fake.clone()).await;
        let steps = home.path().join("tap.steps");
        let steps = steps.to_str().unwrap();
        run(&home, &socket, &["snapshot"]).await;
        run(&home, &socket, &["tap", "One"]).await;
        let (saved, said) = run(&home, &socket, &["save", steps]).await;
        assert!(saved, "{said}");
        assert!(
            std::fs::read_to_string(steps)
                .unwrap()
                .contains(r#""changed":true"#)
        );
        fake.set_tree(tree(&["One", "Two"]));
        run(&home, &socket, &["snapshot"]).await;
        let before = fake
            .calls()
            .iter()
            .filter(|c| matches!(c, phonedriver_core::testing::Call::Gesture(_)))
            .count();
        dropped.store(drops, Ordering::SeqCst);
        let (replayed, said) = run(&home, &socket, &["replay", steps]).await;
        let taps = fake
            .calls()
            .iter()
            .filter(|c| matches!(c, phonedriver_core::testing::Call::Gesture(_)))
            .count()
            - before;
        if replayed != passes {
            wrong.push(format!(
                "{id}, {drops} dropped: replayed {replayed}: {said}"
            ));
        }
        let wanted = if id.starts_with("sim:") {
            2.min(drops + 1)
        } else {
            1
        };
        if taps != wanted {
            wrong.push(format!(
                "{id}, {drops} dropped: {taps} taps, wanted {wanted}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Ctrl-C, a closed terminal or a kill of `replay` ends its connection with the run's environment still pinned and
/// the same daemon alive, which the next daemon's recovery never sees: the daemon puts the pin back itself when the
/// connection that made it goes (D533). A pin a person made with `env set` stays.
#[tokio::test(flavor = "multi_thread")]
async fn a_replay_that_is_killed_mid_run_leaves_nothing_pinned_and_a_persons_pin_stays() {
    let fake = Arc::new(FakeDevice::new(vec![tree(&["One"])]).lacking(Capabilities::FRAMES));
    fake.with_env(&[("locale", Some("en-US")), ("theme", Some("light"))]);
    let (home, socket) = served(fake.clone()).await;
    let steps = home.path().join("slow.steps");
    std::fs::write(
        &steps,
        r#"{"method":"wait","params":{"condition":{"appears":{"role":null,"text":"Never"}},"timeout_ms":30000},"summary":"w"}
"#,
    )
    .unwrap();
    std::fs::write(home.path().join("slow.env"), "locale=de-DE\n").unwrap();
    let locale = |fake: &FakeDevice| fake.env_values().unwrap()["locale"].clone();
    let mut replay = std::process::Command::new(assert_cmd::cargo::cargo_bin("phonedriver"))
        .env("PHONEDRIVER_HOME", home.path())
        .env("PHONEDRIVER_SOCKET", &socket)
        .env_remove("PHONEDRIVER_SESSION")
        .env_remove("PHONEDRIVER_DEVICE")
        .args(["replay", steps.to_str().unwrap()])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let began = std::time::Instant::now();
    while locale(&fake).as_deref() != Some("de-DE") {
        assert!(began.elapsed().as_secs() < 20, "the run never pinned");
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    replay.kill().unwrap();
    replay.wait().unwrap();
    let killed = std::time::Instant::now();
    while locale(&fake).as_deref() != Some("en-US") {
        assert!(
            killed.elapsed().as_secs() < 40,
            "the pin the killed replay made is still there"
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let (ok, said) = run(&home, &socket, &["env", "set", "theme=dark"]).await;
    assert!(ok, "{said}");
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert_eq!(
        fake.env_values().unwrap()["theme"].as_deref(),
        Some("dark"),
        "a person's pin outlives the command that made it"
    );
}

/// A steps file may come from someone else, and `store-shots` names its pictures after the `shot` steps (D751).
#[tokio::test(flavor = "multi_thread")]
async fn store_shots_writes_no_picture_outside_the_folder_it_was_given() {
    let mut png = Vec::new();
    let mut encoder = png::Encoder::new(&mut png, 36, 80);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    encoder
        .write_header()
        .unwrap()
        .write_image_data(&[9u8; 36 * 80 * 3])
        .unwrap();
    let picture = Image {
        width: 36,
        height: 80,
        format: ImageFormat::Png,
        bytes: png,
    };
    let fake = Arc::new(
        FakeDevice::new(vec![tree(&["One"])])
            .lacking(Capabilities::FRAMES)
            .with_screenshot(picture),
    );
    fake.with_env(&[("locale", Some("en-US")), ("theme", Some("light"))]);
    fake.with_demo(&[("global/sysui_demo_allowed", Some("0"))]);
    let (home, socket) = served(fake).await;
    let file = home.path().join("run.steps");
    let name = home.path().join("escaped");
    let step = json!({"method": "shot", "params": {"name": name.to_str().unwrap()}});
    std::fs::write(&file, format!("{step}\n")).unwrap();
    let out = home.path().join("out");
    let (ok, said) = run(
        &home,
        &socket,
        &[
            "store-shots",
            "run",
            file.to_str().unwrap(),
            "--sizes",
            "iphone-6.3",
            "--out",
            out.to_str().unwrap(),
        ],
    )
    .await;
    assert!(!home.path().join("escaped.png").exists(), "{said}");
    assert!(!ok && said.contains("not a name for a shot"), "{said}");
}

/// `matrix` and `store-shots` are what a CI job runs: a run that failed makes them exit 1 with the report as the
/// answer, and what cannot run at all is refused before any run (D534).
#[tokio::test(flavor = "multi_thread")]
async fn matrix_and_store_shots_fail_when_a_run_fails_and_refuse_what_cannot_run() {
    let mut wrong = Vec::new();
    let fake = Arc::new(FakeDevice::new(vec![tree(&["One"])]).lacking(Capabilities::FRAMES));
    fake.with_env(&[("locale", Some("en-US")), ("theme", Some("light"))]);
    fake.with_demo(&[("global/sysui_demo_allowed", Some("0"))]);
    let (home, socket) = served(fake.clone()).await;
    let step = |text: &str| {
        format!(
            r#"{{"method":"wait","params":{{"condition":{{"appears":{{"role":null,"text":"{text}"}}}},"timeout_ms":300}},"summary":"w"}}"#
        )
    };
    let shot = r#"{"method":"shot","params":{"name":"home"}}"#;
    for (name, lines) in [
        ("good", vec![step("One")]),
        ("bad", vec![step("Never"), shot.to_string()]),
    ] {
        std::fs::write(
            home.path().join(format!("{name}.steps")),
            lines.join("\n") + "\n",
        )
        .unwrap();
    }
    let path = |n: &str| home.path().join(n).to_str().unwrap().to_string();
    let (good, bad, out) = (path("good.steps"), path("bad.steps"), path("out"));
    let cases: [(&[&str], bool, &str, &str); 7] = [
        (
            &["matrix", &good, "--theme", "light,dark", "--out", &out],
            true,
            "2 passed, 0 failed",
            "error",
        ),
        (
            &["matrix", &bad, "--theme", "light,dark", "--out", &out],
            false,
            "0 passed, 2 failed",
            "error: matrix",
        ),
        (
            &[
                "matrix",
                &path("absent.steps"),
                "--theme",
                "dark",
                "--out",
                &out,
            ],
            false,
            "cannot read",
            "passed",
        ),
        (
            &["matrix", &good, "--out", &out],
            false,
            "at least one list",
            "passed",
        ),
        (
            &[
                "store-shots",
                "run",
                &bad,
                "--sizes",
                "iphone-6.3",
                "--out",
                &out,
            ],
            false,
            "0 pictures",
            "error: store-shots",
        ),
        (
            &[
                "store-shots",
                "run",
                &good,
                "--sizes",
                "iphone-6.3",
                "--out",
                &out,
            ],
            false,
            "no `shot` step",
            "pictures",
        ),
        (
            &[
                "store-shots",
                "run",
                &bad,
                "--sizes",
                "iphone-6.3",
                "--locales",
                "en-US,no!",
                "--out",
                &out,
            ],
            false,
            "locale=no!",
            "pictures",
        ),
    ];
    for (args, passes, says, never) in cases {
        let (ok, said) = run(&home, &socket, args).await;
        if ok != passes || !said.contains(says) || said.contains(never) {
            wrong.push(format!("{args:?}: success {ok}: {said}"));
        }
    }
    let phone = Arc::new(
        FakeDevice::new(vec![tree(&["One"])])
            .lacking(Capabilities::FRAMES)
            .with_id("android:R58M"),
    );
    let (home, socket) = served(phone).await;
    let (ok, said) = run(
        &home,
        &socket,
        &["matrix", &good, "--theme", "dark", "--out", &path("out2")],
    )
    .await;
    if ok || !said.contains("could not be pinned") || said.contains("nothing pinned") {
        wrong.push(format!("a phone: success {ok}: {said}"));
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// What `diff-builds` writes for a pull request masks a secret a step typed, also where only the new build's screen
/// shows it back.
#[tokio::test(flavor = "multi_thread")]
async fn the_markdown_report_of_diff_builds_masks_a_secret_a_build_shows_back() {
    let screen = |value: &str, label: &str| {
        let json = format!(
            r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}}],"nodes":[
        {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},
        {{"p":0,"w":1,"cls":"android.widget.EditText","text":"{value}","desc":"Field","b":[0,100,360,160],"f":"vVeEF","a":["tap","set_text"]}},
        {{"p":0,"w":1,"cls":"android.widget.TextView","text":"{label}","b":[0,200,360,260],"f":"vVe"}}]}}"#
        );
        RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
    };
    let fake = Arc::new(FakeDevice::new(vec![screen("", "Hello")]).lacking(Capabilities::FRAMES));
    fake.install(&[("dev.x", "Shop")]);
    fake.set_installs(&["dev.x"]);
    fake.on_launch(move |_| Some(vec![screen("", "Hello")]));
    let at = Arc::downgrade(&fake);
    fake.on_text(move |t| {
        let (TextInput::Paste(v)
        | TextInput::PasteSecret(v)
        | TextInput::SetValue(v)
        | TextInput::SetSecret(v)
        | TextInput::Keystrokes(v)) = t;
        let calls = at.upgrade()?.calls();
        let new = calls.iter().rev().find_map(|c| match c {
            Call::Install(path) => Some(path.file_name()? == "new.apk"),
            _ => None,
        })?;
        Some(vec![screen(v, if new { v } else { "Welcome" })])
    });
    let (home, socket) = served(fake.clone()).await;
    let path = |n: &str| home.path().join(n).to_str().unwrap().to_string();
    for build in ["old.apk", "new.apk"] {
        std::fs::write(path(build), build).unwrap();
    }
    let launch = r#"{"method":"act","params":{"action":{"kind":"launch","app":"dev.x","restart":true}},"summary":"l"}"#;
    let typed = r#"{"method":"act","params":{"action":{"kind":"type","text":"","secret":true,"secret_env":"PHONEDRIVER_SECRET_1","into":{"text":"Field","role":"text_field"}}},"summary":"typed"}"#;
    std::fs::write(path("pay.steps"), format!("{launch}\n{typed}\n")).unwrap();
    let (flow, old, new, out) = (
        path("pay.steps"),
        path("old.apk"),
        path("new.apk"),
        path("report"),
    );
    let (ok, said) = run_env(
        &home,
        &socket,
        &[
            ("PHONEDRIVER_SECRET_1", "hunter2-hunter2"),
            ("PHONEDRIVER_REPLAY_SECRET_ANY_FIELD", "1"),
        ],
        &[
            "diff-builds",
            &flow,
            "--old",
            &old,
            "--new",
            &new,
            "--runs",
            "2",
            "--out",
            &out,
        ],
    )
    .await;
    let summary = std::fs::read_to_string(format!("{out}/summary.md")).unwrap_or_default();
    assert!(
        !ok && summary.contains("now reads") && summary.contains("•••"),
        "{said}\n{summary}"
    );
    assert!(
        !summary.contains("hunter2") && !said.contains("hunter2"),
        "{said}\n{summary}"
    );
}

/// A column of buttons, each with the app's own name for it (`com.example:id/<id>`): `(id, label)`.
fn named(package: &str, cells: &[(&str, &str)]) -> RawTree {
    let buttons: Vec<String> = cells
        .iter()
        .enumerate()
        .map(|(i, (id, text))| {
            let top = 100 + 32 * i as i32;
            format!(
                r#"{{"p":1,"w":1,"cls":"android.widget.Button","id":"com.example:id/{id}","text":"{text}","b":[0,{top},360,{}],"f":"vVe","a":["tap"]}}"#,
                top + 30
            )
        })
        .collect();
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"{package}","bounds":[0,0,360,800]}}],"nodes":[
        {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},
        {{"p":0,"w":1,"cls":"android.widget.LinearLayout","b":[0,100,360,160],"f":"vV"}},{}]}}"#,
        buttons.join(",")
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

/// The place `b7` sat in, with the name the app gave it and the labels of its row (D1330).
fn saved_b7() -> Value {
    json!({"role": "button", "i": 3, "before": "b6", "after": null,
           "siblings": ["b4", "b5", "b6", "b7"],
           "id": "com.example:id/b7", "app": "com.example", "own": "b7"})
}

/// What a save keeps of a control is what a later heal reads: the app's name for it, the app, and the row. A release
/// renames `b7` and moves it up its row, and heal finds it by the name the app gave it rather than by its place.
#[tokio::test(start_paused = true)]
async fn a_control_renamed_and_moved_within_its_row_is_found_by_the_id_the_app_gave_it() {
    let (d, fake, _home) = setup(vec![named(
        "com.example",
        &[("b4", "b4"), ("b5", "b5"), ("b6", "b6"), ("b7", "b7")],
    )]);
    ok(&d, "snapshot", json!({})).await;
    ok(
        &d,
        "act",
        json!({"action": {"kind": "tap", "target": {"text": "b7", "role": "button"}}}),
    )
    .await;
    let saved = ok(&d, "journal", json!({})).await;
    assert_eq!(saved["steps"][0]["near"], saved_b7(), "{saved}");

    fake.set_tree(named(
        "com.example",
        &[("b4", "b4"), ("b7", "Seven"), ("b5", "b5"), ("b6", "b6")],
    ));
    let got = ok(
        &d,
        "heal",
        json!({"target": {"text": "b7", "role": "button"}, "near": saved["steps"][0]["near"]}),
    )
    .await;
    assert_eq!(got["status"], "healed", "{got}");
    assert_eq!(got["target"]["id"], "com.example:id/b7", "{got}");
    assert_eq!(got["target"]["text"], "Seven", "{got}");
    let why = got["why"].as_str().unwrap();
    assert!(
        why.contains("\"b7\" is gone")
            && why.contains("\"Seven\"")
            && why.contains("(id b7)")
            && why.contains("carries the id the step saved"),
        "{why}"
    );
    assert_eq!(got["near"]["i"], 1, "{got}");
    assert_eq!(got["near"]["own"], "Seven", "{got}");
    assert_eq!(got["near"]["siblings"], json!(["b4", "Seven", "b5", "b6"]));
}

/// The count behind D388: a release renames `b7` and moves it to the end of its row while `b20` takes the place it
/// had. The place rule refuses `b20` as a control that was elsewhere on the saved screen, and the name the app gave
/// `b7` then tells the two apart.
#[tokio::test(start_paused = true)]
async fn a_control_that_moved_to_the_end_of_its_row_is_not_the_one_that_took_its_place() {
    let names: Vec<String> = (0..21).map(|i| format!("b{i}")).collect();
    let saved: Vec<(&str, &str)> = names.iter().map(|n| (n.as_str(), n.as_str())).collect();
    let (d, fake, _home) = setup(vec![named("com.example", &saved)]);
    let near = json!({"role": "button", "i": 7, "before": "b6", "after": "b8",
        "siblings": names.clone(), "id": "com.example:id/b7", "app": "com.example", "own": "b7"});
    let moved: Vec<(String, String)> = names[..7]
        .iter()
        .map(|n| (n.clone(), n.clone()))
        .chain([("b20".to_string(), "b20".to_string())])
        .chain(names[8..20].iter().map(|n| (n.clone(), n.clone())))
        .chain([("b7".to_string(), "Seven".to_string())])
        .collect();
    let cells: Vec<(&str, &str)> = moved
        .iter()
        .map(|(a, b)| (a.as_str(), b.as_str()))
        .collect();
    fake.set_tree(named("com.example", &cells));

    let got = ok(
        &d,
        "heal",
        json!({"target": {"text": "b7", "role": "button"}, "near": near}),
    )
    .await;
    assert_eq!(got["status"], "healed", "{got}");
    assert_eq!(got["target"]["text"], "Seven", "{got}");
    assert_eq!(
        got["near"]["i"], 20,
        "the control at the end of the row: {got}"
    );
    assert_eq!(got["near"]["before"], "b19", "{got}");
}

/// The name the app gave a control is never enough by itself: another app, another kind of control, two controls that
/// carry it, a row that reads differently, a label the saved screen had elsewhere or a control that spends each end in
/// the id rule's own refusal; a file saved before any of this was kept, and one with no app beside the id, end in the
/// place rule's.
#[tokio::test(start_paused = true)]
async fn a_control_told_by_its_id_is_refused_where_the_app_the_kind_or_the_row_disagrees() {
    let moved = [("b4", "b4"), ("b7", "Seven"), ("b5", "b5"), ("b6", "b6")];
    let without_id = json!({"role": "button", "i": 3, "before": "b6", "after": null,
        "siblings": ["b4", "b5", "b6", "b7"]});
    let mut no_app = saved_b7();
    no_app.as_object_mut().unwrap().remove("app");
    let cases = [
        (
            "another app",
            named("com.other", &moved),
            saved_b7(),
            "does not look for a control in another app",
        ),
        (
            "another kind",
            named("com.example", &moved),
            json!({"role": "switch", "i": 3, "before": "b6", "after": null,
                "siblings": ["b4", "b5", "b6", "b7"],
                "id": "com.example:id/b7", "app": "com.example", "own": "b7"}),
            "is a button where it was a switch",
        ),
        (
            "two controls carry it",
            named(
                "com.example",
                &[("b4", "b4"), ("b7", "Seven"), ("b5", "b5"), ("b7", "Six")],
            ),
            saved_b7(),
            "2 controls carry the id the step saved",
        ),
        (
            "a row that reads differently",
            named(
                "com.example",
                &[("b4", "b4"), ("b7", "Seven"), ("b5", "b5"), ("b8", "b8")],
            ),
            saved_b7(),
            "moved into a row that no longer reads as it read",
        ),
        (
            "a label the saved screen had elsewhere",
            named("com.example", &[("b4", "b4"), ("b7", "b5"), ("b6", "b6")]),
            saved_b7(),
            "the control carrying the id the step saved (id b7) is now \"b5\", which was on the screen",
        ),
        (
            "a control that spends",
            named(
                "com.example",
                &[("b4", "b4"), ("b7", "Pay now"), ("b5", "b5")],
            ),
            saved_b7(),
            "the control carrying the id the step saved (id b7) is now \"Pay now\", which spends or deletes",
        ),
        (
            "a file saved before this was kept",
            named("com.example", &moved),
            without_id,
            "no button sits between",
        ),
        (
            "a file with no app beside the id",
            named("com.example", &moved),
            no_app,
            "no button sits between",
        ),
    ];
    for (what, tree, near, said) in cases {
        let (d, _fake, _home) = setup(vec![tree]);
        let e = d
            .call(
                "default",
                "heal",
                json!({"target": {"text": "b7", "role": "button"}, "near": near}),
            )
            .await
            .map(|got| panic!("{what}: healed to {got}"))
            .unwrap_err();
        assert!(e.message.contains(said), "{what}: {}", e.message);
    }
}
