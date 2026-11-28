use std::sync::Arc;
use std::time::{Duration, Instant};

use phonedriver::daemon::{Config, Daemon, socket};
use phonedriver_core::testing::FakeDevice;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, ReadHalf, WriteHalf};

use crate::fakes::{OneDevice, field_tree, tree};

struct Conn {
    read: tokio::io::Lines<BufReader<ReadHalf<socket::Stream>>>,
    write: WriteHalf<socket::Stream>,
    next: u64,
}

impl Conn {
    async fn open(path: &std::path::Path) -> Conn {
        let (read, write) = tokio::io::split(socket::connect(path).await.unwrap());
        let mut conn = Conn {
            read: BufReader::new(read).lines(),
            write,
            next: 1,
        };
        conn.call(
            "hello",
            json!({"version": env!("CARGO_PKG_VERSION"), "client": "live"}),
        )
        .await;
        conn
    }

    async fn send(&mut self, method: &str, params: Value) -> u64 {
        let id = self.next;
        self.next += 1;
        let line = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        self.write
            .write_all(format!("{line}\n").as_bytes())
            .await
            .unwrap();
        id
    }

    async fn call(&mut self, method: &str, params: Value) -> Value {
        let id = self.send(method, params).await;
        loop {
            let v = self.line().await;
            if v["id"] == json!(id) {
                return v;
            }
        }
    }

    async fn line(&mut self) -> Value {
        let line = tokio::time::timeout(Duration::from_secs(10), self.read.next_line())
            .await
            .expect("the daemon said nothing for 10 s")
            .unwrap()
            .expect("the daemon closed the connection");
        serde_json::from_str(&line).unwrap()
    }

    async fn event(&mut self, kind: &str) -> Value {
        loop {
            let v = self.line().await;
            if v["method"] == "watch" && v["params"]["kind"] == kind {
                return v["params"].clone();
            }
        }
    }
}

pub(crate) struct Served {
    pub(crate) daemon: Arc<Daemon>,
    pub(crate) path: std::path::PathBuf,
    _home: tempfile::TempDir,
}

pub(crate) async fn served(device: Arc<dyn phonedriver_core::device::Device>) -> Served {
    served_with(Arc::new(OneDevice(device))).await
}

pub(crate) async fn served_with(source: Arc<dyn phonedriver::daemon::DeviceSource>) -> Served {
    let home = tempfile::tempdir().unwrap();
    let path = if cfg!(windows) {
        let scope = home.path().file_name().unwrap().to_string_lossy();
        std::path::PathBuf::from(format!(
            r"\\.\pipe\phonedriver-watch-{}-{scope}",
            std::process::id()
        ))
    } else {
        home.path().join("run").join("d.sock")
    };
    let daemon = Daemon::new(
        source,
        Config {
            home: home.path().to_path_buf(),
        },
    );
    let listener = socket::listen(&path).await.unwrap();
    tokio::spawn(daemon.clone().serve_on(listener));
    Served {
        daemon,
        path,
        _home: home,
    }
}

pub(crate) fn fake(labels: &[&str]) -> Arc<dyn phonedriver_core::device::Device> {
    Arc::new(FakeDevice::new(vec![tree(labels)]))
}

pub(crate) fn tap(label: &str) -> Value {
    json!({"action": {"kind": "tap", "target": {"text": label}}})
}

#[tokio::test]
async fn a_watcher_is_told_each_action_as_it_starts_and_as_it_ends_with_the_line_the_agent_got() {
    let s = served(fake(&["One", "Two"])).await;
    let mut watcher = Conn::open(&s.path).await;
    let reply = watcher.call("watch", json!({})).await;
    assert_eq!(reply["result"]["devices"][0]["id"], "fake:1", "{reply}");
    let got = s.daemon.call("agent", "act", tap("Two")).await.unwrap();
    let started = watcher.event("action").await;
    assert_eq!(started["phase"], "start", "{started}");
    assert_eq!(started["session"], "agent");
    assert_eq!(started["device"], "fake:1");
    assert_eq!(started["what"], "tap \"Two\"");
    let ended = watcher.event("action").await;
    assert_eq!(ended["phase"], "end", "{ended}");
    assert_eq!(ended["n"], started["n"]);
    assert_eq!(ended["ok"], true);
    assert_eq!(ended["lines"], json!([got["summary"]]));
    assert!(ended["ms"].is_u64());
    assert!(ended["at"]["x"].is_number(), "{ended}");
}

#[tokio::test]
async fn a_failed_call_is_told_with_its_error() {
    let s = served(fake(&["One"])).await;
    let mut watcher = Conn::open(&s.path).await;
    watcher.call("watch", json!({})).await;
    let e = s
        .daemon
        .call("agent", "act", tap("Nothing like this"))
        .await
        .unwrap_err();
    watcher.event("action").await;
    let ended = watcher.event("action").await;
    assert_eq!(ended["ok"], false, "{ended}");
    assert_eq!(
        ended["lines"],
        json!([
            format!("error: {}", e.message),
            format!("hint: {}", e.data["hint"].as_str().unwrap())
        ])
    );
}

#[tokio::test]
async fn typed_secret_text_never_reaches_a_watcher() {
    let s = served(Arc::new(FakeDevice::new(vec![field_tree("", false)]))).await;
    let mut watcher = Conn::open(&s.path).await;
    watcher.call("watch", json!({})).await;
    let secret = "Ty0mW4zR8nB3c";
    s.daemon
        .call(
            "agent",
            "act",
            json!({"action": {"kind": "type", "text": secret, "into": {"text": "Field"}, "secret": true}}),
        )
        .await
        .unwrap();
    s.daemon.call("agent", "snapshot", json!({})).await.unwrap();
    let mut seen = String::new();
    for _ in 0..4 {
        seen.push_str(&watcher.line().await.to_string());
    }
    assert!(seen.contains("\"phase\":\"start\""), "{seen}");
    assert!(seen.contains("secret"), "{seen}");
    assert!(
        !seen.contains(secret),
        "a watcher was told the secret: {seen}"
    );
}

#[tokio::test]
async fn a_watcher_that_never_reads_does_not_slow_the_agent_down() {
    let s = served(fake(&["One"])).await;
    let mut asleep = Conn::open(&s.path).await;
    asleep.call("watch", json!({})).await;
    let time = async |calls: usize| {
        let began = Instant::now();
        for _ in 0..calls {
            s.daemon.call("agent", "snapshot", json!({})).await.unwrap();
        }
        began.elapsed() / calls as u32
    };
    let without = {
        let quiet = served(fake(&["One"])).await;
        let began = Instant::now();
        for _ in 0..3000 {
            quiet
                .daemon
                .call("agent", "snapshot", json!({}))
                .await
                .unwrap();
        }
        began.elapsed() / 3000
    };
    let with = tokio::time::timeout(Duration::from_secs(120), time(3000))
        .await
        .expect("3,000 calls did not finish: a watcher that never reads holds the agent up");
    assert!(
        with < without * 3 + Duration::from_micros(500),
        "per call: {with:?} with a sleeping watcher, {without:?} without"
    );
    drop(asleep);
}

#[tokio::test]
async fn a_watcher_that_fell_behind_is_told_so_and_sent_the_state_again() {
    let s = served(fake(&["One"])).await;
    let mut slow = Conn::open(&s.path).await;
    slow.call("watch", json!({})).await;
    for _ in 0..600 {
        s.daemon.call("agent", "snapshot", json!({})).await.unwrap();
    }
    let told = slow.event("lagged").await;
    assert!(told["missed"].as_u64().unwrap() > 0, "{told}");
    let state = slow.event("devices").await;
    assert_eq!(state["devices"][0]["id"], "fake:1");
}

#[tokio::test]
async fn a_lease_appearing_and_going_is_told() {
    let s = served(fake(&["One"])).await;
    let mut watcher = Conn::open(&s.path).await;
    watcher.call("watch", json!({})).await;
    s.daemon.call("agent", "snapshot", json!({})).await.unwrap();
    let held = loop {
        let e = watcher.event("devices").await;
        if e["devices"][0]["leased_by"] == "agent" {
            break e;
        }
    };
    assert_eq!(held["devices"][0]["id"], "fake:1");
    assert!(held["devices"][0].get("lease_idle_s").is_none());
    s.daemon.call("agent", "release", json!({})).await.unwrap();
    loop {
        let e = watcher.event("devices").await;
        if e["devices"][0]["leased_by"].is_null() {
            break;
        }
    }
}

#[tokio::test]
async fn watch_is_not_something_an_unwatched_daemon_pays_for() {
    let s = served(fake(&["One"])).await;
    assert!(!s.daemon.watched());
    s.daemon.call("agent", "snapshot", json!({})).await.unwrap();
    let mut watcher = Conn::open(&s.path).await;
    watcher.call("watch", json!({})).await;
    assert!(s.daemon.watched());
    drop(watcher);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!s.daemon.watched());
}
