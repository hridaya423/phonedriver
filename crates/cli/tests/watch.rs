use std::sync::Arc;
use std::time::Duration;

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
