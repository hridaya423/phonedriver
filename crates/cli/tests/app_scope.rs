use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use phonedriver::daemon::rpc::RpcError;
use phonedriver::daemon::trace::TraceOptions;
use phonedriver::daemon::{Config, Daemon, DeviceSource, Listed};
use phonedriver_core::device::{
    Capabilities, Device, DeviceCore, Image, ImageFormat, LogReply, ShellReply,
};
use phonedriver_core::error::Error;
use phonedriver_core::geometry::Scale;
use phonedriver_core::raw::RawTree;
use phonedriver_core::scope::AppScope;
use phonedriver_core::testing::{Call, FakeDevice};
use serde_json::{Value, json};

const SECRET: &str = "hunter2-from-the-chat-app";

struct One {
    id: &'static str,
    fake: Arc<FakeDevice>,
}

#[async_trait]
impl DeviceSource for One {
    async fn list(&self) -> Result<Vec<Listed>, Error> {
        Ok(vec![Listed {
            id: self.id.into(),
            model: "Fake".into(),
            os: None,
            tier: "fake".into(),
            capabilities: self.fake.info().capabilities,
        }])
    }
    async fn connect(&self, _id: &str) -> Result<Arc<dyn Device>, Error> {
        Ok(self.fake.clone())
    }
}

struct Win {
    id: i32,
    kind: &'static str,
    package: &'static str,
    bounds: [i32; 4],
    labels: Vec<&'static str>,
}

fn app(id: i32, package: &'static str, labels: &[&'static str]) -> Win {
    Win {
        id,
        kind: "application",
        package,
        bounds: [0, 0, 360, 800],
        labels: labels.to_vec(),
    }
}

fn screen(wins: Vec<Win>) -> RawTree {
    let mut windows = Vec::new();
    let mut nodes = Vec::new();
    for w in wins {
        windows.push(format!(
            r#"{{"id":{},"type":"{}","package":"{}","layer":0,"bounds":[{},{},{},{}]}}"#,
            w.id, w.kind, w.package, w.bounds[0], w.bounds[1], w.bounds[2], w.bounds[3]
        ));
        let root = nodes.len();
        nodes.push(format!(
            r#"{{"p":-1,"w":{},"cls":"android.widget.FrameLayout","b":[{},{},{},{}],"f":"vVe"}}"#,
            w.id, w.bounds[0], w.bounds[1], w.bounds[2], w.bounds[3]
        ));
        for (i, l) in w.labels.iter().enumerate() {
            let top = w.bounds[1] + 10 + 70 * i as i32;
            nodes.push(format!(
                r#"{{"p":{root},"w":{},"cls":"android.widget.Button","text":"{l}","b":[{},{top},{},{}],"f":"vVe","a":["tap"]}}"#,
                w.id,
                w.bounds[0],
                w.bounds[2],
                top + 60
            ));
        }
    }
    let json = format!(
        r#"{{"windows":[{}],"nodes":[{}]}}"#,
        windows.join(","),
        nodes.join(",")
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

fn mine(labels: &[&'static str]) -> RawTree {
    screen(vec![app(1, "com.mine", labels)])
}

fn chat() -> RawTree {
    screen(vec![app(1, "com.chat", &[SECRET, "Reply"])])
}

fn heads_up() -> Win {
    Win {
        id: 3,
        kind: "system",
        package: "com.android.systemui",
        bounds: [10, 40, 350, 140],
        labels: vec![SECRET],
    }
}

fn png() -> Image {
    Image {
        width: 1,
        height: 1,
        format: ImageFormat::Png,
        bytes: vec![0x89, 0x50, 0x4e, 0x47],
    }
}

fn setup_as(
    id: &'static str,
    trees: Vec<RawTree>,
    scope: Option<&str>,
) -> (Arc<Daemon>, Arc<FakeDevice>, tempfile::TempDir) {
    let fake = Arc::new(
        FakeDevice::new(trees)
            .lacking(Capabilities::FRAMES)
            .with_screenshot(png())
            .with_id(id),
    );
    fake.install(&[
        ("com.mine", "Mine"),
        ("com.other", "Other"),
        ("com.chat", "Chat"),
        ("com.android.chrome", "Chrome"),
    ]);
    let home = tempfile::tempdir().unwrap();
    let d = daemon(id, &fake, home.path(), scope);
    (d, fake, home)
}

fn daemon(
    id: &'static str,
    fake: &Arc<FakeDevice>,
    home: &Path,
    scope: Option<&str>,
) -> Arc<Daemon> {
    Daemon::start(
        Arc::new(One {
            id,
            fake: fake.clone(),
        }),
        Config {
            home: home.to_path_buf(),
        },
        TraceOptions {
            full: true,
            screens: false,
        },
        Vec::new(),
        phonedriver::daemon::policy::Policy::default(),
        scope.map(|s| AppScope::parse(s).unwrap().unwrap()),
    )
}

fn setup(trees: Vec<RawTree>) -> (Arc<Daemon>, Arc<FakeDevice>, tempfile::TempDir) {
    setup_as("android:fake", trees, Some("com.mine,com.other"))
}

async fn ok(d: &Daemon, method: &str, params: Value) -> Value {
    d.call("default", method, params)
        .await
        .unwrap_or_else(|e| panic!("{method} failed: {e:?}"))
}

async fn err(d: &Daemon, method: &str, params: Value) -> RpcError {
    d.call("default", method, params)
        .await
        .expect_err("expected an error")
}

fn act(action: Value) -> Value {
    json!({"action": action})
}

fn tap_point() -> Value {
    act(json!({"kind": "tap", "target": {"point": {"x": 50.0, "y": 60.0}}}))
}

fn gestures(fake: &FakeDevice) -> usize {
    fake.calls()
        .iter()
        .filter(|c| matches!(c, Call::Gesture(_)))
        .count()
}

fn everything_under(dir: &Path) -> String {
    let mut all = String::new();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            all.push_str(&everything_under(&path));
        } else if let Ok(text) = std::fs::read_to_string(&path) {
            all.push_str(&text);
        }
    }
    all
}

#[tokio::test(start_paused = true)]
async fn a_screen_of_an_app_outside_the_scope_shows_no_text_and_names_the_app() {
    let (d, _fake, _home) = setup(vec![chat()]);
    let r = ok(&d, "snapshot", json!({})).await;
    let text = r["text"].as_str().unwrap();
    assert!(
        text.contains("app com.chat (outside the app scope)"),
        "{text}"
    );
    assert!(!text.contains(SECRET), "{text}");
    assert!(!text.contains("Reply"), "{text}");
    assert!(text.contains("`press home`"), "{text}");
    assert!(r.get("empty").is_none(), "{r}");
    let found = ok(&d, "find", json!({"text": "Reply"})).await;
    assert!(!found.to_string().contains(SECRET), "{found}");
    let e = err(
        &d,
        "wait",
        json!({"condition": {"appears": {"text": "Reply"}}, "timeout_ms": 300}),
    )
    .await;
    assert_eq!(e.code, -32013, "{e:?}");
}

#[tokio::test(start_paused = true)]
async fn nothing_touches_the_screen_while_an_app_outside_the_scope_is_in_front() {
    let (d, fake, _home) = setup(vec![chat()]);
    ok(&d, "snapshot", json!({})).await;
    let attempts = [
        tap_point(),
        act(json!({"kind": "type", "text": "hello"})),
        act(json!({"kind": "swipe", "direction": "up"})),
        act(json!({"kind": "scroll", "direction": "down"})),
        act(
            json!({"kind": "gesture", "fingers": [[{"x": 1.0, "y": 1.0, "t_ms": 0}, {"x": 9.0, "y": 9.0, "t_ms": 50}]]}),
        ),
        act(
            json!({"kind": "drag", "from": {"point": {"x": 1.0, "y": 1.0}}, "to": {"point": {"x": 9.0, "y": 9.0}}}),
        ),
        act(json!({"kind": "pinch", "direction": "out"})),
        act(json!({"kind": "press", "key": "enter"})),
    ];
    for attempt in attempts {
        let e = err(&d, "act", attempt.clone()).await;
        assert_eq!(e.code, -32025, "{attempt}: {e:?}");
        assert!(e.message.contains("outside the app scope"), "{}", e.message);
        assert!(!e.to_json().to_string().contains(SECRET), "{e:?}");
    }
    let r = ok(
        &d,
        "batch",
        json!({"steps": [{"kind": "tap", "target": {"point": {"x": 5.0, "y": 5.0}}}]}),
    )
    .await;
    assert_eq!(r["ok"], false, "{r}");
    assert_eq!(r["failed"]["error"]["code"], -32025, "{r}");
    assert!(!r.to_string().contains(SECRET), "{r}");
    let e = err(&d, "clipboard", json!({"set": "x"})).await;
    assert_eq!(e.code, -32025, "{e:?}");
    assert_eq!(gestures(&fake), 0);
    assert!(
        !fake
            .calls()
            .iter()
            .any(|c| matches!(c, Call::Text(_) | Call::Key(_))),
        "{:?}",
        fake.calls()
    );
}

#[tokio::test(start_paused = true)]
async fn launching_or_opening_what_the_scope_leaves_out_is_refused() {
    let (d, fake, _home) = setup(vec![mine(&["Save"])]);
    for app in ["Chrome", "com.chat", "Chat"] {
        let e = err(&d, "act", act(json!({"kind": "launch", "app": app}))).await;
        assert_eq!(e.code, -32025, "{app}: {e:?}");
        assert!(e.message.contains("app scope"), "{}", e.message);
    }
    let e = err(
        &d,
        "act",
        act(json!({"kind": "open", "url": "https://example.com"})),
    )
    .await;
    assert!(e.message.contains("--app"), "{}", e.message);
    let e = err(
        &d,
        "act",
        act(json!({"kind": "open", "url": "https://example.com", "app": "Chrome"})),
    )
    .await;
    assert_eq!(e.code, -32025, "{e:?}");
    ok(
        &d,
        "act",
        act(json!({"kind": "open", "url": "mine://home", "app": "Mine"})),
    )
    .await;
    let calls = fake.calls();
    assert!(
        !calls
            .iter()
            .any(|c| matches!(c, Call::Launch(a) if a.0 != "com.mine")),
        "{calls:?}"
    );
    assert!(
        calls.iter().any(
            |c| matches!(c, Call::OpenUrl(u, Some(a)) if u.0 == "mine://home" && a.0 == "com.mine")
        ),
        "{calls:?}"
    );
    assert!(
        !calls
            .iter()
            .any(|c| matches!(c, Call::OpenUrl(u, _) if u.0.starts_with("https"))),
        "{calls:?}"
    );
}

/// The shared folders hold every app's files, so a scope to some apps takes no file in and gives none out.
#[tokio::test(start_paused = true)]
async fn files_are_refused_under_a_scope() {
    let (d, fake, _home) = setup(vec![mine(&["Save"])]);
    let folder = tempfile::tempdir().unwrap();
    std::fs::write(folder.path().join("cat.png"), b"abc").unwrap();
    fake.with_file("/sdcard/Download/report.pdf", b"abc");
    for transfer in [
        json!({"push": "cat.png"}),
        json!({"pull": "Download/report.pdf"}),
        json!({}),
        json!({"list": "Download"}),
    ] {
        let mut params = transfer;
        params["folder"] = json!(folder.path());
        params["approval"] = json!("autonomous");
        let e = err(&d, "files", params).await;
        assert_eq!(e.code, -32025, "{e:?}");
        assert!(e.message.contains("PHONEDRIVER_APP_SCOPE"), "{}", e.message);
    }
    assert!(
        !fake.calls().iter().any(|c| matches!(
            c,
            Call::FilePush(..) | Call::FilePull(..) | Call::FileList(..)
        )),
        "{:?}",
        fake.calls()
    );
    assert!(!folder.path().join("report.pdf").exists());
}

#[tokio::test(start_paused = true)]
async fn shell_is_refused_with_the_way_to_lift_the_scope() {
    let (d, fake, _home) = setup(vec![mine(&["Save"])]);
    let e = err(
        &d,
        "shell",
        json!({"command": "am start -n com.chat/.Main"}),
    )
    .await;
    assert_eq!(e.code, -32025, "{e:?}");
    assert!(e.message.contains("PHONEDRIVER_APP_SCOPE"), "{}", e.message);
    assert!(e.message.contains("daemon stop"), "{}", e.message);
    assert!(
        !fake.calls().iter().any(|c| matches!(c, Call::Shell(_))),
        "{:?}",
        fake.calls()
    );
}

#[tokio::test(start_paused = true)]
async fn a_screenshot_is_refused_while_a_window_of_another_app_is_on_screen() {
    let (d, fake, _home) = setup(vec![screen(vec![
        app(1, "com.mine", &["Save"]),
        heads_up(),
    ])]);
    let e = err(&d, "screenshot", json!({})).await;
    assert_eq!(e.code, -32025, "{e:?}");
    assert!(e.message.contains("com.android.systemui"), "{}", e.message);
    assert!(!e.to_json().to_string().contains(SECRET), "{e:?}");
    let r = ok(&d, "snapshot", json!({})).await;
    let text = r["text"].as_str().unwrap();
    assert!(!text.contains(SECRET), "{text}");
    let e = err(&d, "act", tap_point()).await;
    assert_eq!(e.code, -32025, "{e:?}");
    fake.set_tree(mine(&["Save"]));
    let shot = ok(&d, "screenshot", json!({})).await;
    assert!(shot["path"].as_str().is_some(), "{shot}");
}

#[tokio::test(start_paused = true)]
async fn a_whole_session_with_a_chat_app_in_front_lets_none_of_its_text_out() {
    let (d, fake, home) = setup(vec![chat()]);
    fake.show_page(phonedriver_core::device::WebPage {
        title: SECRET.into(),
        url: "https://x".into(),
        text: SECRET.into(),
    });
    fake.answer_logs(LogReply {
        text: SECRET.into(),
        crash: None,
        pid: None,
    });
    fake.answer_shell(ShellReply {
        stdout: SECRET.into(),
        ..Default::default()
    });
    let mut replies: Vec<String> = Vec::new();
    let mut record = |r: Result<Value, RpcError>| match r {
        Ok(v) => replies.push(v.to_string()),
        Err(e) => replies.push(e.to_json().to_string()),
    };
    let call = |m: &'static str, p: Value| {
        let d = d.clone();
        async move { d.call("default", m, p).await }
    };
    record(call("snapshot", json!({})).await);
    record(call("snapshot", json!({"diff": true})).await);
    record(call("snapshot", json!({"interactive": true, "pixels": true})).await);
    record(call("find", json!({"text": "Reply"})).await);
    record(call("find", json!({"text": "Reply"})).await);
    record(
        call(
            "wait",
            json!({"condition": {"appears": {"text": "Reply"}}, "timeout_ms": 200}),
        )
        .await,
    );
    record(
        call(
            "wait",
            json!({"condition": {"gone": {"text": "Reply"}}, "timeout_ms": 200}),
        )
        .await,
    );
    record(call("screenshot", json!({"inline": true})).await);
    record(call("screenshot", json!({"marks": true})).await);
    record(call("page", json!({})).await);
    record(call("logs", json!({})).await);
    record(call("logs", json!({"app": "Chat"})).await);
    record(call("shell", json!({"command": "dumpsys window"})).await);
    record(call("clipboard", json!({})).await);
    record(call("act", tap_point()).await);
    record(
        call(
            "act",
            act(json!({"kind": "tap", "target": {"text": "Reply"}})),
        )
        .await,
    );
    record(call("act", act(json!({"kind": "tap", "target": {"ref": "e1"}}))).await);
    record(
        call(
            "act",
            act(json!({"kind": "type", "text": "x", "into": {"text": "Reply"}})),
        )
        .await,
    );
    record(
        call(
            "act",
            act(json!({"kind": "scroll", "direction": "down", "until": {"text": "Reply"}})),
        )
        .await,
    );
    record(call("act", act(json!({"kind": "launch", "app": "Chat"}))).await);
    record(call("act", act(json!({"kind": "press", "key": "back"}))).await);
    record(
        call(
            "batch",
            json!({"steps": [{"kind": "tap", "target": {"text": "Reply"}}, {"kind": "press", "key": "back"}]}),
        )
        .await,
    );
    record(call("apps", json!({})).await);
    record(call("journal", json!({})).await);
    for (i, r) in replies.iter().enumerate() {
        assert!(!r.contains(SECRET), "reply {i} leaks: {r}");
    }
    let on_disk = everything_under(home.path());
    assert!(!on_disk.contains(SECRET), "a file under the home holds it");
    assert!(on_disk.contains("snapshot"), "the trace was written");
}

#[tokio::test(start_paused = true)]
async fn a_client_that_asks_for_a_scope_the_daemon_was_not_started_with_is_refused() {
    let (d, _fake, _home) = setup(vec![mine(&["Save"])]);
    let version = phonedriver::wire::VERSION;
    let hello = |scope: &str| json!({"version": version, "client": "cli", "app_scope": scope});
    ok(&d, "hello", hello("com.mine,com.other")).await;
    ok(&d, "hello", hello("")).await;
    let e = err(&d, "hello", hello("com.mine")).await;
    assert_eq!(e.code, phonedriver::daemon::rpc::SCOPE_MISMATCH, "{e:?}");
    assert!(e.message.contains("com.mine,com.other"), "{}", e.message);
    let (d, _fake, _home) = setup_as("android:fake", vec![mine(&["Save"])], None);
    let e = err(&d, "hello", hello("com.mine")).await;
    assert_eq!(e.code, phonedriver::daemon::rpc::SCOPE_MISMATCH, "{e:?}");
    assert!(e.message.contains("without an app scope"), "{}", e.message);
}

fn opens(fake: &FakeDevice) -> Vec<String> {
    fake.calls()
        .iter()
        .filter_map(|c| match c {
            Call::OpenUrl(u, _) => Some(u.0.clone()),
            _ => None,
        })
        .collect()
}

#[tokio::test(start_paused = true)]
async fn a_scoped_open_of_an_intent_url_that_names_another_component_is_refused() {
    let (d, fake, _home) = setup(vec![mine(&["Save"])]);
    for url in [
        "intent:#Intent;component=com.android.chrome/com.google.android.apps.chrome.Main;S.x=1;end",
        "intent://x#Intent;scheme=mine;SEL;component=com.chat/.Main;end",
        "INTENT:#Intent;component=com.chat/.Main;end",
    ] {
        let e = err(
            &d,
            "act",
            act(json!({"kind": "open", "url": url, "app": "Mine"})),
        )
        .await;
        assert_eq!(e.code, -32025, "{url}: {e:?}");
        assert!(e.message.contains("component"), "{}", e.message);
    }
    assert!(opens(&fake).is_empty(), "{:?}", fake.calls());
    ok(
        &d,
        "act",
        act(json!({"kind": "open", "url": "intent://home#Intent;scheme=mine;end", "app": "Mine"})),
    )
    .await;
    assert_eq!(opens(&fake), ["intent://home#Intent;scheme=mine;end"]);
}
