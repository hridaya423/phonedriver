use crate::fakes;

use std::sync::Arc;

use async_trait::async_trait;
use fakes::tree;
use phonedriver::daemon::envlock::{self, Record};
use phonedriver::daemon::rpc::RpcError;
use phonedriver::daemon::{Config, Daemon, DeviceSource, Listed};
use phonedriver_core::demo::DemoStep;
use phonedriver_core::device::{Capabilities, Device, DeviceCore};
use phonedriver_core::env::{EnvStep, Pin};
use phonedriver_core::error::Error;
use phonedriver_core::testing::{Call, FakeDevice};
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
async fn a_phone_is_refused_whatever_the_value() {
    let fake = Arc::new(FakeDevice::new(vec![tree(&["One"])]).lacking(Capabilities::FRAMES));
    fake.with_env(&[("locale", Some("en-US"))]);
    let home = tempfile::tempdir().unwrap();
    let d = daemon_for(&fake, &home, "android:R58N123456");
    let e = refused(&d, json!({"action": "set", "values": {"locale": "de-DE"}})).await;
    assert!(e.message.contains("emulator or a Simulator only"), "{e:?}");
    assert_eq!(value(&fake, "locale").as_deref(), Some("en-US"));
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

fn bar_setup(id: &'static str) -> (Arc<Daemon>, Arc<FakeDevice>, tempfile::TempDir) {
    let fake = Arc::new(FakeDevice::new(vec![tree(&["One"])]).lacking(Capabilities::FRAMES));
    fake.with_env(&[
        ("time", None),
        ("battery", None),
        ("wifi", Some("on")),
        ("clock", None),
        ("theme", Some("light")),
    ]);
    fake.with_demo(&[("global/sysui_demo_allowed", Some("0"))]);
    let home = tempfile::tempdir().unwrap();
    (daemon_for(&fake, &home, id), fake, home)
}

/// Each environment write and each demo step, in the order the device got them.
fn bar_calls(fake: &FakeDevice) -> Vec<String> {
    fake.calls()
        .iter()
        .filter_map(|c| match c {
            Call::Env(EnvStep::Put(values)) => Some(
                values
                    .iter()
                    .map(|(k, v)| format!("{k}={}", v.as_deref().unwrap_or("-")))
                    .collect::<Vec<_>>()
                    .join(" "),
            ),
            Call::Demo(DemoStep::On) => Some("demo on".into()),
            Call::Demo(DemoStep::Off { .. }) => Some("demo off".into()),
            _ => None,
        })
        .collect()
}

/// The demo dressing takes the status bar over, so a pin that lives there is taken off it first and put on again.
#[tokio::test(start_paused = true)]
async fn demo_on_over_a_pinned_status_bar_takes_the_pins_off_and_puts_them_on_again() {
    let (d, fake, home) = bar_setup("sim:ABCD");
    env(
        &d,
        json!({"action": "set", "values": {"time": "10:00", "battery": "20"}}),
    )
    .await;
    let r = env(&d, json!({"action": "set", "values": {"demo": "on"}})).await;
    assert!(r["line"].as_str().unwrap().contains("demo=on"), "{r}");
    assert_eq!(value(&fake, "time").as_deref(), Some("10:00"));
    assert_eq!(
        bar_calls(&fake),
        [
            "battery=20:unplugged time=10:00",
            "battery=- time=-",
            "demo on",
            "battery=20:unplugged time=10:00",
        ]
    );
    env(&d, json!({"action": "restore"})).await;
    assert_eq!(value(&fake, "time"), None);
    assert_eq!(value(&fake, "battery"), None);
    assert_eq!(
        bar_calls(&fake)[4..],
        ["battery=- time=-".to_string(), "demo off".to_string()]
    );
    assert!(!record_path(&home).exists());
}
