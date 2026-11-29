use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use phonedriver::daemon::progress::after_a_second;
use phonedriver::daemon::{Config, Daemon, DeviceSource, Listed, socket};
use phonedriver_core::device::{Capabilities, Device};
use phonedriver_core::error::Error;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

static ONE_AT_A_TIME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// A device whose connect is as slow and says nothing.
const QUIET: &str = "fake:quiet";

struct Slow(Duration);

#[async_trait]
impl DeviceSource for Slow {
    async fn list(&self) -> Result<Vec<Listed>, Error> {
        Ok(["fake:1", QUIET]
            .map(|id| Listed {
                id: id.into(),
                model: "Fake".into(),
                os: None,
                tier: "fake".into(),
                capabilities: Capabilities::all(),
            })
            .to_vec())
    }

    async fn connect(&self, id: &str) -> Result<Arc<dyn Device>, Error> {
        if id == QUIET {
            tokio::time::sleep(self.0).await;
        } else {
            after_a_second(
                || "starting the fake runner".into(),
                tokio::time::sleep(self.0),
            )
            .await;
        }
        Err(Error::DeviceGone { id: id.into() })
    }
}

async fn lines_for(slow: Duration, progress: bool) -> Vec<Value> {
    let (lines, _) = lines_of_two(slow, progress, false).await;
    lines
}

/// What the call to the slow device was sent, and with `beside` what a second connection was sent while it waited on
/// the quiet device at the same time.
async fn lines_of_two(slow: Duration, progress: bool, beside: bool) -> (Vec<Value>, Vec<Value>) {
    let _alone = ONE_AT_A_TIME.lock().await;
    let home = tempfile::tempdir().unwrap();
    let path = test_socket(home.path(), "d.sock");
    let daemon = Daemon::new(
        Arc::new(Slow(slow)),
        Config {
            home: home.path().to_path_buf(),
        },
    );
    let listener = socket::listen(&path).await.unwrap();
    tokio::spawn(daemon.serve_on(listener));
    let asks = |device: &'static str, session: &'static str| {
        let path = path.clone();
        async move {
            let stream = socket::connect(&path).await.unwrap();
            let (read, mut write) = tokio::io::split(stream);
            let mut lines = BufReader::new(read).lines();
            let send = |id: u64, method: &str, params: Value| {
                let line = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
                format!("{line}\n")
            };
            write
                .write_all(
                    send(
                        1,
                        "hello",
                        json!({"version": env!("CARGO_PKG_VERSION"), "client": "cli", "progress": progress}),
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
            lines.next_line().await.unwrap().unwrap();
            write
                .write_all(
                    send(2, "snapshot", json!({"session": session, "device": device})).as_bytes(),
                )
                .await
                .unwrap();
            let mut out = Vec::new();
            while let Some(line) = lines.next_line().await.unwrap() {
                let v: Value = serde_json::from_str(&line).unwrap();
                let reply = v["id"] == json!(2);
                out.push(v);
                if reply {
                    break;
                }
            }
            out
        }
    };
    if beside {
        tokio::join!(asks("fake:1", "s"), asks(QUIET, "other"))
    } else {
        (asks("fake:1", "s").await, Vec::new())
    }
}

#[tokio::test]
async fn a_slow_step_sends_a_progress_line_before_the_reply_to_a_client_that_asked() {
    let lines = lines_for(Duration::from_millis(1300), true).await;
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert_eq!(lines[0]["method"], json!("progress"));
    assert_eq!(
        lines[0]["params"]["message"],
        json!("starting the fake runner")
    );
    assert!(lines[0].get("id").is_none());
    assert_eq!(lines[1]["id"], json!(2));
}

#[tokio::test]
async fn a_client_that_did_not_ask_gets_only_the_reply() {
    let lines = lines_for(Duration::from_millis(1300), false).await;
    assert_eq!(lines.len(), 1, "{lines:?}");
}

#[tokio::test]
async fn a_line_about_one_call_is_not_sent_to_a_call_that_waits_on_another_device() {
    let (slow, quiet) = lines_of_two(Duration::from_millis(1300), true, true).await;
    assert_eq!(slow.len(), 2, "{slow:?}");
    assert_eq!(quiet.len(), 1, "{quiet:?}");
    assert_eq!(quiet[0]["id"], json!(2));
}

#[tokio::test]
async fn a_fast_step_says_nothing() {
    let lines = lines_for(Duration::from_millis(10), true).await;
    assert_eq!(lines.len(), 1, "{lines:?}");
}

/// A page sees what a call waits for in the daemon's own words, whether or not the agent's client asked for them.
#[tokio::test]
async fn a_watcher_is_told_the_progress_line_of_a_call_with_its_session() {
    let _alone = ONE_AT_A_TIME.lock().await;
    let home = tempfile::tempdir().unwrap();
    let path = test_socket(home.path(), "w.sock");
    let daemon = Daemon::new(
        Arc::new(Slow(Duration::from_millis(1300))),
        Config {
            home: home.path().to_path_buf(),
        },
    );
    let listener = socket::listen(&path).await.unwrap();
    tokio::spawn(daemon.serve_on(listener));
    let line = |id: u64, method: &str, params: Value| {
        format!(
            "{}\n",
            json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
        )
    };
    let hello = json!({"version": env!("CARGO_PKG_VERSION"), "client": "cli"});
    let watcher = socket::connect(&path).await.unwrap();
    let (read, mut write) = tokio::io::split(watcher);
    let mut seen = BufReader::new(read).lines();
    write
        .write_all(line(1, "hello", hello.clone()).as_bytes())
        .await
        .unwrap();
    seen.next_line().await.unwrap().unwrap();
    write
        .write_all(line(2, "watch", json!({"session": "page"})).as_bytes())
        .await
        .unwrap();
    seen.next_line().await.unwrap().unwrap();
    let agent = socket::connect(&path).await.unwrap();
    let (agent_read, mut agent_write) = tokio::io::split(agent);
    let mut replies = BufReader::new(agent_read).lines();
    agent_write
        .write_all(line(1, "hello", hello).as_bytes())
        .await
        .unwrap();
    replies.next_line().await.unwrap().unwrap();
    agent_write
        .write_all(line(2, "snapshot", json!({"session": "s", "device": "fake:1"})).as_bytes())
        .await
        .unwrap();
    let said = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let v: Value = serde_json::from_str(&seen.next_line().await.unwrap().unwrap()).unwrap();
            if v["params"]["kind"] == "progress" {
                return v["params"].clone();
            }
        }
    })
    .await
    .expect("the page was told no progress line in 10 s");
    assert_eq!(said["session"], json!("s"));
    assert_eq!(said["message"], json!("starting the fake runner"));
    let reply: Value = serde_json::from_str(&replies.next_line().await.unwrap().unwrap()).unwrap();
    assert_eq!(
        reply["id"],
        json!(2),
        "the agent's client did not ask for progress lines: {reply}"
    );
}

fn test_socket(home: &std::path::Path, name: &str) -> std::path::PathBuf {
    if cfg!(windows) {
        let scope = home.file_name().unwrap().to_string_lossy();
        std::path::PathBuf::from(format!(
            r"\\.\pipe\phonedriver-test-{}-{scope}-{name}",
            std::process::id()
        ))
    } else {
        home.join("run").join(name)
    }
}
