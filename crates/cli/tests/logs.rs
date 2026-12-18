use std::sync::Arc;

use async_trait::async_trait;
use phonedriver::daemon::{Config, Daemon, DeviceSource, Listed};
use phonedriver_core::device::{AppId, Capabilities, Device, DeviceCore, LogReply};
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

fn screen(package: &str, label: &str) -> RawTree {
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"{package}","bounds":[0,0,360,800]}}],"nodes":[
        {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},
        {{"p":0,"w":1,"cls":"android.widget.Button","text":"{label}","b":[0,100,360,160],"f":"vVe","a":["tap"]}}]}}"#
    );
    RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap()
}

const CRASH: &str = "java.lang.IllegalStateException: boom at com.example.Main.onClick(Main.kt:12)";

fn setup(
    mut trees: Vec<RawTree>,
    logs: Option<LogReply>,
) -> (Arc<Daemon>, Arc<FakeDevice>, tempfile::TempDir) {
    let after_tap = (trees.len() > 1).then(|| trees.split_off(1));
    let fake = Arc::new(FakeDevice::new(trees).lacking(Capabilities::FRAMES));
    if let Some(next) = after_tap {
        fake.on_gesture(move |_| Some(next.clone()));
    }
    if let Some(reply) = logs {
        fake.answer_logs(reply);
    }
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

fn tap(text: &str) -> Value {
    json!({"action": {"kind": "tap", "target": {"text": text}}})
}

fn log_reads(fake: &FakeDevice) -> Vec<Call> {
    fake.calls()
        .into_iter()
        .filter(|c| matches!(c, Call::Logs(..)))
        .collect()
}

fn crashed() -> LogReply {
    LogReply {
        text: String::new(),
        crash: Some(CRASH.into()),
        pid: None,
    }
}

#[tokio::test(start_paused = true)]
async fn a_tap_that_crashes_the_app_says_so_in_its_reply() {
    let (d, fake, _home) = setup(
        vec![
            screen("com.example", "Crash"),
            screen("com.launcher", "Apps"),
        ],
        Some(crashed()),
    );
    ok(&d, "snapshot", json!({})).await;
    let r = ok(&d, "act", tap("Crash")).await;
    assert_eq!(r["crashed"], json!({"app": "com.example", "what": CRASH}));
    assert_eq!(
        log_reads(&fake),
        [Call::Logs(AppId("com.example".into()), true)]
    );
}

#[tokio::test(start_paused = true)]
async fn logs_returns_the_last_lines_of_the_app_in_front_and_its_crash() {
    let text: String = (1..=50)
        .map(|n| format!("I/Example( 222): line {n}\n"))
        .collect();
    let (d, fake, _home) = setup(
        vec![screen("com.example", "One")],
        Some(LogReply {
            text,
            crash: Some(CRASH.into()),
            pid: None,
        }),
    );
    let r = ok(&d, "logs", json!({})).await;
    assert_eq!(r["app"], "com.example");
    assert_eq!(r["crash"], CRASH);
    assert_eq!(r["omitted"], 30);
    let output = r["output"].as_str().unwrap();
    assert_eq!(output.lines().count(), 20, "{output}");
    assert!(output.starts_with("I/Example( 222): line 31\n"), "{output}");
    assert!(output.ends_with("I/Example( 222): line 50"), "{output}");
    assert_eq!(
        log_reads(&fake),
        [Call::Logs(AppId("com.example".into()), false)]
    );
    let r = ok(&d, "logs", json!({"head": 0})).await;
    assert_eq!(r["omitted"], 0);
    assert_eq!(r["output"].as_str().unwrap().lines().count(), 50);
    let r = ok(&d, "logs", json!({"grep": "line 7|line 49", "head": 0})).await;
    assert_eq!(
        r["output"],
        "I/Example( 222): line 7\nI/Example( 222): line 49"
    );
}
