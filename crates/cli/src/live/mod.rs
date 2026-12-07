//! `phonedriver live`: one page, on this machine only, where a person watches every phone (decision D168).
//!
//! The server is a client of the daemon: it holds no device and sits outside the path of every action. It binds
//! 127.0.0.1, checks `Host` and `Origin` on every request, and lets nothing in without the random key of this run,
//! which only the terminal that started it printed.

mod ws;

use std::collections::{HashSet, VecDeque};
use std::io;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use crate::client::{Client, Failure};
use crate::daemon::notify::LiveLink;
use crate::daemon::video;

const PAGE: &str = include_str!("page.html");
const HEAD_MAX: usize = 8 * 1024;
const BODY_MAX: usize = 1024;
const HEAD_WAIT: Duration = Duration::from_secs(10);
/// Pictures waiting for a page that reads slowly. A queue of 4 made the daemon start again from a keyframe on every
/// burst of change and put the screen 426 ms (median) to 2 s behind the phone on the emulator (2026-11-29); events go
/// first among what is ready instead.
const SCREEN_QUEUE: usize = 32;
/// Events and answers to the page waiting to be written. They go ahead of every picture and are never dropped.
const CONTROL_QUEUE: usize = 64;
/// How long a page that stopped reading is given to take the closing frame.
const CLOSE_WAIT: Duration = Duration::from_secs(5);
/// Sessions of the page let in at once. Each load of the page makes one.
const TOKENS_KEPT: usize = 64;

struct State {
    key: String,
    host: String,
    origin: String,
    socket: PathBuf,
    /// The daemon's human token (decision D1160), as last read from `human_file`.
    human: Mutex<String>,
    /// Where the daemon keeps it: read again for each page, so a daemon that restarted is answered with its new token.
    human_file: Option<PathBuf>,
    /// The one used last is at the back.
    tokens: Mutex<VecDeque<String>>,
    /// Where a flow taught on the page is saved: the folder `live` was started in.
    folder: PathBuf,
}

impl State {
    /// The daemon's human token for a page that just connected: `human_file` read again, or the last token read
    /// when it cannot be.
    fn human(&self) -> String {
        let mut kept = self.human.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(file) = &self.human_file
            && let Ok(token) = std::fs::read_to_string(file)
        {
            *kept = token.trim().to_string();
        }
        kept.clone()
    }
}

pub fn random_hex() -> String {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).expect("the operating system's random source");
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |d, (x, y)| d | (x ^ y)) == 0
}

pub fn run(port: u16, notify_link: bool) -> ExitCode {
    let Ok(rt) = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
    else {
        eprintln!("error: cannot start the async runtime");
        return ExitCode::from(1);
    };
    rt.block_on(Box::pin(async {
        if let Err(e) = Client::connect_as("live".into(), "live").await {
            eprintln!("error: {}", e.message());
            return ExitCode::from(1);
        }
        let token = crate::daemon::human::file(&crate::daemon::socket::home());
        let human = match std::fs::read_to_string(&token) {
            Ok(t) => t.trim().to_string(),
            Err(e) => {
                eprintln!("error: cannot read {}: {e}", token.display());
                return ExitCode::from(1);
            }
        };
        let listener = match TcpListener::bind(("127.0.0.1", port)).await {
            Ok(l) => l,
            Err(e) => {
                eprintln!("error: cannot listen on 127.0.0.1:{port}: {e}");
                return ExitCode::from(1);
            }
        };
        let bound = listener.local_addr().map_or(port, |a| a.port());
        let key = match session_key(&crate::daemon::socket::home(), port) {
            Ok(key) => key,
            Err(e) => {
                eprintln!("error: cannot keep the page's key for this port: {e}");
                return ExitCode::from(1);
            }
        };
        let port = bound;
        let url = format!("http://127.0.0.1:{port}/#k={key}");
        println!("live at {url}   (this machine only; Ctrl-C to stop)");
        let link = match notify_link {
            false => None,
            true => match LiveLink::write(&crate::daemon::socket::home(), &url) {
                Ok(link) => Some(link),
                Err(e) => {
                    eprintln!("error: cannot keep the page's address for notifications: {e}");
                    return ExitCode::from(1);
                }
            },
        };
        let folder = match std::env::current_dir() {
            Ok(f) => f,
            Err(e) => {
                eprintln!("error: {e}");
                return ExitCode::from(1);
            }
        };
        let served = serve_with(
            listener,
            crate::daemon::socket::socket_path(),
            key,
            human,
            Some(token),
            folder,
        );
        let code = tokio::select! {
            r = served => match r {
                Err(e) => {
                    eprintln!("error: {e}");
                    ExitCode::from(1)
                }
                Ok(()) => ExitCode::SUCCESS,
            },
            () = interrupted() => ExitCode::SUCCESS,
        };
        if let Some(link) = link {
            let _ = std::fs::remove_file(link.page);
        }
        code
    }))
}

/// The key of a run on `asked_port`. With a port of the person's choosing it is kept, owner-only, in
/// `<home>/run/live-<port>.key` and taken again, so a page left open reaches a restarted `live`; with 0, a port the
/// system picks, each run has a new one (decision D1178).
fn session_key(home: &std::path::Path, asked_port: u16) -> io::Result<String> {
    if asked_port == 0 {
        return Ok(random_hex());
    }
    let run = home.join("run");
    crate::private::dir(&run)?;
    let file = run.join(format!("live-{asked_port}.key"));
    let kept = std::fs::read_to_string(&file)
        .ok()
        .map(|k| k.trim().to_string())
        .filter(|k| k.len() == 32 && k.bytes().all(|b| b.is_ascii_hexdigit()));
    let key = kept.unwrap_or_else(random_hex);
    match std::fs::remove_file(&file) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    crate::private::write(&file, key.as_bytes())?;
    Ok(key)
}

/// Ctrl-C, or on Unix the signal `kill` sends.
async fn interrupted() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        if let Ok(mut end) = signal(SignalKind::terminate()) {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = end.recv() => {}
            }
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}

/// Serves the page on `listener` (a loopback address) until the listener fails.
pub async fn serve(
    listener: TcpListener,
    socket: PathBuf,
    key: String,
    human: String,
) -> io::Result<()> {
    serve_in(listener, socket, key, human, std::env::current_dir()?).await
}

/// `serve`, saving the flows taught on the page in `folder`.
pub async fn serve_in(
    listener: TcpListener,
    socket: PathBuf,
    key: String,
    human: String,
    folder: PathBuf,
) -> io::Result<()> {
    serve_with(listener, socket, key, human, None, folder).await
}

async fn serve_with(
    listener: TcpListener,
    socket: PathBuf,
    key: String,
    human: String,
    human_file: Option<PathBuf>,
    folder: PathBuf,
) -> io::Result<()> {
    let port = listener.local_addr()?.port();
    let state = Arc::new(State {
        key,
        host: format!("127.0.0.1:{port}"),
        origin: format!("http://127.0.0.1:{port}"),
        socket,
        human: Mutex::new(human),
        human_file,
        tokens: Mutex::default(),
        folder,
    });
    loop {
        let (stream, peer) = listener.accept().await?;
        if !peer.ip().is_loopback() {
            continue;
        }
        let state = state.clone();
        tokio::spawn(async move { handle(&state, stream, peer).await });
    }
}

struct Request {
    method: String,
    path: String,
    query: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Request {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }

    fn param(&self, name: &str) -> Option<&str> {
        self.query.split('&').find_map(|p| {
            let (k, v) = p.split_once('=')?;
            (k == name).then_some(v)
        })
    }
}

async fn read_request(stream: &mut TcpStream) -> Result<Request, (u16, &'static str)> {
    let mut buf = Vec::new();
    let end = loop {
        if let Some(at) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            if at > HEAD_MAX {
                return Err((431, "the request head is too large"));
            }
            break at;
        }
        if buf.len() > HEAD_MAX {
            return Err((431, "the request head is too large"));
        }
        let mut chunk = [0u8; 1024];
        let n = stream
            .read(&mut chunk)
            .await
            .map_err(|_| (400, "the request was not read"))?;
        if n == 0 {
            return Err((400, "the request was cut short"));
        }
        buf.extend_from_slice(&chunk[..n]);
    };
    let head = std::str::from_utf8(&buf[..end]).map_err(|_| (400, "the request is not text"))?;
    let mut lines = head.split("\r\n");
    let mut first = lines.next().unwrap_or_default().split(' ');
    let (Some(method), Some(target), Some(version)) = (first.next(), first.next(), first.next())
    else {
        return Err((400, "not an HTTP request"));
    };
    if version != "HTTP/1.1" {
        return Err((400, "only HTTP/1.1 is served"));
    }
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let headers: Vec<(String, String)> = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string()))
        .collect();
    let mut request = Request {
        method: method.to_string(),
        path: path.to_string(),
        query: query.to_string(),
        headers,
        body: buf[end + 4..].to_vec(),
    };
    let wanted: usize = request
        .header("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    if wanted > BODY_MAX {
        return Err((413, "the body is too large"));
    }
    while request.body.len() < wanted {
        let mut chunk = [0u8; 256];
        let n = stream
            .read(&mut chunk)
            .await
            .map_err(|_| (400, "the body was not read"))?;
        if n == 0 {
            return Err((400, "the body was cut short"));
        }
        request.body.extend_from_slice(&chunk[..n]);
    }
    request.body.truncate(wanted);
    Ok(request)
}

fn respond(status: u16, kind: &str, body: &[u8]) -> Vec<u8> {
    let reason = match status {
        101 => "Switching Protocols",
        200 => "OK",
        204 => "No Content",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        413 => "Content Too Large",
        421 => "Misdirected Request",
        431 => "Request Header Fields Too Large",
        _ => "Error",
    };
    let mut out = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\nCross-Origin-Resource-Policy: same-origin\r\nContent-Security-Policy: default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; connect-src 'self'; img-src 'self' blob: data:; base-uri 'none'; form-action 'none'; frame-ancestors 'none'\r\nConnection: close\r\n\r\n",
        body.len()
    )
    .into_bytes();
    out.extend_from_slice(body);
    out
}

fn refuse(status: u16, why: &str) -> Vec<u8> {
    respond(
        status,
        "application/json",
        json!({"error": why}).to_string().as_bytes(),
    )
}

async fn handle(state: &State, mut stream: TcpStream, _peer: SocketAddr) {
    let request = match tokio::time::timeout(HEAD_WAIT, read_request(&mut stream)).await {
        Err(_) => return,
        Ok(Ok(r)) => r,
        Ok(Err((status, why))) => {
            let _ = stream.write_all(&refuse(status, why)).await;
            return;
        }
    };
    if request.header("host") != Some(state.host.as_str()) {
        let _ = stream
            .write_all(&refuse(
                421,
                "this page answers only at the address `phonedriver live` printed",
            ))
            .await;
        return;
    }
    let reply = match (request.method.as_str(), request.path.as_str()) {
        ("GET", "/") => respond(200, "text/html; charset=utf-8", PAGE.as_bytes()),
        ("GET", "/favicon.ico") => respond(204, "image/x-icon", b""),
        ("POST", "/session") => session(state, &request),
        ("GET", "/ws") => match upgrade(state, &request) {
            Ok(accepted) => {
                if stream.write_all(&accepted).await.is_ok() {
                    watch(state, stream).await;
                }
                return;
            }
            Err(refused) => refused,
        },
        (_, "/" | "/favicon.ico" | "/session" | "/ws") => {
            refuse(405, "not a method this address takes")
        }
        _ => refuse(404, "nothing here"),
    };
    let _ = stream.write_all(&reply).await;
}

fn from_this_page(state: &State, request: &Request) -> bool {
    request.header("origin") == Some(state.origin.as_str())
}

fn session(state: &State, request: &Request) -> Vec<u8> {
    if !from_this_page(state, request) {
        return refuse(403, "this request did not come from the page");
    }
    let given: Value = serde_json::from_slice(&request.body).unwrap_or(Value::Null);
    if !given["key"].as_str().is_some_and(|k| same(k, &state.key)) {
        return refuse(401, "the key is missing or wrong");
    }
    let token = random_hex();
    {
        let mut tokens = state.tokens.lock().unwrap_or_else(|e| e.into_inner());
        if tokens.len() >= TOKENS_KEPT {
            tokens.pop_front();
        }
        tokens.push_back(token.clone());
    }
    respond(
        200,
        "application/json",
        json!({"token": token}).to_string().as_bytes(),
    )
}

fn upgrade(state: &State, request: &Request) -> Result<Vec<u8>, Vec<u8>> {
    if !from_this_page(state, request) {
        return Err(refuse(403, "this request did not come from the page"));
    }
    let known = request.param("t").is_some_and(|t| {
        let mut tokens = state.tokens.lock().unwrap_or_else(|e| e.into_inner());
        let held = tokens.iter().position(|k| same(k, t));
        if let Some(token) = held.and_then(|at| tokens.remove(at)) {
            tokens.push_back(token);
        }
        held.is_some()
    });
    if !known {
        return Err(refuse(401, "the session is missing or unknown"));
    }
    let websocket = request
        .header("upgrade")
        .is_some_and(|u| u.eq_ignore_ascii_case("websocket"))
        && request.header("sec-websocket-version") == Some("13");
    let Some(key) = request.header("sec-websocket-key").filter(|_| websocket) else {
        return Err(refuse(400, "not a WebSocket upgrade"));
    };
    Ok(format!(
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n\r\n",
        ws::accept_key(key)
    )
    .into_bytes())
}

/// What the page says when its first connection to the daemon fails. A daemon of another version is told by the
/// version it runs; the daemon's own hint about restarting does not hold here, since this connection does not restart.
fn why_not_connected(e: &Failure) -> String {
    match e {
        Failure::Rpc(r) if r.code == crate::daemon::rpc::VERSION_MISMATCH => format!(
            "{}. `phonedriver daemon stop` ends it; the next phonedriver command starts a new one. Then reload this page.",
            r.message
        ),
        _ => e.message(),
    }
}

/// One page's connection: what the daemon tells a watcher goes to the page as text frames, and a screen it asks for
/// as binary frames: a flags byte (`video::KEYFRAME`, `CONFIG`, `RESET`, 8 for a JPEG, 16 for a PNG), the screen's
/// number from its `screen` message, the unit's time in microseconds (8 bytes, big endian), then the bytes.
async fn watch(state: &State, stream: TcpStream) {
    let (mut read, mut write) = stream.into_split();
    let session = format!("live-{}", random_hex());
    let mut daemon = match Client::connect_to_as(&state.socket, &session, "live").await {
        Ok(daemon) => daemon,
        Err(e) => {
            let event = json!({"kind": "daemon_gone", "reason": why_not_connected(&e)});
            let _ = write.write_all(&ws::text(&event.to_string())).await;
            return;
        }
    };
    let Ok(answers) = Client::connect_to_as(&state.socket, &format!("{session}-a"), "live").await
    else {
        return;
    };
    let human = state.human();
    let Ok(state_now) = daemon.call("watch", json!({"human": human})).await else {
        return;
    };
    let mut first = vec![json!({"kind": "devices", "devices": state_now["devices"]})];
    for key in ["recent", "inspect", "approvals", "stopped"] {
        for event in state_now[key].as_array().into_iter().flatten() {
            let mut event = event.clone();
            if key == "recent" {
                event["kept"] = json!(true);
            }
            first.push(event);
        }
    }
    for event in first {
        if write
            .write_all(&ws::text(&event.to_string()))
            .await
            .is_err()
        {
            return;
        }
    }
    let (control, mut urgent) = tokio::sync::mpsc::channel::<Vec<u8>>(CONTROL_QUEUE);
    let (out, mut screens) = tokio::sync::mpsc::channel::<Vec<u8>>(SCREEN_QUEUE);
    let mut writer = tokio::spawn(async move {
        loop {
            let bytes = tokio::select! {
                biased;
                bytes = urgent.recv() => bytes,
                bytes = screens.recv() => bytes,
            };
            let Some(bytes) = bytes else { break };
            let closing = bytes.first() == Some(&ws::CLOSE_HEAD);
            if write.write_all(&bytes).await.is_err() || closing {
                break;
            }
        }
    });
    let (gone, mut daemon_gone) = tokio::sync::oneshot::channel::<()>();
    let told = control.clone();
    tokio::spawn(async move {
        loop {
            let event = daemon
                .event()
                .await
                .unwrap_or_else(|_| json!({"kind": "daemon_gone"}));
            let last = event["kind"] == "daemon_gone";
            if told.send(ws::text(&event.to_string())).await.is_err() {
                return;
            }
            if last {
                let _ = gone.send(());
                return;
            }
        }
    });
    let (frames, mut from_page) = tokio::sync::mpsc::channel::<io::Result<ws::Frame>>(8);
    tokio::spawn(async move {
        let mut joined = None;
        loop {
            let frame = ws::read(&mut read, &mut joined).await;
            let broken = frame.is_err();
            if frames.send(frame).await.is_err() || broken {
                return;
            }
        }
    });
    let person = person(
        answers,
        control.clone(),
        state.socket.clone(),
        state.folder.clone(),
        human,
    );
    let mut views = Screens::default();
    let show = |views: &mut Screens, device: &str, attach: bool| {
        let no = views.number();
        let task = tokio::spawn(view(
            state.socket.clone(),
            device.to_string(),
            session.clone(),
            attach,
            no,
            out.clone(),
        ));
        views.put(device, Screen { task, no, attach });
    };
    let closing = loop {
        let frame = tokio::select! {
            biased;
            _ = &mut daemon_gone => break ws::close(),
            _ = control.closed() => break ws::close(),
            frame = from_page.recv() => frame,
        };
        match frame {
            Some(Ok(ws::Frame::Ping(data))) => {
                if control.send(ws::pong(&data)).await.is_err() {
                    break ws::close();
                }
            }
            Some(Ok(ws::Frame::Text(text))) => {
                let Ok(ask) = serde_json::from_str::<Value>(&text) else {
                    continue;
                };
                if matches!(
                    ask["op"].as_str(),
                    Some("answer" | "take" | "input" | "teach" | "stop" | "resume")
                ) {
                    if person.try_send(ask).is_err() {
                        let _ = control
                            .send(ws::text(&json!({"kind": "busy"}).to_string()))
                            .await;
                    }
                } else if let Some(device) = ask["device"].as_str() {
                    match ask["op"].as_str() {
                        Some("view") => show(&mut views, device, ask["attach"] == true),
                        Some("keyframe") => {
                            if let Some(attach) =
                                views.keyframe(device, tokio::time::Instant::now())
                            {
                                show(&mut views, device, attach);
                            }
                        }
                        _ => {}
                    }
                }
            }
            Some(Err(e)) if e.kind() == io::ErrorKind::InvalidData => break ws::protocol_error(),
            Some(Ok(ws::Frame::Close) | Err(_)) | None => break ws::close(),
            Some(Ok(_)) => {}
        }
    };
    for (_, screen) in views.shown {
        screen.task.abort();
    }
    let ended = tokio::time::timeout(CLOSE_WAIT, async {
        let _ = control.send(closing).await;
        let _ = (&mut writer).await;
    })
    .await;
    if ended.is_err() {
        writer.abort();
    }
}

/// Least time between two restarts of a device's screen that its page asked for with `keyframe`. Each replays the
/// units since the last keyframe, so a page that asked in a loop would keep its decoder busy with the same seconds.
const KEYFRAME_EVERY: Duration = Duration::from_secs(2);

struct Screen {
    task: tokio::task::JoinHandle<()>,
    no: u8,
    attach: bool,
}

/// The screens one page is watching, by device.
#[derive(Default)]
struct Screens {
    shown: std::collections::HashMap<String, Screen>,
    last_no: u8,
    restarted: std::collections::HashMap<String, tokio::time::Instant>,
}

impl Screens {
    /// The next screen number no screen of the page holds, so a frame is never taken for another device's.
    fn number(&mut self) -> u8 {
        let held: HashSet<u8> = self.shown.values().map(|s| s.no).collect();
        let no = (1..=256u16)
            .map(|k| self.last_no.wrapping_add(k as u8))
            .find(|n| !held.contains(n))
            .unwrap_or(self.last_no.wrapping_add(1));
        self.last_no = no;
        no
    }

    fn put(&mut self, device: &str, screen: Screen) {
        if let Some(old) = self.shown.insert(device.to_string(), screen) {
            old.task.abort();
        }
    }

    /// Whether a `keyframe` the page asked for at `now` restarts `device`'s screen, and with what `attach`: the one
    /// the page viewed it with, so a watcher's lease is kept. At most one restart a device each `KEYFRAME_EVERY`.
    fn keyframe(&mut self, device: &str, now: tokio::time::Instant) -> Option<bool> {
        let attach = self.shown.get(device)?.attach;
        if self
            .restarted
            .get(device)
            .is_some_and(|at| now.duration_since(*at) < KEYFRAME_EVERY)
        {
            return None;
        }
        self.restarted.insert(device.to_string(), now);
        Some(attach)
    }
}

/// What the person does on the page, in order, on a connection of its own, so a long drag never holds up the screen
/// or the events: answers to questions, taking a phone over and handing it back, touches, text and keys on it, and
/// stopping the agent and letting it go on (decisions D170, D172, D240). The connection closes with the page, and the daemon hands back what it had taken.
fn person(
    mut daemon: Client,
    out: tokio::sync::mpsc::Sender<Vec<u8>>,
    socket: PathBuf,
    folder: PathBuf,
    human: String,
) -> tokio::sync::mpsc::Sender<Value> {
    let (tx, mut rx) = tokio::sync::mpsc::channel::<Value>(64);
    let as_person = move |mut p: Value| {
        p["human"] = json!(human);
        p
    };
    tokio::spawn(async move {
        let mut taught: HashSet<String> = HashSet::new();
        while let Some(ask) = rx.recv().await {
            let device = ask["device"].clone();
            let done = match ask["op"].as_str() {
                Some("teach") if ask["on"] == true => {
                    let session = daemon.session().to_string();
                    match teach(
                        &socket,
                        &session,
                        &device,
                        &ask["name"],
                        &folder,
                        out.clone(),
                    ) {
                        Ok(()) => {
                            taught.insert(device.as_str().unwrap_or_default().to_string());
                            Ok(json!({}))
                        }
                        Err(e) => Err(e),
                    }
                }
                Some("teach") => {
                    taught.remove(device.as_str().unwrap_or_default());
                    daemon
                        .call("teach", json!({"device": device, "stop": true}))
                        .await
                }
                Some("answer") => {
                    daemon
                        .call(
                            "approval_answer",
                            as_person(json!({"id": ask["id"], "allow": ask["allow"] == true})),
                        )
                        .await
                }
                Some("stop") => {
                    daemon
                        .call("stop", json!({"device": device, "at": ask["at"]}))
                        .await
                }
                Some("resume") => {
                    daemon
                        .call(
                            "resume",
                            as_person(json!({"device": device, "how": "page"})),
                        )
                        .await
                }
                Some("take") => {
                    daemon
                        .call(
                            "takeover",
                            as_person(json!({"device": device, "on": ask["on"] == true})),
                        )
                        .await
                }
                _ => {
                    daemon
                        .call(
                            "person",
                            as_person(json!({"device": device, "input": ask["input"]})),
                        )
                        .await
                }
            };
            if let Err(e) = done {
                let said = json!({"kind": "refused", "device": device, "op": ask["op"], "message": e.message()});
                if out.send(ws::text(&said.to_string())).await.is_err() {
                    break;
                }
            }
        }
        for device in taught {
            let _ = daemon
                .call(
                    "teach",
                    json!({"device": device, "stop": true, "discard": true}),
                )
                .await;
        }
    });
    tx
}

/// Starts teaching `device` from the page, in the session that holds it taken over (decision D231): each step goes
/// to the page as it is read, and when the teaching ends the flow is saved as `<name>.steps` in `folder`, as the
/// command line saves it, and the page is told where.
fn teach(
    socket: &std::path::Path,
    session: &str,
    device: &Value,
    name: &Value,
    folder: &std::path::Path,
    out: tokio::sync::mpsc::Sender<Vec<u8>>,
) -> Result<(), crate::client::Failure> {
    let name = name
        .as_str()
        .map(str::trim)
        .filter(|n| {
            !n.is_empty()
                && n.len() <= 64
                && n.chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.'))
                && !n.starts_with('.')
        })
        .ok_or_else(|| {
            crate::client::Failure::Local(
                "a flow is saved under a name of letters, digits, `-`, `_` and `.`".into(),
            )
        })?;
    let file = folder.join(format!("{name}.steps"));
    let (socket, session, device) = (socket.to_path_buf(), session.to_string(), device.clone());
    tokio::spawn(async move {
        let tell = |said: Value| {
            let out = out.clone();
            async move {
                let _ = out.send(ws::text(&said.to_string())).await;
            }
        };
        let mut client = match Client::connect_to_as(&socket, &session, "teach").await {
            Ok(c) => c,
            Err(e) => {
                tell(json!({"kind": "refused", "device": device, "op": "teach", "message": e.message()})).await;
                return;
            }
        };
        let (lines, mut said) = tokio::sync::mpsc::unbounded_channel::<String>();
        let forward = {
            let out = out.clone();
            let device = device.clone();
            tokio::spawn(async move {
                while let Some(line) = said.recv().await {
                    let e = json!({"kind": "taught", "device": device, "line": line});
                    let _ = out.send(ws::text(&e.to_string())).await;
                }
            })
        };
        let with = |mut p: Value| {
            p["device"] = device.clone();
            p
        };
        let r = client
            .call_with("teach", with(json!({"page": true})), |line| {
                let _ = lines.send(line.to_string());
            })
            .await;
        drop(lines);
        let _ = forward.await;
        let saved = match r {
            Ok(r) => {
                let steps = r["steps"].as_array().cloned().unwrap_or_default();
                crate::commands::save_taught(&mut client, &with, &file, steps, &r, false).await
            }
            Err(e) => Err(e),
        };
        tell(match saved {
            Ok(line) => json!({"kind": "taught", "device": device, "saved": line}),
            Err(e) => {
                json!({"kind": "refused", "device": device, "op": "teach", "message": e.message()})
            }
        })
        .await;
    });
    Ok(())
}

/// One screen for a page: asks the daemon for it and turns what comes back into frames for the page.
async fn view(
    socket: PathBuf,
    device: String,
    session: String,
    attach: bool,
    no: u8,
    out: tokio::sync::mpsc::Sender<Vec<u8>>,
) {
    let say = |state: &str, message: &str| {
        ws::text(&json!({"kind": "screen", "device": device, "no": no, "state": state, "message": message}).to_string())
    };
    let started = async {
        let mut daemon = Client::connect_to_as(&socket, &format!("{session}-{no}"), "live").await?;
        daemon
            .call(
                "video",
                json!({"device": device, "attach": attach, "binary": true}),
            )
            .await?;
        Ok::<_, crate::client::Failure>(daemon)
    }
    .await;
    let mut daemon = match started {
        Ok(d) => d,
        Err(e) => {
            let _ = out.send(say("error", &e.message())).await;
            return;
        }
    };
    if out.send(say("streaming", "")).await.is_err() {
        return;
    }
    let frames = daemon.raw();
    let mut shown = "";
    while let Ok(Some((flags, rest))) = video::read_frame_head(frames).await {
        let mode = match flags & (8 | 16) {
            0 => "video",
            _ => "snapshot",
        };
        if mode != shown {
            shown = mode;
            let told = json!({"kind": "mode", "device": device, "no": no, "mode": mode});
            if out.send(ws::text(&told.to_string())).await.is_err() {
                return;
            }
        }
        let mut message = ws::binary_head(2 + rest);
        message.extend_from_slice(&[flags, no]);
        let at = message.len();
        message.resize(at + rest, 0);
        if frames.read_exact(&mut message[at..]).await.is_err() {
            break;
        }
        if out.send(message).await.is_err() {
            return;
        }
    }
    let _ = out.send(say("ended", "")).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(no: u8, attach: bool) -> Screen {
        Screen {
            task: tokio::spawn(std::future::pending()),
            no,
            attach,
        }
    }

    #[tokio::test]
    async fn screen_numbers_skip_the_ones_still_held_when_they_wrap() {
        let mut views = Screens::default();
        let kept = views.number();
        views.put("a", screen(kept, false));
        for i in 0..300 {
            let no = views.number();
            assert_ne!(no, kept, "number {i}");
            views.put("b", screen(no, false));
        }
    }

    #[tokio::test]
    async fn a_keyframe_restarts_with_the_views_attach_at_most_once_in_two_seconds() {
        let mut views = Screens::default();
        let at = tokio::time::Instant::now();
        assert_eq!(views.keyframe("a", at), None, "no screen to restart");
        views.put("a", screen(1, true));
        assert_eq!(views.keyframe("a", at), Some(true));
        assert_eq!(views.keyframe("a", at + Duration::from_millis(1900)), None);
        assert_eq!(
            views.keyframe("a", at + KEYFRAME_EVERY),
            Some(true),
            "the lease the view took is asked for again"
        );
        views.put("b", screen(2, false));
        assert_eq!(views.keyframe("b", at + KEYFRAME_EVERY), Some(false));
    }

    #[test]
    fn each_page_presents_the_token_the_daemon_wrote_last() {
        let home = tempfile::tempdir().unwrap();
        crate::daemon::human::keep(home.path(), "first").unwrap();
        let state = State {
            key: String::new(),
            host: String::new(),
            origin: String::new(),
            socket: PathBuf::new(),
            human: Mutex::new("first".into()),
            human_file: Some(crate::daemon::human::file(home.path())),
            tokens: Mutex::default(),
            folder: PathBuf::new(),
        };
        assert_eq!(state.human(), "first");
        crate::daemon::human::keep(home.path(), "second\n").unwrap();
        assert_eq!(state.human(), "second");
        std::fs::remove_file(crate::daemon::human::file(home.path())).unwrap();
        assert_eq!(state.human(), "second");
    }
}
