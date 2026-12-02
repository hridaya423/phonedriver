//! Reads the web page in front through the DevTools socket Chrome and debuggable web views open on the device
//! (decision D71), and follows the requests it makes (decision D217). Read only: one fixed script is evaluated, the
//! network events are listened to, and nothing is clicked, typed or changed through it.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use phonedriver_core::device::{AppId, Result, WebPage};
use phonedriver_core::error::Error;
use phonedriver_core::requests::{Outcome, Requests};
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::time::Instant;

use crate::adb::Adb;
use crate::device::package_name;

const LIMIT: Duration = Duration::from_secs(8);
const TABS_ASKED: usize = 12;
const ANSWER_WAIT: Duration = Duration::from_millis(1500);
const LARGEST_ANSWER: u64 = 32 * 1024 * 1024;
const READ_PAGE: &str = "JSON.stringify({title: document.title, url: location.href, text: document.body ? document.body.innerText : ''})";
const IS_VISIBLE: &str = "document.visibilityState";

fn refused(detail: impl Into<String>) -> Error {
    Error::Refused {
        detail: detail.into(),
    }
}

pub(crate) fn broken(what: &str) -> Error {
    Error::Transport {
        detail: format!("the page's debugging socket {what}"),
    }
}

/// The abstract socket names in `/proc/net/unix` that are DevTools servers: `chrome_devtools_remote` for Chrome and
/// `webview_devtools_remote_<pid>` for an app's web views.
fn sockets(proc_net_unix: &str) -> Vec<String> {
    proc_net_unix
        .lines()
        .filter_map(|l| l.rsplit_once('@').map(|(_, name)| name.trim()))
        .filter(|name| name.contains("devtools_remote"))
        .map(str::to_string)
        .collect()
}

async fn get(adb: &Adb, serial: &str, socket: &str, path: &str) -> Result<Value> {
    let mut s = adb.open_abstract(serial, socket).await?;
    s.write_all(format!("GET {path} HTTP/1.1\r\nHost: localhost\r\n\r\n").as_bytes())
        .await
        .map_err(|_| broken("closed"))?;
    let head = read_head(&mut s).await?;
    let length: u64 = head
        .lines()
        .find_map(|l| {
            let (name, value) = l.split_once(':')?;
            name.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse().ok())?
        })
        .filter(|n| *n <= LARGEST_ANSWER)
        .ok_or_else(|| broken("sent no usable length"))?;
    let mut body = vec![0; length as usize];
    s.read_exact(&mut body)
        .await
        .map_err(|_| broken("closed"))?;
    serde_json::from_slice(&body).map_err(|_| broken("did not answer in JSON"))
}

async fn read_head<S: AsyncRead + Unpin>(s: &mut S) -> Result<String> {
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        let byte = s.read_u8().await.map_err(|_| broken("closed"))?;
        head.push(byte);
        if head.len() > 16 * 1024 {
            return Err(broken("sent no end of headers"));
        }
    }
    Ok(String::from_utf8_lossy(&head).into_owned())
}

/// One text frame from the client, masked as RFC 6455 requires of a client.
fn frame(text: &str, mask: [u8; 4]) -> Vec<u8> {
    let data = text.as_bytes();
    let mut out = vec![0x81];
    match data.len() {
        n if n < 126 => out.push(0x80 | n as u8),
        n if n < 65536 => {
            out.push(0x80 | 126);
            out.extend_from_slice(&(n as u16).to_be_bytes());
        }
        n => {
            out.push(0x80 | 127);
            out.extend_from_slice(&(n as u64).to_be_bytes());
        }
    }
    out.extend_from_slice(&mask);
    out.extend(data.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
    out
}

pub(crate) async fn message<S: AsyncRead + Unpin>(s: &mut S) -> Result<String> {
    let closed = |_| broken("closed");
    let mut whole = Vec::new();
    loop {
        let first = s.read_u8().await.map_err(closed)?;
        let second = s.read_u8().await.map_err(closed)?;
        let length = match second & 0x7F {
            126 => u64::from(s.read_u16().await.map_err(closed)?),
            127 => s.read_u64().await.map_err(closed)?,
            n => u64::from(n),
        };
        if length.saturating_add(whole.len() as u64) > LARGEST_ANSWER {
            return Err(broken("sent more than a page can hold"));
        }
        let mut payload = vec![0; length as usize];
        s.read_exact(&mut payload).await.map_err(closed)?;
        match first & 0x0F {
            0x8 => return Err(broken("closed")),
            0x9 | 0xA => continue,
            _ => whole.extend(payload),
        }
        if first & 0x80 != 0 {
            return Ok(String::from_utf8_lossy(&whole).into_owned());
        }
    }
}

pub(crate) async fn upgrade<S: AsyncRead + AsyncWrite + Unpin>(
    s: &mut S,
    ws_path: &str,
) -> Result<()> {
    upgrade_to(s, ws_path, "localhost", None).await
}

/// The upgrade to a WebSocket at `ws_path` on `host`, with the `Origin` a server such as Metro's inspector proxy
/// wants to see from a local tool.
pub(crate) async fn upgrade_to<S: AsyncRead + AsyncWrite + Unpin>(
    s: &mut S,
    ws_path: &str,
    host: &str,
    origin: Option<&str>,
) -> Result<()> {
    let origin = origin.map_or_else(String::new, |o| format!("Origin: {o}\r\n"));
    let upgrade = format!(
        "GET {ws_path} HTTP/1.1\r\nHost: {host}\r\n{origin}Upgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: cGhvbmVkcml2ZXItcGFnZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n"
    );
    s.write_all(upgrade.as_bytes())
        .await
        .map_err(|_| broken("closed"))?;
    let head = read_head(s).await?;
    if !head.starts_with("HTTP/1.1 101") {
        return Err(broken("refused the connection"));
    }
    Ok(())
}

pub(crate) async fn send<S: AsyncWrite + Unpin>(s: &mut S, call: &Value) -> Result<()> {
    let mut mask = [0; 4];
    getrandom::fill(&mut mask).map_err(|_| broken("could not be written to"))?;
    s.write_all(&frame(&call.to_string(), mask))
        .await
        .map_err(|_| broken("closed"))
}

async fn evaluate<S: AsyncRead + AsyncWrite + Unpin>(
    s: &mut S,
    ws_path: &str,
    script: &str,
) -> Result<Value> {
    upgrade(s, ws_path).await?;
    send(
        s,
        &json!({"id": 1, "method": "Runtime.evaluate", "params": {"expression": script, "returnByValue": true}}),
    )
    .await?;
    loop {
        let reply: Value = serde_json::from_str(&message(s).await?)
            .map_err(|_| broken("did not answer in JSON"))?;
        if reply["id"] == 1 {
            return Ok(reply["result"]["result"]["value"].clone());
        }
    }
}

fn ws_path(target: &Value) -> Option<String> {
    let url = target["webSocketDebuggerUrl"].as_str()?;
    let at = url.find("/devtools/")?;
    Some(url[at..].to_string())
}

/// A web view says in its description whether it is on screen; a browser tab does not.
fn shown(target: &Value) -> Option<bool> {
    let about: Value = serde_json::from_str(target["description"].as_str()?).ok()?;
    Some(about["visible"].as_bool()? && about["attached"].as_bool().unwrap_or(true))
}

/// The DevTools socket of `front`: its own web view socket (named by process id), or else a browser's socket that
/// says it belongs to `front`. Other apps' sockets are not asked at all, and a browser gets `ANSWER_WAIT`: Android
/// freezes an app in the background, and a connection to a frozen app's socket never answers (seen on the API 37
/// emulator: with Chrome in the background the first read of the testbed's page used its whole 8 s on Chrome).
async fn socket_of(adb: &Adb, serial: &str, front: &AppId) -> Result<Option<String>> {
    package_name(front)?;
    let front = &front.0;
    let listed = adb
        .shell(
            serial,
            &format!("grep -a devtools_remote /proc/net/unix; echo pids; pidof {front}"),
        )
        .await?
        .stdout_text();
    let (unix, pids) = listed.split_once("pids").unwrap_or((&listed, ""));
    let mut names = sockets(unix);
    names.sort();
    names.dedup();
    let own = pids
        .split_whitespace()
        .map(|pid| format!("webview_devtools_remote_{pid}"))
        .find(|name| names.contains(name));
    if own.is_some() {
        return Ok(own);
    }
    for name in names
        .into_iter()
        .filter(|n| !n.starts_with("webview_devtools_remote_"))
    {
        let asked = tokio::time::timeout(ANSWER_WAIT, get(adb, serial, &name, "/json/version"));
        if let Ok(Ok(version)) = asked.await
            && version["Android-Package"] == *front
        {
            return Ok(Some(name));
        }
    }
    Ok(None)
}

async fn read(adb: &Adb, serial: &str, front: &AppId) -> Result<WebPage> {
    let socket = socket_of(adb, serial, front).await?.ok_or_else(|| {
        let front = &front.0;
        refused(format!(
            "{front} has no web page that can be read now: a page open in Chrome can be, and a web view in an app that is a debug build"
        ))
    })?;
    let targets = get(adb, serial, &socket, "/json").await?;
    let pages: Vec<&Value> = targets
        .as_array()
        .into_iter()
        .flatten()
        .filter(|t| t["type"] == "page" && shown(t) != Some(false))
        .collect();
    for page in pages.iter().take(TABS_ASKED) {
        let Some(path) = ws_path(page) else { continue };
        if shown(page).is_none() {
            let mut s = adb.open_abstract(serial, &socket).await?;
            if evaluate(&mut s, &path, IS_VISIBLE).await? != "visible" {
                continue;
            }
        }
        let mut s = adb.open_abstract(serial, &socket).await?;
        let value = evaluate(&mut s, &path, READ_PAGE).await?;
        let read: Value = serde_json::from_str(value.as_str().unwrap_or_default())
            .map_err(|_| broken("returned no page"))?;
        return Ok(WebPage {
            title: read["title"].as_str().unwrap_or_default().to_string(),
            url: read["url"].as_str().unwrap_or_default().to_string(),
            text: read["text"].as_str().unwrap_or_default().to_string(),
        });
    }
    Err(refused(format!("{} shows no web page now", front.0)))
}

/// The web page `front` shows, whole.
pub async fn page(adb: &Adb, serial: &str, front: &AppId) -> Result<WebPage> {
    tokio::time::timeout(LIMIT, read(adb, serial, front))
        .await
        .map_err(|_| Error::Timeout {
            waited_ms: LIMIT.as_millis() as u32,
            condition: "the page's debugging socket to answer".into(),
        })?
}

/// A page's requests are followed for this long after the last screen read that showed its web view.
const FOLLOW_IDLE: Duration = Duration::from_secs(300);
/// How often the followed socket is asked for its pages, to follow one that opened since.
const RELIST: Duration = Duration::from_secs(2);
/// After a web view whose socket could not be found, how long before it is looked for again: a release build's
/// web view has none, and every screen read would otherwise run a shell command.
const RETRY: Duration = Duration::from_secs(5);

struct Followed {
    app: String,
    tried: Instant,
    seen: Arc<Mutex<Instant>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Followed {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Follows the requests of the web page an app shows, into one log for the device.
#[derive(Default)]
pub struct Follower {
    requests: Arc<Requests>,
    state: Mutex<Option<Followed>>,
}

impl Follower {
    pub fn requests(&self) -> Arc<Requests> {
        self.requests.clone()
    }

    /// A screen read showed a web view of `app`: its requests are followed from now on, if they are not already.
    pub fn saw(&self, adb: &Adb, serial: &str, app: &str) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(f) = state.as_ref().filter(|f| f.app == app) {
            if !f.task.is_finished() {
                *f.seen.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now();
                return;
            }
            if f.tried.elapsed() < RETRY {
                return;
            }
        }
        let seen = Arc::new(Mutex::new(Instant::now()));
        let task = tokio::spawn(follow(
            adb.clone(),
            serial.to_string(),
            AppId(app.to_string()),
            self.requests.clone(),
            seen.clone(),
        ));
        *state = Some(Followed {
            app: app.to_string(),
            tried: Instant::now(),
            seen,
            task,
        });
    }
}

async fn follow(
    adb: Adb,
    serial: String,
    app: AppId,
    requests: Arc<Requests>,
    seen: Arc<Mutex<Instant>>,
) {
    let Ok(Some(socket)) = socket_of(&adb, &serial, &app).await else {
        return;
    };
    let mut readers = tokio::task::JoinSet::new();
    let mut attached = HashSet::new();
    while seen.lock().unwrap_or_else(|e| e.into_inner()).elapsed() < FOLLOW_IDLE {
        while let Some(Ok(done)) = readers.try_join_next() {
            attached.remove(&done);
        }
        let Ok(Ok(targets)) =
            tokio::time::timeout(ANSWER_WAIT, get(&adb, &serial, &socket, "/json")).await
        else {
            return;
        };
        for page in targets
            .as_array()
            .into_iter()
            .flatten()
            .filter(|t| t["type"] == "page" && shown(t) != Some(false))
            .take(TABS_ASKED)
        {
            let (Some(id), Some(path)) = (page["id"].as_str(), ws_path(page)) else {
                continue;
            };
            if attached.insert(id.to_string()) {
                readers.spawn(listen(
                    adb.clone(),
                    serial.clone(),
                    socket.clone(),
                    id.to_string(),
                    path,
                    requests.clone(),
                ));
            }
        }
        tokio::time::sleep(RELIST).await;
    }
}

/// Listens to one page's network events until its connection closes; answers the page's id.
async fn listen(
    adb: Adb,
    serial: String,
    socket: String,
    page: String,
    path: String,
    requests: Arc<Requests>,
) -> String {
    let Ok(mut s) = adb.open_abstract(&serial, &socket).await else {
        return page;
    };
    if upgrade(&mut s, &path).await.is_err()
        || send(
            &mut s,
            &json!({"id": 1, "method": "Network.enable", "params": {}}),
        )
        .await
        .is_err()
    {
        return page;
    }
    let mut events = Events::new(&page, requests);
    while let Ok(text) = message(&mut s).await {
        if let Ok(event) = serde_json::from_str::<Value>(&text) {
            events.take(&event);
        }
    }
    page
}

/// The network events of one page, kept in the device's log. A request's time is the page's own clock from its
/// start to its response or failure.
struct Events {
    page: String,
    requests: Arc<Requests>,
    started: HashMap<String, f64>,
}

impl Events {
    fn new(page: &str, requests: Arc<Requests>) -> Events {
        Events {
            page: page.to_string(),
            requests,
            started: HashMap::new(),
        }
    }

    fn take(&mut self, event: &Value) {
        let p = &event["params"];
        let Some(request) = p["requestId"].as_str() else {
            return;
        };
        let id = format!("{}/{request}", self.page);
        let at = p["timestamp"].as_f64().unwrap_or_default();
        let took = |started: &HashMap<String, f64>| {
            Duration::from_secs_f64((at - started.get(&id).copied().unwrap_or(at)).max(0.0))
        };
        match event["method"].as_str() {
            Some("Network.requestWillBeSent") => {
                self.started.entry(id.clone()).or_insert(at);
                self.requests.began(
                    &id,
                    p["request"]["method"].as_str().unwrap_or("GET"),
                    p["request"]["url"].as_str().unwrap_or_default(),
                    p["documentURL"].as_str().unwrap_or_default(),
                );
            }
            Some("Network.responseReceived") => {
                let status = p["response"]["status"].as_u64().unwrap_or_default();
                self.requests.ended(
                    &id,
                    Outcome::Status(u16::try_from(status).unwrap_or(u16::MAX)),
                    took(&self.started),
                );
                self.started.remove(&id);
            }
            Some("Network.loadingFailed") => {
                let outcome = if p["canceled"] == true {
                    Outcome::Canceled
                } else {
                    Outcome::Failed
                };
                self.requests.ended(&id, outcome, took(&self.started));
                self.started.remove(&id);
            }
            Some("Network.loadingFinished") => {
                self.requests.forget(&id);
                self.started.remove(&id);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_devtools_sockets_are_picked_out_of_the_kernels_list() {
        let seen =
            "0000000000000000: 00000002 00000000 00010000 0001 01 384244 @chrome_devtools_remote
0000000000000000: 00000002 00000000 00010000 0001 01 384667 @webview_devtools_remote_16156
0000000000000000: 00000002 00000000 00010000 0001 01  5121 @jdwp-control
0000000000000000: 00000003 00000000 00000000 0001 03 12345 /dev/socket/logdw";
        assert_eq!(
            sockets(seen),
            ["chrome_devtools_remote", "webview_devtools_remote_16156"]
        );
    }

    #[test]
    fn a_web_view_says_whether_it_is_on_screen_and_a_browser_tab_does_not() {
        let web_view = json!({"description": "{\"attached\":true,\"empty\":false,\"height\":2093,\"never_attached\":false,\"screenX\":0,\"screenY\":268,\"visible\":true,\"width\":1080}"});
        let hidden = json!({"description": "{\"attached\":true,\"visible\":false}"});
        let tab = json!({"description": "", "webSocketDebuggerUrl": "ws://127.0.0.1:9333/devtools/page/5"});
        assert_eq!(shown(&web_view), Some(true));
        assert_eq!(shown(&hidden), Some(false));
        assert_eq!(shown(&tab), None);
        assert_eq!(ws_path(&tab).as_deref(), Some("/devtools/page/5"));
    }

    fn server_frame(opcode: u8, last: bool, payload: &[u8]) -> Vec<u8> {
        let mut out = vec![opcode | if last { 0x80 } else { 0 }];
        match payload.len() {
            n if n < 126 => out.push(n as u8),
            n => {
                out.push(126);
                out.extend_from_slice(&(n as u16).to_be_bytes());
            }
        }
        out.extend_from_slice(payload);
        out
    }

    #[tokio::test]
    async fn a_script_is_sent_masked_and_its_value_read_from_a_reply_in_pieces() {
        let (mut ours, mut theirs) = tokio::io::duplex(64 * 1024);
        let long = "x".repeat(300);
        let reply =
            json!({"id": 1, "result": {"result": {"type": "string", "value": long}}}).to_string();
        let (first, second) = (
            reply.as_bytes()[..100].to_vec(),
            reply.as_bytes()[100..].to_vec(),
        );
        let server = tokio::spawn(async move {
            let head = read_head(&mut theirs).await.unwrap();
            assert!(head.starts_with("GET /devtools/page/5 HTTP/1.1"), "{head}");
            theirs
                .write_all(
                    b"HTTP/1.1 101 WebSocket Protocol Handshake\r\nUpgrade: WebSocket\r\n\r\n",
                )
                .await
                .unwrap();
            let first_byte = theirs.read_u8().await.unwrap();
            let second_byte = theirs.read_u8().await.unwrap();
            assert_eq!(first_byte, 0x81);
            assert_eq!(second_byte & 0x80, 0x80, "a client frame is masked");
            let length = match second_byte & 0x7F {
                126 => theirs.read_u16().await.unwrap() as usize,
                n => n as usize,
            };
            let mut mask = [0; 4];
            theirs.read_exact(&mut mask).await.unwrap();
            let mut sent = vec![0; length];
            theirs.read_exact(&mut sent).await.unwrap();
            let sent: Vec<u8> = sent
                .iter()
                .enumerate()
                .map(|(i, b)| b ^ mask[i % 4])
                .collect();
            let event = json!({"method": "Runtime.executionContextCreated"}).to_string();
            let mut out = server_frame(0x1, true, event.as_bytes());
            out.extend(server_frame(0x9, true, b""));
            out.extend(server_frame(0x1, false, &first));
            out.extend(server_frame(0x0, true, &second));
            theirs.write_all(&out).await.unwrap();
            String::from_utf8(sent).unwrap()
        });
        let value = evaluate(&mut ours, "/devtools/page/5", "document.title")
            .await
            .unwrap();
        assert_eq!(value, json!(long));
        let sent: Value = serde_json::from_str(&server.await.unwrap()).unwrap();
        assert_eq!(sent["method"], "Runtime.evaluate");
        assert_eq!(sent["params"]["expression"], "document.title");
    }

    #[tokio::test]
    async fn network_events_become_requests_with_the_pages_own_times() {
        let log = Arc::new(Requests::default());
        let mut events = Events::new("P1", log.clone());
        let start = Instant::now();
        let sent = |id: &str, method: &str, url: &str, at: f64| {
            json!({"method": "Network.requestWillBeSent", "params": {"requestId": id, "timestamp": at,
                "documentURL": "http://127.0.0.1:4000/", "request": {"method": method, "url": url}}})
        };
        for event in [
            sent("1", "POST", "http://127.0.0.1:4000/api/address", 10.0),
            json!({"method": "Network.dataReceived", "params": {"requestId": "1", "timestamp": 10.1}}),
            json!({"method": "Network.responseReceived", "params": {"requestId": "1", "timestamp": 10.31, "response": {"status": 422}}}),
            json!({"method": "Network.loadingFinished", "params": {"requestId": "1", "timestamp": 10.32}}),
            sent("2", "GET", "http://127.0.0.1:4000/api/ping", 11.0),
            sent("3", "GET", "http://127.0.0.1:1/x", 11.0),
            json!({"method": "Network.loadingFailed", "params": {"requestId": "3", "timestamp": 11.012, "canceled": false, "errorText": "net::ERR_CONNECTION_REFUSED"}}),
            sent("4", "GET", "http://127.0.0.1:4000/cached", 12.0),
            json!({"method": "Network.loadingFinished", "params": {"requestId": "4", "timestamp": 12.0}}),
        ] {
            events.take(&event);
        }
        let now = Instant::now();
        let lines: Vec<String> = log
            .since(start)
            .iter()
            .filter_map(|r| r.line(now))
            .collect();
        let waited = start.elapsed().as_millis();
        let running = lines[1]
            .strip_prefix("GET /api/ping still running after ")
            .and_then(|s| s.strip_suffix(" ms"))
            .and_then(|s| s.parse::<u128>().ok());
        assert!(running.is_some_and(|ms| ms <= waited), "{lines:?}");
        assert_eq!(
            [&lines[0], &lines[2]],
            [
                "POST /api/address 422 in 310 ms",
                "GET 127.0.0.1:1/x failed in 12 ms"
            ]
        );
        assert_eq!(lines.len(), 3);
    }

    #[test]
    fn a_long_frame_carries_its_length_in_eight_bytes() {
        let text = "y".repeat(70_000);
        let out = frame(&text, [1, 2, 3, 4]);
        assert_eq!(out[1], 0x80 | 127);
        assert_eq!(u64::from_be_bytes(out[2..10].try_into().unwrap()), 70_000);
        assert_eq!(out[14] ^ 1, b'y');
    }

    #[tokio::test]
    async fn a_frame_that_claims_more_bytes_than_fit_in_a_number_is_refused() {
        let mut sent = server_frame(0x1, false, b"x");
        sent.extend([0x0, 127]);
        sent.extend(u64::MAX.to_be_bytes());
        let error = message(&mut sent.as_slice()).await.unwrap_err();
        assert!(error.to_string().contains("more than a page"), "{error}");
    }
}
