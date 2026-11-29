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

fn streaming() -> (Arc<FakeDevice>, Arc<dyn phonedriver_core::device::Device>) {
    let fake = Arc::new(FakeDevice::new(vec![tree(&["One", "Two"])]).streaming());
    (fake.clone(), fake)
}

fn unit(
    pts: u64,
    config: bool,
    keyframe: bool,
    data: &[u8],
) -> phonedriver_core::device::VideoUnit {
    phonedriver_core::device::VideoUnit {
        pts_us: pts,
        config,
        keyframe,
        data: data.to_vec(),
    }
}

impl Conn {
    async fn note(&mut self, method: &str) -> Value {
        loop {
            let v = self.line().await;
            if v["method"] == method {
                return v["params"].clone();
            }
        }
    }
}

#[tokio::test]
async fn a_watcher_is_sent_the_devices_h264_units_as_the_device_makes_them() {
    let (fake, device) = streaming();
    let s = served(device).await;
    s.daemon.call("agent", "snapshot", json!({})).await.unwrap();
    let mut screen = Conn::open(&s.path).await;
    let reply = screen.call("video", json!({"device": "fake:1"})).await;
    assert_eq!(reply["result"]["device"], "fake:1", "{reply}");
    assert_eq!(reply["result"]["connected"], true);
    let feeder = tokio::spawn({
        let fake = fake.clone();
        async move {
            loop {
                fake.send_video(unit(0, true, false, &[0, 0, 0, 1, 0x67, 1, 2]));
                fake.send_video(unit(10, false, true, &[0, 0, 0, 1, 0x65, 9]));
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
    });
    let config = screen.note("video").await;
    assert_eq!(config["flags"], 2, "{config}");
    let key = screen.note("video").await;
    feeder.abort();
    assert_eq!(key["flags"], 1);
    assert_eq!(key["pts"], 10);
    assert_eq!(key["data"], "AAAAAWUJ");
}

#[tokio::test]
async fn a_device_nobody_holds_is_connected_only_when_a_person_asks_and_then_yields_to_an_agent() {
    let (fake, device) = streaming();
    let s = served(device).await;
    let mut screen = Conn::open(&s.path).await;
    let looked = screen.call("video", json!({"device": "fake:1"})).await;
    assert_eq!(looked["result"]["connected"], false, "{looked}");
    drop(screen);
    let mut asked = Conn::open(&s.path).await;
    let reply = asked
        .call("video", json!({"device": "fake:1", "attach": true}))
        .await;
    assert_eq!(reply["result"]["connected"], true, "{reply}");
    let list = s.daemon.call("agent", "devices", json!({})).await.unwrap();
    assert_eq!(list[0]["connected"], true);
    s.daemon.call("agent", "act", tap("Two")).await.unwrap();
    let feeder = tokio::spawn({
        let fake = fake.clone();
        async move {
            loop {
                fake.send_video(unit(5, false, true, &[1]));
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
    });
    let got = asked.note("video").await;
    feeder.abort();
    assert_eq!(got["pts"], 5, "{got}");
}

#[tokio::test]
async fn a_screen_nobody_reads_does_not_slow_the_agent_down() {
    let (fake, device) = streaming();
    let s = served(device).await;
    s.daemon.call("agent", "snapshot", json!({})).await.unwrap();
    let mut asleep = Conn::open(&s.path).await;
    asleep.call("video", json!({"device": "fake:1"})).await;
    let flood = tokio::spawn({
        let fake = fake.clone();
        async move {
            for i in 0..30_000u64 {
                fake.send_video(unit(i, false, i % 50 == 0, &[7u8; 2000]));
                if i % 100 == 0 {
                    tokio::task::yield_now().await;
                }
            }
        }
    });
    let began = Instant::now();
    for _ in 0..500 {
        s.daemon.call("agent", "snapshot", json!({})).await.unwrap();
    }
    flood.await.unwrap();
    let with = began.elapsed() / 500;
    let quiet = served(fake_streaming_alone()).await;
    quiet
        .daemon
        .call("agent", "snapshot", json!({}))
        .await
        .unwrap();
    let began = Instant::now();
    for _ in 0..500 {
        quiet
            .daemon
            .call("agent", "snapshot", json!({}))
            .await
            .unwrap();
    }
    let without = began.elapsed() / 500;
    assert!(
        with < without * 3 + Duration::from_micros(500),
        "per call: {with:?} with a screen nobody reads, {without:?} without"
    );
}

fn fake_streaming_alone() -> Arc<dyn phonedriver_core::device::Device> {
    streaming().1
}

/// A device that, like the phone's agent, takes one connection at a time: a second is refused while the first is
/// still held by anyone in the daemon.
struct OneConnection {
    given: std::sync::Mutex<std::sync::Weak<FakeDevice>>,
}

#[async_trait::async_trait]
impl phonedriver::daemon::DeviceSource for OneConnection {
    async fn list(&self) -> Result<Vec<phonedriver::daemon::Listed>, phonedriver_core::error::Error> {
        OneDevice(fake_streaming_alone()).list().await
    }
    async fn connect(
        &self,
        id: &str,
    ) -> Result<Arc<dyn phonedriver_core::device::Device>, phonedriver_core::error::Error> {
        let mut given = self.given.lock().unwrap();
        if given.upgrade().is_some() {
            return Err(phonedriver_core::error::Error::Refused {
                detail: format!("lane {id} is already open from this daemon"),
            });
        }
        let device = Arc::new(FakeDevice::new(vec![tree(&["One", "Two"])]).streaming());
        *given = Arc::downgrade(&device);
        Ok(device)
    }
}

#[tokio::test]
async fn a_screen_on_the_page_lets_go_of_a_connection_the_agent_released() {
    let s = served_with(Arc::new(OneConnection {
        given: std::sync::Mutex::new(std::sync::Weak::new()),
    }))
    .await;
    s.daemon.call("agent", "snapshot", json!({})).await.unwrap();
    let mut screen = Conn::open(&s.path).await;
    let reply = screen.call("video", json!({"device": "fake:1"})).await;
    assert_eq!(reply["result"]["connected"], true, "{reply}");
    tokio::time::sleep(Duration::from_millis(100)).await;
    s.daemon.call("agent", "release", json!({})).await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    let again = s.daemon.call("agent", "snapshot", json!({})).await;
    assert!(again.is_ok(), "the next call after a release: {again:?}");
}
