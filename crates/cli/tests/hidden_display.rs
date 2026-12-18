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
