use crate::fakes;

use std::path::PathBuf;
use std::sync::Arc;

use assert_cmd::Command;
use async_trait::async_trait;
use fakes::tree;
use phonedriver::daemon::{Config, Daemon, DeviceSource, Listed};
use phonedriver_core::device::{
    AppId, AppOp, Button, Capabilities, Device, DeviceCore, Image, ImageFormat, ShellReply,
    TextInput, VideoUnit,
};
use phonedriver_core::error::Error;
use phonedriver_core::geometry::Scale;
use phonedriver_core::raw::RawTree;
use phonedriver_core::requests::Outcome;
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
async fn the_journal_can_be_read_in_place_and_emptied_only_as_far_as_the_client_saved() {
    let (d, _fake, _home) = setup(vec![tree(&["One", "Two"])]);
    ok(&d, "snapshot", json!({})).await;
    ok(&d, "act", tap_ref("e1")).await;
    ok(&d, "act", tap_ref("e2")).await;
    let read = ok(&d, "journal", json!({"keep": true})).await;
    assert_eq!(read["steps"].as_array().unwrap().len(), 2, "{read}");
    ok(&d, "act", tap_ref("e1")).await;
    ok(&d, "journal", json!({"drop": 2})).await;
    let rest = ok(&d, "journal", json!({"keep": true})).await;
    let steps = rest["steps"].as_array().unwrap();
    assert_eq!(steps.len(), 1, "{rest}");
    assert_eq!(steps[0]["params"], read["steps"][0]["params"]);
    assert_eq!(ok(&d, "journal", json!({})).await["steps"], rest["steps"]);
    assert_eq!(ok(&d, "journal", json!({})).await["steps"], json!([]));
}

#[tokio::test(start_paused = true)]
async fn an_element_its_text_does_not_single_out_is_saved_by_position_and_marked() {
    let (d, _fake, _home) = setup(vec![tree(&["Same", "Same"])]);
    ok(&d, "snapshot", json!({})).await;
    ok(&d, "act", tap_ref("e2")).await;
    ok(
        &d,
        "act",
        json!({"action": {"kind": "tap", "target": {"point": {"x": 10.0, "y": 20.0}}}, "approval": "autonomous"}),
    )
    .await;
    let saved = ok(&d, "journal", json!({})).await;
    let steps = saved["steps"].as_array().unwrap();
    assert_eq!(
        steps[0]["params"]["action"]["target"],
        json!({"point": {"x": 180.0, "y": 230.0}})
    );
    assert_eq!(steps[0]["by_position"], true);
    assert_eq!(steps[1]["by_position"], true);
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

#[tokio::test(start_paused = true)]
async fn typed_text_a_wait_and_a_shell_command_are_steps_too() {
    let (d, _fake, _home) = setup(vec![field(""), field(""), field("hello")]);
    ok(&d, "snapshot", json!({})).await;
    ok(
        &d,
        "act",
        json!({"action": {"kind": "type", "text": "hello", "into": {"ref": "e1"}}}),
    )
    .await;
    ok(
        &d,
        "wait",
        json!({"condition": {"appears": {"text": "Field"}}}),
    )
    .await;
    ok(&d, "shell", json!({"command": "pm clear com.example"})).await;
    ok(
        &d,
        "shell",
        json!({"command": "login token", "secret": true}),
    )
    .await;
    let saved = ok(&d, "journal", json!({})).await;
    let steps = saved["steps"].as_array().unwrap();
    assert_eq!(steps.len(), 4, "{saved}");
    assert_eq!(steps[0]["params"]["action"]["text"], "hello");
    assert_eq!(
        steps[0]["params"]["action"]["into"],
        json!({"text": "Field", "role": "text_field"})
    );
    assert_eq!(
        steps[1],
        json!({"method": "wait", "params": {"condition": {"appears": {"text": "Field", "role": null}}}, "summary": steps[1]["summary"]})
    );
    assert_eq!(
        steps[2],
        json!({"method": "shell", "params": {"command": "pm clear com.example"}})
    );
    assert!(
        steps[3]["manual"].as_str().unwrap().contains("shell"),
        "{saved}"
    );
    assert!(!saved.to_string().contains("login token"), "{saved}");
}

fn fields(nodes: &[&str]) -> RawTree {
    let mut all = vec![
        r#"{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}"#
            .to_string(),
    ];
    for (i, more) in nodes.iter().enumerate() {
        let top = 100 + 100 * i as i32;
        all.push(format!(
            r#"{{"p":0,"w":1,"cls":"android.widget.EditText",{more},"b":[0,{top},360,{}],"f":"vVeEF","a":["tap","set_text"]}}"#,
            top + 60
        ));
    }
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}}],"nodes":[{}]}}"#,
        all.join(",")
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

fn type_into(target: Value) -> Value {
    json!({"action": {"kind": "type", "text": "x", "into": target}})
}

/// The Files app's "New folder" field and the testbed's web form have fields with no label; a run of the bench's
/// jobs saved both by position (2026-11-15), and the dialog sat 156 points higher in the replay.
#[tokio::test(start_paused = true)]
async fn an_element_is_saved_by_an_id_of_its_own_with_its_text_beside_it() {
    let screen = || {
        fields(&[
            r#""id":"name""#,
            r#""id":"email","hint":"Email address""#,
            r#""id":"same""#,
            r#""id":"same""#,
            r#""id":"android:id/text1""#,
            r#""hint":"Search""#,
        ])
    };
    let (d, _fake, _home) = setup(vec![screen(); 20]);
    ok(&d, "snapshot", json!({})).await;
    for r in ["e1", "e2", "e3", "e5", "e6"] {
        ok(&d, "act", type_into(json!({"ref": r}))).await;
    }
    let saved = ok(&d, "journal", json!({})).await;
    let steps = saved["steps"].as_array().unwrap();
    assert_eq!(
        steps[0]["params"]["action"]["into"],
        json!({"id": "name"}),
        "{saved}"
    );
    assert!(steps[0].get("by_position").is_none(), "{saved}");
    assert_eq!(
        steps[1]["params"]["action"]["into"],
        json!({"id": "email", "text": "Email address", "role": "text_field"}),
        "{saved}"
    );
    assert_eq!(
        steps[2]["params"]["action"]["into"],
        json!({"point": {"x": 180.0, "y": 330.0}}),
        "an id two elements share finds neither: {saved}"
    );
    assert_eq!(steps[2]["by_position"], true);
    assert_eq!(
        steps[3]["params"]["action"]["into"],
        json!({"point": {"x": 180.0, "y": 530.0}}),
        "an id of the platform's names a slot, not this field: {saved}"
    );
    assert_eq!(
        steps[4]["params"]["action"]["into"],
        json!({"text": "Search", "role": "text_field"}),
        "{saved}"
    );

    let again = ok(&d, "act", type_into(json!({"id": "name"}))).await;
    assert!(
        again["summary"].as_str().unwrap().contains("@e1"),
        "{again}"
    );
    let renamed = ok(
        &d,
        "act",
        type_into(json!({"id": "mail", "text": "Email address", "role": "text_field"})),
    )
    .await;
    assert!(
        renamed["summary"].as_str().unwrap().contains("@e2"),
        "the text finds it when the id is gone: {renamed}"
    );
    let two = d
        .call("default", "act", type_into(json!({"id": "same"})))
        .await
        .expect_err("two elements have this id");
    assert!(two.message.contains("same"), "{two:?}");
    let none = d
        .call("default", "act", type_into(json!({"id": "gone"})))
        .await
        .expect_err("no element has this id");
    assert!(none.message.contains("gone"), "{none:?}");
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

/// `apps install app/build.apk` reached the daemon as written and was opened in the daemon's folder, which is wherever
/// the first command that started it ran. The file is the caller's; a saved step keeps the path as it was written, so
/// a run committed beside the app replays from any checkout.
#[tokio::test(flavor = "multi_thread")]
async fn an_install_names_the_file_in_the_callers_folder_and_the_saved_step_keeps_the_path_as_written()
 {
    let fake = Arc::new(FakeDevice::new(vec![field("")]).lacking(Capabilities::FRAMES));
    let (home, socket) = served(fake.clone()).await;
    let [first, second] = [(), ()].map(|()| {
        let folder = tempfile::tempdir().unwrap();
        std::fs::create_dir(folder.path().join("app")).unwrap();
        std::fs::write(folder.path().join("app/build.apk"), b"apk").unwrap();
        folder
    });
    let in_folder = |folder: &std::path::Path, args: &[&str]| {
        let mut c = Command::cargo_bin("phonedriver").unwrap();
        c.current_dir(folder)
            .env("PHONEDRIVER_HOME", home.path())
            .env("PHONEDRIVER_SOCKET", &socket)
            .env_remove("PHONEDRIVER_SESSION")
            .env_remove("PHONEDRIVER_DEVICE")
            .env_remove("PHONEDRIVER_SECRET")
            .args(args);
        async move {
            let out = tokio::task::spawn_blocking(move || c.output().unwrap())
                .await
                .unwrap();
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
    };
    let installed = || {
        fake.calls()
            .iter()
            .filter_map(|c| match c {
                phonedriver_core::testing::Call::Install(path) => Some(path.clone()),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let is_the_one_in = |path: &PathBuf, folder: &tempfile::TempDir| {
        assert!(path.is_absolute(), "{path:?}");
        assert_eq!(
            path.canonicalize().unwrap(),
            folder.path().join("app/build.apk").canonicalize().unwrap()
        );
    };

    in_folder(first.path(), &["apps", "install", "app/build.apk"]).await;
    is_the_one_in(&installed()[0], &first);

    in_folder(first.path(), &["save", "run.steps"]).await;
    let saved = std::fs::read_to_string(first.path().join("run.steps")).unwrap();
    let step: Value = serde_json::from_str(saved.lines().next().unwrap()).unwrap();
    assert_eq!(step["params"]["path"], "app/build.apk", "{saved}");

    std::fs::copy(
        first.path().join("run.steps"),
        second.path().join("run.steps"),
    )
    .unwrap();
    in_folder(second.path(), &["replay", "run.steps"]).await;
    is_the_one_in(&installed()[1], &second);
}

/// Contacts pre-fills `+1` in a new phone field; a replay typed `0655555552`, the field held `+10655555552`, and the
/// replay said "replayed 6 steps". The live `type` reply says NOT verified for a field that holds other text than
/// typed; a replayed step must stop there too, saying what the field shows.
#[tokio::test(flavor = "multi_thread")]
async fn a_replayed_type_whose_field_holds_other_text_than_typed_stops_the_replay() {
    let fake = Arc::new(FakeDevice::new(vec![field("")]).lacking(Capabilities::FRAMES));
    fake.on_text(|t| match t {
        TextInput::Paste(v) | TextInput::SetValue(v) | TextInput::Keystrokes(v) if v == "hello" => {
            Some(vec![field("Mr hello")])
        }
        _ => None,
    });
    let (home, socket) = served(fake).await;
    let steps = home.path().join("form.steps");
    let typed = json!({"method": "act", "params": {"action": {"kind": "type", "text": "hello", "into": {"text": "Field", "role": "text_field"}}}, "summary": "typed \"hello\" into @e1 \"Field\""});
    let back = json!({"method": "act", "params": {"action": {"kind": "press", "key": "back"}}, "summary": "pressed back"});
    std::fs::write(&steps, format!("{typed}\n{back}\n")).unwrap();

    let (succeeded, shown) = run(&home, &socket, &["replay", steps.to_str().unwrap()]).await;
    assert!(
        !succeeded,
        "the field holds \"Mr hello\", not \"hello\", yet the replay went on: {shown}"
    );
    assert!(shown.contains("step 1 of 2"), "{shown}");
    assert!(shown.contains("Mr hello"), "{shown}");
    assert!(shown.contains("from step 2"), "{shown}");
}

/// A form whose phone field the keyboard pushes out of the list, as `daemon.rs` builds it.
fn form(keyboard: bool, phone_at: Option<f64>) -> RawTree {
    let ime = if keyboard {
        r#",{"id":2,"type":"input_method","package":"com.google.android.inputmethod.latin","bounds":[0,500,360,800]}"#
    } else {
        ""
    };
    let phone = phone_at.map_or(String::new(), |y| {
        format!(
            r#",{{"p":1,"w":1,"cls":"android.widget.EditText","desc":"Phone (Mobile)","b":[0,{y},360,{}],"f":"vVeE","a":["tap","set_text"]}}"#,
            y + 60.0
        )
    });
    let keys = if keyboard {
        r#",{"p":-1,"w":2,"cls":"android.inputmethodservice.SoftInputWindow","b":[0,500,360,800],"f":"vVe"}"#
    } else {
        ""
    };
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}}{ime}],
      "nodes":[
        {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},
        {{"p":0,"w":1,"cls":"androidx.recyclerview.widget.RecyclerView","b":[0,80,360,800],"f":"vVeS","a":["scroll_down","scroll_up"]}},
        {{"p":1,"w":1,"cls":"android.widget.EditText","desc":"First name","b":[0,100,360,160],"f":"vVeE{}","a":["tap","set_text"]}}{phone}{keys}]}}"#,
        if keyboard { "F" } else { "" }
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

/// A drag of more than 20 points, as a scroll is, not a tap.
fn drags(g: &phonedriver_core::device::Gesture) -> bool {
    let path = &g.fingers[0];
    match (path.first(), path.last()) {
        (Some(a), Some(b)) => (a.at.y - b.at.y).abs() > 20.0,
        _ => false,
    }
}

/// Contacts (2026-11): the agent typed into @e24 (Company) after a type reply listed it as gone from the screen;
/// the daemon scrolled it back and typed, and the steps file kept `"into": {"ref": "e24"}`, which names nothing in
/// a later run, and `save` said nothing about it.
#[tokio::test(start_paused = true)]
async fn a_typed_field_the_last_screen_had_dropped_is_not_saved_by_its_session_ref() {
    let (d, fake, _home) = setup(vec![form(false, Some(600.0))]);
    let snap = ok(&d, "snapshot", json!({})).await;
    let phone = snap["text"]
        .as_str()
        .unwrap()
        .lines()
        .find(|l| l.contains("\"Phone (Mobile)\""))
        .and_then(|l| l.trim_start().split(' ').next())
        .unwrap()
        .trim_start_matches('@')
        .to_string();
    fake.set_tree(form(true, None));
    ok(&d, "snapshot", json!({})).await;
    fake.on_gesture(|g| drags(g).then(|| vec![form(true, Some(300.0))]));
    let typed = ok(
        &d,
        "act",
        json!({"action": {"kind": "type", "text": "555 0199", "into": {"ref": phone}}}),
    )
    .await;
    assert!(
        typed["summary"].as_str().unwrap().contains("scrolled"),
        "the daemon brought the dropped field back: {typed}"
    );

    let saved = ok(&d, "journal", json!({})).await;
    let step = &saved["steps"][0];
    let into = &step["params"]["action"]["into"];
    assert!(
        into.get("ref").is_none() || step["by_position"] == true,
        "the step keeps the session-only ref @{phone} and does not mark it: {saved}"
    );
}

fn list(labels: &[&str]) -> RawTree {
    let mut nodes = vec![
        r#"{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}"#
            .to_string(),
        r#"{"p":0,"w":1,"cls":"androidx.recyclerview.widget.RecyclerView","b":[0,80,360,800],"f":"vVeS","a":["scroll_down","scroll_up"]}"#
            .to_string(),
    ];
    for (i, l) in labels.iter().enumerate() {
        let top = 100 + 100 * i as i32;
        nodes.push(format!(
            r#"{{"p":1,"w":1,"cls":"android.widget.Button","text":"{l}","b":[0,{top},360,{}],"f":"vVe","a":["tap"]}}"#,
            top + 60
        ));
    }
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}}],"nodes":[{}]}}"#,
        nodes.join(",")
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

/// A list that one drag moves to its end, where "Email" shows but "Add email" never does.
fn scrolling_list() -> Arc<FakeDevice> {
    let fake =
        Arc::new(FakeDevice::new(vec![list(&["Phone", "Name"])]).lacking(Capabilities::FRAMES));
    fake.on_gesture(|g| drags(g).then(|| vec![list(&["Website", "Email"])]));
    fake
}

/// Contacts (2026-11): `scroll down --until "Add email"` scrolled 4 times and failed (not found); the next step,
/// `tap "Email"`, worked only because of that scroll. The failed scroll was not saved, so the replay stopped at the
/// tap.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_scroll_that_moved_the_list_is_kept_for_the_step_after_it() {
    let (home, socket) = served(scrolling_list()).await;
    let (scrolled, shown) = run(&home, &socket, &["scroll", "down", "--until", "Add email"]).await;
    assert!(!scrolled, "the list has no \"Add email\": {shown}");
    let (tapped, shown) = run(&home, &socket, &["tap", "Email"]).await;
    assert!(tapped, "the scroll brought \"Email\" on screen: {shown}");
    let steps = home.path().join("email.steps");
    let file = steps.to_str().unwrap();
    let (saved, shown) = run(&home, &socket, &["save", file]).await;
    assert!(saved, "{shown}");

    let (home, socket) = served(scrolling_list()).await;
    let (replayed, shown) = run(&home, &socket, &["replay", file]).await;
    let kept = std::fs::read_to_string(&steps).unwrap();
    assert!(
        replayed,
        "the tap on \"Email\" needs the scroll before it, which the file does not hold:\n{kept}\n{shown}"
    );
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

/// The same step with text that landed: one Enter, and the step line says the text was checked.
#[tokio::test(flavor = "multi_thread")]
async fn a_replayed_type_and_submit_whose_text_landed_sends_enter_once_and_says_verified() {
    let fake = Arc::new(FakeDevice::new(vec![field("")]).lacking(Capabilities::FRAMES));
    fake.on_text(|t| match t {
        TextInput::Paste(v) | TextInput::SetValue(v) | TextInput::Keystrokes(v) => {
            Some(vec![field(v)])
        }
        _ => None,
    });
    let (home, socket) = served(fake.clone()).await;
    let steps = home.path().join("search.steps");
    let typed = json!({"method": "act", "params": {"action": {"kind": "type", "text": "pizza", "into": {"text": "Field", "role": "text_field"}, "submit": true}}, "summary": "typed into @e1"});
    std::fs::write(&steps, format!("{typed}\n")).unwrap();

    let (succeeded, shown) = run(&home, &socket, &["replay", steps.to_str().unwrap()]).await;
    assert!(succeeded, "{shown}");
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
    assert_eq!(enters, 1, "{shown}");
    assert!(
        shown.contains("1. typed") && shown.contains("· verified"),
        "{shown}"
    );
    assert!(shown.contains("pressed enter"), "{shown}");
}

/// Issue #41: a saved file holds no version, so a replay ran its steps on another build of the app, whose screens it
/// was never saved on. `save` keeps the build of each app it launches.
#[tokio::test(start_paused = true)]
async fn save_keeps_the_build_of_each_app_it_launches() {
    let (d, fake, _home) = setup(vec![tree(&["One"])]);
    fake.install(&[("com.example", "Example")]);
    fake.set_app_build("4.37.1 (437001)");
    ok(
        &d,
        "act",
        json!({"action": {"kind": "launch", "app": "com.example"}}),
    )
    .await;
    let saved = ok(&d, "journal", json!({"keep": true})).await;
    assert_eq!(saved["steps"][0]["build"], "4.37.1 (437001)", "{saved}");
    let asked = ok(&d, "build", json!({"app": "com.example"})).await;
    assert_eq!(asked["build"], "4.37.1 (437001)", "{asked}");
}

/// Seen while timing replays on the API 37 emulator: a run saved after `launch Settings` kept the build that
/// `dumpsys package Settings` printed, which is other packages' (three version lines, none of them Settings'), and
/// one saved after `launch "phonedriver testbed"` kept none, so its replay checked no build.
#[tokio::test(start_paused = true)]
async fn the_build_of_an_app_launched_by_name_is_read_by_its_id() {
    let (d, fake, _home) = setup(vec![tree(&["One"])]);
    fake.install(&[("com.example", "Example App")]);
    fake.set_app_build("4.37.1 (437001)");
    ok(
        &d,
        "act",
        json!({"action": {"kind": "launch", "app": "Example App"}}),
    )
    .await;
    let saved = ok(&d, "journal", json!({"keep": true})).await;
    assert_eq!(saved["steps"][0]["build"], "4.37.1 (437001)", "{saved}");
    let asked = ok(&d, "build", json!({"app": "Example App"})).await;
    assert_eq!(asked["build"], "4.37.1 (437001)", "{asked}");
    let ids: Vec<String> = fake.builds_asked().into_iter().map(|a| a.0).collect();
    assert_eq!(ids, ["com.example", "com.example"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_replay_refuses_another_build_of_an_app_it_launches_unless_told_any_build() {
    let fake = Arc::new(FakeDevice::new(vec![tree(&["One"])]).lacking(Capabilities::FRAMES));
    fake.install(&[("com.example", "Example")]);
    fake.set_app_build("5.0 (500)");
    let (home, socket) = served(fake.clone()).await;
    let steps = home.path().join("old.steps");
    let launch = json!({"method": "act", "params": {"action": {"kind": "launch", "app": "com.example"}}, "summary": "launched com.example", "build": "4.37.1 (437001)"});
    std::fs::write(&steps, format!("{launch}\n")).unwrap();
    let file = steps.to_str().unwrap();

    let (replayed, shown) = run(&home, &socket, &["replay", file]).await;
    assert!(!replayed, "{shown}");
    assert!(
        shown.contains("4.37.1 (437001)") && shown.contains("5.0 (500)"),
        "{shown}"
    );
    assert!(shown.contains("--any-build"), "{shown}");
    assert!(
        !fake
            .calls()
            .iter()
            .any(|c| matches!(c, phonedriver_core::testing::Call::Launch(_))),
        "a step ran on the other build"
    );

    let (replayed, shown) = run(&home, &socket, &["replay", file, "--any-build"]).await;
    assert!(replayed, "{shown}");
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

/// The window of a page Android is sliding in from the right: it starts short of the left edge and ends at the
/// right one (issue #53 read x 41.9, width 369.5 on a 411.4 wide screen).
fn sliding(labels: &[&str]) -> RawTree {
    let mut tree = tree(labels);
    tree.windows[0].bounds.x = 36.0;
    tree.windows[0].bounds.w = 324.0;
    tree
}

/// Issue #41: a replay checked nothing about the screen before a step, so a dialog in front, or another app, took a
/// step saved by position or by a common word ("OK"). Each step keeps the app it was saved on and whether a dialog
/// was in front.
#[tokio::test(start_paused = true)]
async fn a_saved_step_keeps_its_app_and_whether_a_dialog_was_in_front() {
    let (d, fake, _home) = setup(vec![tree(&["One", "Two"])]);
    ok(&d, "snapshot", json!({})).await;
    ok(&d, "act", tap_ref("e1")).await;
    fake.set_tree(dialog_over(&["OK"]));
    ok(&d, "snapshot", json!({})).await;
    ok(
        &d,
        "act",
        json!({"action": {"kind": "tap", "target": {"text": "OK"}}}),
    )
    .await;
    let saved = ok(&d, "journal", json!({})).await;
    assert_eq!(
        saved["steps"][0]["on"],
        json!({"app": "com.example", "over": false}),
        "{saved}"
    );
    assert_eq!(saved["steps"][1]["on"]["over"], true, "{saved}");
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

/// Issue #53: Android reports a page that is sliding in as a window that starts 42 px in and ends at the screen's
/// right edge, the screen the session held said a dialog was in front, and 16 of 40 replays of plain Settings steps
/// stopped. The step waits for the page to arrive.
#[tokio::test(start_paused = true)]
async fn a_replayed_step_waits_for_a_page_that_is_still_sliding_in() {
    let (d, fake, _home) = setup(vec![sliding(&["One"])]);
    ok(&d, "snapshot", json!({})).await;
    fake.set_tree(tree(&["One"]));
    ok(
        &d,
        "act",
        json!({"action": {"kind": "tap", "target": {"text": "One"}}, "on": {"app": "com.example", "over": false}}),
    )
    .await;
    assert!(
        fake.calls()
            .iter()
            .any(|c| matches!(c, phonedriver_core::testing::Call::Gesture(_))),
        "the tap did not go out"
    );
}

/// A page caught sliding in is not a dialog, and a sheet at one edge looks the same, so a step saved there keeps no
/// screen rather than one a replay would refuse every time.
#[tokio::test(start_paused = true)]
async fn a_step_saved_on_a_page_still_sliding_in_keeps_no_screen() {
    let (d, _fake, _home) = setup(vec![sliding(&["One"])]);
    ok(&d, "snapshot", json!({})).await;
    ok(
        &d,
        "act",
        json!({"action": {"kind": "tap", "target": {"text": "One"}}}),
    )
    .await;
    let saved = ok(&d, "journal", json!({})).await;
    assert_eq!(saved["steps"][0]["on"], Value::Null, "{saved}");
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

/// Issue #41, the part of its last proposal that held up: a library of saved runs per app. A run saved as
/// `paths/<app id>/<name>.steps` is a path of that app, and it ends by waiting for the screen it arrived on.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_saved_under_paths_ends_by_waiting_for_the_screen_it_arrived_on() {
    let (home, socket) = served(settings_to("Wi-Fi")).await;
    let folder = tempfile::tempdir().unwrap();
    let at = folder.path();
    let (launched, shown) = run_in(at, &home, &socket, &["launch", "com.example"]).await;
    assert!(launched, "{shown}");
    let (tapped, shown) = run_in(at, &home, &socket, &["tap", "Network"]).await;
    assert!(tapped, "{shown}");

    let (saved, shown) = run_in(at, &home, &socket, &["save", "paths/com.wrong/wifi.steps"]).await;
    assert!(!saved, "a path of an app the run was never in: {shown}");
    assert!(shown.contains("com.example"), "{shown}");
    assert!(!at.join("paths").exists(), "{shown}");

    let (saved, shown) = run_in(
        at,
        &home,
        &socket,
        &["save", "paths/com.example/wifi.steps"],
    )
    .await;
    assert!(saved, "{shown}");
    assert!(shown.contains("\"Wi-Fi\""), "{shown}");
    let text = std::fs::read_to_string(at.join("paths/com.example/wifi.steps")).unwrap();
    let last: Value = serde_json::from_str(text.lines().last().unwrap()).unwrap();
    assert_eq!(text.lines().count(), 3, "{text}");
    assert_eq!(last["landmark"], true, "{text}");
    assert_eq!(last["method"], "wait", "{text}");
    assert_eq!(
        last["params"]["condition"]["appears"],
        json!({"text": "Wi-Fi", "role": "heading"}),
        "{text}"
    );
}

/// The Simulator's keyboard up over a field with AutoFill's "Passwords" button on its top edge, as the fast route
/// listed it before decision D322: the expose agent's `write_notes` and `sign_in` were saved waiting for it.
fn keyboard_with_its_bar() -> RawTree {
    RawTree::from_ios_json(
        r#"{"nodes":[
        {"p":-1,"cls":"XCUIElementTypeApplication","b":[0,0,402,874],"f":"vVe","text":"Testbed"},
        {"p":0,"cls":"XCUIElementTypeTextField","hint":"Plain","b":[32,112,370,134],"f":"vVeEF","a":["tap","set_text"]},
        {"p":0,"cls":"XCUIElementTypeButton","text":"Taps","b":[0,495,45,539],"f":"vVe","a":["tap"]},
        {"p":0,"cls":"XCUIElementTypeButton","text":"Passwords","b":[30,539,372,583],"f":"vVe","a":["tap"]},
        {"p":0,"cls":"XCUIElementTypeKeyboard","b":[0,583,402,816],"f":"vVe"}]}"#,
    )
    .unwrap()
}

/// Android gives the keyboard as its input method's window, which on the API 37 emulator with Gboard ran from just
/// under the status bar to the bottom of the screen (0, 54, 411 × 869), over the app's controls.
fn keyboard_as_its_whole_window() -> RawTree {
    RawTree::from_ios_json(
        r#"{"nodes":[
        {"p":-1,"cls":"XCUIElementTypeApplication","b":[0,0,411,923],"f":"vVe","text":"Testbed"},
        {"p":0,"cls":"XCUIElementTypeButton","text":"Taps","b":[0,54,88,102],"f":"vVe","a":["tap"]},
        {"p":0,"cls":"XCUIElementTypeTextField","hint":"Plain","b":[0,102,411,147],"f":"vVeEF","a":["tap","set_text"]},
        {"p":0,"cls":"XCUIElementTypeKeyboard","b":[0,54,411,923],"f":"vVe"}]}"#,
    )
    .unwrap()
}

async fn landmark_saved_over(tree: fn() -> RawTree) -> Value {
    let fake = Arc::new(
        FakeDevice::new(vec![page("Testbed", &["Taps", "Text"])]).lacking(Capabilities::FRAMES),
    );
    fake.install(&[("com.example", "Example")]);
    fake.on_gesture(move |_| Some(vec![tree()]));
    let (home, socket) = served(fake).await;
    let folder = tempfile::tempdir().unwrap();
    let at = folder.path();
    assert!(
        run_in(at, &home, &socket, &["launch", "com.example"])
            .await
            .0
    );
    let (tapped, shown) = run_in(at, &home, &socket, &["tap", "Text"]).await;
    assert!(tapped, "{shown}");
    let (saved, shown) = run_in(
        at,
        &home,
        &socket,
        &["save", "paths/com.example/notes.steps"],
    )
    .await;
    assert!(saved, "{shown}");
    let text = std::fs::read_to_string(at.join("paths/com.example/notes.steps")).unwrap();
    let last: Value = serde_json::from_str(text.lines().last().unwrap()).unwrap();
    assert_eq!(last["landmark"], true, "{text}");
    last
}

#[tokio::test(flavor = "multi_thread")]
async fn a_path_never_lands_on_the_keyboards_own_bar() {
    let last = landmark_saved_over(keyboard_with_its_bar).await;
    assert_eq!(
        last["params"]["condition"]["appears"]["text"], "Taps",
        "{last}"
    );
    assert_eq!(last["also_before"], true, "{last}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_keyboard_given_as_its_whole_window_leaves_the_landmark_alone() {
    let last = landmark_saved_over(keyboard_as_its_whole_window).await;
    assert_eq!(
        last["params"]["condition"]["appears"]["text"], "Taps",
        "{last}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_path_that_arrives_answers_with_the_arrival_screen_and_no_step_list() {
    let (home, socket) = served(settings_to("Wi-Fi")).await;
    let folder = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(folder.path().join("paths/com.example")).unwrap();
    std::fs::write(folder.path().join("paths/com.example/wifi.steps"), TO_WIFI).unwrap();

    let (arrived, shown) = run_in(
        folder.path(),
        &home,
        &socket,
        &["replay", "paths/com.example/wifi.steps"],
    )
    .await;
    assert!(arrived, "{shown}");
    assert!(shown.starts_with("arrived at \"Wi-Fi\""), "{shown}");
    assert!(shown.contains("\"Home net\""), "{shown}");
    assert!(!shown.contains("1. "), "{shown}");
    assert!(!shown.contains("screen now"), "{shown}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_path_that_arrives_elsewhere_fails_with_the_screen_and_taps_nothing_more() {
    let fake = settings_to("Bluetooth");
    let (home, socket) = served(fake.clone()).await;
    let folder = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(folder.path().join("paths/com.example")).unwrap();
    std::fs::write(folder.path().join("paths/com.example/wifi.steps"), TO_WIFI).unwrap();

    let (arrived, shown) = run_in(
        folder.path(),
        &home,
        &socket,
        &["replay", "paths/com.example/wifi.steps"],
    )
    .await;
    assert!(!arrived, "{shown}");
    assert!(shown.contains("step 2 of 2"), "{shown}");
    assert!(shown.contains("did not arrive"), "{shown}");
    assert!(shown.contains("heading \"Bluetooth\""), "{shown}");
    assert!(!shown.contains("Do step 2 yourself"), "{shown}");
    let taps = fake
        .calls()
        .iter()
        .filter(|c| matches!(c, phonedriver_core::testing::Call::Gesture(_)))
        .count();
    assert_eq!(taps, 1, "{shown}");
}

/// What a path costs an agent to find: one line in the `launch` reply of an app that has some, and nothing anywhere
/// else. A blank is named with the path, so the agent knows what to fill.
#[tokio::test(flavor = "multi_thread")]
async fn launch_names_the_paths_of_the_app_it_opened_and_says_nothing_where_there_are_none() {
    let (home, socket) = served(settings_to("Wi-Fi")).await;
    let folder = tempfile::tempdir().unwrap();
    let at = folder.path();
    let (launched, shown) = run_in(at, &home, &socket, &["launch", "com.example"]).await;
    assert!(launched && !shown.contains("paths"), "{shown}");

    std::fs::create_dir_all(at.join("paths/com.example")).unwrap();
    std::fs::create_dir_all(at.join("paths/com.other")).unwrap();
    std::fs::write(at.join("paths/com.example/wifi.steps"), TO_WIFI).unwrap();
    std::fs::write(
        at.join("paths/com.example/find.steps"),
        TO_WIFI.replace("Network", "{{query:pizza}}"),
    )
    .unwrap();
    std::fs::write(at.join("paths/com.example/notes.txt"), "not a path").unwrap();
    std::fs::write(at.join("paths/com.other/away.steps"), TO_WIFI).unwrap();
    let (launched, shown) = run_in(at, &home, &socket, &["launch", "com.example"]).await;
    assert!(launched, "{shown}");
    let line = shown
        .lines()
        .find(|l| l.starts_with("paths: "))
        .unwrap_or_else(|| panic!("{shown}"));
    assert_eq!(
        line,
        "paths: find(query) → \"Wi-Fi\", wifi → \"Wi-Fi\" · launch with path <name> (vars fill its blanks) arrives on exactly that screen in one call",
        "{shown}"
    );
}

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

/// A path that begins with its own launch is not launched twice.
#[tokio::test(flavor = "multi_thread")]
async fn a_path_that_opens_its_app_itself_is_opened_once() {
    let fake = settings_to("Wi-Fi");
    let (home, socket) = served(fake.clone()).await;
    let folder = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(folder.path().join("paths/com.example")).unwrap();
    let opens = concat!(
        r#"{"method":"act","params":{"action":{"kind":"launch","app":"com.example","grant":[],"restart":true}},"summary":"restarted Example","changed":true}"#,
        "\n"
    );
    std::fs::write(
        folder.path().join("paths/com.example/wifi.steps"),
        format!("{opens}{TO_WIFI}"),
    )
    .unwrap();

    let (arrived, shown) = run_in(
        folder.path(),
        &home,
        &socket,
        &["launch", "Example", "--path", "wifi"],
    )
    .await;
    assert!(arrived, "{shown}");
    assert!(shown.starts_with("arrived at \"Wi-Fi\""), "{shown}");
    let opened = fake
        .calls()
        .iter()
        .filter(|c| {
            matches!(
                c,
                phonedriver_core::testing::Call::Launch(_)
                    | phonedriver_core::testing::Call::Relaunch(_)
            )
        })
        .count();
    assert_eq!(opened, 1, "{:?}", fake.calls());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_path_the_app_does_not_have_opens_nothing_and_names_the_ones_it_has() {
    let fake = settings_to("Wi-Fi");
    let (home, socket) = served(fake.clone()).await;
    let folder = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(folder.path().join("paths/com.example")).unwrap();
    std::fs::write(folder.path().join("paths/com.example/wifi.steps"), TO_WIFI).unwrap();
    std::fs::write(folder.path().join("outside.steps"), TO_WIFI).unwrap();

    for (name, says) in [
        ("hotspot", "Example has no path hotspot"),
        ("../../outside", "a path is a name"),
        ("", "a path is a name"),
    ] {
        let (arrived, shown) = run_in(
            folder.path(),
            &home,
            &socket,
            &["launch", "com.example", "--path", name],
        )
        .await;
        assert!(!arrived, "{name}: {shown}");
        assert!(shown.contains(says), "{name}: {shown}");
    }
    let (_, shown) = run_in(
        folder.path(),
        &home,
        &socket,
        &["launch", "com.example", "--path", "hotspot"],
    )
    .await;
    assert!(shown.contains("wifi → \"Wi-Fi\""), "{shown}");
    assert!(
        !fake.calls().iter().any(|c| matches!(
            c,
            phonedriver_core::testing::Call::Launch(_)
                | phonedriver_core::testing::Call::Relaunch(_)
                | phonedriver_core::testing::Call::Gesture(_)
        )),
        "{:?}",
        fake.calls()
    );
}

/// Live, Sonnet on the API 37 emulator: told `languages → "Language & region"`, an agent asked for the path
/// `Language & region`, was refused, and called again with `languages`. The screen a path arrives on names it too,
/// while one path arrives there.
#[tokio::test(flavor = "multi_thread")]
async fn a_path_is_also_taken_by_the_screen_it_arrives_on_while_one_path_does() {
    let fake = settings_to("Wi-Fi");
    let (home, socket) = served(fake.clone()).await;
    let folder = tempfile::tempdir().unwrap();
    let at = folder.path();
    std::fs::create_dir_all(at.join("paths/com.example")).unwrap();
    std::fs::write(at.join("paths/com.example/wireless.steps"), TO_WIFI).unwrap();
    let (arrived, shown) = run_in(
        at,
        &home,
        &socket,
        &["launch", "Example", "--path", "wi-fi"],
    )
    .await;
    assert!(arrived, "{shown}");
    assert!(shown.starts_with("arrived at \"Wi-Fi\""), "{shown}");

    std::fs::write(at.join("paths/com.example/other.steps"), TO_WIFI).unwrap();
    let (arrived, shown) = run_in(
        at,
        &home,
        &socket,
        &["launch", "Example", "--path", "Wi-Fi"],
    )
    .await;
    assert!(!arrived, "{shown}");
    assert!(shown.contains("has no path Wi-Fi"), "{shown}");
    assert!(
        shown.contains("other → \"Wi-Fi\", wireless → \"Wi-Fi\""),
        "{shown}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_path_with_a_blank_is_filled_by_var_and_refused_without_it() {
    let fake = settings_to("Wi-Fi");
    let (home, socket) = served(fake.clone()).await;
    let folder = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(folder.path().join("paths/com.example")).unwrap();
    std::fs::write(
        folder.path().join("paths/com.example/find.steps"),
        TO_WIFI.replace("Network", "{{query}}"),
    )
    .unwrap();
    let at = folder.path();
    let (arrived, shown) =
        run_in(at, &home, &socket, &["launch", "Example", "--path", "find"]).await;
    assert!(!arrived && shown.contains("query"), "{shown}");
    let (arrived, shown) = run_in(
        at,
        &home,
        &socket,
        &[
            "launch",
            "Example",
            "--path",
            "find",
            "--var",
            "query=Network",
        ],
    )
    .await;
    assert!(arrived, "{shown}");
    assert!(shown.starts_with("arrived at \"Wi-Fi\""), "{shown}");
}

/// Live, Settings on the API 37 emulator: the page a path ended on is titled "Internet" and the page before it
/// "Network & internet". A `wait` finds a text inside a longer label, so the wait alone called the page before an
/// arrival. A landmark is a whole label.
#[tokio::test(flavor = "multi_thread")]
async fn a_screen_whose_title_only_holds_the_landmark_is_not_an_arrival() {
    let fake = settings_to("Wi-Fi preferences");
    let (home, socket) = served(fake.clone()).await;
    let folder = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(folder.path().join("paths/com.example")).unwrap();
    std::fs::write(folder.path().join("paths/com.example/wifi.steps"), TO_WIFI).unwrap();

    let (arrived, shown) = run_in(
        folder.path(),
        &home,
        &socket,
        &["replay", "paths/com.example/wifi.steps"],
    )
    .await;
    assert!(!arrived, "{shown}");
    assert!(shown.contains("did not arrive at \"Wi-Fi\""), "{shown}");
    assert!(
        shown.contains("holds it only inside \"Wi-Fi preferences\""),
        "{shown}"
    );
    let (arrived, shown) = run_in(
        folder.path(),
        &home,
        &socket,
        &[
            "replay",
            "paths/com.example/wifi.steps",
            "--from",
            "2",
            "--json",
        ],
    )
    .await;
    assert!(!arrived, "the JSON reply skipped the check: {shown}");
}

/// Decision D127: a step is told what the step after it touches, so its settle can end on that. The last step
/// has no step after it, and a step before a wait is told nothing.
#[tokio::test(flavor = "multi_thread")]
async fn a_replayed_step_is_told_what_the_next_step_touches_and_the_last_step_nothing() {
    let (home, socket) = served(Arc::new(
        FakeDevice::new(vec![tree(&["One", "Two"])]).lacking(Capabilities::FRAMES),
    ))
    .await;
    let on = json!({"app": "com.example", "over": false});
    let tap = |text: &str| json!({"method": "act", "on": on, "params": {"action": {"kind": "tap", "target": {"text": text, "role": null}}}});
    let wait = json!({"method": "wait", "params": {"condition": {"appears": {"text": "Two"}}}});
    let file = home.path().join("run.steps");
    std::fs::write(
        &file,
        format!("{}\n{}\n{wait}\n{}\n", tap("One"), tap("Two"), tap("One")),
    )
    .unwrap();
    let (worked, shown) = run(&home, &socket, &["replay", file.to_str().unwrap()]).await;
    assert!(worked, "{shown}");
    let mut acts = Vec::new();
    for entry in std::fs::read_dir(home.path().join("traces")).unwrap() {
        let text = std::fs::read_to_string(entry.unwrap().path()).unwrap();
        for line in text.lines() {
            let line: Value = serde_json::from_str(line).unwrap();
            if line["method"] == "act" {
                acts.push(line["params"]["next"].clone());
            }
        }
    }
    assert_eq!(
        acts,
        [
            json!({"target": {"text": {"text_len": 3}, "role": null}, "on": on}),
            Value::Null,
            Value::Null
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn a_handoff_is_saved_as_a_step_that_says_what_the_person_was_asked() {
    let (d, fake, _home) = setup(vec![field("")]);
    ok(&d, "snapshot", json!({})).await;
    let call = tokio::spawn({
        let d = d.clone();
        async move {
            d.call(
                "default",
                "wait",
                json!({"condition": {"human": {"what": "sign in", "until": {"appears": {"text": "Done"}}}}}),
            )
            .await
        }
    });
    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    fake.set_tree(tree(&["Done"]));
    fake.emit(phonedriver_core::device::DeviceEvent::WindowChanged { package: None });
    call.await.unwrap().unwrap();
    let saved = ok(&d, "journal", json!({})).await;
    let step = &saved["steps"][0];
    assert_eq!(step["method"], "wait", "{saved}");
    assert_eq!(step["params"]["condition"]["human"]["what"], "sign in");
    assert_eq!(
        step["params"]["condition"]["human"]["until"]["appears"]["text"],
        "Done"
    );
    assert_eq!(step["summary"], "a person did: sign in");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_replay_with_no_terminal_stops_at_a_handoff_and_says_a_person_is_needed() {
    let fake = Arc::new(FakeDevice::new(vec![field("")]).lacking(Capabilities::FRAMES));
    let (home, socket) = served(fake.clone()).await;
    let steps = home.path().join("bank.steps");
    let handoff = json!({"method": "wait", "params": {"condition": {"human": {"what": "sign in to the bank app", "until": {"appears": {"text": "Accounts", "role": null}}}}}, "summary": "a person did: sign in to the bank app"});
    let back = json!({"method": "act", "params": {"action": {"kind": "press", "key": "back"}}, "summary": "pressed back"});
    std::fs::write(&steps, format!("{handoff}\n{back}\n")).unwrap();

    let (succeeded, shown) = run(&home, &socket, &["replay", steps.to_str().unwrap()]).await;
    assert!(!succeeded, "{shown}");
    assert!(shown.contains("step 1 of 2"), "{shown}");
    assert!(
        shown.contains("a person is needed here, and this run has no terminal to ask them on: sign in to the bank app"),
        "{shown}"
    );
    assert!(shown.contains("--from 2"), "{shown}");
    assert_eq!(fake.calls(), vec![], "nothing was touched: {shown}");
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
async fn a_set_is_saved_as_one_step_and_a_replay_of_it_touches_nothing_that_already_holds() {
    let (fake, form) = login();
    let (home, socket) = served(fake.clone()).await;
    let (ok, shown) = run(
        &home,
        &socket,
        &["set", "Name=Ada Lovelace", "Dark theme=on"],
    )
    .await;
    assert!(ok, "{shown}");
    let steps = home.path().join("form.steps");
    let (ok, shown) = run(&home, &socket, &["save", steps.to_str().unwrap()]).await;
    assert!(ok, "{shown}");
    assert!(
        shown.contains("1. set \"Name=Ada Lovelace\" \"Dark theme=on\""),
        "{shown}"
    );
    let saved = std::fs::read_to_string(&steps).unwrap();
    assert_eq!(saved.lines().count(), 1, "{saved}");
    let step: Value = serde_json::from_str(saved.trim()).unwrap();
    assert_eq!(step["params"]["action"]["kind"], "set", "{saved}");
    assert_eq!(
        step["params"]["action"]["fields"][0]["value"], "Ada Lovelace",
        "{saved}"
    );

    let before = fake.calls().len();
    let (ok, shown) = run(&home, &socket, &["replay", steps.to_str().unwrap()]).await;
    assert!(ok, "a set that already holds is a good replay: {shown}");
    let sent = fake.calls()[before..]
        .iter()
        .filter(|c| {
            matches!(
                c,
                phonedriver_core::testing::Call::Gesture(_)
                    | phonedriver_core::testing::Call::Text(_)
            )
        })
        .count();
    assert_eq!(sent, 0, "{:?}", &fake.calls()[before..]);

    {
        let mut f = form.lock().unwrap();
        f.name.clear();
        f.dark = false;
        fake.set_tree(f.tree());
    }
    let (ok, shown) = run(&home, &socket, &["replay", steps.to_str().unwrap()]).await;
    assert!(ok, "{shown}");
    let f = form.lock().unwrap();
    assert_eq!((f.name.as_str(), f.dark), ("Ada Lovelace", true));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_blank_in_a_saved_set_is_filled_by_var_and_refused_without_it() {
    let (fake, form) = login();
    let (home, socket) = served(fake).await;
    let steps = home.path().join("blank.steps");
    let step = json!({"method": "act", "params": {"action": {"kind": "set", "fields": [
        {"field": {"text": "Name"}, "value": "{{who}}"},
        {"field": {"text": "Dark theme"}, "value": "on"},
    ]}}, "summary": "set 2 fields"});
    std::fs::write(&steps, format!("{step}\n")).unwrap();
    let (ok, shown) = run(&home, &socket, &["replay", steps.to_str().unwrap()]).await;
    assert!(!ok && shown.contains("who"), "{shown}");
    assert_eq!(form.lock().unwrap().name, "");
    let (ok, shown) = run(
        &home,
        &socket,
        &["replay", steps.to_str().unwrap(), "--var", "who=Grace"],
    )
    .await;
    assert!(ok, "{shown}");
    assert_eq!(form.lock().unwrap().name, "Grace");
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

/// Icon buttons with ids and no labels, as a React Native `testID` makes them (#74).
fn icons() -> RawTree {
    let mut all = vec![
        r#"{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}"#
            .to_string(),
    ];
    for (i, id) in ["share", "edit", "star", "star"].iter().enumerate() {
        let left = 80 * i as i32;
        all.push(format!(
            r#"{{"p":0,"w":1,"cls":"android.widget.ImageButton","id":"com.example:id/{id}","b":[{left},100,{},160],"f":"vVe","a":["tap"]}}"#,
            left + 60
        ));
    }
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}}],"nodes":[{}]}}"#,
        all.join(",")
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

#[tokio::test]
async fn an_id_is_a_target_spelled_with_a_hash_as_the_line_shows_it() {
    let fake = Arc::new(FakeDevice::new(vec![icons(); 40]).lacking(Capabilities::FRAMES));
    let (home, socket) = served(fake).await;
    let (tapped, shown) = run(&home, &socket, &["tap", "#edit"]).await;
    assert!(tapped, "{shown}");
    assert!(
        shown.contains("tapped @e2"),
        "`#edit` is com.example:id/edit: {shown}"
    );
    let (tapped, shown) = run(&home, &socket, &["tap", "#com.example:id/share"]).await;
    assert!(tapped, "{shown}");
    assert!(shown.contains("tapped @e1"), "{shown}");
    let (tapped, shown) = run(&home, &socket, &["tap", "#star"]).await;
    assert!(!tapped, "two buttons have the id star: {shown}");
    assert!(
        shown.contains("@e3") && shown.contains("@e4"),
        "the answer names both: {shown}"
    );
    let (tapped, shown) = run(&home, &socket, &["tap", "#crop"]).await;
    assert!(!tapped, "{shown}");
    assert!(shown.contains("#crop"), "{shown}");
    let (waited, shown) = run(&home, &socket, &["wait", "#share"]).await;
    assert!(waited, "{shown}");
}

fn labelled(save: &str) -> RawTree {
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}}],"nodes":[
        {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},
        {{"p":0,"w":1,"cls":"android.widget.Button","id":"com.example:id/save","text":"{save}","b":[0,100,360,160],"f":"vVe","a":["tap"]}},
        {{"p":0,"w":1,"cls":"android.widget.ImageButton","id":"com.example:id/edit","b":[0,200,60,260],"f":"vVe","a":["tap"]}},
        {{"p":0,"w":1,"cls":"android.widget.Button","text":"Other","b":[0,300,360,360],"f":"vVe","a":["tap"]}}]}}"#
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

/// Decision D244: a step is kept by an id of the element's own however the agent aimed at it, so a path outlives a
/// label that changes with the language.
#[tokio::test(flavor = "multi_thread")]
async fn a_step_aimed_by_its_text_is_saved_by_its_own_id_and_replays_after_the_label_changes() {
    let device = |save: &str| {
        Arc::new(FakeDevice::new(vec![labelled(save); 40]).lacking(Capabilities::FRAMES))
    };
    let (home, socket) = served(device("Save")).await;
    let (read, shown) = run(&home, &socket, &["snapshot"]).await;
    assert!(read && shown.contains("@e2 button #edit"), "{shown}");
    for target in ["Save", "#edit", "Other"] {
        let (tapped, shown) = run(&home, &socket, &["tap", target]).await;
        assert!(tapped, "{target}: {shown}");
    }
    let after = home.path().join("after.steps");
    let (saved, shown) = run(&home, &socket, &["save", after.to_str().unwrap()]).await;
    assert!(saved, "{shown}");
    let kept = std::fs::read_to_string(&after).unwrap();
    let targets: Vec<Value> = kept
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter_map(|s| s["params"]["action"].get("target").cloned())
        .collect();
    assert_eq!(
        targets,
        vec![
            json!({"id": "com.example:id/save", "text": "Save"}),
            json!({"id": "com.example:id/edit"}),
            json!({"text": "Other", "role": null}),
        ],
        "{kept}"
    );

    let before = home.path().join("before.steps");
    std::fs::write(
        &before,
        [
            r#"{"method":"act","params":{"action":{"kind":"tap","target":{"text":"Save","role":null},"count":null,"long":null}},"summary":"tapped @e1 \"Save\"","changed":false,"on":{"app":"com.example","over":false}}"#,
            r#"{"method":"act","params":{"action":{"kind":"tap","target":{"id":"com.example:id/edit"},"count":null,"long":null}},"summary":"tapped @e2","changed":false,"on":{"app":"com.example","over":false}}"#,
        ]
        .map(|l| format!("{l}\n"))
        .concat(),
    )
    .unwrap();

    let (home, socket) = served(device("Save")).await;
    let (replayed, shown) = run(&home, &socket, &["replay", before.to_str().unwrap()]).await;
    assert!(replayed, "a path saved before the change: {shown}");
    let (replayed, shown) = run(&home, &socket, &["replay", after.to_str().unwrap()]).await;
    assert!(replayed, "{shown}");

    let (home, socket) = served(device("Speichern")).await;
    let (replayed, shown) = run(&home, &socket, &["replay", after.to_str().unwrap()]).await;
    assert!(
        replayed,
        "the id finds the button its label no longer names: {shown}"
    );
    let (replayed, shown) = run(&home, &socket, &["replay", before.to_str().unwrap()]).await;
    assert!(
        !replayed && shown.contains("Save"),
        "a path kept by text: {shown}"
    );
}

/// The Honor X8's teaching ended on the testbed's Text tab and was saved to land on "Taps", the tab button every
/// screen shows, so a replay whose last tap did nothing still said it arrived (decision D263). A flow taught onto a
/// tab lands on what only that tab shows. Each touch waits for the step teach printed for the one before; the
/// daemon runs here and the CLI in its own process on the real clock, so a paused clock cannot stand in for them.
/// The replays wait 1 s for the landmark, not the saved 5 s: what is checked is which text it waits for.
#[tokio::test(flavor = "multi_thread")]
async fn a_flow_taught_onto_a_tab_lands_on_what_only_that_tab_shows_and_a_dropped_last_tap_does_not_arrive()
 {
    use assert_cmd::cargo::CommandCargoExt;
    use phonedriver_core::device::{DeviceEvent, Touch};
    use phonedriver_core::geometry::Point;

    let taps = || tree(&["Taps", "Text", "b1"]);
    let text = || tree(&["Taps", "Text", "Clear"]);
    let fake = Arc::new(FakeDevice::new(vec![taps()]).lacking(Capabilities::FRAMES));
    let (home, socket) = served(fake.clone()).await;
    let home = Arc::new(home);
    let file = home.path().join("tabs.steps");
    let path = file.to_str().unwrap().to_string();
    let mut teacher = std::process::Command::cargo_bin("phonedriver").unwrap();
    teacher
        .env("PHONEDRIVER_HOME", home.path())
        .env("PHONEDRIVER_SOCKET", &socket)
        .env_remove("PHONEDRIVER_SESSION")
        .env_remove("PHONEDRIVER_DEVICE")
        .env_remove("PHONEDRIVER_SECRET")
        .args(["teach", &path])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped());
    let mut teacher = teacher.spawn().unwrap();
    let (said, mut lines) = tokio::sync::mpsc::unbounded_channel::<String>();
    let out = teacher.stdout.take().unwrap();
    std::thread::spawn(move || {
        for line in std::io::BufRead::lines(std::io::BufReader::new(out)).map_while(Result::ok) {
            if said.send(line).is_err() {
                break;
            }
        }
    });
    let mut printed = Vec::new();
    let mut until = async |want: &str| loop {
        let line = tokio::time::timeout(std::time::Duration::from_secs(30), lines.recv())
            .await
            .ok()
            .flatten()
            .unwrap_or_else(|| panic!("teach never printed {want:?}: {printed:?}"));
        printed.push(line.clone());
        if line.contains(want) {
            return;
        }
    };
    let tap = |y: f32| {
        let at = Point { x: 180.0, y };
        (
            Touch::Down { at },
            Touch::Up {
                from: at,
                to: at,
                ms: 80,
                fingers: 1,
            },
        )
    };
    until("watching").await;
    let (down, up) = tap(330.0);
    assert!(fake.touch(down) && fake.touch(up));
    until("  1 tap \"b1\"").await;
    let (down, up) = tap(230.0);
    assert!(fake.touch(down));
    fake.set_tree(text());
    fake.emit(DeviceEvent::WindowChanged { package: None });
    assert!(fake.touch(up));
    until("  2 tap \"Text\"").await;
    let (stopped, said) = run(&home, &socket, &["teach", "--stop"]).await;
    assert!(stopped, "{said}");
    until("ok saved").await;
    drop(until);
    let taught = tokio::task::spawn_blocking(move || teacher.wait().unwrap())
        .await
        .unwrap();
    let said = printed.join("\n");
    assert!(taught.success(), "{said}");
    let mut wrong = Vec::new();
    let saved = std::fs::read_to_string(&file).unwrap();
    let last: Value = serde_json::from_str(saved.lines().last().unwrap()).unwrap();
    if last["params"]["condition"]["appears"]["text"] != "Clear" {
        wrong.push(format!("taught: {said}"));
    }
    std::fs::write(
        &file,
        saved.replace("\"timeout_ms\":5000", "\"timeout_ms\":1000"),
    )
    .unwrap();

    fake.set_tree(taps());
    let (replayed, said) = run(&home, &socket, &["replay", &path]).await;
    if replayed || said.contains("arrived") {
        wrong.push(format!("a dropped last tap: {said}"));
    }

    let last_tap = |y: f32| (200.0..260.0).contains(&y);
    fake.set_tree(taps());
    fake.on_gesture(move |g| {
        let y = g.fingers.first()?.first()?.at.y;
        last_tap(y).then(|| vec![tree(&["Taps", "Text", "b1", "Saved"])])
    });
    let (replayed, said) = run(&home, &socket, &["replay", &path]).await;
    if replayed || said.contains("arrived") {
        wrong.push(format!(
            "a last tap that changed the screen and missed the tab: {said}"
        ));
    }

    fake.set_tree(taps());
    fake.on_gesture(move |g| {
        let y = g.fingers.first()?.first()?.at.y;
        last_tap(y).then(|| vec![text()])
    });
    let (replayed, said) = run(&home, &socket, &["replay", &path]).await;
    if !(replayed && said.starts_with("arrived at \"Clear\"")) {
        wrong.push(format!("the last tap landed: {said}"));
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// `save` of a path lands, as a taught flow does, on what the last action's screen did not show (decision D263).
#[tokio::test(flavor = "multi_thread")]
async fn a_saved_path_that_ends_on_a_tab_lands_on_what_only_that_tab_shows() {
    let fake = Arc::new(
        FakeDevice::new(vec![tree(&["Taps", "Text", "b1"])]).lacking(Capabilities::FRAMES),
    );
    fake.on_gesture(|g| {
        let y = g.fingers.first()?.first()?.at.y;
        (200.0..260.0)
            .contains(&y)
            .then(|| vec![tree(&["Taps", "Text", "Clear"])])
    });
    let (home, socket) = served(fake).await;
    let file = home
        .path()
        .join("paths")
        .join("com.example")
        .join("tabs.steps");
    let file = file.to_str().unwrap();
    let (seen, shown) = run(&home, &socket, &["snapshot"]).await;
    assert!(seen, "{shown}");
    let (tapped, shown) = run(&home, &socket, &["tap", "Text"]).await;
    assert!(tapped, "{shown}");
    let (saved, shown) = run(&home, &socket, &["save", file]).await;
    assert!(saved, "{shown}");
    let text = std::fs::read_to_string(file).unwrap();
    let last: Value = serde_json::from_str(text.lines().last().unwrap()).unwrap();
    assert_eq!(
        last["params"]["condition"]["appears"]["text"], "Clear",
        "{text}"
    );
}

/// Four readers of a `why` file each wrote the steps to the ignored tap without the rejected tap it needs, so `why`
/// hands over the run (decision D275): beside its page, the steps `save` would write from the last launch of the app
/// in front with `--restart`, and the line that replays them. The agent's own `save` afterwards still gets them all.
#[tokio::test(flavor = "multi_thread")]
async fn why_writes_the_steps_save_would_from_the_last_restart_and_the_agents_save_still_gets_every_step()
 {
    let (fake, _form) = login();
    fake.install(&[("com.example", "Example")]);
    fake.set_app_build("4.37.1 (437001)");
    let (home, socket) = served(fake.clone()).await;
    for args in [
        &["tap", "Dark theme"][..],
        &["launch", "com.example", "--restart"],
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

    let page = home.path().join("run.html");
    let (ok, shown) = run(
        &home,
        &socket,
        &["bug", "--html", "-o", page.to_str().unwrap()],
    )
    .await;
    assert!(ok, "{shown}");
    let handed = std::fs::read_to_string(home.path().join("run.steps")).unwrap();
    let html = std::fs::read_to_string(&page).unwrap();
    let text_page = home.path().join("text.html");
    let (ok, text) = run(
        &home,
        &socket,
        &["bug", "--text", "-o", text_page.to_str().unwrap()],
    )
    .await;
    assert!(ok, "{text}");
    assert!(
        text.contains("To see it again: phonedriver replay text.steps\n"),
        "{text}"
    );
    assert!(
        text.contains("text.steps holds every step of this run"),
        "{text}"
    );
    assert!(text.contains("from the launch of"), "{text}");
    assert!(
        text.contains("set PHONEDRIVER_SECRET_1 before replaying"),
        "{text}"
    );
    assert!(
        html.contains("To see it again: phonedriver replay"),
        "the page ends with the line too"
    );

    let saved_file = home.path().join("saved.steps");
    let (ok, shown) = run(&home, &socket, &["save", saved_file.to_str().unwrap()]).await;
    assert!(ok, "{shown}");
    let saved = std::fs::read_to_string(&saved_file).unwrap();
    let lines: Vec<&str> = saved.lines().collect();
    assert_eq!(
        lines.len(),
        5,
        "save gets the tap before the launch too:\n{saved}"
    );
    let from_launch: String = lines[1..].iter().map(|l| format!("{l}\n")).collect();
    assert_eq!(
        handed, from_launch,
        "why's steps are save's from the launch on"
    );
    assert!(handed.contains("4.37.1 (437001)"), "{handed}");
    for kept in [&handed, &saved, &html, &text] {
        assert!(!kept.contains("hunter2"), "{kept}");
    }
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

const PAGE: &str = "https://shop.example/pay";

/// Decision D1125: `bug` writes one page that holds the video, every call with its reply and where it touched, the
/// screen now with its source line, the requests that failed and the steps that replay the run; `--html` writes the
/// same page.
#[tokio::test(flavor = "multi_thread")]
async fn bug_writes_one_page_with_the_video_calls_screen_failed_requests_and_steps() {
    let fake = Arc::new(
        FakeDevice::new(vec![tree(&["Refresh", "Cart"])])
            .lacking(Capabilities::FRAMES)
            .streaming()
            .with_requests()
            .with_screenshot(Image {
                format: ImageFormat::Png,
                width: 1,
                height: 1,
                bytes: b"\x89PNG-screen-now".to_vec(),
            }),
    );
    fake.install(&[("com.example", "Example")]);
    let log = fake.request_log();
    fake.on_gesture(move |_| {
        log.began(
            "1",
            "POST",
            "https://shop.example/api/pay?card=4111111111111111",
            PAGE,
        );
        log.ended(
            "1",
            Outcome::Status(500),
            std::time::Duration::from_millis(31),
        );
        None
    });
    let (home, socket) = served(fake.clone()).await;
    let (ok, shown) = run(&home, &socket, &["launch", "com.example", "--restart"]).await;
    assert!(ok, "{shown}");
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    for (config, keyframe, data) in [
        (true, false, &[0, 0, 0, 1, 0x67, 1, 2][..]),
        (false, true, &[0, 0, 0, 1, 0x65, 9]),
    ] {
        fake.send_video(VideoUnit {
            pts_us: 0,
            config,
            keyframe,
            data: data.to_vec(),
        });
    }
    let (ok, shown) = run(&home, &socket, &["tap", "Refresh"]).await;
    assert!(ok, "{shown}");

    let away = tempfile::tempdir().unwrap();
    let (ok, shown) = run_in(away.path(), &home, &socket, &["bug"]).await;
    assert!(ok, "{shown}");
    assert!(
        shown.starts_with("ok wrote bug-") && shown.contains(".html and bug-"),
        "{shown}"
    );
    let (html, steps) = report_in(away.path());
    let data = page_data(&html);
    assert_eq!(data["video"]["units"][0]["key"], true, "{data}");
    let calls = data["calls"].as_array().unwrap();
    let tapped = calls
        .iter()
        .find(|c| c["what"] == "tap \"Refresh\"")
        .unwrap();
    assert!(tapped["at"]["x"].is_number(), "{tapped}");
    assert!(
        tapped["lines"][0].as_str().unwrap().starts_with("tapped "),
        "{tapped}"
    );
    assert!(tapped["t1"].as_u64() >= tapped["t0"].as_u64());
    let screen = data["now_screen"]["snapshot"].as_str().unwrap();
    assert!(
        screen.contains("\"Refresh\"") && screen.contains("source: none:"),
        "{screen}"
    );
    assert_eq!(
        data["now_screen"]["png"],
        base64::Engine::encode(
            &base64::engine::general_purpose::STANDARD,
            b"\x89PNG-screen-now"
        )
    );
    let requests = data["requests"].as_str().unwrap();
    assert!(
        requests.contains("POST") && requests.contains("/api/pay") && requests.contains("500"),
        "{requests}"
    );
    assert_eq!(data["script"], steps.as_str());
    assert_eq!(steps.lines().count(), 2, "{steps}");
    assert!(
        !html.contains("4111111111111111"),
        "a query value is on the page"
    );
    for id in [
        "steps-copy",
        "steps-download",
        "screen-now",
        "requests",
        "replay",
    ] {
        assert!(html.contains(&format!("id=\"{id}\"")), "{id}");
    }

    let page = away.path().join("again.html");
    let (ok, shown) = run(
        &home,
        &socket,
        &["--json", "bug", "--html", "-o", page.to_str().unwrap()],
    )
    .await;
    assert!(ok, "{shown}");
    let said: Value = serde_json::from_str(shown.trim()).unwrap();
    assert_eq!(said["steps"], 2, "{said}");
    assert_eq!(said["video"], true, "{said}");
    assert!(
        said["steps_path"]
            .as_str()
            .unwrap()
            .ends_with("again.steps"),
        "{said}"
    );
    let again = page_data(&std::fs::read_to_string(&page).unwrap());
    assert!(again["now_screen"]["snapshot"].is_string() && again["script"].is_string());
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

/// A `why` report is handed to someone else, so what it writes names the steps file by its name and carries the
/// device's model and OS, never its id or a folder of this computer (decision D292). The Honor X8's page held the
/// steps file's absolute path twice and the phone's serial in its header.
#[tokio::test(flavor = "multi_thread")]
async fn what_why_writes_names_no_device_id_and_no_folder_of_this_computer() {
    const ID: &str = "android:SERIALq7w3x9";
    let fake = Arc::new(FakeDevice::new(vec![field("")]).with_id(ID));
    fake.install(&[("com.example", "Example")]);
    fake.with_recorder();
    let (home, socket) = served_from(Arc::new(Itself(fake.clone()))).await;
    for args in [
        &["launch", "com.example", "--restart"][..],
        &["tap", "Field"],
        &["record", "start"],
    ] {
        let (ok, shown) = run(&home, &socket, args).await;
        assert!(ok, "{args:?}: {shown}");
    }
    fake.lose_recording();
    let (stopped, shown) = run(&home, &socket, &["record", "stop"]).await;
    assert!(!stopped, "{shown}");

    let away = tempfile::tempdir().unwrap();
    let out = away.path().join("OUTFOLDERk2v8");
    std::fs::create_dir(&out).unwrap();
    let page = out.join("run.html");
    let (ok, shown) = run(
        &home,
        &socket,
        &["bug", "--html", "-o", page.to_str().unwrap()],
    )
    .await;
    assert!(ok, "{shown}");
    let html = std::fs::read_to_string(&page).unwrap();
    let steps = std::fs::read_to_string(out.join("run.steps")).unwrap();
    let mut c = Command::cargo_bin("phonedriver").unwrap();
    c.env("PHONEDRIVER_HOME", home.path())
        .env("PHONEDRIVER_SOCKET", &socket)
        .env_remove("PHONEDRIVER_SESSION")
        .env_remove("PHONEDRIVER_DEVICE")
        .args([
            "bug",
            "--text",
            "-o",
            out.join("text.html").to_str().unwrap(),
        ]);
    let done = tokio::task::spawn_blocking(move || c.output().unwrap())
        .await
        .unwrap();
    assert!(done.status.success());
    let text = String::from_utf8_lossy(&done.stdout).to_string();

    assert!(text.starts_with("Device: Fake, FakeOS 1\n"), "{text}");
    assert!(
        text.contains("To see it again: phonedriver replay text.steps\n"),
        "{text}"
    );
    assert!(
        html.contains("To see it again: phonedriver replay run.steps"),
        "{html}"
    );
    let home_path = home.path().to_string_lossy().to_string();
    for (what, kept) in [
        ("page", &html),
        ("text block", &text),
        ("steps file", &steps),
    ] {
        for private in [ID, "SERIALq7w3x9", "OUTFOLDERk2v8", home_path.as_str()] {
            assert!(
                !kept.contains(private),
                "the {what} holds {private}:\n{kept}"
            );
        }
    }
    assert!(
        shown.contains("run.steps"),
        "the terminal says where the steps went: {shown}"
    );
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

/// Decision D502: the screen a bug report holds is a snapshot, whose first line names the device by its id.
#[tokio::test(flavor = "multi_thread")]
async fn what_bug_writes_names_no_device_id() {
    const ID: &str = "android:SERIALq7w3x9";
    let fake = Arc::new(FakeDevice::new(vec![field("")]).with_id(ID));
    fake.install(&[("com.example", "Example")]);
    let (home, socket) = served_from(Arc::new(Itself(fake.clone()))).await;
    for args in [
        &["launch", "com.example", "--restart"][..],
        &["tap", "Field"],
    ] {
        let (ok, shown) = run(&home, &socket, args).await;
        assert!(ok, "{args:?}: {shown}");
    }
    let (ok, md) = run(&home, &socket, &["bug", "--md"]).await;
    assert!(ok, "{md}");
    assert!(md.contains("## The screen now"), "{md}");
    assert!(!md.contains("SERIALq7w3x9"), "{md}");
    let away = tempfile::tempdir().unwrap();
    let out = away.path().join("report");
    let (ok, shown) = run(&home, &socket, &["bug", "-o", out.to_str().unwrap()]).await;
    assert!(ok, "{shown}");
    let (page, steps) = report_in(&out);
    assert!(
        page_data(&page)["now_screen"]["snapshot"].is_string(),
        "{page}"
    );
    for (what, kept) in [("page", page), ("steps file", steps)] {
        assert!(!kept.contains("SERIALq7w3x9"), "the {what}:\n{kept}");
    }
}

/// Decision D259: a `#word` that is no element's id and no text on screen is answered at once with both readings,
/// with nothing scrolled: an id a scroll could bring on screen is a list row's, which its rows share.
#[tokio::test(flavor = "multi_thread")]
async fn a_hash_word_that_is_no_id_and_no_text_scrolls_nothing_and_names_both_readings() {
    let fake = scrolling_list();
    let (home, socket) = served(fake.clone()).await;
    let (read, shown) = run(&home, &socket, &["snapshot"]).await;
    assert!(read, "{shown}");
    let (tapped, shown) = run(&home, &socket, &["tap", "#nothing"]).await;
    assert!(!tapped, "{shown}");
    assert!(
        shown.contains(r##"no element has the id "nothing", and no text "#nothing" is on screen"##),
        "{shown}"
    );
    let gestures = fake
        .calls()
        .iter()
        .filter(|c| matches!(c, phonedriver_core::testing::Call::Gesture(_)))
        .count();
    assert_eq!(gestures, 0, "{shown}");
    let (tapped, shown) = run(&home, &socket, &["tap", "Email"]).await;
    assert!(tapped, "a text still looks down the list: {shown}");
}

/// A tap whose reply named no change (`no element changed`: only its press drew) is saved without demanding a change,
/// and replays whether or not it draws; a tap whose reply named an element that changed still demands one (D299).
#[tokio::test(flavor = "multi_thread")]
async fn a_saved_tap_that_only_drew_its_press_replays_either_way_and_one_that_changed_an_element_demands_a_change()
 {
    use phonedriver_core::device::FrameRef;
    use phonedriver_core::geometry::Rect;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    let fake = Arc::new(FakeDevice::new(vec![tree(&["One", "Two"])]));
    let draws = Arc::new(AtomicBool::new(true));
    fake.on_gesture({
        let fake = Arc::downgrade(&fake);
        let draws = draws.clone();
        let seq = AtomicU64::new(0);
        move |_| {
            if let (true, Some(f)) = (draws.load(Ordering::SeqCst), fake.upgrade()) {
                f.push_frame(FrameRef {
                    seq: seq.fetch_add(1, Ordering::SeqCst) + 1,
                    shown_by: None,
                    device_us: None,
                    changed_area_pt2: 685.0,
                    changed_box: Some(Rect {
                        x: 0.0,
                        y: 0.0,
                        w: 40.0,
                        h: 40.0,
                    }),
                });
            }
            None
        }
    });
    let (home, socket) = served(fake.clone()).await;
    let pressed = home.path().join("pressed.steps");
    let pressed = pressed.to_str().unwrap();
    let mut wrong = Vec::new();
    run(&home, &socket, &["snapshot"]).await;
    let (_, said) = run(&home, &socket, &["tap", "One"]).await;
    if !said.contains("no element changed") {
        wrong.push(format!("the press: {said}"));
    }
    let (saved, said) = run(&home, &socket, &["save", pressed]).await;
    assert!(saved, "{said}");
    let file = std::fs::read_to_string(pressed).unwrap();
    if file.contains(r#""changed":true"#) {
        wrong.push(format!("saved as a change: {file}"));
    }
    for drawn in [false, true] {
        draws.store(drawn, Ordering::SeqCst);
        let (replayed, said) = run(&home, &socket, &["replay", pressed]).await;
        if !replayed {
            wrong.push(format!("replayed with the press drawn {drawn}: {said}"));
        }
    }

    let fake = Arc::new(FakeDevice::new(vec![tree(&["One", "Two"])]).lacking(Capabilities::FRAMES));
    let opens = Arc::new(AtomicBool::new(true));
    fake.on_gesture({
        let opens = opens.clone();
        move |_| {
            opens
                .load(Ordering::SeqCst)
                .then(|| vec![tree(&["One", "Two", "Three"])])
        }
    });
    let (home, socket) = served(fake.clone()).await;
    let changed = home.path().join("changed.steps");
    let changed = changed.to_str().unwrap();
    run(&home, &socket, &["snapshot"]).await;
    run(&home, &socket, &["tap", "One"]).await;
    let (saved, said) = run(&home, &socket, &["save", changed]).await;
    assert!(saved, "{said}");
    let file = std::fs::read_to_string(changed).unwrap();
    if !file.contains(r#""changed":true"#) {
        wrong.push(format!(
            "an element change saved without its demand: {file}"
        ));
    }
    opens.store(false, Ordering::SeqCst);
    fake.set_tree(tree(&["One", "Two"]));
    run(&home, &socket, &["snapshot"]).await;
    let (replayed, said) = run(&home, &socket, &["replay", changed]).await;
    if replayed || !said.contains("it changed nothing this time") {
        wrong.push(format!("an element change that did not come: {said}"));
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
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

/// A socket in front of the daemon's that shows each request to `before` ahead of the daemon, so a test changes the
/// device between a reply and the request after it however slow the machine is.
async fn watched(
    home: &tempfile::TempDir,
    daemon: &std::path::Path,
    before: impl Fn(&Value) + Send + Sync + 'static,
) -> PathBuf {
    use interprocess::local_socket::traits::tokio::Listener as _;
    use phonedriver::daemon::socket;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let front = if cfg!(windows) {
        PathBuf::from(format!(
            r"\\.\pipe\phonedriver-test-{}-{}-watched",
            std::process::id(),
            home.path().file_name().unwrap().to_string_lossy()
        ))
    } else {
        home.path().join("run").join("w.sock")
    };
    let listener = socket::listen(&front).await.unwrap();
    let (daemon, before) = (daemon.to_path_buf(), Arc::new(before));
    tokio::spawn(async move {
        while let Ok(client) = listener.accept().await {
            let (daemon, before) = (daemon.clone(), before.clone());
            tokio::spawn(async move {
                let behind = socket::connect(&daemon).await.unwrap();
                let (asked, mut answer) = tokio::io::split(client);
                let (mut said, mut ask) = tokio::io::split(behind);
                let forward = async {
                    let mut lines = BufReader::new(asked).lines();
                    while let Ok(Some(line)) = lines.next_line().await {
                        if let Ok(request) = serde_json::from_str(&line) {
                            before(&request);
                        }
                        if ask.write_all(format!("{line}\n").as_bytes()).await.is_err() {
                            break;
                        }
                    }
                };
                tokio::select! {
                    () = forward => {}
                    _ = tokio::io::copy(&mut said, &mut answer) => {}
                }
            });
        }
    });
    front
}

/// Replays a saved tap that opened a third row on a `sim:` device whose first touch draws nothing, and says how many
/// taps arrived and what the replay said. `after` runs before the first read the replay makes to see whether a
/// Simulator that drew nothing answers again: a read that does not wait for the screen to settle, which only that
/// check sends.
async fn replayed_after_a_silent_first_touch(
    after: impl FnOnce(Arc<FakeDevice>) + Send + 'static,
) -> (bool, usize, String) {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    let fake = Arc::new(FakeDevice::new(vec![tree(&["One", "Two"])]).with_id("sim:0EF08F28"));
    let taps = Arc::new(AtomicUsize::new(0));
    let silent = Arc::new(AtomicBool::new(false));
    fake.on_gesture({
        let (taps, silent) = (taps.clone(), silent.clone());
        move |_| {
            if silent.load(Ordering::SeqCst) && taps.fetch_add(1, Ordering::SeqCst) == 0 {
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
    fake.set_tree(tree(&["One", "Two"]));
    run(&home, &socket, &["snapshot"]).await;
    silent.store(true, Ordering::SeqCst);
    let after = std::sync::Mutex::new(Some(after));
    let front = watched(&home, &socket, {
        let (fake, taps) = (fake.clone(), taps.clone());
        move |request| {
            if taps.load(Ordering::SeqCst) > 0
                && request["method"] == "snapshot"
                && request["params"]["no_settle"] == true
                && let Some(after) = after.lock().unwrap().take()
            {
                after(fake.clone());
            }
        }
    })
    .await;
    let (replayed, said) = run(&home, &front, &["replay", steps]).await;
    (replayed, taps.load(Ordering::SeqCst), said)
}

/// A touch the Simulator queued while it stalled lands when it answers again: the replay waits for prompt answers,
/// sees the screen change, and does not tap a second time (D531).
#[tokio::test(flavor = "multi_thread")]
async fn a_replayed_tap_that_landed_late_is_not_tapped_again() {
    let (replayed, taps, said) = replayed_after_a_silent_first_touch(|fake| {
        fake.set_tree(tree(&["One", "Two", "Three"]));
    })
    .await;
    assert!(replayed, "{said}");
    assert_eq!(taps, 1, "{said}");
    assert!(said.contains("landed late"), "{said}");
}

/// A stall that outlasts ten seconds stops the run without a second tap, and the failure says the Simulator stopped
/// answering (D531).
#[tokio::test(flavor = "multi_thread")]
async fn a_replayed_tap_is_not_repeated_while_the_simulator_stays_slow() {
    let (replayed, taps, said) = replayed_after_a_silent_first_touch(|fake| {
        fake.stall_trees(std::time::Duration::from_millis(1300));
    })
    .await;
    assert!(!replayed, "{said}");
    assert_eq!(taps, 1, "{said}");
    assert!(said.contains("stopped answering"), "{said}");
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

/// On an Android emulator `diff-builds` turns the animations off for its runs and puts them back, and tells a
/// slowdown by how long the app's own frames waited for its UI thread.
#[tokio::test(flavor = "multi_thread")]
async fn diff_builds_on_an_emulator_times_the_ui_thread_with_the_animations_off() {
    let fake = Arc::new(
        FakeDevice::new(vec![tree(&["Pay"])])
            .lacking(Capabilities::FRAMES)
            .with_id("android:emulator-5554")
            .with_perf(),
    );
    fake.with_env(&[("animations", Some("1.0/1.0/null"))]);
    fake.install(&[("dev.x", "Shop")]);
    fake.set_installs(&["dev.x"]);
    let reading = |stall| phonedriver_core::perf::Reading {
        frames: 4,
        memory_kb: Some(1000),
        emulator: true,
        stall_ms: Some(stall),
        ..Default::default()
    };
    for stall in [10, 200, 12, 205] {
        // The read before the step, the read after it, and the run's memory read.
        fake.queue_perf(Default::default());
        fake.queue_perf(reading(stall));
        fake.queue_perf(Default::default());
    }
    let launched = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let n = launched.clone();
    fake.on_launch(move |_| {
        let n = n.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Some(vec![tree(&["Pay", &format!("started {n}")])])
    });
    let (home, socket) = served(fake.clone()).await;
    let path = |n: &str| home.path().join(n).to_str().unwrap().to_string();
    for build in ["old.apk", "new.apk"] {
        std::fs::write(path(build), build).unwrap();
    }
    let launch = r#"{"method":"act","params":{"action":{"kind":"launch","app":"dev.x","restart":true}},"summary":"l"}"#;
    std::fs::write(path("pay.steps"), format!("{launch}\n")).unwrap();
    let (flow, old, new, out) = (
        path("pay.steps"),
        path("old.apk"),
        path("new.apk"),
        path("report"),
    );
    let (ok, said) = run(
        &home,
        &socket,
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
    assert!(
        !ok && said.contains("the UI thread was held up 11 → 202 ms (median of 2)"),
        "{said}"
    );
    let writes: Vec<String> = fake
        .calls()
        .iter()
        .filter_map(|c| match c {
            Call::Env(phonedriver_core::env::EnvStep::Put(v)) => Some(format!("{v:?}")),
            Call::Install(_) => Some("install".into()),
            _ => None,
        })
        .collect();
    assert_eq!(
        writes.first().map(String::as_str),
        Some(r#"[("animations", Some("off"))]"#),
        "{writes:?}"
    );
    assert_eq!(
        writes.last().map(String::as_str),
        Some(r#"[("animations", Some("1.0/1.0/null"))]"#),
        "{writes:?}"
    );
    let report = std::fs::read_to_string(format!("{out}/report.json")).unwrap_or_default();
    assert!(report.contains("\"stall_ms\""), "{report}");
}

/// `diff-builds` plays one saved run on each build in turns, answers 0 when nothing differs and 1 with the lines
/// when something does, writes the report, and refuses what it cannot run before it removes anything.
#[tokio::test(flavor = "multi_thread")]
async fn diff_builds_installs_each_build_in_turn_and_reports_a_label_only_one_of_them_has() {
    let mut wrong = Vec::new();
    let grey = phonedriver_video::frame_store::Frame::from_i420(
        360,
        800,
        vec![128; 360 * 800],
        vec![128; 360 * 800 / 4],
        vec![128; 360 * 800 / 4],
    );
    let picture = phonedriver_core::device::Image {
        width: 360,
        height: 800,
        format: phonedriver_core::device::ImageFormat::Png,
        bytes: phonedriver_video::image::encode_png(&grey, 1.0).unwrap(),
    };
    let fake = Arc::new(
        FakeDevice::new(vec![tree(&["Pay"])])
            .lacking(Capabilities::FRAMES)
            .with_screenshot(picture),
    );
    fake.install(&[("dev.x", "Shop")]);
    fake.set_installs(&["dev.x"]);
    let at = Arc::downgrade(&fake);
    fake.on_launch(move |_| {
        let calls = at.upgrade()?.calls();
        let last = calls.iter().rev().find_map(|c| match c {
            Call::Install(path) => Some(path.file_name()?.to_str()?.to_string()),
            _ => None,
        })?;
        let label = if last == "relabelled.apk" {
            "Pay now"
        } else {
            "Pay"
        };
        // A launch that draws what is already on the screen waits out the first-change wait.
        let started = format!("started {}", calls.len());
        Some(vec![tree(&[label, &started])])
    });
    let (home, socket) = served(fake.clone()).await;
    let path = |n: &str| home.path().join(n).to_str().unwrap().to_string();
    for build in ["old.apk", "same.apk", "relabelled.apk"] {
        std::fs::write(path(build), build).unwrap();
    }
    let launch = r#"{"method":"act","params":{"action":{"kind":"launch","app":"dev.x","restart":true}},"summary":"l"}"#;
    let shows = r#"{"method":"wait","params":{"condition":{"appears":{"role":null,"text":"Pay"}},"timeout_ms":300},"summary":"w"}"#;
    std::fs::write(path("pay.steps"), format!("{launch}\n{shows}\n")).unwrap();
    std::fs::write(path("warm.steps"), format!("{shows}\n")).unwrap();
    let (old, same, relabelled) = (path("old.apk"), path("same.apk"), path("relabelled.apk"));
    let (flow, warm, out) = (path("pay.steps"), path("warm.steps"), path("report"));

    let installs = || {
        fake.calls()
            .iter()
            .filter(|c| matches!(c, Call::Install(_)))
            .count()
    };
    for (args, says) in [
        (
            ["diff-builds", &warm, "--old", &old, "--new", &same],
            "does not start with `launch <app> --restart`",
        ),
        (
            ["diff-builds", &flow, "--old", &old, "--new", "/no/such.apk"],
            "no such file",
        ),
    ] {
        let (ok, said) = run(&home, &socket, &args).await;
        if ok || !said.contains(says) {
            wrong.push(format!("{args:?}: success {ok}: {said}"));
        }
    }
    if installs() != 0 {
        wrong.push("a refused run installed something".into());
    }

    let (ok, said) = run(
        &home,
        &socket,
        &[
            "diff-builds",
            &flow,
            "--old",
            &old,
            "--new",
            &same,
            "--runs",
            "2",
            "--out",
            &out,
        ],
    )
    .await;
    if !ok || !said.contains("no difference in 2 steps") {
        wrong.push(format!("identical builds: success {ok}: {said}"));
    }
    if !said.contains("the new build is left installed") {
        wrong.push(format!("which build is installed after the runs: {said}"));
    }
    let changes: String = fake
        .calls()
        .iter()
        .filter_map(|c| match c {
            Call::Install(_) => Some('i'),
            Call::AppOp(AppOp::Uninstall, _) => Some('u'),
            _ => None,
        })
        .collect();
    if changes != "uiuiuiui" {
        wrong.push(format!(
            "2 runs of each build, each on a fresh install: {changes}"
        ));
    }

    let (ok, said) = run(
        &home,
        &socket,
        &[
            "diff-builds",
            &flow,
            "--old",
            &old,
            "--new",
            &relabelled,
            "--runs",
            "2",
            "--out",
            &out,
        ],
    )
    .await;
    if ok || !said.contains("\"Pay\" now reads \"Pay now\"") || said.contains("error:") {
        wrong.push(format!("a changed label: success {ok}: {said}"));
    }
    let report = std::fs::read_to_string(format!("{out}/report.json")).unwrap_or_default();
    let page = std::fs::read_to_string(format!("{out}/report.html")).unwrap_or_default();
    if !report.contains("now reads") || !page.contains("data:image/png;base64,") {
        wrong.push(format!("the report: {report}"));
    }
    let summary = std::fs::read_to_string(format!("{out}/summary.md")).unwrap_or_default();
    let pair = std::fs::read(format!("{out}/step-1.png"))
        .ok()
        .and_then(|png| phonedriver_video::marks::rgb(&png).ok())
        .map(|(w, h, _)| (w, h));
    if !summary.starts_with("**diff-builds: ")
        || !summary.contains("](step-1.png)")
        || !summary.contains("\"Pay\" now reads \"Pay now\"")
        || pair != Some((736, 800))
    {
        wrong.push(format!(
            "the Markdown report and its pictures {pair:?}: {summary}"
        ));
    }

    let plain = r#"{"method":"assert","params":{"that":"no-text","text":"Pay now","timeout_ms":0},"summary":"a"}"#;
    std::fs::write(path("plain.steps"), format!("{launch}\n{plain}\n")).unwrap();
    let (asserted, out) = (path("plain.steps"), path("asserted"));
    let (ok, said) = run(
        &home,
        &socket,
        &[
            "diff-builds",
            &asserted,
            "--old",
            &old,
            "--new",
            &relabelled,
            "--out",
            &out,
        ],
    )
    .await;
    if ok
        || !said.contains("the flow stops on the new build only")
        || !std::path::Path::new(&out).join("report.json").exists()
    {
        wrong.push(format!(
            "a failed assertion stops one build's run and the report is written: success {ok}: {said}"
        ));
    }

    let phone = Arc::new(
        FakeDevice::new(vec![tree(&["Pay"])])
            .lacking(Capabilities::FRAMES)
            .with_id("android:R58M"),
    );
    let (home, socket) = served(phone.clone()).await;
    let (ok, said) = run(
        &home,
        &socket,
        &["diff-builds", &flow, "--old", &old, "--new", &same],
    )
    .await;
    if ok || !said.contains("is a phone or tablet") || !phone.calls().is_empty() {
        wrong.push(format!(
            "a phone: success {ok}: {said}: {:?}",
            phone.calls()
        ));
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

/// `replay --persona` runs the saved file once for each persona, in the order given, with that persona's values in
/// the blanks, and the device gets them as written. What it cannot fill is refused before anything is typed (D537).
#[tokio::test(flavor = "multi_thread")]
async fn a_persona_replay_types_each_personas_values_into_the_device() {
    let fake = Arc::new(FakeDevice::new(vec![field("")]).lacking(Capabilities::FRAMES));
    fake.on_text(|t| match t {
        TextInput::Paste(v) | TextInput::SetValue(v) | TextInput::Keystrokes(v) => {
            Some(vec![field(v)])
        }
        _ => None,
    });
    let (home, socket) = served(fake.clone()).await;
    let step = |text: &str| {
        let step = json!({"method": "act", "params": {"action": {"kind": "type", "text": text, "into": {"text": "Field", "role": "text_field"}}}, "summary": "typed into @e1"});
        format!("{step}\n")
    };
    std::fs::write(home.path().join("name.steps"), step("{{name}}")).unwrap();
    std::fs::write(home.path().join("promo.steps"), step("{{name}} {{promo}}")).unwrap();
    let typed = || -> Vec<String> {
        fake.calls()
            .into_iter()
            .filter_map(|c| match c {
                phonedriver_core::testing::Call::Text(
                    TextInput::Paste(v) | TextInput::SetValue(v) | TextInput::Keystrokes(v),
                ) if !v.is_empty() => Some(v),
                _ => None,
            })
            .collect()
    };
    let replay = async |args: &[&str]| {
        let mut c = Command::cargo_bin("phonedriver").unwrap();
        c.current_dir(home.path())
            .env("PHONEDRIVER_HOME", home.path())
            .env("PHONEDRIVER_SOCKET", &socket)
            .env_remove("PHONEDRIVER_SESSION")
            .env_remove("PHONEDRIVER_DEVICE")
            .arg("replay")
            .args(args);
        let out = tokio::task::spawn_blocking(move || c.output().unwrap())
            .await
            .unwrap();
        let said = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        (out.status.success(), said)
    };
    let name = |persona: &str| {
        phonedriver_core::personas::get(persona)
            .unwrap()
            .vars()
            .into_iter()
            .find(|(k, _)| k == "name")
            .unwrap()
            .1
    };

    let (ok, said) = replay(&["promo.steps", "--persona", "leap-day"]).await;
    assert!(!ok && said.contains("does not give {{promo}}"), "{said}");
    assert!(typed().is_empty(), "{:?}", typed());

    let (ok, said) = replay(&["name.steps", "--persona", "rtl-arabic,leap-day"]).await;
    assert!(ok, "{said}");
    assert!(said.contains("2 personas = 2 runs · 2 passed"), "{said}");
    assert!(
        said.find("ok rtl-arabic") < said.find("ok leap-day"),
        "{said}"
    );
    assert_eq!(typed(), [name("rtl-arabic"), name("leap-day")], "{said}");
    let left: Vec<_> = std::fs::read_dir(home.path())
        .unwrap()
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter(|n| n.starts_with("personas-") || n.starts_with("matrix-"))
        .collect();
    assert!(
        left.is_empty(),
        "a run that passed leaves no folder: {left:?}"
    );

    let (ok, said) = replay(&["promo.steps", "--persona", "leap-day", "--var", "promo=X"]).await;
    assert!(ok, "{said}");
    assert_eq!(typed()[2], format!("{} X", name("leap-day")), "{said}");
}

/// `snapshot --layout` and `matrix --layout` say what is drawn wrong, from the screen alone (D585, D586).
#[tokio::test(flavor = "multi_thread")]
async fn snapshot_layout_and_matrix_layout_report_two_buttons_that_cover_each_other() {
    let json = r#"{"windows":[{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}],"nodes":[
        {"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"},
        {"p":0,"w":1,"cls":"android.widget.Button","text":"Pay now","b":[16,100,186,156],"f":"vVe","a":["tap"]},
        {"p":0,"w":1,"cls":"android.widget.Button","text":"Cancel order","b":[110,130,280,186],"f":"vVe","a":["tap"]}]}"#;
    let tree = RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap();
    let fake = Arc::new(FakeDevice::new(vec![tree]).lacking(Capabilities::FRAMES));
    fake.with_env(&[("theme", Some("light"))]);
    let (home, socket) = served(fake).await;
    let line = "@e1 button \"Pay now\": overlaps @e2 button \"Cancel order\" by 76x26pt";
    let (ok, said) = run(&home, &socket, &["snapshot", "--layout"]).await;
    assert!(ok, "{said}");
    assert!(
        said.contains("layout: 1 finding") && said.contains(line),
        "{said}"
    );
    let steps = home.path().join("seen.steps");
    std::fs::write(
        &steps,
        r#"{"method":"wait","params":{"condition":{"appears":{"role":null,"text":"Pay now"}},"timeout_ms":300},"summary":"w"}
"#,
    )
    .unwrap();
    let out = home.path().join("out");
    let (ok, said) = run(
        &home,
        &socket,
        &[
            "matrix",
            steps.to_str().unwrap(),
            "--theme",
            "light,dark",
            "--layout",
            "--out",
            out.to_str().unwrap(),
        ],
    )
    .await;
    assert!(ok, "{said}");
    assert!(said.contains("1 layout finding"), "{said}");
    assert!(
        said.contains("overlap at step 1: button \"Pay now\": overlaps")
            && said.contains("2 of the runs: dark; light"),
        "{said}"
    );
    assert!(
        said.contains("layout not checked at step 1: cut text, contrast and frozen frames (")
            && said.contains("FakeDevice has no pixels"),
        "a check that could read no picture says so: {said}"
    );
}

/// A permission dialog can open between the tree and the picture, and its scrim dims what the tree still lists
/// (the testbed's `map` screen: six tab buttons read as 2.6:1).
#[tokio::test(flavor = "multi_thread")]
async fn snapshot_layout_reports_nothing_when_a_window_opens_while_it_is_read() {
    let screen = r#"{"windows":[{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}],"nodes":[
        {"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"},
        {"p":0,"w":1,"cls":"android.widget.Button","text":"Pay now","b":[16,100,186,156],"f":"vVe","a":["tap"]},
        {"p":0,"w":1,"cls":"android.widget.Button","text":"Cancel order","b":[110,130,280,186],"f":"vVe","a":["tap"]}]}"#;
    let dialog = r#"{"windows":[{"id":2,"type":"application","package":"com.example","bounds":[20,200,340,600]}],"nodes":[
        {"p":-1,"w":2,"cls":"android.widget.FrameLayout","b":[20,200,340,600],"f":"vVe"},
        {"p":0,"w":2,"cls":"android.widget.Button","text":"Allow","b":[40,500,320,560],"f":"vVe","a":["tap"]}]}"#;
    let read = |json| RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap();
    let fake =
        Arc::new(FakeDevice::new(vec![read(screen), read(dialog)]).lacking(Capabilities::FRAMES));
    let (home, socket) = served(fake).await;
    let (ok, said) = run(&home, &socket, &["snapshot", "--layout", "--no-settle"]).await;
    assert!(ok, "{said}");
    assert!(
        said.contains("Pay now")
            && said.contains("layout: a window opened or closed while the screen was checked")
            && !said.contains(": overlaps "),
        "{said}"
    );
}

/// A step whose window changes while its layout is checked is looked at once more, and the report says when that look
/// could not check it either (D586).
#[tokio::test(flavor = "multi_thread")]
async fn a_matrix_step_whose_window_changed_is_looked_at_again_and_never_passes_in_silence() {
    // Without `covered` the screen has nothing drawn wrong, and a check across two windows must still say so.
    let screen = |window: u32, covered: bool| {
        let second = if covered {
            format!(
                r#",{{"p":0,"w":{window},"cls":"android.widget.Button","text":"Cancel order","b":[110,130,280,186],"f":"vVe","a":["tap"]}}"#
            )
        } else {
            String::new()
        };
        let json = format!(
            r#"{{"windows":[{{"id":{window},"type":"application","package":"com.example","bounds":[0,0,360,800]}}],"nodes":[
            {{"p":-1,"w":{window},"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},
            {{"p":0,"w":{window},"cls":"android.widget.Button","text":"Pay now","b":[16,100,186,156],"f":"vVe","a":["tap"]}}{second}]}}"#
        );
        RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
    };
    let mut white = Vec::new();
    let mut encoder = png::Encoder::new(&mut white, 36, 80);
    encoder.set_color(png::ColorType::Rgb);
    encoder
        .write_header()
        .unwrap()
        .write_image_data(&[255; 36 * 80 * 3])
        .unwrap();
    let image = Image {
        bytes: white,
        format: ImageFormat::Png,
        width: 36,
        height: 80,
    };
    let matrix = async |fake: Arc<FakeDevice>| {
        fake.with_env(&[("theme", Some("light"))]);
        let (home, socket) = served(fake).await;
        let steps = home.path().join("seen.steps");
        std::fs::write(
            &steps,
            r#"{"method":"wait","params":{"condition":{"appears":{"role":null,"text":"Pay now"}},"timeout_ms":300},"summary":"w"}
"#,
        )
        .unwrap();
        let out = home.path().join("out");
        let (ok, said) = run(
            &home,
            &socket,
            &[
                "matrix",
                steps.to_str().unwrap(),
                "--theme",
                "light",
                "--layout",
                "--out",
                out.to_str().unwrap(),
            ],
        )
        .await;
        assert!(ok, "{said}");
        said
    };
    let restless = (0..400).map(|n| screen(1 + n % 2, false)).collect();
    let said = matrix(Arc::new(
        FakeDevice::new(restless)
            .lacking(Capabilities::FRAMES)
            .with_screenshot(image.clone()),
    ))
    .await;
    assert!(
        said.contains("layout not checked at step 1: a window opened or closed during the check")
            && said.contains("0 layout findings, 1 step not checked"),
        "{said}"
    );
    let once = Arc::new(
        FakeDevice::new(vec![screen(1, true)])
            .lacking(Capabilities::FRAMES)
            .with_screenshot(image),
    );
    once.after_screenshot(vec![screen(2, true)]);
    let said = matrix(once).await;
    assert!(
        said.contains("1 layout finding") && !said.contains("a window opened or closed"),
        "{said}"
    );
}

/// A steps file may open with `#` lines (D590).
#[tokio::test(flavor = "multi_thread")]
async fn a_steps_file_may_open_with_comment_lines() {
    let fake = Arc::new(FakeDevice::new(vec![tree(&["One"])]).lacking(Capabilities::FRAMES));
    let (home, socket) = served(fake).await;
    let steps = home.path().join("headed.steps");
    std::fs::write(
        &steps,
        "# A title\n# platform: any\n{\"method\":\"wait\",\"params\":{\"condition\":{\"appears\":{\"role\":null,\"text\":\"One\"}},\"timeout_ms\":300},\"summary\":\"w\"}\n",
    )
    .unwrap();
    let (ok, said) = run(&home, &socket, &["replay", steps.to_str().unwrap()]).await;
    assert!(ok, "{said}");
}

/// Rows 40 to 52 of a list, 50 points each from y 100, Android-shaped: `id` gives a row its resource id, and `last`
/// labels one more row at the bottom (y 750).
fn list_rows(id: impl Fn(u32) -> Option<String>, last: Option<&str>) -> RawTree {
    let mut nodes = vec![
        r#"{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}"#
            .to_string(),
    ];
    let row = |label: &str, top: u32, id: Option<String>| {
        let id = id.map_or(String::new(), |id| format!(r#""id":"{id}","#));
        format!(
            r#"{{"p":0,"w":1,"cls":"android.widget.TextView",{id}"text":"{label}","b":[0,{top},360,{}],"f":"vVe","a":["tap"]}}"#,
            top + 50
        )
    };
    for n in 40..=52 {
        nodes.push(row(&format!("Row {n}"), 100 + (n - 40) * 50, id(n)));
    }
    if let Some(label) = last {
        nodes.push(row(label, 750, None));
    }
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}}],"nodes":[{}]}}"#,
        nodes.join(",")
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

fn own_ids(n: u32) -> Option<String> {
    Some(format!("com.example:id/row_{n}"))
}

/// The row the last tap landed on, from its point.
fn tapped_row(fake: &FakeDevice) -> Option<u32> {
    fake.calls().iter().rev().find_map(|c| match c {
        phonedriver_core::testing::Call::Gesture(g) => {
            let y = g.fingers[0][0].at.y;
            (y >= 100.0).then(|| 40 + ((y - 100.0) / 50.0) as u32)
        }
        _ => None,
    })
}

/// A run saved with `tap "Row 40"` on a list whose rows have ids of their own, with the row made an input.
fn row_run(home: &tempfile::TempDir, id: Option<&str>) -> PathBuf {
    let target = match id {
        Some(id) => format!(r#"{{"id":"{id}","text":"Row {{{{row:40}}}}"}}"#),
        None => r#"{"text":"Row {{row:40}}","role":null}"#.to_string(),
    };
    let file = home.path().join("open_row.steps");
    std::fs::write(
        &file,
        format!(
            r#"{{"method":"act","params":{{"action":{{"kind":"tap","target":{target},"count":null,"long":null}}}},"summary":"tapped @e1 \"Row 40\"","changed":false,"on":{{"app":"com.example","over":false}}}}
"#
        ),
    )
    .unwrap();
    file
}

async fn replay_row(fake: &Arc<FakeDevice>, id: Option<&str>, row: &str) -> (bool, String) {
    let (home, socket) = served(fake.clone()).await;
    let file = row_run(&home, id);
    let var = format!("row={row}");
    run(
        &home,
        &socket,
        &["replay", file.to_str().unwrap(), "--var", &var],
    )
    .await
}

/// Decision D324: a saved tap keeps the element's id (D244) and was found by it first, so a run whose row is an
/// input tapped the saved row whenever it was on screen, and answered ok. A target whose text held an input is
/// found by the filled-in text only.
#[tokio::test(flavor = "multi_thread")]
async fn a_saved_tap_whose_text_holds_an_input_is_found_by_the_filled_in_text_and_not_the_saved_id()
{
    let fake =
        Arc::new(FakeDevice::new(vec![list_rows(own_ids, None); 40]).lacking(Capabilities::FRAMES));
    let (replayed, shown) = replay_row(&fake, Some("com.example:id/row_40"), "52").await;
    assert!(replayed, "{shown}");
    assert_eq!(tapped_row(&fake), Some(52), "{shown}");

    let fake =
        Arc::new(FakeDevice::new(vec![list_rows(own_ids, None); 40]).lacking(Capabilities::FRAMES));
    let (replayed, shown) = replay_row(&fake, Some("com.example:id/row_40"), "40").await;
    assert!(replayed, "the input equal to the saved value: {shown}");
    assert_eq!(tapped_row(&fake), Some(40), "{shown}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_filled_in_text_on_screen_twice_is_ambiguous_and_one_on_no_screen_names_the_text() {
    let fake = Arc::new(
        FakeDevice::new(vec![list_rows(own_ids, Some("Row 52")); 40]).lacking(Capabilities::FRAMES),
    );
    let (replayed, shown) = replay_row(&fake, Some("com.example:id/row_40"), "52").await;
    assert!(!replayed, "{shown}");
    assert!(
        shown.contains("2 elements match \"Row 52\""),
        "the ordinary answer for two: {shown}"
    );
    assert_eq!(tapped_row(&fake), None, "{shown}");

    let fake =
        Arc::new(FakeDevice::new(vec![list_rows(own_ids, None); 40]).lacking(Capabilities::FRAMES));
    let (replayed, shown) = replay_row(&fake, Some("com.example:id/row_40"), "77").await;
    assert!(!replayed, "{shown}");
    assert!(shown.contains("Row 77"), "{shown}");
    assert!(
        !shown.contains("row_40"),
        "the text it looked for, not the id: {shown}"
    );
    assert_eq!(tapped_row(&fake), None, "{shown}");
}

/// On Android a list's rows usually share one resource id (`row_title`), which D244 never keeps, so such a run is
/// saved by its text alone and was never open to the wrong row; rows with ids of their own are, as on iOS.
#[tokio::test(flavor = "multi_thread")]
async fn rows_that_share_an_id_are_saved_by_their_text_and_rows_with_their_own_are_found_by_the_input()
 {
    let shared = |_| Some("com.example:id/row_title".to_string());
    let fake =
        Arc::new(FakeDevice::new(vec![list_rows(shared, None); 40]).lacking(Capabilities::FRAMES));
    let (home, socket) = served(fake.clone()).await;
    let (read, shown) = run(&home, &socket, &["snapshot"]).await;
    assert!(read, "{shown}");
    let (tapped, shown) = run(&home, &socket, &["tap", "Row 40"]).await;
    assert!(tapped, "{shown}");
    let file = home.path().join("shared.steps");
    let (saved, shown) = run(&home, &socket, &["save", file.to_str().unwrap()]).await;
    assert!(saved, "{shown}");
    let kept = std::fs::read_to_string(&file).unwrap();
    let target = kept
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .find_map(|s| s["params"]["action"].get("target").cloned())
        .unwrap();
    assert!(
        target.get("id").is_none(),
        "a shared id is not kept: {kept}"
    );
    let (replayed, shown) = replay_row(&fake, None, "52").await;
    assert!(replayed, "{shown}");
    assert_eq!(tapped_row(&fake), Some(52), "{shown}");

    let fake =
        Arc::new(FakeDevice::new(vec![list_rows(own_ids, None); 40]).lacking(Capabilities::FRAMES));
    let (home, socket) = served(fake.clone()).await;
    let (read, shown) = run(&home, &socket, &["snapshot"]).await;
    assert!(read, "{shown}");
    let (tapped, shown) = run(&home, &socket, &["tap", "Row 40"]).await;
    assert!(tapped, "{shown}");
    let (saved, shown) = run(&home, &socket, &["save", file.to_str().unwrap()]).await;
    assert!(saved, "{shown}");
    let kept = std::fs::read_to_string(&file).unwrap();
    assert!(
        kept.contains("com.example:id/row_40"),
        "an id of its own is kept: {kept}"
    );
    let (replayed, shown) = replay_row(&fake, Some("com.example:id/row_40"), "52").await;
    assert!(replayed, "{shown}");
    assert_eq!(tapped_row(&fake), Some(52), "{shown}");
}

/// The text a `type` puts in is the input; the field it goes into keeps its id, so the field is found by it after
/// its label changes.
#[tokio::test(flavor = "multi_thread")]
async fn a_typed_input_leaves_the_fields_id_in_place() {
    let field = || {
        let json = r#"{"windows":[{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}],"nodes":[
        {"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"},
        {"p":0,"w":1,"cls":"android.widget.EditText","id":"com.example:id/note","hint":"Notiz","text":"Grace","b":[0,100,360,160],"f":"vVeEF","a":["tap","set_text"]}]}"#;
        RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap()
    };
    let fake = Arc::new(FakeDevice::new(vec![field(); 40]).lacking(Capabilities::FRAMES));
    let (home, socket) = served(fake.clone()).await;
    let file = home.path().join("note.steps");
    std::fs::write(
        &file,
        r#"{"method":"act","params":{"action":{"kind":"type","into":{"id":"com.example:id/note","text":"Note"},"text":"{{msg:hello}}","append":false,"submit":false,"secret":false,"mode":null}},"summary":"typed into @e1","changed":true,"on":{"app":"com.example","over":false}}
"#,
    )
    .unwrap();
    let (replayed, shown) = run(
        &home,
        &socket,
        &["replay", file.to_str().unwrap(), "--var", "msg=Grace"],
    )
    .await;
    assert!(replayed, "the field found by its id: {shown}");
    assert!(shown.contains("typed into @e"), "{shown}");
}

/// Decision D324: a saved `scroll until "Row {{row}}"` moved the list when it was saved, so it is marked as having
/// changed the screen. Called for a row already on screen, the scroll answers "already on screen" without a gesture,
/// and that met what the step asks; it is not a step that changed nothing.
#[tokio::test(flavor = "multi_thread")]
async fn a_scroll_until_an_input_already_on_screen_has_done_what_it_was_saved_for() {
    let fake = Arc::new(
        FakeDevice::new(vec![list_rows(|_| None, None); 40]).lacking(Capabilities::FRAMES),
    );
    let (home, socket) = served(fake.clone()).await;
    let file = home.path().join("open_row.steps");
    std::fs::write(
        &file,
        concat!(
            r#"{"method":"act","params":{"action":{"kind":"tap","target":{"text":"Row 41","role":null},"count":null,"long":null}},"summary":"tapped @e1 \"Row 41\"","changed":false,"on":{"app":"com.example","over":false}}"#,
            "\n",
            r#"{"changed":true,"method":"act","on":{"app":"com.example","over":false},"params":{"action":{"direction":"down","in":null,"kind":"scroll","max":null,"until":{"role":null,"text":"Row {{row:60}}"}}},"summary":"scrolled down 4 times to @e83 \"Row 60\""}"#,
            "\n",
            r#"{"method":"act","params":{"action":{"kind":"tap","target":{"text":"Row {{row:60}}","role":null},"count":null,"long":null}},"summary":"tapped @e1 \"Row 60\"","changed":false,"on":{"app":"com.example","over":false}}"#,
            "\n",
        ),
    )
    .unwrap();
    let (replayed, shown) = run(
        &home,
        &socket,
        &["replay", file.to_str().unwrap(), "--var", "row=45"],
    )
    .await;
    assert!(replayed, "{shown}");
    assert!(shown.contains("2. already on screen, no scroll"), "{shown}");
    assert_eq!(tapped_row(&fake), Some(45), "{shown}");
}

/// Decision D325: a list's scroll bar fading after a tap on a row was drawn but changed no element, and `save`
/// marked the tap as having changed the screen, so a replay whose tap drew nothing failed with `changed nothing
/// this time` though the row opened (row 24 of the release audit). A step is marked only when its reply listed a
/// change.
#[tokio::test(start_paused = true)]
async fn a_tap_that_only_drew_is_not_saved_as_having_changed_the_screen() {
    let drawn = || phonedriver_core::device::FrameRef {
        seq: 1,
        shown_by: None,
        device_us: None,
        changed_area_pt2: 10_000.0,
        changed_box: Some(phonedriver_core::geometry::Rect {
            x: 0.0,
            y: 100.0,
            w: 360.0,
            h: 300.0,
        }),
    };
    let fake = Arc::new(FakeDevice::new(vec![tree(&["One", "Two"])]));
    let home = tempfile::tempdir().unwrap();
    let d = Daemon::new(
        Arc::new(One(fake.clone())),
        Config {
            home: home.path().to_path_buf(),
        },
    );
    ok(&d, "snapshot", json!({})).await;
    let shown = fake.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        shown.push_frame(drawn());
    });
    let r = ok(&d, "act", tap_ref("e1")).await;
    assert_eq!(r["changed"], true, "the tap drew: {r}");
    assert_eq!(r["observation"]["text"], "", "and listed no change: {r}");
    fake.set_trees(vec![tree(&["One", "Two", "Three"])]);
    let r = ok(&d, "act", tap_ref("e2")).await;
    assert!(
        r["observation"]["text"].as_str().unwrap().contains("Three"),
        "{r}"
    );

    let saved = ok(&d, "journal", json!({})).await;
    let steps = saved["steps"].as_array().unwrap();
    assert_eq!(steps[0]["changed"], false, "{saved}");
    assert_eq!(
        steps[1]["changed"], true,
        "a listed change is still marked: {saved}"
    );
}

/// The replay's own hint after a failed step is to do it by hand, which could tap twice.
#[tokio::test(flavor = "multi_thread")]
async fn a_tap_the_connection_dropped_under_says_which_step_to_go_on_from() {
    let fake = Arc::new(
        FakeDevice::new(vec![tree(&["One"])])
            .lacking(Capabilities::FRAMES)
            .with_id("android:emulator-5554"),
    );
    fake.fail_gestures(vec![Error::DeviceGone {
        id: "android:emulator-5554".into(),
    }]);
    let (home, socket) = served(fake.clone()).await;
    let steps = home.path().join("taps.steps");
    let tap = r#"{"method":"act","params":{"action":{"kind":"tap","target":{"text":"One"}}}}"#;
    std::fs::write(&steps, format!("{tap}\n{tap}\n")).unwrap();
    let file = steps.to_str().unwrap();
    let (ok, said) = run(&home, &socket, &["replay", file]).await;
    assert!(
        !ok && said.contains("step 1 of 2")
            && said.contains("may or may not have landed")
            && said.contains(&format!(
                "replay {file} --from 1`; if it did, `phonedriver replay {file} --from 2`"
            )),
        "{said}"
    );
}

const BOOM: &str = "java.lang.IllegalStateException: boom at com.example.Main.onClick(Main.kt:12)";

const ONE_THAT_CHANGED: &str = concat!(
    r#"{"method":"act","params":{"action":{"kind":"tap","target":{"text":"One"}}},"summary":"tapped \"One\"","changed":true}"#,
    "\n"
);

/// A device told of a crash at its first touch, whose screen stays as it was until the touch numbered `moves`.
async fn crashing_at_the_first_touch(
    id: &str,
    moves: Option<usize>,
) -> (tempfile::TempDir, PathBuf, String) {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let fake = Arc::new(
        FakeDevice::new(vec![tree(&["One", "Two"])])
            .with_id(id)
            .lacking(Capabilities::FRAMES)
            .telling_faults(),
    );
    let weak = Arc::downgrade(&fake);
    let touches = AtomicUsize::new(0);
    fake.on_gesture(move |_| {
        let touch = touches.fetch_add(1, Ordering::SeqCst) + 1;
        if touch == 1
            && let Some(fake) = weak.upgrade()
        {
            fake.fault("com.example", phonedriver_core::fault::Kind::Crashed, BOOM);
        }
        (Some(touch) == moves).then(|| vec![tree(&["One", "Two", "Three"])])
    });
    let (home, socket) = served(fake).await;
    let steps = home.path().join("one.steps");
    std::fs::write(&steps, ONE_THAT_CHANGED).unwrap();
    let steps = steps.to_str().unwrap().to_string();
    run(&home, &socket, &["snapshot"]).await;
    (home, socket, steps)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_replayed_step_failed_for_changing_nothing_still_says_its_crash() {
    let (home, socket, steps) = crashing_at_the_first_touch("emu:1", None).await;
    let (replayed, said) = run(&home, &socket, &["replay", &steps]).await;
    assert!(!replayed, "{said}");
    assert!(said.contains("it changed nothing this time"), "{said}");
    assert!(
        said.contains(&format!(
            "crashed: com.example stopped during this action: {BOOM}"
        )),
        "{said}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tap_sent_again_still_says_the_crash_of_the_first_touch() {
    let (home, socket, steps) = crashing_at_the_first_touch("sim:0EF08F28", Some(2)).await;
    let (replayed, said) = run(&home, &socket, &["replay", &steps]).await;
    assert!(replayed, "{said}");
    assert!(said.contains("tapped again"), "{said}");
    assert!(said.contains(&format!("crashed: {BOOM}")), "{said}");

    let (home, socket, steps) = crashing_at_the_first_touch("sim:0EF08F28", None).await;
    let (replayed, said) = run(&home, &socket, &["replay", &steps]).await;
    assert!(!replayed, "{said}");
    assert!(said.contains("it changed nothing this time"), "{said}");
    assert!(said.contains(BOOM), "{said}");
}

const TWO_PRESSES: &str = concat!(
    r#"{"method":"act","params":{"action":{"kind":"tap","target":{"text":"One"}}},"summary":"tapped \"One\""}"#,
    "\n",
    r#"{"method":"act","params":{"action":{"kind":"tap","target":{"text":"One"}}},"summary":"tapped \"One\""}"#,
    "\n"
);

fn shaken(id: &str) -> Arc<FakeDevice> {
    let fake = Arc::new(
        FakeDevice::new(vec![tree(&["One"])])
            .lacking(Capabilities::FRAMES)
            .with_id(id),
    );
    fake.install(&[("com.example", "Example")]);
    fake.set_foreground(Some(AppId("com.example".into())));
    fake
}

/// Replays two taps with `--chaos seed:100`, so the one gap before step 2 is interrupted, and gives what the device
/// was sent between the two taps.
async fn shake(fake: Arc<FakeDevice>, seed: u32) -> (bool, String, Vec<Call>) {
    let (home, socket) = served(fake.clone()).await;
    let steps = home.path().join("two.steps");
    std::fs::write(&steps, TWO_PRESSES).unwrap();
    let spec = format!("{seed}:100");
    let (ok, said) = run(
        &home,
        &socket,
        &["replay", steps.to_str().unwrap(), "--chaos", &spec],
    )
    .await;
    let calls = fake.calls();
    let taps: Vec<usize> = calls
        .iter()
        .enumerate()
        .filter(|(_, c)| matches!(c, Call::Gesture(_)))
        .map(|(i, _)| i)
        .collect();
    assert_eq!(taps.len(), 2, "{said}\n{calls:?}");
    let between = calls[taps[0] + 1..taps[1]]
        .iter()
        .filter(|c| {
            matches!(
                c,
                Call::Shell(_)
                    | Call::Button(_)
                    | Call::AppOp(..)
                    | Call::Launch(_)
                    | Call::Push(..)
            )
        })
        .cloned()
        .collect();
    (ok, said, between)
}

fn shells(calls: &[Call]) -> Vec<&str> {
    calls
        .iter()
        .filter_map(|c| match c {
            Call::Shell(r) => Some(r.command.as_str()),
            _ => None,
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn chaos_kill_on_an_emulator_ends_the_process_in_the_background_and_brings_the_app_back() {
    let (ok, said, between) = shake(shaken("android:emulator-5554"), 1).await;
    assert!(ok, "{said}");
    assert!(
        said.contains("chaos seed 1 (100%): kill before step 2"),
        "{said}"
    );
    let sent = shells(&between);
    assert_eq!(sent.len(), 1, "{between:?}");
    let at = |part: &str| {
        sent[0]
            .find(part)
            .unwrap_or_else(|| panic!("no {part}: {}", sent[0]))
    };
    assert!(at("KEYCODE_HOME") < at("am kill $P"), "{}", sent[0]);
    assert!(at("am kill $P") < at("am start -W "), "{}", sent[0]);
    assert!(
        !sent[0].contains("force-stop"),
        "a force stop drops the saved state: {}",
        sent[0]
    );
    let (_, again, _) = shake(shaken("android:emulator-5554"), 1).await;
    assert!(
        again.contains("chaos seed 1 (100%): kill before step 2"),
        "{again}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn chaos_says_when_the_emulator_could_not_do_an_interruption_and_goes_on() {
    let fake = shaken("android:emulator-5554");
    fake.answer_shell(ShellReply {
        exit: 0,
        stdout: "chaos-skip: com.example would not die in the background\n".into(),
        stderr: String::new(),
        timed_out: false,
    });
    let (ok, said, _) = shake(fake, 1).await;
    assert!(ok, "{said}");
    assert!(
        said.contains("kill skipped before step 2 (com.example would not die in the background)"),
        "{said}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn chaos_on_a_simulator_kills_backgrounds_rotates_and_notifies_through_the_simulator() {
    let app = AppId("com.example".into());
    let (ok, said, between) = shake(shaken("sim:CHAOS"), 1).await;
    assert!(ok, "{said}");
    assert!(
        said.contains("chaos seed 1 (100%): kill before step 2"),
        "{said}"
    );
    assert_eq!(
        between,
        vec![
            Call::Button(Button::Home),
            Call::AppOp(AppOp::Stop, app.clone()),
            Call::Launch(app.clone()),
        ],
        "{said}"
    );
    let (ok, said, between) = shake(shaken("sim:CHAOS"), 12).await;
    assert!(ok && said.contains("background before step 2"), "{said}");
    assert_eq!(
        between,
        vec![Call::Button(Button::Home), Call::Launch(app.clone())]
    );
    let (ok, said, between) = shake(shaken("sim:CHAOS"), 20).await;
    assert!(ok && said.contains("rotate before step 2"), "{said}");
    assert_eq!(
        between,
        vec![
            Call::Button(Button::Landscape),
            Call::Button(Button::Portrait)
        ]
    );
    let (ok, said, between) = shake(shaken("sim:CHAOS"), 7).await;
    assert!(ok && said.contains("notification before step 2"), "{said}");
    assert!(
        matches!(between.as_slice(), [Call::Push(to, payload)] if *to == app && payload.contains("\"alert\"")),
        "{between:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn chaos_on_a_simulator_skips_what_the_simulator_cannot_do_and_the_replay_still_passes() {
    for (seed, kind) in [(14, "network"), (4, "memory")] {
        let (ok, said, between) = shake(shaken("sim:CHAOS"), seed).await;
        assert!(ok, "{kind}: {said}");
        assert!(
            said.contains(&format!("{kind} skipped before step 2 (")),
            "{kind}: {said}"
        );
        assert!(between.is_empty(), "{kind}: {between:?}");
    }
    let mut springboard = tree(&["One"]);
    springboard.windows[0].package = Some("com.apple.springboard".into());
    let home = Arc::new(
        FakeDevice::new(vec![springboard])
            .lacking(Capabilities::FRAMES)
            .with_id("sim:CHAOS"),
    );
    let (ok, said, between) = shake(home, 1).await;
    assert!(
        ok && said.contains("kill skipped before step 2 ("),
        "{said}"
    );
    assert!(between.is_empty(), "{between:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn chaos_is_refused_on_a_phone() {
    let fake = shaken("android:R5CT0000");
    let (home, socket) = served(fake.clone()).await;
    let steps = home.path().join("two.steps");
    std::fs::write(&steps, TWO_PRESSES).unwrap();
    let (ok, said) = run(
        &home,
        &socket,
        &["replay", steps.to_str().unwrap(), "--chaos", "1"],
    )
    .await;
    assert!(
        !ok && said.contains("--chaos shakes an Android emulator or an iOS Simulator"),
        "{said}"
    );
    assert!(fake.calls().is_empty(), "{:?}", fake.calls());
}

/// An empty `bug` says what is true: this device has no recorded activity yet (decision D1180).
#[tokio::test(flavor = "multi_thread")]
async fn bug_on_a_device_with_no_recorded_calls_says_there_is_nothing_yet() {
    let fake = Arc::new(FakeDevice::new(vec![field("")]).lacking(Capabilities::FRAMES));
    let (home, socket) = served(fake).await;
    let away = tempfile::tempdir().unwrap();
    let (ok, shown) = run_in(away.path(), &home, &socket, &["bug"]).await;
    assert!(!ok, "{shown}");
    assert!(shown.contains("has no recorded activity yet"), "{shown}");
    assert!(!shown.contains("session that met the bug"), "{shown}");
}

/// `bug --video` writes the kept video beside the report as an MP4, or as the raw H.264 stream (decision D1180).
#[tokio::test(flavor = "multi_thread")]
async fn bug_writes_the_kept_video_as_a_file_of_its_own_when_asked() {
    use phonedriver_video::h264::{self, WirePacket};
    const STREAM: &[u8] = include_bytes!("../../video/tests/fixtures/settings_scroll.h264");
    let fake = Arc::new(
        FakeDevice::new(vec![field("")])
            .lacking(Capabilities::FRAMES)
            .streaming(),
    );
    let (home, socket) = served(fake.clone()).await;
    let (ok, shown) = run(&home, &socket, &["snapshot"]).await;
    assert!(ok, "{shown}");
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    let mut read = STREAM;
    let header = h264::read_header(&mut read).await.unwrap();
    let mut sent = 0;
    while let Ok(WirePacket::Access(unit)) = h264::read_packet(&mut read).await {
        fake.send_video(VideoUnit {
            pts_us: unit.pts_us,
            config: unit.config,
            keyframe: unit.keyframe,
            data: unit.data,
        });
        sent += 1;
        if sent == 20 {
            break;
        }
    }
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    let away = tempfile::tempdir().unwrap();
    let (ok, shown) = run_in(away.path(), &home, &socket, &["bug", "--video", "seen.mp4"]).await;
    assert!(ok, "{shown}");
    assert!(shown.contains("seen.mp4"), "{shown}");
    let read = phonedriver_video::record::probe(&away.path().join("seen.mp4")).unwrap();
    assert_eq!((read.width, read.height), (header.width, header.height));
    assert!(read.frames > 1, "{read:?}");
    let (ok, shown) = run_in(
        away.path(),
        &home,
        &socket,
        &["bug", "--video", "seen.h264"],
    )
    .await;
    assert!(ok, "{shown}");
    let raw = std::fs::read(away.path().join("seen.h264")).unwrap();
    assert!(raw.starts_with(&[0, 0, 0, 1]), "Annex B");
}

/// `bug --video` on a device that kept no video still writes the report, but says why there is no video and exits 1:
/// the person asked for the file (decision D1180).
#[tokio::test(flavor = "multi_thread")]
async fn bug_video_with_no_video_kept_writes_the_report_and_fails() {
    let fake = Arc::new(FakeDevice::new(vec![field("")]).lacking(Capabilities::FRAMES));
    let (home, socket) = served(fake).await;
    let (ok, shown) = run(&home, &socket, &["snapshot"]).await;
    assert!(ok, "{shown}");
    let away = tempfile::tempdir().unwrap();
    let (ok, shown) = run_in(
        away.path(),
        &home,
        &socket,
        &["--json", "bug", "--video", "none.mp4"],
    )
    .await;
    assert!(!ok, "{shown}");
    let said: Value = serde_json::from_str(shown.trim()).unwrap();
    assert!(
        said["video_error"]
            .as_str()
            .is_some_and(|w| w.contains("none.mp4") && w.contains("no video was kept")),
        "{said}"
    );
    assert_eq!(said["video_path"], Value::Null, "{said}");
    assert!(
        away.path().join(said["path"].as_str().unwrap()).is_file(),
        "{said}"
    );
    assert!(!away.path().join("none.mp4").exists());
    let (ok, shown) = run_in(away.path(), &home, &socket, &["bug", "--video", "none.mp4"]).await;
    assert!(!ok && shown.contains("no none.mp4 was written"), "{shown}");
}
