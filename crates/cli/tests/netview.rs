use std::sync::Arc;

use async_trait::async_trait;
use phonedriver::daemon::{Config, Daemon, DeviceSource, Listed};
use phonedriver_core::device::{Capabilities, Device, DeviceCore};
use phonedriver_core::error::Error;
use phonedriver_core::geometry::Scale;
use phonedriver_core::raw::RawTree;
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
    RawTree::from_android_json(
        r#"{"windows":[{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}],"nodes":[
        {"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"},
        {"p":0,"w":1,"cls":"android.widget.Button","text":"Connect","b":[0,100,360,160],"f":"vVe","a":["tap"]}]}"#,
        Scale { density: 1.0 },
    )
    .unwrap()
}

fn setup() -> (Arc<Daemon>, Arc<FakeDevice>, tempfile::TempDir) {
    let fake = Arc::new(FakeDevice::new(vec![screen()]).lacking(Capabilities::FRAMES));
    fake.install(&[("com.example", "Example")]);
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

fn traces(home: &tempfile::TempDir) -> String {
    let mut all = String::new();
    for entry in std::fs::read_dir(home.path().join("traces"))
        .into_iter()
        .flatten()
        .flatten()
    {
        all += &std::fs::read_to_string(entry.path()).unwrap_or_default();
    }
    all
}

#[tokio::test(start_paused = true)]
async fn a_secret_given_while_a_log_wait_is_pending_is_masked_in_that_waits_reply_and_trace() {
    let (d, fake, home) = setup();
    fake.answer_log_lines(&["I/App( 1): token s3cr3t-c8-value"]);
    fake.log_wait_takes(std::time::Duration::from_millis(1500));
    let waiting = {
        let d = d.clone();
        tokio::spawn(async move {
            d.call(
                "a",
                "wait",
                json!({"condition": {"log": {"pattern": "token"}}}),
            )
            .await
        })
    };
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let typed = {
        let d = d.clone();
        tokio::spawn(async move {
            d.call(
                "b",
                "shell",
                json!({"command": "s3cr3t-c8-value", "secret": true, "settle": false, "share": true}),
            )
            .await
        })
    };
    let r = waiting.await.unwrap().unwrap();
    let _ = typed.await.unwrap();
    assert_eq!(r["summary"], "log line: I/App( 1): token •••", "{r}");
    let trace = traces(&home);
    assert!(!trace.contains("s3cr3t-c8-value"), "{trace}");
}

#[tokio::test(start_paused = true)]
async fn a_log_line_is_masked_before_it_is_cut_so_no_part_of_a_secret_comes_back() {
    let (d, fake, _home) = setup();
    let secret = "ABCDEFGHIJ-secret-tail-0123";
    ok(
        &d,
        "shell",
        json!({"command": secret, "secret": true, "settle": false}),
    )
    .await;
    let line = format!("I/App( 1): token {}{secret}", "x".repeat(373));
    assert_eq!(line.chars().count(), 417);
    fake.answer_log_lines(&[&line]);
    let r = ok(
        &d,
        "wait",
        json!({"condition": {"log": {"pattern": "token"}}}),
    )
    .await;
    let summary = r["summary"].as_str().unwrap();
    assert!(summary.ends_with("xx•••"), "{summary}");
    assert!(!summary.contains("ABC"), "{summary}");
}
