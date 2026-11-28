use crate::fakes;

use std::sync::Arc;

use async_trait::async_trait;
use fakes::tree;
use phonedriver::daemon::rpc::RpcError;
use phonedriver::daemon::{Config, Daemon, DeviceSource, Listed};
use phonedriver_core::device::{AppId, AppOp, Device};
use phonedriver_core::error::Error;
use phonedriver_core::testing::{Call, FakeDevice};
use serde_json::{Value, json};

struct One(&'static str, Arc<FakeDevice>);

#[async_trait]
impl DeviceSource for One {
    async fn list(&self) -> Result<Vec<Listed>, Error> {
        Ok(vec![Listed {
            id: self.0.into(),
            model: "Fake".into(),
            os: None,
            tier: "fake".into(),
            capabilities: self.1.info().capabilities,
        }])
    }

    async fn connect(&self, _id: &str) -> Result<Arc<dyn Device>, Error> {
        Ok(self.1.clone())
    }
}

fn setup(id: &'static str) -> (Arc<Daemon>, Arc<FakeDevice>, tempfile::TempDir) {
    let fake = Arc::new(FakeDevice::new(vec![tree(&["Home", "Cart"])]));
    fake.install(&[("com.example.shop", "Shop")]);
    let home = tempfile::tempdir().unwrap();
    let d = Daemon::new(
        Arc::new(One(id, fake.clone())),
        Config {
            home: home.path().to_path_buf(),
        },
    );
    (d, fake, home)
}

async fn ok(d: &Daemon, session: &str, method: &str, params: Value) -> Value {
    let shown = params.to_string();
    d.call(session, method, params)
        .await
        .unwrap_or_else(|e| panic!("{method} {shown} failed: {e:?}"))
}

async fn refused(d: &Daemon, session: &str, method: &str, params: Value) -> RpcError {
    d.call(session, method, params)
        .await
        .expect_err("expected an error")
}

fn shop() -> AppId {
    AppId("com.example.shop".into())
}

#[tokio::test]
async fn an_apps_data_is_saved_and_put_back_and_the_app_starts_on_its_first_screen() {
    let (d, fake, _home) = setup("fake:1");
    fake.set_app_data(b"signed-in");
    let saved = ok(
        &d,
        "s",
        "checkpoint",
        json!({"action": "save", "name": "signed-in", "app": "Shop"}),
    )
    .await;
    let summary = saved["summary"].as_str().unwrap();
    assert!(
        summary.starts_with("checkpoint \"signed-in\" · Shop's data, 9 B · "),
        "{summary}"
    );
    assert!(summary.ends_with("the app was started again"), "{summary}");
    assert_eq!(
        fake.calls(),
        [
            Call::AppOp(AppOp::Stop, shop()),
            Call::DataSave(shop()),
            Call::Launch(shop())
        ]
    );

    fake.set_app_data(b"a mess");
    let rewound = ok(
        &d,
        "s",
        "checkpoint",
        json!({"action": "rewind", "name": "signed-in"}),
    )
    .await;
    let summary = rewound["summary"].as_str().unwrap();
    assert!(
        summary.starts_with("rewound Shop's data to \"signed-in\" (saved just now, 9 B) · "),
        "{summary}"
    );
    assert!(rewound["observation"]["text"].is_string(), "{rewound}");
    assert_eq!(fake.app_data(), b"signed-in");
    let calls = fake.calls();
    assert_eq!(calls[3], Call::AppOp(AppOp::Stop, shop()));
    assert_eq!(calls[4], Call::DataRestore(shop()));
    assert!(
        calls[5..].contains(&Call::Relaunch(shop())),
        "the app is started fresh: {calls:?}"
    );
}

#[tokio::test]
async fn the_app_in_front_is_saved_when_none_is_named_and_none_in_front_is_asked_for() {
    let (d, fake, _home) = setup("fake:1");
    let e = refused(
        &d,
        "s",
        "checkpoint",
        json!({"action": "save", "name": "x"}),
    )
    .await;
    assert!(e.message.contains("no app is in front"), "{}", e.message);
    ok(
        &d,
        "s",
        "act",
        json!({"action": {"kind": "launch", "app": "Shop"}}),
    )
    .await;
    fake.set_app_data(b"1");
    ok(
        &d,
        "s",
        "checkpoint",
        json!({"action": "save", "name": "x"}),
    )
    .await;
    assert!(fake.calls().contains(&Call::DataSave(shop())));
}

#[tokio::test]
async fn checkpoints_are_listed_removed_and_a_missing_one_names_what_is_saved() {
    let (d, fake, _home) = setup("fake:1");
    fake.set_app_data(b"12345");
    for name in ["one", "two"] {
        ok(
            &d,
            "s",
            "checkpoint",
            json!({"action": "save", "name": name, "app": "Shop"}),
        )
        .await;
    }
    let listed = ok(&d, "s", "checkpoint", json!({"action": "list"})).await;
    let rows = listed["checkpoints"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["app"], "Shop");
    assert_eq!(rows[0]["size"], "5 B");
    let removed = ok(
        &d,
        "s",
        "checkpoint",
        json!({"action": "rm", "name": "one"}),
    )
    .await;
    assert_eq!(removed["summary"], "removed the checkpoint \"one\"");
    let e = refused(
        &d,
        "s",
        "checkpoint",
        json!({"action": "rewind", "name": "one"}),
    )
    .await;
    assert!(
        e.message.contains("no checkpoint named \"one\"") && e.message.contains("saved: two"),
        "{}",
        e.message
    );
    let e = refused(
        &d,
        "s",
        "checkpoint",
        json!({"action": "rm", "name": "one"}),
    )
    .await;
    assert!(e.message.contains("no checkpoint named"), "{}", e.message);
    let e = refused(
        &d,
        "s",
        "checkpoint",
        json!({"action": "save", "name": "../x", "app": "Shop"}),
    )
    .await;
    assert!(
        e.message.contains("cannot name a checkpoint"),
        "{}",
        e.message
    );
}

#[tokio::test]
async fn a_rewind_is_refused_while_another_session_holds_the_device_and_the_next_snapshot_is_the_new_screen()
 {
    let (d, fake, _home) = setup("fake:1");
    fake.set_app_data(b"saved");
    ok(
        &d,
        "owner",
        "checkpoint",
        json!({"action": "save", "name": "base", "app": "Shop"}),
    )
    .await;
    ok(&d, "owner", "snapshot", json!({})).await;
    fake.set_tree(tree(&["Welcome"]));

    let e = refused(
        &d,
        "other",
        "checkpoint",
        json!({"action": "rewind", "name": "base"}),
    )
    .await;
    assert!(e.message.contains("owner"), "{}", e.message);
    assert!(!fake.calls().contains(&Call::DataRestore(shop())));

    ok(
        &d,
        "owner",
        "checkpoint",
        json!({"action": "rewind", "name": "base"}),
    )
    .await;
    let after = ok(&d, "owner", "snapshot", json!({})).await;
    let text = after["text"].as_str().unwrap();
    assert!(text.contains("Welcome") && !text.contains("Cart"), "{text}");
    assert_eq!(after["kind"], "full", "{after}");
}

#[tokio::test]
async fn an_app_on_a_phone_phonedriver_did_not_install_is_not_saved_or_replaced() {
    let (d, fake, _home) = setup("android:R5CT123");
    let e = refused(
        &d,
        "s",
        "checkpoint",
        json!({"action": "save", "name": "x", "app": "Shop"}),
    )
    .await;
    assert!(
        e.message.contains("did not install this app"),
        "{}",
        e.message
    );
    assert!(fake.calls().is_empty(), "{:?}", fake.calls());
}
