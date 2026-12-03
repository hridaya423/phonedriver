use crate::fakes;

use std::sync::Arc;

use async_trait::async_trait;
use fakes::tree;
use phonedriver::daemon::rpc::RpcError;
use phonedriver::daemon::{Config, Daemon, DeviceSource, Listed};
use phonedriver_core::demo::DemoStep;
use phonedriver_core::device::{Capabilities, Device, DeviceCore};
use phonedriver_core::error::Error;
use phonedriver_core::testing::{Call, FakeDevice};
use serde_json::{Value, json};

struct One {
    fake: Arc<FakeDevice>,
}

#[async_trait]
impl DeviceSource for One {
    async fn list(&self) -> Result<Vec<Listed>, Error> {
        Ok(vec![Listed {
            id: "fake:1".into(),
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

const ALLOWED: &str = "global/sysui_demo_allowed";
const DEMO_ON: &str = "global/sysui_tuner_demo_on";

fn daemon(fake: &Arc<FakeDevice>, home: &tempfile::TempDir) -> Arc<Daemon> {
    Daemon::new(
        Arc::new(One { fake: fake.clone() }),
        Config {
            home: home.path().to_path_buf(),
        },
    )
}

fn setup() -> (Arc<Daemon>, Arc<FakeDevice>, tempfile::TempDir) {
    let fake = Arc::new(FakeDevice::new(vec![tree(&["One"])]).lacking(Capabilities::FRAMES));
    fake.with_demo(&[(ALLOWED, Some("0")), (DEMO_ON, None)]);
    let home = tempfile::tempdir().unwrap();
    (daemon(&fake, &home), fake, home)
}

async fn demo(d: &Daemon, params: Value) -> Value {
    d.call("default", "demo", params)
        .await
        .unwrap_or_else(|e| panic!("demo failed: {e:?}"))
}

async fn refused(d: &Daemon, params: Value) -> RpcError {
    d.call("default", "demo", params)
        .await
        .expect_err("expected a refusal")
}

fn value(fake: &FakeDevice, key: &str) -> Option<String> {
    fake.demo_values().unwrap()[key].clone()
}

fn steps(fake: &FakeDevice) -> Vec<DemoStep> {
    fake.calls()
        .into_iter()
        .filter_map(|c| match c {
            Call::Demo(step) => Some(step),
            _ => None,
        })
        .collect()
}

#[tokio::test(start_paused = true)]
async fn on_writes_down_what_was_there_before_it_dresses_the_screen() {
    let (d, fake, home) = setup();
    let r = demo(&d, json!({"action": "on"})).await;
    assert_eq!(r["state"], "on", "{r}");
    assert!(
        r["line"].as_str().unwrap().contains("9:41"),
        "the line says what the screen shows: {r}"
    );
    assert_eq!(steps(&fake), [DemoStep::Read, DemoStep::On]);
    assert_eq!(value(&fake, ALLOWED).as_deref(), Some("1"));
    let kept = std::fs::read_to_string(home.path().join("demo-before/fake_1.json")).unwrap();
    let kept: Value = serde_json::from_str(&kept).unwrap();
    assert_eq!(
        kept["was"],
        json!([
            {"key": ALLOWED, "was": "0"},
            {"key": DEMO_ON, "was": null},
        ])
    );
}

#[tokio::test(start_paused = true)]
async fn demo_alone_says_whether_the_screen_is_dressed() {
    let (d, _fake, _home) = setup();
    let r = demo(&d, json!({})).await;
    assert_eq!(r["state"], "off", "{r}");
    demo(&d, json!({"action": "on"})).await;
    let r = demo(&d, json!({})).await;
    assert_eq!(r["state"], "on", "{r}");
    assert!(r["line"].as_str().unwrap().contains("since"), "{r}");
}

#[tokio::test(start_paused = true)]
async fn on_twice_is_on_once_and_never_records_its_own_dressing() {
    let (d, fake, home) = setup();
    demo(&d, json!({"action": "on"})).await;
    let first = std::fs::read(home.path().join("demo-before/fake_1.json")).unwrap();
    let r = demo(&d, json!({"action": "on"})).await;
    assert_eq!(r["state"], "on", "{r}");
    assert!(r["line"].as_str().unwrap().contains("already"), "{r}");
    assert_eq!(
        steps(&fake).len(),
        2,
        "the second `on` asked the device nothing"
    );
    let second = std::fs::read(home.path().join("demo-before/fake_1.json")).unwrap();
    assert_eq!(first, second);
}

#[tokio::test(start_paused = true)]
async fn off_puts_each_value_back_and_removes_one_that_was_absent() {
    let (d, fake, home) = setup();
    demo(&d, json!({"action": "on"})).await;
    let r = demo(&d, json!({"action": "off"})).await;
    assert_eq!(r["state"], "off", "{r}");
    assert_eq!(
        r["line"],
        "demo off: global/sysui_demo_allowed back to 0, global/sysui_tuner_demo_on removed",
        "one line names what was put back"
    );
    assert_eq!(value(&fake, ALLOWED).as_deref(), Some("0"));
    assert_eq!(value(&fake, DEMO_ON), None, "absent before, removed after");
    assert!(!home.path().join("demo-before/fake_1.json").exists());
}

#[tokio::test(start_paused = true)]
async fn off_with_nothing_on_asks_the_device_nothing() {
    let (d, fake, _home) = setup();
    let r = demo(&d, json!({"action": "off"})).await;
    assert_eq!(r["state"], "off", "{r}");
    assert!(r["line"].as_str().unwrap().contains("nothing"), "{r}");
    assert_eq!(steps(&fake), []);
}

/// The record is a file, so a dressing left by a daemon that stopped or was killed is still named and put back.
#[tokio::test(start_paused = true)]
async fn a_new_daemon_names_the_dressing_left_on_and_puts_it_back() {
    let (d, fake, home) = setup();
    demo(&d, json!({"action": "on"})).await;
    drop(d);
    let d = daemon(&fake, &home);
    let r = demo(&d, json!({})).await;
    assert_eq!(r["state"], "on", "{r}");
    assert!(r["line"].as_str().unwrap().contains("still on from"), "{r}");
    demo(&d, json!({"action": "off"})).await;
    assert_eq!(value(&fake, ALLOWED).as_deref(), Some("0"));
    assert_eq!(value(&fake, DEMO_ON), None);
}

#[tokio::test(start_paused = true)]
async fn a_screen_something_else_dressed_is_refused_before_anything_changes() {
    let (d, fake, home) = setup();
    fake.with_demo(&[(ALLOWED, Some("1")), (DEMO_ON, Some("1"))]);
    let e = refused(&d, json!({"action": "on"})).await;
    assert!(e.message.contains("demo mode already"), "{e:?}");
    assert_eq!(steps(&fake), [DemoStep::Read]);
    assert!(!home.path().join("demo-before").exists());
}

#[tokio::test(start_paused = true)]
async fn a_device_without_a_status_bar_to_dress_says_so() {
    let fake = Arc::new(FakeDevice::new(vec![tree(&["One"])]).lacking(Capabilities::FRAMES));
    let home = tempfile::tempdir().unwrap();
    let d = daemon(&fake, &home);
    let e = refused(&d, json!({"action": "on"})).await;
    assert!(e.message.contains("status bar"), "{e:?}");
    assert!(!home.path().join("demo-before").exists());
}

#[tokio::test(start_paused = true)]
async fn on_a_bar_with_no_demo_clock_the_line_leaves_9_41_out_and_says_the_clock_stays() {
    let (d, fake, _home) = setup();
    fake.with_demo_clock_ignored();
    let r = demo(&d, json!({"action": "on"})).await;
    assert_eq!(r["state"], "on", "{r}");
    let line = r["line"].as_str().unwrap();
    assert!(
        !line.contains("9:41"),
        "the line claims a clock that was not drawn: {r}"
    );
    assert!(line.contains("keeps its own clock"), "{r}");
    assert!(
        line.contains("battery full, full signal, no notification icons"),
        "{r}"
    );
    assert_eq!(value(&fake, ALLOWED).as_deref(), Some("1"));
}
