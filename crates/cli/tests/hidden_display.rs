use crate::fakes;

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use fakes::tree;
use phonedriver::daemon::{Config, Daemon, DeviceSource, Listed};
use phonedriver_core::device::{Device, DeviceCore, DisplayMode};
use phonedriver_core::error::{Error, Op};
use phonedriver_core::testing::FakeDevice;
use serde_json::{Value, json};

struct Source {
    main: Arc<FakeDevice>,
    hidden: Option<Arc<FakeDevice>>,
    connected: Mutex<Vec<DisplayMode>>,
}

#[async_trait]
impl DeviceSource for Source {
    async fn list(&self) -> Result<Vec<Listed>, Error> {
        Ok(vec![Listed {
            id: "fake:1".into(),
            model: "Fake".into(),
            os: None,
            tier: "fake".into(),
            capabilities: self.main.info().capabilities,
        }])
    }

    async fn connect(&self, _id: &str) -> Result<Arc<dyn Device>, Error> {
        self.connect_on("fake:1", DisplayMode::Main).await
    }

    async fn connect_on(&self, _id: &str, display: DisplayMode) -> Result<Arc<dyn Device>, Error> {
        self.connected.lock().unwrap().push(display);
        match (display, &self.hidden) {
            (DisplayMode::Main, _) => Ok(self.main.clone()),
            (DisplayMode::Hidden, Some(h)) => Ok(h.clone()),
            (DisplayMode::Hidden, None) => Err(Error::Unsupported {
                op: Op::Display,
                reason: "a hidden display needs Android 13 (API 33) or newer",
            }),
        }
    }
}

fn setup(hidden: bool) -> (Arc<Daemon>, Arc<Source>, tempfile::TempDir) {
    let source = Arc::new(Source {
        main: Arc::new(FakeDevice::new(vec![tree(&["Main screen"])])),
        hidden: hidden.then(|| {
            Arc::new(FakeDevice::new(vec![tree(&["Hidden screen"])]).on_hidden_display(7))
        }),
        connected: Mutex::new(Vec::new()),
    });
    let home = tempfile::tempdir().unwrap();
    let d = Daemon::new(
        source.clone(),
        Config {
            home: home.path().to_path_buf(),
        },
    );
    (d, source, home)
}

async fn snapshot(d: &Daemon, params: Value) -> Result<Value, phonedriver::daemon::rpc::RpcError> {
    d.call("default", "snapshot", params).await
}

#[tokio::test]
async fn a_call_for_the_hidden_display_connects_in_that_mode_and_a_later_plain_call_connects_back()
{
    let (d, source, _home) = setup(true);

    let hidden = snapshot(&d, json!({"display": "hidden"})).await.unwrap();
    assert!(hidden.to_string().contains("Hidden screen"), "{hidden}");

    snapshot(&d, json!({"display": "hidden"})).await.unwrap();
    assert_eq!(
        *source.connected.lock().unwrap(),
        vec![DisplayMode::Hidden],
        "a second hidden call reuses the connection"
    );

    let main = snapshot(&d, json!({})).await.unwrap();
    assert!(main.to_string().contains("Main screen"), "{main}");
    assert_eq!(
        *source.connected.lock().unwrap(),
        vec![DisplayMode::Hidden, DisplayMode::Main]
    );
}

#[tokio::test]
async fn devices_say_which_display_a_live_device_works_on() {
    let (d, _source, _home) = setup(true);
    let before = d.call("default", "devices", json!({})).await.unwrap();
    assert!(before[0]["hidden_display"].is_null(), "{before}");

    snapshot(&d, json!({"display": "hidden"})).await.unwrap();
    let live = d.call("default", "devices", json!({})).await.unwrap();
    assert_eq!(live[0]["hidden_display"], 7, "{live}");

    snapshot(&d, json!({})).await.unwrap();
    let back = d.call("default", "devices", json!({})).await.unwrap();
    assert!(back[0]["hidden_display"].is_null(), "{back}");
}

#[tokio::test]
async fn health_reports_the_hidden_display_id() {
    let (d, _source, _home) = setup(true);
    let r = d
        .call("default", "health", json!({"display": "hidden"}))
        .await
        .unwrap();
    assert_eq!(r["hidden_display"], 7, "{r}");
}

#[tokio::test]
async fn a_device_that_cannot_host_a_hidden_display_says_so() {
    let (d, _source, _home) = setup(false);
    let e = snapshot(&d, json!({"display": "hidden"}))
        .await
        .expect_err("hidden is unsupported here");
    assert!(e.message.contains("Android 13"), "{}", e.message);
    assert!(
        e.data["hint"]
            .as_str()
            .unwrap_or_default()
            .contains("--display hidden"),
        "{}",
        e.data
    );
}

#[tokio::test]
async fn the_default_connect_on_refuses_a_hidden_display() {
    struct Plain(Arc<FakeDevice>);
    #[async_trait]
    impl DeviceSource for Plain {
        async fn list(&self) -> Result<Vec<Listed>, Error> {
            Ok(vec![Listed {
                id: "fake:1".into(),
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
    let home = tempfile::tempdir().unwrap();
    let d = Daemon::new(
        Arc::new(Plain(Arc::new(FakeDevice::new(vec![tree(&["x"])])))),
        Config {
            home: home.path().to_path_buf(),
        },
    );
    let e = snapshot(&d, json!({"display": "hidden"}))
        .await
        .expect_err("no hidden display on this kind of device");
    assert!(e.message.contains("display"), "{}", e.message);
}

fn field_tree(value: &str, web: bool) -> phonedriver_core::raw::RawTree {
    let field = format!(
        r#"{{"p":{},"w":1,"cls":"android.widget.EditText","text":"{value}","b":[0,100,360,160],"f":"vVeEF","a":["tap","set_text"]}}"#,
        if web { 1 } else { 0 }
    );
    let web_view = if web {
        r#"{"p":0,"w":1,"cls":"android.webkit.WebView","b":[0,90,360,800],"f":"vVe"},"#
    } else {
        ""
    };
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}}],"nodes":[{{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},{web_view}{field}]}}"#
    );
    phonedriver_core::raw::RawTree::from_android_json(
        &json,
        phonedriver_core::geometry::Scale { density: 1.0 },
    )
    .unwrap()
}

async fn typed_with(
    display: &str,
    web: bool,
    action: Value,
) -> Vec<phonedriver_core::device::TextInput> {
    let main = Arc::new(FakeDevice::new(vec![field_tree("Hello", web)]));
    let hidden = Arc::new(FakeDevice::new(vec![field_tree("Hello", web)]).on_hidden_display(7));
    let source = Arc::new(Source {
        main: main.clone(),
        hidden: Some(hidden.clone()),
        connected: Mutex::new(Vec::new()),
    });
    let home = tempfile::tempdir().unwrap();
    let d = Daemon::new(
        source,
        Config {
            home: home.path().to_path_buf(),
        },
    );
    d.call("default", "snapshot", json!({"display": display}))
        .await
        .unwrap();
    d.call(
        "default",
        "act",
        json!({"display": display, "settle": false, "action": action}),
    )
    .await
    .unwrap();
    let used = if display == "hidden" { hidden } else { main };
    used.calls()
        .into_iter()
        .filter_map(|c| match c {
            phonedriver_core::testing::Call::Text(t) => Some(t),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn typing_on_the_hidden_display_sets_the_field_so_the_phone_shows_no_clipboard_toast() {
    use phonedriver_core::device::TextInput;
    let append = json!({"kind": "type", "text": " world"});
    assert_eq!(
        typed_with("hidden", false, append.clone()).await,
        [TextInput::SetValue("Hello world".into())]
    );
    assert_eq!(
        typed_with("main", false, append).await,
        [TextInput::Paste(" world".into())]
    );
    let chosen = json!({"kind": "type", "text": " world", "mode": "paste"});
    assert_eq!(
        typed_with("hidden", false, chosen).await,
        [TextInput::Paste(" world".into())]
    );
    let web = json!({"kind": "type", "text": " world"});
    assert_eq!(
        typed_with("hidden", true, web).await,
        [TextInput::Paste(" world".into())],
        "set on a web field falls back to select-all and paste, which would replace what it holds"
    );
}

#[tokio::test]
async fn typing_a_whole_field_on_the_visible_display_sets_it_unless_paste_is_asked_for_or_set_is_missing()
 {
    use phonedriver_core::device::{Capabilities, TextInput};
    let whole = json!({"kind": "type", "text": "World", "into": {"ref": "e1"}});
    let paste = TextInput::Paste("World".into());
    assert_eq!(
        typed_with("main", false, whole.clone()).await,
        [TextInput::SetValue("World".into())]
    );
    let chosen = json!({"kind": "type", "text": "World", "into": {"ref": "e1"}, "mode": "paste"});
    assert_eq!(typed_with("main", false, chosen).await.last(), Some(&paste));
    assert_eq!(
        typed_with("main", true, whole.clone()).await.last(),
        Some(&paste)
    );
    let secret =
        json!({"kind": "type", "text": "hunter2-x", "into": {"ref": "e1"}, "secret": true});
    assert_eq!(
        typed_with("main", false, secret).await,
        [TextInput::SetSecret("hunter2-x".into())]
    );
    let fake =
        Arc::new(FakeDevice::new(vec![field_tree("Hello", false)]).lacking(Capabilities::TEXT_SET));
    let source = Arc::new(Source {
        main: fake.clone(),
        hidden: None,
        connected: Mutex::new(Vec::new()),
    });
    let home = tempfile::tempdir().unwrap();
    let d = Daemon::new(
        source,
        Config {
            home: home.path().to_path_buf(),
        },
    );
    d.call("default", "snapshot", json!({})).await.unwrap();
    d.call("default", "act", json!({"settle": false, "action": whole}))
        .await
        .unwrap();
    let typed: Vec<_> = fake
        .calls()
        .into_iter()
        .filter_map(|c| match c {
            phonedriver_core::testing::Call::Text(t) => Some(t),
            _ => None,
        })
        .collect();
    assert_eq!(typed.last(), Some(&paste), "{typed:?}");
}

#[tokio::test(start_paused = true)]
async fn a_locked_phone_fails_needs_user_on_the_hidden_display_and_nothing_is_swiped() {
    let (d, source, _home) = setup(true);
    let hidden = source.hidden.as_ref().unwrap();
    hidden.set_screen(phonedriver_core::device::ScreenState {
        on: true,
        locked: true,
        secure: false,
        focused: true,
        assumed: false,
    });
    let tap = json!({"display": "hidden", "action": {"kind": "tap", "target": {"point": {"x": 10.0, "y": 10.0}}}});
    let e = d.call("default", "act", tap).await.unwrap_err();
    assert_eq!(e.code, -32005, "{e:?}");
    assert_eq!(e.data["action"]["kind"], "unlock_device", "{e:?}");
    assert_eq!(hidden.calls(), vec![]);
}

#[tokio::test]
async fn a_secret_set_on_the_hidden_display_keeps_its_sensitive_mark() {
    use phonedriver_core::device::TextInput;
    let secret =
        json!({"kind": "type", "text": "hunter2-x", "into": {"ref": "e1"}, "secret": true});
    assert_eq!(
        typed_with("hidden", false, secret).await,
        [TextInput::SetSecret("hunter2-x".into())]
    );
}

#[tokio::test]
async fn turning_a_hidden_display_is_refused_and_the_phones_own_screen_is_not_turned() {
    for key in ["landscape", "portrait"] {
        let (d, source, _home) = setup(true);
        snapshot(&d, json!({"display": "hidden"})).await.unwrap();
        let press = json!({"display": "hidden", "action": {"kind": "press", "key": key}});
        let e = d.call("default", "act", press).await.unwrap_err();
        assert_eq!(e.data["code_name"], "unsupported", "{e:?}");
        assert!(e.message.contains("the phone's own screen"), "{e:?}");
        assert!(source.hidden.as_ref().unwrap().calls().is_empty());
    }
}
