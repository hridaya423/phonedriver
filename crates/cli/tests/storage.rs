use std::sync::Arc;

use async_trait::async_trait;
use phonedriver::daemon::rpc::RpcError;
use phonedriver::daemon::{Config, Daemon, DeviceSource, Listed};
use phonedriver_core::device::{Capabilities, Device};
use phonedriver_core::error::Error;
use phonedriver_core::geometry::Scale;
use phonedriver_core::raw::RawTree;
use phonedriver_core::storage::{File, Snapshot, Table, parse_preferences};
use phonedriver_core::testing::FakeDevice;
use serde_json::{Value, json};

struct One(Arc<FakeDevice>);

#[async_trait]
impl DeviceSource for One {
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

fn screen() -> RawTree {
    let json = r#"{"windows":[{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}],"nodes":[
        {"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"},
        {"p":0,"w":1,"cls":"android.widget.EditText","text":"","desc":"Note","b":[0,200,360,260],"f":"vVeEFP","a":["tap","set_text"]}]}"#;
    RawTree::from_android_json(json, Scale { density: 1.0 }).unwrap()
}

fn setup(reads: bool) -> (Arc<Daemon>, Arc<FakeDevice>, tempfile::TempDir) {
    let mut fake = FakeDevice::new(vec![screen()]).lacking(Capabilities::FRAMES);
    fake.install(&[("com.example", "Example")]);
    if reads {
        fake = fake.with_storage();
    }
    let fake = Arc::new(fake);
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

async fn err(d: &Daemon, method: &str, params: Value) -> RpcError {
    d.call("default", method, params)
        .await
        .expect_err("expected an error")
}

fn before() -> Snapshot {
    let mut s = Snapshot::default();
    s.preferences.insert(
        "settings".into(),
        parse_preferences(r#"<map><boolean name="dark_mode" value="false" /></map>"#),
    );
    s.tables.insert(
        "orders.db/orders".into(),
        Table {
            rows: 0,
            small: Some(Default::default()),
        },
    );
    s
}

fn after() -> Snapshot {
    let mut s = before();
    let prefs = s.preferences.get_mut("settings").unwrap();
    prefs.insert("dark_mode".into(), "true".into());
    prefs.insert(
        "auth_token".into(),
        "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiI0MiJ9.c2lnbmF0dXJlLWJ5dGVz".into(),
    );
    prefs.insert("note".into(), "hunter22".into());
    let t = s.tables.get_mut("orders.db/orders").unwrap();
    t.rows = 1;
    t.small
        .as_mut()
        .unwrap()
        .insert("1".into(), "1|tea|1".into());
    s.files.insert(
        "files/receipt-2.txt".into(),
        File {
            size: 7,
            modified: 9,
        },
    );
    s
}

#[tokio::test(start_paused = true)]
async fn the_writes_between_the_baseline_and_now_are_named_and_a_token_is_masked() {
    let (d, fake, _home) = setup(true);
    fake.set_storage(before());
    ok(
        &d,
        "act",
        json!({"action": {"kind": "launch", "app": "com.example"}}),
    )
    .await;
    let begun = ok(&d, "storage", json!({"begin": true})).await;
    assert_eq!(begun["begun"], true, "{begun}");
    fake.set_storage(after());
    let r = ok(&d, "storage", json!({})).await;
    let changes: Vec<&str> = r["changes"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert_eq!(
        changes,
        [
            "pref settings auth_token: added •••(58)",
            "pref settings dark_mode: false -> true",
            "pref settings note: added hunter22",
            "row orders.db/orders: 0 -> 1 rows",
            "row orders.db/orders: added 1|tea|1",
            "file files/receipt-2.txt: added (7 B)",
        ],
        "{r}"
    );
    assert!(!r.to_string().contains("eyJhbGci"), "{r}");
}

#[tokio::test(start_paused = true)]
async fn text_typed_with_secret_never_comes_back_in_a_storage_line() {
    let (d, fake, _home) = setup(true);
    fake.set_storage(before());
    ok(
        &d,
        "act",
        json!({"action": {"kind": "launch", "app": "com.example"}}),
    )
    .await;
    ok(&d, "snapshot", json!({})).await;
    ok(&d, "storage", json!({"begin": true})).await;
    ok(
        &d,
        "act",
        json!({"action": {"kind": "type", "text": "hunter22", "into": {"text": "Note"}, "secret": true}}),
    )
    .await;
    fake.set_storage(after());
    let r = ok(&d, "storage", json!({})).await;
    assert!(!r.to_string().contains("hunter22"), "{r}");
    assert!(r.to_string().contains("pref settings note: added"), "{r}");
}

#[tokio::test(start_paused = true)]
async fn a_read_with_no_baseline_says_what_to_run_first() {
    let (d, _fake, _home) = setup(true);
    ok(
        &d,
        "act",
        json!({"action": {"kind": "launch", "app": "com.example"}}),
    )
    .await;
    let e = err(&d, "storage", json!({})).await;
    assert!(e.message.contains("--begin"), "{}", e.message);
}

#[tokio::test(start_paused = true)]
async fn a_device_that_cannot_read_an_apps_data_refuses_and_says_so() {
    let (d, _fake, _home) = setup(false);
    ok(
        &d,
        "act",
        json!({"action": {"kind": "launch", "app": "com.example"}}),
    )
    .await;
    let e = err(&d, "storage", json!({"begin": true})).await;
    assert!(e.message.contains("storage"), "{}", e.message);
}
