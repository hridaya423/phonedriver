use std::sync::Arc;
use std::time::{Duration, Instant};

use phonedriver::daemon::{Config, Daemon, socket};
use phonedriver_core::testing::FakeDevice;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, ReadHalf, WriteHalf};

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

    /// A connection that presents the daemon's human token, as the live page does (decision D1160).
    async fn page(s: &Served) -> Conn {
        let mut conn = Conn::open(&s.path).await;
        conn.call("hello", json!({"version": env!("CARGO_PKG_VERSION"), "client": "live", "human": s.daemon.human_token()}))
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

impl Served {
    pub(crate) fn home(&self) -> &std::path::Path {
        self._home.path()
    }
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
    let line = ended["lines"][0].as_str().unwrap();
    assert_eq!(line.split(" · ").next(), got["summary"].as_str(), "{ended}");
    assert!(
        line.contains(" · "),
        "the outcome the CLI prints is on the line: {ended}"
    );
    assert_eq!(ended["lines"].as_array().unwrap().len(), 1, "{ended}");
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
    let began = std::time::Instant::now();
    while s.daemon.watched() && began.elapsed() < Duration::from_secs(5) {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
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

/// Sends `video` with `binary` on a connection of its own and returns the reply and the connection, from which the
/// raw frames are read.
async fn binary_video(
    path: &std::path::Path,
    device: &str,
) -> (
    Value,
    BufReader<ReadHalf<socket::Stream>>,
    WriteHalf<socket::Stream>,
) {
    let (read, mut write) = tokio::io::split(socket::connect(path).await.unwrap());
    let mut read = BufReader::new(read);
    let mut reply = String::new();
    for line in [
        json!({"jsonrpc": "2.0", "id": 1, "method": "hello", "params": {"version": env!("CARGO_PKG_VERSION"), "client": "live"}}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "video", "params": {"device": device, "binary": true}}),
    ] {
        write
            .write_all(format!("{line}\n").as_bytes())
            .await
            .unwrap();
        reply.clear();
        tokio::time::timeout(Duration::from_secs(10), read.read_line(&mut reply))
            .await
            .expect("the daemon said nothing for 10 s")
            .unwrap();
    }
    (serde_json::from_str(&reply).unwrap(), read, write)
}

/// One raw frame: a big endian u32 length of the rest, a flags byte, the time in microseconds (u64, big endian),
/// then the bytes.
async fn raw_frame(read: &mut BufReader<ReadHalf<socket::Stream>>) -> (u8, u64, Vec<u8>) {
    tokio::time::timeout(Duration::from_secs(10), async {
        let len = read.read_u32().await.unwrap() as usize;
        assert!((9..1 << 20).contains(&len), "a frame of {len} bytes");
        let flags = read.read_u8().await.unwrap();
        let pts = read.read_u64().await.unwrap();
        let mut data = vec![0; len - 9];
        read.read_exact(&mut data).await.unwrap();
        (flags, pts, data)
    })
    .await
    .expect("no frame within 10 s")
}

#[tokio::test]
async fn a_watcher_that_asks_for_binary_video_is_sent_the_units_as_raw_frames_after_the_reply() {
    let (fake, device) = streaming();
    let s = served(device).await;
    s.daemon.call("agent", "snapshot", json!({})).await.unwrap();
    let (reply, mut read, _write) = binary_video(&s.path, "fake:1").await;
    assert_eq!(reply["result"]["binary"], true, "{reply}");
    assert_eq!(reply["result"]["connected"], true, "{reply}");
    let large: Vec<u8> = (0..70_000u32).map(|i| (i % 251) as u8).collect();
    let feeder = tokio::spawn({
        let (fake, large) = (fake.clone(), large.clone());
        async move {
            loop {
                fake.send_video(unit(0, true, false, &[0, 0, 0, 1, 0x67, b'\n', 0]));
                fake.send_video(unit(0x0102_0304_0506, false, true, &large));
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
    });
    let config = raw_frame(&mut read).await;
    assert_eq!(config, (2, 0, vec![0, 0, 0, 1, 0x67, b'\n', 0]));
    let key = raw_frame(&mut read).await;
    feeder.abort();
    assert_eq!((key.0, key.1), (1, 0x0102_0304_0506));
    assert!(key.2 == large, "{} bytes", key.2.len());
}

#[tokio::test]
async fn a_binary_screen_of_a_device_with_no_stream_is_its_picture_as_it_is() {
    let s = served(Arc::new(
        FakeDevice::new(vec![tree(&["One"])]).with_screenshot(phonedriver_core::device::Image {
            format: phonedriver_core::device::ImageFormat::Jpeg,
            width: 360,
            height: 800,
            bytes: vec![0xff, 0xd8, 0xff, 0xd9],
        }),
    ))
    .await;
    s.daemon.call("agent", "snapshot", json!({})).await.unwrap();
    let (reply, mut read, _write) = binary_video(&s.path, "fake:1").await;
    assert_eq!(reply["result"]["binary"], true, "{reply}");
    assert_eq!(
        raw_frame(&mut read).await,
        (8, 0, vec![0xff, 0xd8, 0xff, 0xd9])
    );
}

#[tokio::test]
async fn a_binary_screen_that_is_refused_stays_a_json_connection() {
    let s = served(fake(&["One"])).await;
    let (reply, mut read, mut write) = binary_video(&s.path, "android:not-there").await;
    assert!(reply["error"]["code"].is_i64(), "{reply}");
    let line = json!({"jsonrpc": "2.0", "id": 3, "method": "devices", "params": {}});
    write
        .write_all(format!("{line}\n").as_bytes())
        .await
        .unwrap();
    let mut next = String::new();
    tokio::time::timeout(Duration::from_secs(10), read.read_line(&mut next))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&next).unwrap()["id"],
        3,
        "{next}"
    );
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
    async fn list(
        &self,
    ) -> Result<Vec<phonedriver::daemon::Listed>, phonedriver_core::error::Error> {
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

async fn agent_with_progress(path: &std::path::Path) -> Conn {
    let mut agent = Conn::open(path).await;
    agent
        .call(
            "hello",
            json!({"version": env!("CARGO_PKG_VERSION"), "client": "cli", "progress": true, "session": "agent"}),
        )
        .await;
    agent
}

fn touch(x: f64, y: f64) -> Value {
    json!({"device": "fake:1", "input": {"kind": "touch", "path": [[x, y, 0.0]]}})
}

#[tokio::test]
async fn a_person_who_takes_the_phone_over_plays_on_it_and_the_agent_waits_until_they_hand_it_back()
{
    let fake = Arc::new(FakeDevice::new(vec![tree(&["One", "Two"])]));
    let s = served(fake.clone()).await;
    s.daemon.call("agent", "snapshot", json!({})).await.unwrap();
    let mut page = Conn::page(&s).await;
    let took = page
        .call(
            "takeover",
            json!({"device": "fake:1", "on": true, "session": "person"}),
        )
        .await;
    assert_eq!(took["result"]["taken"], true, "{took}");
    let mut p = touch(0.25, 0.5);
    p["session"] = json!("person");
    let played = page.call("person", p).await;
    assert!(played["error"].is_null(), "{played}");
    let gestures = |f: &FakeDevice| {
        f.calls()
            .into_iter()
            .filter(|c| matches!(c, phonedriver_core::testing::Call::Gesture(_)))
            .count()
    };
    assert_eq!(gestures(&fake), 1);
    let mut agent = agent_with_progress(&s.path).await;
    let asked = agent
        .send(
            "act",
            json!({"action": {"kind": "tap", "target": {"text": "Two"}}, "session": "agent"}),
        )
        .await;
    let note = agent.note("progress").await;
    assert!(
        note["message"]
            .as_str()
            .is_some_and(|m| m.contains("a person has taken this phone over")),
        "{note}"
    );
    let early = tokio::time::timeout(Duration::from_millis(400), agent.line()).await;
    assert!(
        early.is_err(),
        "the agent's call ended while the person had the phone: {early:?}"
    );
    assert_eq!(gestures(&fake), 1, "the agent's tap waited");
    page.call(
        "takeover",
        json!({"device": "fake:1", "on": false, "session": "person"}),
    )
    .await;
    let reply = loop {
        let v = agent.line().await;
        if v["id"] == json!(asked) {
            break v;
        }
    };
    assert_eq!(
        reply["error"]["data"]["code_name"], "handed_back",
        "{reply}"
    );
    let screen = reply["error"]["data"]["screen"]
        .as_str()
        .unwrap_or_default();
    assert!(
        screen.contains("\"One\"") && screen.contains("\"Two\""),
        "the whole screen: {screen}"
    );
    assert_eq!(
        gestures(&fake),
        1,
        "the call after the hand-back did nothing"
    );
    let again = agent
        .call(
            "act",
            json!({"action": {"kind": "tap", "target": {"text": "Two"}}, "session": "agent"}),
        )
        .await;
    assert!(again["error"].is_null(), "{again}");
    assert_eq!(gestures(&fake), 2);
}

#[tokio::test]
async fn a_call_waiting_for_a_person_that_its_client_cancels_ends_and_sends_nothing() {
    let fake = Arc::new(FakeDevice::new(vec![tree(&["One", "Two"])]));
    let s = served(fake.clone()).await;
    s.daemon.call("agent", "snapshot", json!({})).await.unwrap();
    let mut page = Conn::page(&s).await;
    page.call(
        "takeover",
        json!({"device": "fake:1", "on": true, "session": "person"}),
    )
    .await;
    let mut agent = agent_with_progress(&s.path).await;
    let asked = agent
        .send(
            "act",
            json!({"action": {"kind": "tap", "target": {"text": "Two"}}, "session": "agent"}),
        )
        .await;
    agent.note("progress").await;
    agent
        .write
        .write_all(b"{\"jsonrpc\":\"2.0\",\"method\":\"cancel\"}\n")
        .await
        .unwrap();
    let reply = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let v = agent.line().await;
            if v["id"] == json!(asked) {
                break v;
            }
        }
    })
    .await
    .expect("the cancelled call still waits for the person");
    assert!(!reply["error"].is_null(), "{reply}");
    page.call(
        "takeover",
        json!({"device": "fake:1", "on": false, "session": "person"}),
    )
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        !fake
            .calls()
            .iter()
            .any(|c| matches!(c, phonedriver_core::testing::Call::Gesture(_))),
        "the cancelled tap went out after the hand-back: {:?}",
        fake.calls()
    );
}

#[tokio::test]
async fn a_page_that_closes_hands_the_phone_back() {
    let s = served(fake(&["One", "Two"])).await;
    let mut page = Conn::page(&s).await;
    page.call(
        "takeover",
        json!({"device": "fake:1", "on": true, "session": "person"}),
    )
    .await;
    let mut agent = agent_with_progress(&s.path).await;
    let asked = agent.send("snapshot", json!({"session": "agent"})).await;
    agent.note("progress").await;
    drop(page);
    let reply = loop {
        let v = agent.line().await;
        if v["id"] == json!(asked) {
            break v;
        }
    };
    assert!(
        reply["error"].is_null(),
        "a snapshot after a hand-back runs: {reply}"
    );
}

#[tokio::test]
async fn text_typed_on_the_page_reaches_the_phone_and_no_event_or_trace_holds_it() {
    let fake = Arc::new(FakeDevice::new(vec![field_tree("", false)]));
    let s = served(fake.clone()).await;
    let mut watcher = Conn::open(&s.path).await;
    watcher.call("watch", json!({})).await;
    let mut page = Conn::page(&s).await;
    page.call(
        "takeover",
        json!({"device": "fake:1", "on": true, "session": "person"}),
    )
    .await;
    let typed = "Qz7-hunter2-Lw";
    let r = page
        .call("person", json!({"device": "fake:1", "session": "person", "input": {"kind": "text", "text": typed}}))
        .await;
    assert!(r["error"].is_null(), "{r}");
    assert!(
        fake.calls().iter().any(|c| matches!(c, phonedriver_core::testing::Call::Text(phonedriver_core::device::TextInput::Keystrokes(t)) if t == typed)),
        "{:?}",
        fake.calls()
    );
    page.call(
        "takeover",
        json!({"device": "fake:1", "on": false, "session": "person"}),
    )
    .await;
    let ended = watcher.event("takeover").await;
    assert!(!ended.to_string().contains(typed));
    let ended = watcher.event("takeover").await;
    assert_eq!(ended["on"], false, "{ended}");
    for file in walk(s._home.path()) {
        let Ok(bytes) = std::fs::read(&file) else {
            continue;
        };
        let text = String::from_utf8_lossy(&bytes).to_string();
        assert!(
            !text.contains(typed),
            "{} holds the typed text",
            file.display()
        );
    }
}

fn code_tree(code: &str) -> phonedriver_core::raw::RawTree {
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}}],"nodes":[
        {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},
        {{"p":0,"w":1,"cls":"android.widget.EditText","text":"{code}","desc":"Verification code","b":[0,100,360,160],"f":"vVeEF","a":["tap","set_text"]}},
        {{"p":0,"w":1,"cls":"android.widget.Button","text":"Verify","b":[0,300,360,360],"f":"vVe","a":["tap"]}}]}}"#
    );
    phonedriver_core::raw::RawTree::from_android_json(
        &json,
        phonedriver_core::geometry::Scale { density: 1.0 },
    )
    .unwrap()
}

#[tokio::test]
async fn a_code_a_person_typed_while_holding_the_phone_is_in_no_reply_after_the_hand_back() {
    let fake = Arc::new(FakeDevice::new(vec![code_tree("")]));
    fake.on_text(|t| {
        let phonedriver_core::device::TextInput::Keystrokes(code) = t else {
            return None;
        };
        Some(vec![code_tree(code)])
    });
    let s = served(fake.clone()).await;
    let d = &s.daemon;
    d.call("agent", "snapshot", json!({})).await.unwrap();
    d.call("page", "takeover", json!({"device": "fake:1", "on": true}))
        .await
        .unwrap();
    d.call(
        "page",
        "person",
        json!({"device": "fake:1", "input": {"kind": "text", "text": "482913"}}),
    )
    .await
    .unwrap();
    d.call("page", "takeover", json!({"device": "fake:1", "on": false}))
        .await
        .unwrap();
    let handed = d.call("agent", "act", tap("Verify")).await.unwrap_err();
    let handed = format!("{handed:?}");
    assert!(handed.contains("Verification code"), "{handed}");
    assert!(!handed.contains("482913"), "{handed}");
    let after = d.call("agent", "snapshot", json!({})).await.unwrap();
    assert!(!after.to_string().contains("482913"), "{after}");
    for file in walk(s._home.path()) {
        let text = String::from_utf8_lossy(&std::fs::read(&file).unwrap_or_default()).to_string();
        assert!(
            !text.contains("482913"),
            "{} holds the code",
            file.display()
        );
    }
}

fn card_code_tree(code: &str) -> phonedriver_core::raw::RawTree {
    let json = format!(
        r#"{{"windows":[{{"id":1,"type":"application","package":"com.example","bounds":[0,0,360,800]}}],"nodes":[
        {{"p":-1,"w":1,"cls":"android.widget.FrameLayout","b":[0,0,360,800],"f":"vVe"}},
        {{"p":0,"w":1,"cls":"android.widget.EditText","text":"{code}","desc":"Security code","b":[0,100,360,160],"f":"vVeEF","a":["tap","set_text"]}},
        {{"p":0,"w":1,"cls":"android.widget.Button","text":"Verify","b":[0,300,360,360],"f":"vVe","a":["tap"]}}]}}"#
    );
    phonedriver_core::raw::RawTree::from_android_json(
        &json,
        phonedriver_core::geometry::Scale { density: 1.0 },
    )
    .unwrap()
}
#[tokio::test]
async fn a_three_character_card_code_a_person_typed_while_holding_the_phone_is_in_no_reply_after_the_hand_back()
 {
    let fake = Arc::new(FakeDevice::new(vec![card_code_tree("")]));
    fake.on_text(|t| {
        let phonedriver_core::device::TextInput::Keystrokes(code) = t else {
            return None;
        };
        Some(vec![card_code_tree(code)])
    });
    let s = served(fake.clone()).await;
    let d = &s.daemon;
    d.call("agent", "snapshot", json!({})).await.unwrap();
    d.call("page", "takeover", json!({"device": "fake:1", "on": true}))
        .await
        .unwrap();
    d.call(
        "page",
        "person",
        json!({"device": "fake:1", "input": {"kind": "text", "text": "7Qz"}}),
    )
    .await
    .unwrap();
    d.call("page", "takeover", json!({"device": "fake:1", "on": false}))
        .await
        .unwrap();
    let handed = d.call("agent", "act", tap("Verify")).await.unwrap_err();
    let handed = format!("{handed:?}");
    assert!(handed.contains("Security code"), "{handed}");
    assert!(
        !handed.contains("7Qz"),
        "the hand-back error holds the code"
    );
    let after = d.call("agent", "snapshot", json!({})).await.unwrap();
    assert!(
        !after.to_string().contains("7Qz"),
        "the snapshot holds the code"
    );
    for file in walk(s._home.path()) {
        let text = String::from_utf8_lossy(&std::fs::read(&file).unwrap_or_default()).to_string();
        assert!(!text.contains("7Qz"), "{} holds the code", file.display());
    }
}

fn walk(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() {
            out.extend(walk(&p));
        } else {
            out.push(p);
        }
    }
    out
}

#[tokio::test]
async fn a_page_is_sent_the_screen_the_agent_was_shown_with_each_elements_line_and_the_command_that_taps_it()
 {
    let s = served(fake(&["One", "Two", "Two"])).await;
    let mut watcher = Conn::open(&s.path).await;
    watcher.call("watch", json!({})).await;
    s.daemon.call("agent", "snapshot", json!({})).await.unwrap();
    let shown = watcher.event("inspect").await;
    assert_eq!(shown["device"], "fake:1", "{shown}");
    assert!(shown["w"].as_f64().unwrap() > 0.0, "{shown}");
    let elements = shown["elements"].as_array().unwrap();
    let one = elements
        .iter()
        .find(|e| e["line"].as_str().unwrap().ends_with("\"One\""))
        .unwrap_or_else(|| panic!("{shown}"));
    assert_eq!(one["tap"], "phonedriver tap \"One\"");
    assert!(one["line"].as_str().unwrap().starts_with('@'), "{one}");
    assert_eq!(one["b"].as_array().unwrap().len(), 4);
    let twos: Vec<&Value> = elements
        .iter()
        .filter(|e| e["line"].as_str().unwrap().ends_with("\"Two\""))
        .collect();
    assert_eq!(twos.len(), 2);
    for two in twos {
        assert_eq!(
            two["tap"],
            format!("phonedriver tap @{}", two["ref"].as_str().unwrap()),
            "a label two elements share is tapped by ref"
        );
    }
    s.daemon.call("agent", "snapshot", json!({})).await.unwrap();
    let again = tokio::time::timeout(Duration::from_millis(400), watcher.event("inspect")).await;
    assert!(again.is_err(), "the same screen was sent twice: {again:?}");
}

#[tokio::test]
async fn a_page_opened_later_is_shown_the_calls_before_it_and_the_screen() {
    let s = served(fake(&["One", "Two"])).await;
    for _ in 0..(phonedriver::daemon::watch::KEPT + 5) {
        s.daemon.call("agent", "act", tap("Two")).await.unwrap();
    }
    s.daemon
        .call("agent", "act", tap("Nowhere"))
        .await
        .unwrap_err();
    let mut late = Conn::open(&s.path).await;
    let reply = late.call("watch", json!({})).await;
    let recent = reply["result"]["recent"].as_array().unwrap();
    assert_eq!(recent.len(), phonedriver::daemon::watch::KEPT, "{reply}");
    let last = recent.last().unwrap();
    assert_eq!(last["ok"], false, "{last}");
    assert_eq!(last["what"], "tap \"Nowhere\"");
    assert_eq!(last["code"], "not_found", "{last}");
    assert!(
        recent[0]["lines"][0]
            .as_str()
            .unwrap()
            .starts_with("tapped"),
        "{}",
        recent[0]
    );
}

#[tokio::test]
async fn a_second_daemon_that_cannot_listen_leaves_the_first_ones_human_token() {
    let s = served(fake(&["One"])).await;
    let file = phonedriver::daemon::human::file(s.home());
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        s.daemon.human_token()
    );
    let second = Daemon::new(
        Arc::new(OneDevice(fake(&["One"]))),
        Config {
            home: s.home().to_path_buf(),
        },
    );
    assert_ne!(second.human_token(), s.daemon.human_token());
    assert!(
        second.serve(s.path.clone()).await.is_err(),
        "a second daemon listened where one already does"
    );
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        s.daemon.human_token(),
        "the daemon that lost the socket replaced the token of the one that holds it"
    );
    let mut page = Conn::page(&s).await;
    page.call("watch", json!({})).await;
    let took = page
        .call(
            "takeover",
            json!({"device": "fake:1", "on": true, "session": "person"}),
        )
        .await;
    assert!(took["error"].is_null(), "{took}");
}

#[tokio::test]
async fn a_question_ends_when_the_last_page_closes_though_another_watcher_stays() {
    let s = served(fake(&["One"])).await;
    let mut other = Conn::open(&s.path).await;
    other.call("watch", json!({})).await;
    let mut page = Conn::page(&s).await;
    page.call("watch", json!({})).await;
    let daemon = s.daemon.clone();
    let waiting = tokio::spawn(async move {
        daemon
            .call(
                "mcp-1",
                "approval_ask",
                json!({"label": "Pay €49", "category": "payment"}),
            )
            .await
            .unwrap()
    });
    page.event("approval").await;
    drop(page);
    let got = tokio::time::timeout(Duration::from_secs(5), waiting)
        .await
        .expect("the question stayed open after the last page closed")
        .unwrap();
    assert_eq!(got["answer"], "nobody");
    other.call("watch", json!({})).await;
}
