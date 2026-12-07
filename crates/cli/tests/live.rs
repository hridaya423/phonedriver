use std::net::SocketAddr;
use std::time::Duration;

use phonedriver::live;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use crate::watch::{fake, served, tap};

const KEY: &str = "3f9c0a1b2d4e5f60718293a4b5c6d7e8";

async fn page(socket: std::path::PathBuf, human: &str) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(live::serve(listener, socket, KEY.into(), human.into()));
    addr
}

struct Reply {
    status: u16,
    head: String,
    body: String,
}

async fn send(addr: SocketAddr, raw: String) -> Reply {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream.write_all(raw.as_bytes()).await.unwrap();
    let mut out = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(5), stream.read_to_end(&mut out)).await;
    let text = String::from_utf8_lossy(&out).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    Reply {
        status: head
            .split(' ')
            .nth(1)
            .and_then(|s| s.parse().ok())
            .unwrap_or(0),
        head: head.to_string(),
        body: body.to_string(),
    }
}

fn get(path: &str, host: Option<&str>, extra: &str) -> String {
    let host = host.map_or_else(String::new, |h| format!("Host: {h}\r\n"));
    format!("GET {path} HTTP/1.1\r\n{host}{extra}\r\n")
}

fn good_host(addr: SocketAddr) -> String {
    format!("127.0.0.1:{}", addr.port())
}

fn good_origin(addr: SocketAddr) -> String {
    format!("http://127.0.0.1:{}", addr.port())
}

fn post_session(host: &str, origin: Option<&str>, body: &str) -> String {
    let origin = origin.map_or_else(String::new, |o| format!("Origin: {o}\r\n"));
    format!(
        "POST /session HTTP/1.1\r\nHost: {host}\r\n{origin}Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
}

async fn token(addr: SocketAddr) -> String {
    let r = send(
        addr,
        post_session(
            &good_host(addr),
            Some(&good_origin(addr)),
            &json!({"key": KEY}).to_string(),
        ),
    )
    .await;
    assert_eq!(r.status, 200, "{}", r.head);
    serde_json::from_str::<Value>(&r.body).unwrap()["token"]
        .as_str()
        .unwrap()
        .to_string()
}

fn upgrade(token: &str, host: &str, origin: Option<&str>) -> String {
    let origin = origin.map_or_else(String::new, |o| format!("Origin: {o}\r\n"));
    format!(
        "GET /ws?t={token} HTTP/1.1\r\nHost: {host}\r\n{origin}Upgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n"
    )
}

#[tokio::test]
async fn the_page_is_served_at_its_own_address_with_nothing_in_it_that_is_fetched() {
    let addr = page(std::path::PathBuf::from("none"), "").await;
    let r = send(addr, get("/", Some(&good_host(addr)), "")).await;
    assert_eq!(r.status, 200, "{}", r.head);
    assert!(r.head.contains("Content-Type: text/html"), "{}", r.head);
    assert!(
        r.head
            .contains("Content-Security-Policy: default-src 'none'")
    );
    assert!(r.head.contains("connect-src 'self'"));
    assert!(r.head.contains("Cache-Control: no-store"));
    for fetched in ["http:", "https:", "<script src", "@import", "url("] {
        assert!(!r.body.contains(fetched), "the page holds `{fetched}`");
    }
    for (at, _) in r.body.match_indices("<link") {
        let tag = &r.body[at..];
        let tag = &tag[..tag.find('>').unwrap_or(tag.len())];
        assert!(
            tag.contains("href=\"data:"),
            "the page links to an address that is fetched: {tag}"
        );
    }
    assert!(r.body.contains("<link rel=\"icon\""));
    assert!(r.body.contains("prefers-color-scheme"));
}

#[tokio::test]
async fn a_page_that_has_not_been_told_the_phones_yet_says_it_is_looking() {
    let addr = page(std::path::PathBuf::from("none"), "").await;
    let r = send(addr, get("/", Some(&good_host(addr)), "")).await;
    let looking = r
        .body
        .split("<section id=\"looking\"")
        .nth(1)
        .and_then(|rest| rest.split('>').next())
        .unwrap_or_else(|| panic!("the page has no looking-for-phones section"));
    assert!(!looking.contains("hidden"), "{looking}");
    assert!(r.body.contains("Looking for phones"));
    let devices = r
        .body
        .split("function devices(list) {")
        .nth(1)
        .and_then(|rest| rest.split("\n}\n").next())
        .expect("the page has a devices function");
    assert!(
        devices.contains("$(\"looking\").hidden = true"),
        "{devices}"
    );
    assert!(
        r.body
            .contains("$(\"nokey\").hidden = false; $(\"looking\").hidden = true;")
    );
}

#[tokio::test]
async fn the_page_shows_a_persons_turn_by_the_line_the_daemon_says_it_with() {
    let addr = page(std::path::PathBuf::from("none"), "").await;
    let r = send(addr, get("/", Some(&good_host(addr)), "")).await;
    let line = format!("const PERSON = {:?};", phonedriver::client::HANDOFF_LINE);
    assert!(r.body.contains(&line), "the page does not hold `{line}`");
}

#[tokio::test]
async fn a_request_for_another_host_name_is_refused_whatever_it_asks_for() {
    let addr = page(std::path::PathBuf::from("none"), "").await;
    for host in [
        Some("evil.example"),
        Some("evil.example:80"),
        Some("localhost"),
        Some("127.0.0.1"),
        Some("127.0.0.1:1"),
        None,
    ] {
        for path in ["/", "/session", "/ws?t=x"] {
            let r = send(addr, get(path, host, "")).await;
            assert_eq!(r.status, 421, "{host:?} {path}: {}", r.head);
        }
    }
}

#[tokio::test]
async fn a_session_is_given_for_the_key_and_for_nothing_else() {
    let addr = page(std::path::PathBuf::from("none"), "").await;
    let (host, origin) = (good_host(addr), good_origin(addr));
    let right = json!({"key": KEY}).to_string();
    let no_key = send(addr, post_session(&host, Some(&origin), "{}")).await;
    assert_eq!(no_key.status, 401, "{}", no_key.head);
    let not_json = send(addr, post_session(&host, Some(&origin), "key")).await;
    assert_eq!(not_json.status, 401);
    let wrong = json!({"key": "3f9c0a1b2d4e5f60718293a4b5c6d7e9"}).to_string();
    let wrong = send(addr, post_session(&host, Some(&origin), &wrong)).await;
    assert_eq!(wrong.status, 401);
    let short = json!({"key": "3f9c"}).to_string();
    assert_eq!(
        send(addr, post_session(&host, Some(&origin), &short))
            .await
            .status,
        401
    );
    for foreign in [
        Some("http://evil.example"),
        Some("null"),
        Some("http://127.0.0.1:1"),
        None,
    ] {
        let r = send(addr, post_session(&host, foreign, &right)).await;
        assert_eq!(r.status, 403, "origin {foreign:?}: {}", r.head);
    }
    let ok = send(addr, post_session(&host, Some(&origin), &right)).await;
    assert_eq!(ok.status, 200);
    assert_eq!(
        serde_json::from_str::<Value>(&ok.body).unwrap()["token"]
            .as_str()
            .unwrap()
            .len(),
        32
    );
}

#[tokio::test]
async fn the_event_stream_is_refused_without_a_session_and_to_a_page_of_another_origin() {
    let addr = page(std::path::PathBuf::from("none"), "").await;
    let (host, origin) = (good_host(addr), good_origin(addr));
    let t = token(addr).await;
    let none = send(addr, upgrade("", &host, Some(&origin))).await;
    assert_eq!(none.status, 401, "{}", none.head);
    let key_is_not_a_session = send(addr, upgrade(KEY, &host, Some(&origin))).await;
    assert_eq!(key_is_not_a_session.status, 401);
    let wrong = send(
        addr,
        upgrade("00000000000000000000000000000000", &host, Some(&origin)),
    )
    .await;
    assert_eq!(wrong.status, 401);
    for foreign in [Some("http://evil.example"), Some("null"), None] {
        let r = send(addr, upgrade(&t, &host, foreign)).await;
        assert_eq!(r.status, 403, "origin {foreign:?}: {}", r.head);
    }
    let rebound = send(addr, upgrade(&t, "evil.example", Some(&origin))).await;
    assert_eq!(rebound.status, 421);
    let plain = send(
        addr,
        get(
            &format!("/ws?t={t}"),
            Some(&host),
            &format!("Origin: {origin}\r\n"),
        ),
    )
    .await;
    assert_eq!(plain.status, 400);
}

#[tokio::test]
async fn oversize_requests_and_unknown_paths_are_refused() {
    let addr = page(std::path::PathBuf::from("none"), "").await;
    let host = good_host(addr);
    let long = "x".repeat(9000);
    let r = send(addr, get("/", Some(&host), &format!("X-Long: {long}\r\n"))).await;
    assert_eq!(r.status, 431);
    let r = send(
        addr,
        format!(
            "POST /session HTTP/1.1\r\nHost: {host}\r\nOrigin: {}\r\nContent-Length: 5000\r\n\r\n{{}}",
            good_origin(addr)
        ),
    )
    .await;
    assert_eq!(r.status, 413);
    assert_eq!(
        send(addr, get("/nothing", Some(&host), "")).await.status,
        404
    );
    let r = send(addr, format!("DELETE / HTTP/1.1\r\nHost: {host}\r\n\r\n")).await;
    assert_eq!(r.status, 405);
}

async fn frame(stream: &mut TcpStream) -> Value {
    let mut head = [0u8; 2];
    tokio::time::timeout(Duration::from_secs(10), stream.read_exact(&mut head))
        .await
        .expect("the page was told nothing for 10 s")
        .unwrap();
    assert_eq!(head[0], 0x81, "a final text frame");
    assert_eq!(head[1] & 0x80, 0, "a frame to the page is not masked");
    let len = match head[1] & 0x7f {
        126 => {
            let mut b = [0u8; 2];
            stream.read_exact(&mut b).await.unwrap();
            usize::from(u16::from_be_bytes(b))
        }
        n => usize::from(n),
    };
    let mut body = vec![0u8; len];
    stream.read_exact(&mut body).await.unwrap();
    serde_json::from_slice(&body).unwrap()
}

#[tokio::test]
async fn a_page_with_a_session_is_told_the_devices_and_then_what_the_agent_does() {
    let s = served(fake(&["One", "Two"])).await;
    let addr = page(s.path.clone(), s.daemon.human_token()).await;
    let t = token(addr).await;
    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream
        .write_all(upgrade(&t, &good_host(addr), Some(&good_origin(addr))).as_bytes())
        .await
        .unwrap();
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.push(stream.read_u8().await.unwrap());
    }
    let head = String::from_utf8(head).unwrap();
    assert!(head.starts_with("HTTP/1.1 101"), "{head}");
    assert!(
        head.contains("Sec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo="),
        "{head}"
    );
    let first = frame(&mut stream).await;
    assert_eq!(first["kind"], "devices");
    assert_eq!(first["devices"][0]["id"], "fake:1");
    s.daemon.call("agent", "act", tap("Two")).await.unwrap();
    let mut told = Vec::new();
    while told.len() < 2 {
        let e = frame(&mut stream).await;
        if e["kind"] == "action" {
            told.push(e);
        }
    }
    assert_eq!(told[0]["what"], "tap \"Two\"");
    assert_eq!(told[1]["phase"], "end");
    assert!(
        told[1]["lines"][0].as_str().unwrap().starts_with("tapped"),
        "{}",
        told[1]
    );
}

#[tokio::test]
async fn a_daemon_of_another_version_is_not_reported_as_a_daemon_that_stopped() {
    use interprocess::local_socket::traits::tokio::Listener;
    use phonedriver::daemon::rpc::{RpcError, VERSION_MISMATCH, reply};
    use tokio::io::{AsyncBufReadExt, BufReader};
    let home = tempfile::tempdir().unwrap();
    let socket = if cfg!(windows) {
        std::path::PathBuf::from(format!(
            r"\\.\pipe\phonedriver-test-{}-old-daemon",
            std::process::id()
        ))
    } else {
        home.path().join("d.sock")
    };
    let listener = phonedriver::daemon::socket::listen(&socket).await.unwrap();
    tokio::spawn(async move {
        loop {
            let Ok(stream) = listener.accept().await else {
                return;
            };
            tokio::spawn(async move {
                let (read, mut write) = tokio::io::split(stream);
                let mut line = String::new();
                let _ = BufReader::new(read).read_line(&mut line).await;
                let id = serde_json::from_str::<Value>(&line).unwrap()["id"].clone();
                let refused = RpcError::new(
                    VERSION_MISMATCH,
                    "daemon is version 0.1.8, client is 9.9.9",
                    json!({"others": 1, "daemon_version": "0.1.8", "hint": "x"}),
                );
                let _ = write
                    .write_all(format!("{}\n", reply(&id, Err(refused))).as_bytes())
                    .await;
            });
        }
    });
    let addr = page(socket, "").await;
    let t = token(addr).await;
    let mut stream = upgraded(addr, &t).await;
    let told = frame(&mut stream).await;
    assert_eq!(told["kind"], "daemon_gone");
    let reason = told["reason"].as_str().unwrap_or_default();
    assert!(
        reason.contains("daemon is version 0.1.8, client is 9.9.9")
            && reason.contains("`phonedriver daemon stop`"),
        "{told}"
    );
    let r = send(addr, get("/", Some(&good_host(addr)), "")).await;
    assert!(
        r.body.contains("case \"daemon_gone\": gone(e);") && r.body.contains("e.reason"),
        "the page does not show the reason"
    );
}

fn masked_text(text: &str) -> Vec<u8> {
    let mask = [0x12u8, 0x34, 0x56, 0x78];
    let mut out = vec![0x81, 0x80 | text.len() as u8];
    assert!(text.len() < 126);
    out.extend_from_slice(&mask);
    out.extend(text.bytes().enumerate().map(|(i, b)| b ^ mask[i % 4]));
    out
}

#[tokio::test]
async fn a_question_reaches_the_page_and_its_answer_reaches_the_waiting_call() {
    let s = served(fake(&["One"])).await;
    let addr = page(s.path.clone(), s.daemon.human_token()).await;
    let t = token(addr).await;
    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream
        .write_all(upgrade(&t, &good_host(addr), Some(&good_origin(addr))).as_bytes())
        .await
        .unwrap();
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.push(stream.read_u8().await.unwrap());
    }
    assert_eq!(frame(&mut stream).await["kind"], "devices");
    let daemon = s.daemon.clone();
    let waiting = tokio::spawn(async move {
        daemon
            .call(
                "mcp-1",
                "approval_ask",
                json!({"label": "Pay €49", "category": "payment", "why": "spends money", "details": ["Total €49"]}),
            )
            .await
            .unwrap()
    });
    let asked = loop {
        let e = frame(&mut stream).await;
        if e["kind"] == "approval" {
            break e;
        }
    };
    assert_eq!(asked["label"], "Pay €49");
    assert_eq!(asked["device"], "fake:1");
    let answer = json!({"op": "answer", "id": asked["id"], "allow": true}).to_string();
    stream.write_all(&masked_text(&answer)).await.unwrap();
    let got = tokio::time::timeout(Duration::from_secs(10), waiting)
        .await
        .expect("the call was not answered")
        .unwrap();
    assert_eq!(got["answer"], "allow");
    let closed = loop {
        let e = frame(&mut stream).await;
        if e["kind"] == "approval_closed" {
            break e;
        }
    };
    assert_eq!(closed["id"], asked["id"]);
}

#[tokio::test]
async fn a_page_stays_connected_past_the_time_a_request_has_to_arrive() {
    let s = served(fake(&["One", "Two"])).await;
    let addr = page(s.path.clone(), s.daemon.human_token()).await;
    let t = token(addr).await;
    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream
        .write_all(upgrade(&t, &good_host(addr), Some(&good_origin(addr))).as_bytes())
        .await
        .unwrap();
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.push(stream.read_u8().await.unwrap());
    }
    assert_eq!(frame(&mut stream).await["kind"], "devices");
    tokio::time::sleep(std::time::Duration::from_secs(11)).await;
    s.daemon.call("agent", "act", tap("Two")).await.unwrap();
    loop {
        let e = frame(&mut stream).await;
        if e["kind"] == "action" && e["phase"] == "end" {
            break;
        }
    }
}

#[tokio::test]
async fn a_flow_taught_from_the_page_is_saved_from_its_takeover_clicks() {
    let s = served(fake(&["One", "Two"])).await;
    let folder = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(live::serve_in(
        listener,
        s.path.clone(),
        KEY.into(),
        s.daemon.human_token().into(),
        folder.path().to_path_buf(),
    ));
    let t = token(addr).await;
    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream
        .write_all(upgrade(&t, &good_host(addr), Some(&good_origin(addr))).as_bytes())
        .await
        .unwrap();
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.push(stream.read_u8().await.unwrap());
    }
    assert_eq!(frame(&mut stream).await["kind"], "devices");
    for ask in [
        json!({"op": "take", "device": "fake:1", "on": true}),
        json!({"op": "teach", "device": "fake:1", "on": true, "name": "two"}),
    ] {
        stream
            .write_all(&masked_text(&ask.to_string()))
            .await
            .unwrap();
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    let touch = json!({"op": "input", "device": "fake:1", "input": {"kind": "touch", "path": [[0.5, 0.2875, 0.0]]}});
    stream
        .write_all(&masked_text(&touch.to_string()))
        .await
        .unwrap();
    let line = loop {
        let e = frame(&mut stream).await;
        if e["kind"] == "taught" && e["line"] != "watching Fake" {
            break e;
        }
        assert_ne!(e["kind"], "refused", "{e}");
    };
    assert_eq!(line["line"], "  1 tap \"Two\"", "{line}");
    let stop = json!({"op": "teach", "device": "fake:1", "on": false});
    stream
        .write_all(&masked_text(&stop.to_string()))
        .await
        .unwrap();
    let saved = loop {
        let e = frame(&mut stream).await;
        if e["kind"] == "taught" && e["saved"].is_string() {
            break e;
        }
        assert_ne!(e["kind"], "refused", "{e}");
    };
    assert!(
        saved["saved"].as_str().unwrap().starts_with("ok saved"),
        "{saved}"
    );
    let text = std::fs::read_to_string(folder.path().join("two.steps")).unwrap();
    let first: Value = serde_json::from_str(text.lines().next().unwrap()).unwrap();
    assert_eq!(
        first["params"]["action"]["target"],
        json!({"text": "Two", "role": "button"})
    );
}

#[tokio::test]
async fn the_pages_stop_and_resume_reach_the_daemon_and_a_page_that_opens_later_is_told() {
    let s = served(fake(&["One"])).await;
    let addr = page(s.path.clone(), s.daemon.human_token()).await;
    let t = token(addr).await;
    let open = async || {
        let mut stream = TcpStream::connect(addr).await.unwrap();
        stream
            .write_all(upgrade(&t, &good_host(addr), Some(&good_origin(addr))).as_bytes())
            .await
            .unwrap();
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            head.push(stream.read_u8().await.unwrap());
        }
        assert_eq!(frame(&mut stream).await["kind"], "devices");
        stream
    };
    let stopped = async |stream: &mut TcpStream| loop {
        let e = frame(stream).await;
        if e["kind"] == "stopped" {
            break e;
        }
    };
    let mut stream = open().await;
    let stop = json!({"op": "stop", "device": "fake:1", "at": "09:15:00"}).to_string();
    stream.write_all(&masked_text(&stop)).await.unwrap();
    let e = stopped(&mut stream).await;
    assert_eq!(e["stopped"], true, "{e}");
    assert_eq!(e["on"], "page");
    let refused = s.daemon.call("agent", "act", tap("One")).await.unwrap_err();
    assert_eq!(
        refused.message,
        "the person stopped the agent on the live page (09:15:00)"
    );
    let mut later = open().await;
    assert_eq!(stopped(&mut later).await["at"], "09:15:00");
    let resume = json!({"op": "resume", "device": "fake:1"}).to_string();
    stream.write_all(&masked_text(&resume)).await.unwrap();
    assert_eq!(stopped(&mut stream).await["stopped"], false);
    s.daemon.call("agent", "act", tap("One")).await.unwrap();
    let html = get("/", Some(&good_host(addr)), "");
    let served = send(addr, html).await;
    assert!(
        served.body.contains("Stop the agent"),
        "the page has no Stop button"
    );
}

async fn upgraded(addr: SocketAddr, token: &str) -> TcpStream {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream
        .write_all(upgrade(token, &good_host(addr), Some(&good_origin(addr))).as_bytes())
        .await
        .unwrap();
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.push(stream.read_u8().await.unwrap());
    }
    assert!(head.starts_with(b"HTTP/1.1 101"));
    stream
}

/// The next frame to the page: its opcode and payload.
async fn any_frame(stream: &mut TcpStream) -> (u8, Vec<u8>) {
    tokio::time::timeout(Duration::from_secs(10), async {
        let head = stream.read_u8().await.unwrap();
        let len = match stream.read_u8().await.unwrap() {
            126 => usize::from(stream.read_u16().await.unwrap()),
            127 => usize::try_from(stream.read_u64().await.unwrap()).unwrap(),
            n => usize::from(n),
        };
        let mut body = vec![0u8; len];
        stream.read_exact(&mut body).await.unwrap();
        (head & 0x0f, body)
    })
    .await
    .expect("the page was sent nothing for 10 s")
}

#[tokio::test]
async fn a_page_that_views_a_screen_is_sent_the_devices_bytes_in_binary_frames() {
    let fake = std::sync::Arc::new(
        phonedriver_core::testing::FakeDevice::new(vec![crate::fakes::tree(&["One"])]).streaming(),
    );
    let s = served(fake.clone()).await;
    s.daemon.call("agent", "snapshot", json!({})).await.unwrap();
    let addr = page(s.path.clone(), s.daemon.human_token()).await;
    let mut stream = upgraded(addr, &token(addr).await).await;
    assert_eq!(frame(&mut stream).await["kind"], "devices");
    stream
        .write_all(&masked_text(
            &json!({"op": "view", "device": "fake:1"}).to_string(),
        ))
        .await
        .unwrap();
    let large: Vec<u8> = (0..70_000u32).map(|i| (i % 253) as u8).collect();
    let feeder = tokio::spawn({
        let large = large.clone();
        async move {
            loop {
                fake.send_video(phonedriver_core::device::VideoUnit {
                    pts_us: 0x0a0b_0c0d_0e0f,
                    config: false,
                    keyframe: true,
                    data: large.clone(),
                });
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
    });
    let mut no = None;
    let unit = loop {
        let (opcode, body) = any_frame(&mut stream).await;
        if opcode == 1 {
            let said: Value = serde_json::from_slice(&body).unwrap();
            if said["kind"] == "screen" {
                assert_eq!(said["state"], "streaming", "{said}");
                no = said["no"].as_u64();
            }
        } else if opcode == 2 {
            break body;
        }
    };
    feeder.abort();
    assert_eq!(unit[0], 1, "the flags byte: a keyframe");
    assert_eq!(Some(u64::from(unit[1])), no, "the screen's number");
    assert_eq!(unit[2..10], 0x0a0b_0c0d_0e0f_u64.to_be_bytes());
    assert!(unit[10..] == large[..], "{} bytes", unit.len() - 10);
}

async fn upgrade_status(addr: SocketAddr, token: &str) -> u16 {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream
        .write_all(upgrade(token, &good_host(addr), Some(&good_origin(addr))).as_bytes())
        .await
        .unwrap();
    let mut head = [0u8; 12];
    stream.read_exact(&mut head).await.unwrap();
    std::str::from_utf8(&head[9..]).unwrap().parse().unwrap()
}

#[tokio::test]
async fn only_the_64_sessions_used_last_are_still_let_in() {
    let addr = page(std::path::PathBuf::from("none"), "").await;
    let reused = token(addr).await;
    let idle = token(addr).await;
    for _ in 0..62 {
        token(addr).await;
    }
    assert_eq!(upgrade_status(addr, &reused).await, 101, "64 are kept");
    let newest = token(addr).await;
    assert_eq!(
        upgrade_status(addr, &idle).await,
        401,
        "the one unused longest is gone"
    );
    assert_eq!(
        upgrade_status(addr, &reused).await,
        101,
        "a session in use stays"
    );
    assert_eq!(upgrade_status(addr, &newest).await, 101);
}

fn masked_control(first: u8, data: &[u8]) -> Vec<u8> {
    let mask = [0x12u8, 0x34, 0x56, 0x78];
    let mut out = vec![first];
    if data.len() < 126 {
        out.push(0x80 | data.len() as u8);
    } else {
        out.push(0x80 | 126);
        out.extend_from_slice(&(data.len() as u16).to_be_bytes());
    }
    out.extend_from_slice(&mask);
    out.extend(data.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
    out
}

#[tokio::test]
async fn a_control_frame_the_rfc_forbids_closes_the_page_with_a_protocol_error() {
    let s = served(fake(&["One"])).await;
    let addr = page(s.path.clone(), s.daemon.human_token()).await;
    for bad in [masked_control(0x09, b"p"), masked_control(0x89, &[7; 126])] {
        let mut stream = upgraded(addr, &token(addr).await).await;
        assert_eq!(frame(&mut stream).await["kind"], "devices");
        stream.write_all(&bad).await.unwrap();
        let close = loop {
            let (opcode, body) = any_frame(&mut stream).await;
            assert_ne!(opcode, 0xA, "a forbidden ping was answered");
            if opcode == 8 {
                break body;
            }
        };
        assert_eq!(close, 1002u16.to_be_bytes(), "protocol error");
    }
}

async fn served_page() -> String {
    let addr = page(std::path::PathBuf::from("none"), "").await;
    send(addr, get("/", Some(&good_host(addr)), "")).await.body
}

#[tokio::test]
async fn the_page_asks_for_a_flows_name_in_a_dialog_of_its_own_not_a_prompt() {
    let body = served_page().await;
    assert!(!body.contains("prompt("), "window.prompt stops the page");
    assert!(body.contains("<dialog id=\"namer\""));
}

#[tokio::test]
async fn the_page_keeps_a_bounded_memory_of_ended_calls_and_backs_off_when_it_reconnects() {
    let body = served_page().await;
    assert!(body.contains("const ENDED_KEPT = 2000;"));
    assert!(body.contains("const RETRY_MS = [500, 1000, 2000, 5000];"));
    assert!(!body.contains("setTimeout(() => open(token), 1000)"));
}

fn said(opcode: u8, body: &[u8]) -> Value {
    if opcode == 1 {
        serde_json::from_slice(body).unwrap()
    } else {
        Value::Null
    }
}

async fn view(stream: &mut TcpStream) {
    assert_eq!(frame(stream).await["kind"], "devices");
    stream
        .write_all(&masked_text(
            &json!({"op": "view", "device": "fake:1"}).to_string(),
        ))
        .await
        .unwrap();
}

/// A device with no video stream (an iOS Simulator, an iPhone) is shown as pictures several times a second, and the
/// page is told that this screen is snapshots (decision D1178).
#[tokio::test]
async fn a_screen_without_video_is_sent_pictures_several_times_a_second_and_says_so() {
    let device = phonedriver_core::testing::FakeDevice::new(vec![crate::fakes::tree(&["One"])])
        .with_screenshot(phonedriver_core::device::Image {
            width: 1,
            height: 1,
            format: phonedriver_core::device::ImageFormat::Png,
            bytes: vec![0x89, 0x50, 0x4e, 0x47],
        });
    let s = served(std::sync::Arc::new(device)).await;
    s.daemon.call("agent", "snapshot", json!({})).await.unwrap();
    let addr = page(s.path.clone(), s.daemon.human_token()).await;
    let mut stream = upgraded(addr, &token(addr).await).await;
    view(&mut stream).await;
    let mut mode = None;
    let mut pictures = 0;
    let until = tokio::time::Instant::now() + Duration::from_millis(1600);
    while let Ok((opcode, body)) = tokio::time::timeout_at(until, any_frame(&mut stream)).await {
        let told = said(opcode, &body);
        if told["kind"] == "mode" {
            assert_eq!(pictures, 0, "the mode comes before the first picture");
            mode = told["mode"].as_str().map(str::to_string);
        }
        if opcode == 2 {
            pictures += 1;
        }
    }
    assert_eq!(mode.as_deref(), Some("snapshot"));
    assert!(pictures >= 5, "{pictures} pictures in 1.6 s");
}

fn busy_stream() -> std::sync::Arc<phonedriver_core::testing::FakeDevice> {
    std::sync::Arc::new(
        phonedriver_core::testing::FakeDevice::new(vec![crate::fakes::tree(&["One"])]).streaming(),
    )
}

fn feeding(
    fake: std::sync::Arc<phonedriver_core::testing::FakeDevice>,
    size: usize,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            fake.send_video(phonedriver_core::device::VideoUnit {
                pts_us: 1,
                config: false,
                keyframe: true,
                data: vec![7; size],
            });
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
}

/// A page that reads its screen slowly still gets an answer for every touch it sent: `busy` and `refused` go by a
/// channel of their own and are never dropped behind video (decision D1178).
#[tokio::test(flavor = "multi_thread")]
async fn every_touch_is_answered_while_video_backs_up() {
    let fake = busy_stream();
    let s = served(fake.clone()).await;
    s.daemon.call("agent", "snapshot", json!({})).await.unwrap();
    let addr = page(s.path.clone(), s.daemon.human_token()).await;
    let mut stream = upgraded(addr, &token(addr).await).await;
    view(&mut stream).await;
    let feeder = feeding(fake, 200_000);
    tokio::time::sleep(Duration::from_millis(700)).await;
    const TOUCHES: usize = 150;
    for _ in 0..TOUCHES {
        stream
            .write_all(&masked_text(
                &json!({"op": "input", "device": "fake:1", "input": {"kind": "button", "button": "home"}})
                    .to_string(),
            ))
            .await
            .unwrap();
    }
    tokio::time::sleep(Duration::from_millis(700)).await;
    let mut answered = 0;
    let all = tokio::time::timeout(Duration::from_secs(30), async {
        while answered < TOUCHES {
            let (opcode, body) = any_frame(&mut stream).await;
            let kind = said(opcode, &body)["kind"].as_str().map(str::to_string);
            if matches!(kind.as_deref(), Some("busy" | "refused")) {
                answered += 1;
            }
            if opcode == 2 {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
    })
    .await;
    feeder.abort();
    assert!(all.is_ok(), "{answered} of {TOUCHES} touches were answered");
}

/// A page whose decoder broke asks for a keyframe and gets the stream started again (decision D1178).
#[tokio::test(flavor = "multi_thread")]
async fn a_page_that_asks_for_a_keyframe_gets_the_screen_started_again() {
    let fake = busy_stream();
    let s = served(fake.clone()).await;
    s.daemon.call("agent", "snapshot", json!({})).await.unwrap();
    let addr = page(s.path.clone(), s.daemon.human_token()).await;
    let mut stream = upgraded(addr, &token(addr).await).await;
    view(&mut stream).await;
    let next_screen = async |stream: &mut TcpStream| {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let (opcode, body) = any_frame(stream).await;
                let told = said(opcode, &body);
                if told["kind"] == "screen" && told["state"] == "streaming" {
                    break told["no"].as_u64().unwrap();
                }
            }
        })
        .await
        .expect("a screen starts")
    };
    let first = next_screen(&mut stream).await;
    stream
        .write_all(&masked_text(
            &json!({"op": "keyframe", "device": "fake:1"}).to_string(),
        ))
        .await
        .unwrap();
    assert_ne!(next_screen(&mut stream).await, first);
}

/// A page that asks for keyframes in a loop restarts its screen at most once in two seconds: each restart replays the
/// units since the last keyframe (decision D1178).
#[tokio::test(flavor = "multi_thread")]
async fn keyframes_asked_in_a_loop_restart_the_screen_once() {
    let fake = busy_stream();
    let s = served(fake.clone()).await;
    s.daemon.call("agent", "snapshot", json!({})).await.unwrap();
    let addr = page(s.path.clone(), s.daemon.human_token()).await;
    let mut stream = upgraded(addr, &token(addr).await).await;
    view(&mut stream).await;
    let mut starts = 0;
    let mut until = tokio::time::Instant::now() + Duration::from_secs(10);
    for asked in 0..=5 {
        while let Ok((opcode, body)) = tokio::time::timeout_at(until, any_frame(&mut stream)).await
        {
            let told = said(opcode, &body);
            if told["kind"] == "screen" && told["state"] == "streaming" {
                starts += 1;
                if asked == 0 {
                    break;
                }
            }
        }
        if asked == 5 {
            break;
        }
        stream
            .write_all(&masked_text(
                &json!({"op": "keyframe", "device": "fake:1"}).to_string(),
            ))
            .await
            .unwrap();
        until = tokio::time::Instant::now() + Duration::from_millis(300);
    }
    assert_eq!(starts, 2, "the first view and one restart");
}

fn live_on(home: &std::path::Path, socket: &std::path::Path, port: u16) -> String {
    use std::io::BufRead;
    let mut child = std::process::Command::new(assert_cmd::cargo::cargo_bin("phonedriver"))
        .args(["live", "--port", &port.to_string()])
        .env("PHONEDRIVER_HOME", home)
        .env("PHONEDRIVER_SOCKET", socket)
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    std::io::BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    child.kill().unwrap();
    child.wait().unwrap();
    line.split_whitespace()
        .find(|w| w.starts_with("http://"))
        .unwrap_or_else(|| panic!("no address in {line:?}"))
        .to_string()
}

/// With `--port`, a restarted `live` takes the same key, so a page left open comes back by itself; without it every
/// run has a new one (decision D1178).
#[tokio::test(flavor = "multi_thread")]
async fn a_live_page_on_a_given_port_keeps_its_key_across_restarts() {
    let s = served(fake(&["One"])).await;
    let home = tempfile::tempdir().unwrap();
    phonedriver::daemon::human::keep(home.path(), s.daemon.human_token()).unwrap();
    let port = {
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        free.local_addr().unwrap().port()
    };
    let socket = s.path.clone();
    let at = home.path().to_path_buf();
    let (one, two, other) = tokio::task::spawn_blocking(move || {
        (
            live_on(&at, &socket, port),
            live_on(&at, &socket, port),
            live_on(&at, &socket, 0),
        )
    })
    .await
    .unwrap();
    assert_eq!(one, two);
    assert_ne!(one.split("#k=").nth(1), other.split("#k=").nth(1));
    let key = home.path().join("run").join(format!("live-{port}.key"));
    assert_eq!(
        std::fs::read_to_string(&key).unwrap().trim(),
        one.split("#k=").nth(1).unwrap()
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&key).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}
