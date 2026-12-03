use crate::fakes;

use std::sync::Arc;

use async_trait::async_trait;
use fakes::tree;
use phonedriver::daemon::envlock::{self, Record};
use phonedriver::daemon::rpc::RpcError;
use phonedriver::daemon::{Config, Daemon, DeviceSource, Listed};
use phonedriver_core::device::{Capabilities, Device, DeviceCore};
use phonedriver_core::env::Pin;
use phonedriver_core::error::Error;
use phonedriver_core::testing::FakeDevice;
use serde_json::{Value, json};

struct One {
    fake: Arc<FakeDevice>,
    id: &'static str,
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

fn daemon_for(fake: &Arc<FakeDevice>, home: &tempfile::TempDir, id: &'static str) -> Arc<Daemon> {
    Daemon::new(
        Arc::new(One {
            fake: fake.clone(),
            id,
        }),
        Config {
            home: home.path().to_path_buf(),
        },
    )
}

fn setup() -> (Arc<Daemon>, Arc<FakeDevice>, tempfile::TempDir) {
    let fake = Arc::new(FakeDevice::new(vec![tree(&["One"])]).lacking(Capabilities::FRAMES));
    fake.with_env(&[
        ("locale", Some("en-US")),
        ("tz", Some("America/New_York")),
        ("clock", None),
        ("font", Some("1.0")),
        ("theme", Some("light")),
        ("animations", None),
    ]);
    fake.with_demo(&[
        ("global/sysui_demo_allowed", Some("0")),
        ("global/sysui_tuner_demo_on", None),
    ]);
    let home = tempfile::tempdir().unwrap();
    (daemon_for(&fake, &home, "fake:1"), fake, home)
}

async fn env(d: &Daemon, params: Value) -> Value {
    d.call("default", "env", params)
        .await
        .unwrap_or_else(|e| panic!("env failed: {e:?}"))
}

async fn refused(d: &Daemon, params: Value) -> RpcError {
    d.call("default", "env", params)
        .await
        .expect_err("expected a refusal")
}

fn value(fake: &FakeDevice, key: &str) -> Option<String> {
    fake.env_values().unwrap()[key].clone()
}

fn record_path(home: &tempfile::TempDir) -> std::path::PathBuf {
    home.path().join("env-before/fake_1.json")
}

#[tokio::test(start_paused = true)]
async fn set_pins_each_value_and_says_what_it_was() {
    let (d, fake, home) = setup();
    let r = env(
        &d,
        json!({"action": "set", "values": {"locale": "de_de", "clock": "24", "font": "1.30"}}),
    )
    .await;
    assert_eq!(r["state"], "pinned", "{r}");
    let line = r["line"].as_str().unwrap();
    assert!(line.starts_with("ok pinned "), "{line}");
    assert!(line.contains("locale=de-DE (was en-US)"), "{line}");
    assert!(line.contains("clock=24 (was default)"), "{line}");
    assert!(line.contains("font=1.3 (was 1.0)"), "{line}");
    assert_eq!(value(&fake, "locale").as_deref(), Some("de-DE"));
    assert_eq!(value(&fake, "clock").as_deref(), Some("24"));
    assert_eq!(value(&fake, "theme").as_deref(), Some("light"), "untouched");
    assert!(record_path(&home).exists(), "the record is a file");
}

#[tokio::test(start_paused = true)]
async fn restore_puts_every_value_back_and_removes_the_record() {
    let (d, fake, home) = setup();
    env(
        &d,
        json!({"action": "set", "values": {"locale": "ja-JP", "clock": "24", "theme": "dark", "animations": "off"}}),
    )
    .await;
    let r = env(&d, json!({"action": "restore"})).await;
    assert_eq!(r["state"], "free", "{r}");
    assert!(
        r["line"].as_str().unwrap().starts_with("ok put back "),
        "{r}"
    );
    assert_eq!(value(&fake, "locale").as_deref(), Some("en-US"));
    assert_eq!(value(&fake, "clock"), None, "absent before, removed after");
    assert_eq!(value(&fake, "theme").as_deref(), Some("light"));
    assert_eq!(value(&fake, "animations"), None);
    assert!(!record_path(&home).exists());
    let again = env(&d, json!({"action": "restore"})).await;
    assert!(
        again["line"].as_str().unwrap().contains("nothing"),
        "{again}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_second_pin_of_a_key_keeps_the_first_value_it_replaced() {
    let (d, fake, _home) = setup();
    env(&d, json!({"action": "set", "values": {"theme": "dark"}})).await;
    env(&d, json!({"action": "set", "values": {"theme": "light"}})).await;
    env(&d, json!({"action": "restore"})).await;
    assert_eq!(value(&fake, "theme").as_deref(), Some("light"));
    env(&d, json!({"action": "set", "values": {"theme": "dark"}})).await;
    env(&d, json!({"action": "set", "values": {"theme": "dark"}})).await;
    env(&d, json!({"action": "restore"})).await;
    assert_eq!(value(&fake, "theme").as_deref(), Some("light"));
}

#[tokio::test(start_paused = true)]
async fn no_action_says_what_is_pinned_or_what_the_device_has() {
    let (d, _fake, _home) = setup();
    let r = env(&d, json!({})).await;
    assert_eq!(r["state"], "free", "{r}");
    assert!(r["line"].as_str().unwrap().contains("locale=en-US"), "{r}");
    env(&d, json!({"action": "set", "values": {"theme": "dark"}})).await;
    let r = env(&d, json!({})).await;
    assert_eq!(r["state"], "pinned", "{r}");
    assert!(
        r["line"]
            .as_str()
            .unwrap()
            .contains("theme=dark (was light)"),
        "{r}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_wrong_value_is_refused_with_what_is_right_and_nothing_changes() {
    let (d, fake, home) = setup();
    for (values, said) in [
        (json!({"locale": "german"}), "a locale is"),
        (json!({"clock": "13"}), "12 or 24"),
        (json!({"battery": "5"}), "not a key env pins"),
    ] {
        let e = refused(&d, json!({"action": "set", "values": values})).await;
        assert!(e.message.contains(said), "{e:?}");
    }
    let e = refused(&d, json!({"action": "set"})).await;
    assert!(e.message.contains("needs values"), "{e:?}");
    assert_eq!(value(&fake, "locale").as_deref(), Some("en-US"));
    assert!(!home.path().join("env-before").exists());
}

/// Decision D563: the device is asked whether it has each value before any is written.
#[tokio::test(start_paused = true)]
async fn a_value_the_device_does_not_have_is_refused_before_anything_is_written() {
    let (d, fake, home) = setup();
    fake.env_refuses("locale", "zz", "locale=zz: no language `zz`");
    let e = refused(
        &d,
        json!({"action": "set", "values": {"theme": "dark", "locale": "zz"}}),
    )
    .await;
    assert!(e.message.contains("no language `zz`"), "{e:?}");
    assert_eq!(value(&fake, "theme").as_deref(), Some("light"));
    assert!(!record_path(&home).exists());
    assert!(fake.calls().is_empty(), "{:?}", fake.calls());
}

#[tokio::test(start_paused = true)]
async fn a_phone_is_refused_whatever_the_value() {
    let fake = Arc::new(FakeDevice::new(vec![tree(&["One"])]).lacking(Capabilities::FRAMES));
    fake.with_env(&[("locale", Some("en-US"))]);
    let home = tempfile::tempdir().unwrap();
    let d = daemon_for(&fake, &home, "android:R58N123456");
    let e = refused(&d, json!({"action": "set", "values": {"locale": "de-DE"}})).await;
    assert!(e.message.contains("emulator or a Simulator only"), "{e:?}");
    assert_eq!(value(&fake, "locale").as_deref(), Some("en-US"));
}

#[tokio::test(start_paused = true)]
async fn a_device_that_keeps_the_old_value_pins_nothing_and_says_so() {
    let (d, fake, home) = setup();
    fake.env_ignores("theme");
    let e = refused(
        &d,
        json!({"action": "set", "values": {"locale": "de-DE", "theme": "dark"}}),
    )
    .await;
    assert!(
        e.message
            .contains("theme=dark: the device says light after the write"),
        "{e:?}"
    );
    assert_eq!(value(&fake, "locale").as_deref(), Some("en-US"), "put back");
    assert!(!record_path(&home).exists(), "nothing is pinned");
}

#[tokio::test(start_paused = true)]
async fn demo_on_is_pinned_with_the_rest_and_demo_off_goes_back_with_restore() {
    let (d, fake, _home) = setup();
    let r = env(
        &d,
        json!({"action": "set", "values": {"theme": "dark", "demo": "on"}}),
    )
    .await;
    assert!(r["line"].as_str().unwrap().contains("demo=on"), "{r}");
    assert_eq!(
        fake.demo_values().unwrap()["global/sysui_demo_allowed"].as_deref(),
        Some("1")
    );
    let r = env(&d, json!({"action": "restore"})).await;
    assert!(r["line"].as_str().unwrap().contains("demo=off"), "{r}");
    assert_eq!(
        fake.demo_values().unwrap()["global/sysui_demo_allowed"].as_deref(),
        Some("0")
    );
}

fn left(home: &tempfile::TempDir, scoped: bool) {
    envlock::write(
        home.path(),
        "fake:1",
        Some(&Record {
            device: "fake:1".into(),
            on_at_ms: 1,
            pins: vec![Pin {
                key: "locale".into(),
                was: Some("en-US".into()),
                set: "de-DE".into(),
            }],
            demo: false,
            scoped,
            daemon: std::process::id().wrapping_add(1),
        }),
    )
    .unwrap();
}

#[tokio::test(start_paused = true)]
async fn a_pin_a_replay_left_behind_is_put_back_by_the_next_call_of_a_new_daemon() {
    let (_d, fake, home) = setup();
    fake.with_env(&[("locale", Some("de-DE")), ("theme", Some("light"))]);
    left(&home, true);
    let d = daemon_for(&fake, &home, "fake:1");
    d.call("default", "snapshot", json!({})).await.unwrap();
    assert_eq!(value(&fake, "locale").as_deref(), Some("en-US"));
    assert!(!record_path(&home).exists());
}

#[tokio::test(start_paused = true)]
async fn a_pin_a_person_made_stays_until_they_restore_it_and_env_says_so() {
    let (_d, fake, home) = setup();
    fake.with_env(&[("locale", Some("de-DE"))]);
    left(&home, false);
    let d = daemon_for(&fake, &home, "fake:1");
    d.call("default", "snapshot", json!({})).await.unwrap();
    assert_eq!(value(&fake, "locale").as_deref(), Some("de-DE"));
    let r = env(&d, json!({})).await;
    assert_eq!(r["state"], "pinned", "{r}");
    env(&d, json!({"action": "restore"})).await;
    assert_eq!(value(&fake, "locale").as_deref(), Some("en-US"));
}

#[tokio::test(start_paused = true)]
async fn a_replays_pin_is_refused_while_another_pin_is_held() {
    let (d, _fake, _home) = setup();
    env(&d, json!({"action": "set", "values": {"theme": "dark"}})).await;
    let e = refused(
        &d,
        json!({"action": "set", "scoped": true, "values": {"locale": "de-DE"}}),
    )
    .await;
    assert!(e.message.contains("pinned already"), "{e:?}");
    assert!(e.message.contains("--no-env"), "{e:?}");
}

#[tokio::test(start_paused = true)]
async fn a_marked_shot_is_a_step_the_journal_keeps_and_a_bad_name_is_refused() {
    let (d, _fake, _home) = setup();
    env(&d, json!({})).await;
    d.call("default", "mark", json!({"name": "home-1.png"}))
        .await
        .unwrap();
    let steps = d.call("default", "journal", json!({})).await.unwrap()["steps"].clone();
    assert_eq!(
        steps,
        json!([{"method": "shot", "params": {"name": "home-1.png"}}])
    );
    for bad in ["", "a b", "../x", &"n".repeat(41)] {
        let e = d
            .call("default", "mark", json!({"name": bad}))
            .await
            .expect_err("expected a refusal");
        assert!(e.message.contains("not a name for a shot"), "{e:?}");
    }
}
