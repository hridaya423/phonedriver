//! Source Sight for a React Native dev build (decisions D343 and D344): where the app's own code made each element
//! on screen, read from React's fibers through Metro's inspector and turned into a file and line by Metro's own
//! `/symbolicate`. Metro runs on this machine, so every connection is to loopback and nothing listens here.

use std::collections::HashMap;

use phonedriver_core::device::{AppId, Result};
use phonedriver_core::error::Error;
use phonedriver_core::geometry::Rect;
use phonedriver_core::sight::{Made, Sight};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::adb::Adb;
use crate::devtools::{message, send, upgrade_to};
use crate::flutter::Reload;

const READ_FIBERS: &str = include_str!("react_native.js");
const DEFAULT_PORT: u16 = 8081;
const LARGEST_ANSWER: u64 = 32 << 20;
/// Seen on Windows: a connection to a loopback port nobody listens on is retried for about 2 s before it fails.
const CONNECT_WAIT: std::time::Duration = std::time::Duration::from_millis(300);

fn refused(detail: String) -> Error {
    Error::Refused { detail }
}

fn silent(app: &str) -> Error {
    Error::Transport {
        detail: format!(
            "{app}'s script did not answer through Metro; reload the app (`r` in Metro's terminal)"
        ),
    }
}

fn no_metro(app: &str, ports: &[u16]) -> Error {
    let ports: Vec<String> = ports.iter().map(u16::to_string).collect();
    refused(format!(
        "{app} gives no source lines: it is a React Native app, and no Metro answers on this machine at port {}. A dev build gets its script from Metro (`npx react-native start`, then `adb reverse tcp:8081 tcp:8081`)",
        ports.join(" or ")
    ))
}

fn not_listed(app: &str, port: u16) -> Error {
    refused(format!(
        "{app} gives no source lines: Metro at port {port} lists no debugger target for it, as for a bundled or release build. A dev build that loads its script from Metro gives them"
    ))
}

fn several(app: &str, n: usize) -> Error {
    refused(format!(
        "{app} gives no source lines: Metro lists {n} debugger targets for it, as when it runs on more than one device; leave one running and read again"
    ))
}

fn no_hook(app: &str) -> Error {
    refused(format!(
        "{app} gives no source lines: its script has no React DevTools hook, as in a release build"
    ))
}

fn nothing_drawn(app: &str) -> Error {
    refused(format!(
        "{app} gives no source lines: React has drawn nothing yet; read again once its screen is up"
    ))
}

fn no_folder(app: &str) -> Error {
    refused(format!(
        "{app} gives no source lines: Metro's answer named no project folder"
    ))
}

/// Where the app's own code made what it shows now, through the Metro on this machine that lists the app. `known` is
/// whether the app's log showed a React Native app; an app that log does not show and Metro does not list gives `None`.
pub(crate) async fn sight(
    adb: &Adb,
    serial: &str,
    app: &AppId,
    known: bool,
) -> Result<Option<Sight>> {
    let name = &app.0;
    let mut ports = adb.reverse_ports(serial).await?;
    if !ports.contains(&DEFAULT_PORT) {
        ports.push(DEFAULT_PORT);
    }
    let (port, ws_path) = match find_metro(&ports, name).await? {
        Found::Here(port, ws_path) => (port, ws_path),
        _ if !known => return Ok(None),
        Found::Elsewhere(port) => return Err(not_listed(name, port)),
        Found::Nowhere => return Err(no_metro(name, &ports)),
    };
    let connect = || async {
        TcpStream::connect(("127.0.0.1", port))
            .await
            .map_err(|_| silent(name))
    };
    let (mut cdp, mut http) = (connect().await?, connect().await?);
    read(
        &mut cdp,
        &ws_path,
        &format!("127.0.0.1:{port}"),
        &mut http,
        name,
    )
    .await
    .map(Some)
}

enum Found {
    Here(u16, String),
    Elsewhere(u16),
    Nowhere,
}

async fn find_metro(ports: &[u16], app: &str) -> Result<Found> {
    let mut elsewhere = None;
    for &port in ports {
        let Ok(Ok(mut s)) =
            tokio::time::timeout(CONNECT_WAIT, TcpStream::connect(("127.0.0.1", port))).await
        else {
            continue;
        };
        let Ok(targets) = http(&mut s, "GET", "/json/list", None).await else {
            continue;
        };
        let mine: Vec<&Value> = targets
            .as_array()
            .into_iter()
            .flatten()
            .filter(|t| t["appId"] == app)
            .collect();
        match mine[..] {
            [] => elsewhere = elsewhere.or(Some(port)),
            [one] => {
                let path = ws_path(one).ok_or_else(|| silent(app))?;
                return Ok(Found::Here(port, path));
            }
            _ => return Err(several(app, mine.len())),
        }
    }
    Ok(elsewhere.map_or(Found::Nowhere, Found::Elsewhere))
}

fn ws_path(target: &Value) -> Option<String> {
    let url = target["webSocketDebuggerUrl"].as_str()?;
    let rest = url.strip_prefix("ws://")?;
    Some(rest[rest.find('/')?..].to_string())
}

/// Seen on Windows: a connection to a loopback port nobody listens on is retried for about 2 s before it fails.
const RELOAD_CONNECT_WAIT: std::time::Duration = std::time::Duration::from_secs(3);
const RELOAD_ANSWER_WAIT: std::time::Duration = std::time::Duration::from_secs(10);

/// Asks the Metro on this machine at `port` to reload `app`, which it must list as running a build that loads its
/// JavaScript from it (decision D1136). Metro reloads every app connected to it.
pub async fn metro_reload(port: u16, app: &str) -> Reload {
    let open = || async move {
        tokio::time::timeout(RELOAD_CONNECT_WAIT, TcpStream::connect(("127.0.0.1", port)))
            .await
            .ok()
            .and_then(std::result::Result::ok)
    };
    let nobody = || Reload::Unavailable(format!("no Metro answers at 127.0.0.1:{port}"));
    let Some(mut s) = open().await else {
        return nobody();
    };
    let listed =
        tokio::time::timeout(RELOAD_ANSWER_WAIT, http(&mut s, "GET", "/json/list", None)).await;
    let Ok(Ok(targets)) = listed else {
        return Reload::Unavailable(format!("what answers at 127.0.0.1:{port} is not Metro"));
    };
    if !targets
        .as_array()
        .is_some_and(|t| t.iter().any(|t| t["appId"] == app))
    {
        return Reload::Unavailable(format!(
            "Metro at 127.0.0.1:{port} lists no running {app}: a debug build that loads its JavaScript from Metro is the one it reloads (on Android, `adb reverse tcp:{port} tcp:{port}`)"
        ));
    }
    let Some(mut s) = open().await else {
        return nobody();
    };
    match tokio::time::timeout(RELOAD_ANSWER_WAIT, exchange(&mut s, "GET", "/reload", None)).await {
        Ok(Ok((true, _))) => Reload::Done,
        _ => Reload::Refused(format!(
            "Metro at 127.0.0.1:{port} did not take `/reload`; press `r` in its terminal"
        )),
    }
}

async fn http<S: AsyncRead + AsyncWrite + Unpin>(
    s: &mut S,
    method: &str,
    path: &str,
    body: Option<&Value>,
) -> Result<Value> {
    let (ok, body) = exchange(s, method, path, body).await?;
    if !ok {
        return Err(silent("the app"));
    }
    serde_json::from_slice(&body).map_err(|_| silent("the app"))
}

/// One request to Metro: whether it answered 200, and the body.
async fn exchange<S: AsyncRead + AsyncWrite + Unpin>(
    s: &mut S,
    method: &str,
    path: &str,
    body: Option<&Value>,
) -> Result<(bool, Vec<u8>)> {
    let body = body.map(Value::to_string).unwrap_or_default();
    let request = format!(
        "{method} {path} HTTP/1.0\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    s.write_all(request.as_bytes())
        .await
        .map_err(|_| silent("the app"))?;
    let mut answer = Vec::new();
    s.take(LARGEST_ANSWER)
        .read_to_end(&mut answer)
        .await
        .map_err(|_| silent("the app"))?;
    let start = answer
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| silent("the app"))?
        + 4;
    let ok = answer.starts_with(b"HTTP/1.1 200") || answer.starts_with(b"HTTP/1.0 200");
    Ok((ok, answer.split_off(start)))
}

#[derive(Deserialize)]
struct Fibers {
    hook: bool,
    #[serde(default)]
    urls: Vec<String>,
    #[serde(default)]
    f: Vec<Fiber>,
}

/// One fiber as `react_native.js` reports it: `p` its parent and `o` its owner (the fiber whose render made it) as
/// indexes, `s` where its element was made (script address index, line, column).
#[derive(Deserialize)]
struct Fiber {
    p: i64,
    #[serde(default)]
    n: String,
    #[serde(default)]
    h: u8,
    t: Option<String>,
    a: Option<String>,
    x: Option<String>,
    o: Option<usize>,
    s: Option<(usize, u32, u32)>,
    r: Option<[f32; 4]>,
}

struct Site {
    file: String,
    line: u32,
    column: u32,
}

pub(crate) async fn read<S, H>(
    cdp: &mut S,
    ws_path: &str,
    host: &str,
    metro: &mut H,
    app: &str,
) -> Result<Sight>
where
    S: AsyncRead + AsyncWrite + Unpin,
    H: AsyncRead + AsyncWrite + Unpin,
{
    let origin = format!("http://{host}");
    upgrade_to(cdp, ws_path, host, Some(&origin))
        .await
        .map_err(|_| silent(app))?;
    send(
        cdp,
        &json!({"id": 1, "method": "Runtime.evaluate", "params": {"expression": READ_FIBERS, "returnByValue": true}}),
    )
    .await
    .map_err(|_| silent(app))?;
    let value = loop {
        let text = message(cdp).await.map_err(|_| silent(app))?;
        let reply: Value = serde_json::from_str(&text).map_err(|_| silent(app))?;
        if reply["id"] == 1 {
            break reply["result"]["result"]["value"].clone();
        }
    };
    let fibers: Fibers = value
        .as_str()
        .and_then(|v| serde_json::from_str(v).ok())
        .ok_or_else(|| silent(app))?;
    if !fibers.hook {
        return Err(no_hook(app));
    }
    if fibers.f.is_empty() {
        return Err(nothing_drawn(app));
    }
    let (frames, at) = asked(&fibers);
    let reply = http(
        metro,
        "POST",
        "/symbolicate",
        Some(&json!({"stack": frames})),
    )
    .await?;
    let sites = reply["stack"]
        .as_array()
        .map(|stack| stack.iter().map(site_of).collect::<Vec<_>>())
        .unwrap_or_default();
    reduce(&fibers, &at, &sites).ok_or_else(|| no_folder(app))
}

fn asked(fibers: &Fibers) -> (Vec<Value>, Vec<Option<usize>>) {
    let mut frames = Vec::new();
    let mut seen: HashMap<(usize, u32, u32), usize> = HashMap::new();
    let at = fibers
        .f
        .iter()
        .map(|f| {
            let key = f.s?;
            Some(*seen.entry(key).or_insert_with(|| {
                frames.push(json!({"file": fibers.urls.get(key.0), "lineNumber": key.1, "column": key.2, "methodName": ""}));
                frames.len() - 1
            }))
        })
        .collect();
    (frames, at)
}

fn site_of(frame: &Value) -> Option<Site> {
    Some(Site {
        file: frame["file"].as_str()?.replace('\\', "/"),
        line: u32::try_from(frame["lineNumber"].as_u64()?).ok()?,
        column: u32::try_from(frame["column"].as_u64()?).ok()?,
    })
}

const LIBRARIES: &str = "/node_modules/";

/// The elements the app's own files made, as `Sight` takes them. A host view a library made is placed by the first
/// owner the app wrote. The root is the folder that holds `node_modules`, read from the library sites.
fn reduce(fibers: &Fibers, at: &[Option<usize>], sites: &[Option<Site>]) -> Option<Sight> {
    let site = |i: usize| at[i].and_then(|n| sites.get(n)).and_then(Option::as_ref);
    let root = (0..fibers.f.len())
        .filter_map(site)
        .find_map(|s| s.file.find(LIBRARIES).map(|at| s.file[..at].to_string()))?;
    let prefix = format!("{root}/");
    let own = |i: usize| {
        let s = site(i).filter(|s| !s.file.contains(LIBRARIES))?;
        let file = s.file.strip_prefix(&prefix)?;
        Some((file.to_string(), s.line, s.column))
    };
    let mut made: Vec<Made> = Vec::new();
    let mut entry: Vec<Option<usize>> = vec![None; fibers.f.len()];
    let mut above: Vec<Option<usize>> = vec![None; fibers.f.len()];
    for (i, f) in fibers.f.iter().enumerate() {
        let parent = usize::try_from(f.p).ok();
        let nearest = parent.and_then(|p| entry[p].or(above[p]));
        above[i] = nearest;
        if let Some((file, line, column)) = own(i) {
            let at = Made {
                widget: f.n.clone(),
                file,
                line,
                column,
                ..Made::default()
            };
            let mut top = nearest;
            if let Some(id) =
                f.t.as_deref()
                    .filter(|id| !carried_above(&made, nearest, id))
            {
                made.push(Made {
                    identifier: Some(id.to_string()),
                    parent: top,
                    ..at.clone()
                });
                top = Some(made.len() - 1);
            }
            made.push(Made { parent: top, ..at });
            entry[i] = Some(made.len() - 1);
        }
        let shown = f.x.as_ref().or(f.a.as_ref());
        if f.h == 1
            && let Some(text) = shown
            && let Some(maker) = owner_made(fibers, i, &own)
        {
            let (j, (file, line, column)) = maker;
            made.push(Made {
                widget: fibers.f[j].n.clone(),
                file,
                line,
                column,
                parent: nearest,
                text: Some(text.clone()),
                bounds: f.r.map(|[x, y, w, h]| Rect { x, y, w, h }),
                ..Made::default()
            });
        }
    }
    Some(Sight {
        framework: "React Native dev build".into(),
        note: None,
        drawn: None,
        root,
        made,
    })
}

/// Whether `from` or an entry above it carries `id`: a component that passes its `testID` down is named by the outer tag.
fn carried_above(made: &[Made], mut from: Option<usize>, id: &str) -> bool {
    while let Some(i) = from {
        if made[i].identifier.as_deref() == Some(id) {
            return true;
        }
        from = made[i].parent;
    }
    false
}

fn owner_made(
    fibers: &Fibers,
    mut i: usize,
    own: &impl Fn(usize) -> Option<(String, u32, u32)>,
) -> Option<(usize, (String, u32, u32))> {
    for _ in 0..fibers.f.len() {
        if let Some(place) = own(i) {
            return Some((i, place));
        }
        i = fibers.f[i].o?;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flutter::tests::{client_frame, server_frame};
    use tokio::io::DuplexStream;
    use tokio::net::TcpListener;

    const ROOT: &str = "/home/someone-made-up/shop";
    const BUNDLE: &str = "http://localhost:8081/index.bundle//&platform=android&dev=true";

    /// The Taps screen of the React Native testbed as a dev build's fibers gave it on the API 37 emulator, cut down:
    /// a `Button` with a testID whose library text is upper-cased, a `Pressable` with a `Text` below it, the screen's
    /// title and a tab's label (two places for "Taps"), each element's site a position in the script that Metro's
    /// reply below turns into a file.
    fn fibers() -> Value {
        let f = |p: i64, n: &str, s: u32, extra: Value| {
            let mut row = json!({"p": p, "n": n, "s": [0, s, 1]});
            for (k, v) in extra.as_object().unwrap() {
                row[k] = v.clone();
            }
            row
        };
        json!({"hook": true, "urls": [BUNDLE], "f": [
            f(-1, "Shell", 10, json!({})),
            f(0, "View", 11, json!({})),
            f(1, "View", 12, json!({"o": 1})),
            f(2, "RCTView", 13, json!({"h": 1, "o": 2})),
            f(1, "Button", 14, json!({"t": "b1", "o": 0})),
            f(4, "TouchableNativeFeedback", 15, json!({"t": "b1", "o": 4})),
            f(5, "RCTView", 16, json!({"h": 1, "t": "b1", "o": 5})),
            f(5, "Text", 17, json!({"o": 4})),
            f(7, "RCTText", 18, json!({"h": 1, "x": "PRIMARY", "o": 7, "r": [16.0, 131.8, 379.4, 35.4]})),
            f(1, "Pressable", 19, json!({"t": "b4", "o": 0})),
            f(9, "View", 20, json!({"t": "b4", "o": 9})),
            f(10, "RCTView", 21, json!({"h": 1, "t": "b4", "o": 10})),
            f(11, "Text", 22, json!({"o": 0})),
            f(12, "RCTText", 23, json!({"h": 1, "x": "Ripple", "o": 12})),
            f(1, "Text", 24, json!({"o": 0})),
            f(14, "RCTText", 25, json!({"h": 1, "x": "Taps", "o": 14, "r": [0.0, 54.0, 411.0, 61.0]})),
            f(1, "Text", 26, json!({"o": 0})),
            f(16, "RCTText", 27, json!({"h": 1, "x": "Taps", "o": 16, "r": [20.0, 860.0, 50.0, 20.0]})),
            f(1, "Switch", 28, json!({"t": "notify", "o": 0})),
        ]})
    }

    /// Where Metro put each script line of `fibers()`: `App.tsx` for the app's own, a library file for the rest.
    fn symbolicated(request: &Value, root: &str) -> Value {
        let own = |line: u64| match line {
            10 => Some((52, 7)),
            11 => Some((80, 5)),
            14 => Some((129, 7)),
            19 => Some((141, 7)),
            22 => Some((147, 9)),
            24 => Some((94, 7)),
            26 => Some((115, 13)),
            28 => Some((200, 9)),
            _ => None,
        };
        let stack: Vec<Value> = request["stack"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| match own(f["lineNumber"].as_u64().unwrap()) {
                Some((line, column)) => json!({"file": format!("{root}/App.tsx"), "lineNumber": line, "column": column}),
                None => json!({"file": format!("{root}/node_modules/react-native/Libraries/Components/View/View.js"), "lineNumber": 120, "column": 7}),
            })
            .collect();
        json!({"stack": stack})
    }

    async fn inspector(mut s: DuplexStream, value: Value, origin: &'static str) {
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            head.push(s.read_u8().await.unwrap());
        }
        let head = String::from_utf8(head).unwrap();
        assert!(
            head.starts_with("GET /inspector/debug?device=d&page=1 ")
                && head.contains(&format!("Origin: {origin}\r\n")),
            "{head}"
        );
        s.write_all(b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n")
            .await
            .unwrap();
        s.write_all(&server_frame(
            r#"{"method":"Runtime.executionContextCreated"}"#,
        ))
        .await
        .unwrap();
        while let Some(call) = client_frame(&mut s).await {
            assert_eq!(call["method"], "Runtime.evaluate");
            assert!(call["params"]["returnByValue"].as_bool().unwrap());
            let reply = json!({"id": call["id"], "result": {"result": {"type": "string", "value": value.to_string()}}});
            s.write_all(&server_frame(&reply.to_string()))
                .await
                .unwrap();
        }
    }

    async fn metro(
        mut s: DuplexStream,
        root: &'static str,
        asked: tokio::sync::oneshot::Sender<Value>,
    ) {
        let mut request = Vec::new();
        let mut buf = [0u8; 4096];
        let body = loop {
            let n = s.read(&mut buf).await.unwrap();
            if n == 0 {
                return;
            }
            request.extend_from_slice(&buf[..n]);
            let text = String::from_utf8_lossy(&request).into_owned();
            if let Some((head, body)) = text.split_once("\r\n\r\n") {
                let length: usize = head
                    .lines()
                    .find_map(|l| l.strip_prefix("Content-Length: "))
                    .unwrap()
                    .parse()
                    .unwrap();
                if body.len() >= length {
                    assert!(head.starts_with("POST /symbolicate HTTP/1.0"), "{head}");
                    break body.to_string();
                }
            }
        };
        let request: Value = serde_json::from_str(&body).unwrap();
        let answer = symbolicated(&request, root);
        let _ = asked.send(request);
        s.write_all(
            format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n{answer}").as_bytes(),
        )
        .await
        .unwrap();
    }

    async fn run(value: Value, root: &'static str) -> (Result<Sight>, Option<Value>) {
        let (mut cdp, server) = tokio::io::duplex(1 << 20);
        tokio::spawn(inspector(server, value, "http://127.0.0.1:8081"));
        let (mut http, server) = tokio::io::duplex(1 << 20);
        let (tx, rx) = tokio::sync::oneshot::channel();
        tokio::spawn(metro(server, root, tx));
        let sight = read(
            &mut cdp,
            "/inspector/debug?device=d&page=1",
            "127.0.0.1:8081",
            &mut http,
            "dev.example.shop",
        )
        .await;
        drop((cdp, http));
        (sight, rx.await.ok())
    }

    type Row<'a> = (
        &'a str,
        &'a str,
        u32,
        u32,
        Option<usize>,
        Option<&'a str>,
        Option<&'a str>,
    );

    fn rows(sight: &Sight) -> Vec<Row<'_>> {
        sight
            .made
            .iter()
            .map(|m| {
                (
                    m.widget.as_str(),
                    m.file.as_str(),
                    m.line,
                    m.column,
                    m.parent,
                    m.identifier.as_deref(),
                    m.text.as_deref(),
                )
            })
            .collect()
    }

    #[tokio::test]
    async fn a_dev_builds_fibers_give_the_apps_own_elements_with_their_ids_and_the_text_their_libraries_show()
     {
        let (sight, asked) = run(fibers(), ROOT).await;
        let sight = sight.unwrap();
        assert_eq!(sight.root, ROOT);
        assert_eq!(sight.framework, "React Native dev build");
        let asked = asked.unwrap();
        assert_eq!(
            asked["stack"].as_array().unwrap().len(),
            19,
            "each position once"
        );
        assert_eq!(asked["stack"][0]["file"], BUNDLE);
        assert_eq!(
            rows(&sight),
            [
                ("Shell", "App.tsx", 52, 7, None, None, None),
                ("View", "App.tsx", 80, 5, Some(0), None, None),
                ("Button", "App.tsx", 129, 7, Some(1), Some("b1"), None),
                ("Button", "App.tsx", 129, 7, Some(2), None, None),
                ("Button", "App.tsx", 129, 7, Some(3), None, Some("PRIMARY")),
                ("Pressable", "App.tsx", 141, 7, Some(1), Some("b4"), None),
                ("Pressable", "App.tsx", 141, 7, Some(5), None, None),
                ("Text", "App.tsx", 147, 9, Some(6), None, None),
                ("Text", "App.tsx", 147, 9, Some(7), None, Some("Ripple")),
                ("Text", "App.tsx", 94, 7, Some(1), None, None),
                ("Text", "App.tsx", 94, 7, Some(9), None, Some("Taps")),
                ("Text", "App.tsx", 115, 13, Some(1), None, None),
                ("Text", "App.tsx", 115, 13, Some(11), None, Some("Taps")),
                ("Switch", "App.tsx", 200, 9, Some(1), Some("notify"), None),
                ("Switch", "App.tsx", 200, 9, Some(13), None, None),
            ]
        );
        assert_eq!(
            sight.made[4].bounds,
            Some(Rect {
                x: 16.0,
                y: 131.8,
                w: 379.4,
                h: 35.4
            })
        );
        assert!(!format!("{sight:?}").contains("someone"));
    }

    #[tokio::test]
    async fn a_windows_path_is_read_as_one() {
        let (sight, _) = run(fibers(), "C:\\Users\\made-up\\shop").await;
        let sight = sight.unwrap();
        assert_eq!(sight.root, "C:/Users/made-up/shop");
        assert_eq!(rows(&sight)[2].1, "App.tsx");
    }

    #[test]
    fn a_file_outside_the_folder_that_holds_node_modules_is_not_placed() {
        let fibers = Fibers {
            hook: true,
            urls: vec![],
            f: vec![
                Fiber {
                    p: -1,
                    n: "View".into(),
                    h: 0,
                    t: None,
                    a: None,
                    x: None,
                    o: None,
                    s: None,
                    r: None,
                },
                Fiber {
                    p: 0,
                    n: "Shared".into(),
                    h: 0,
                    t: None,
                    a: None,
                    x: None,
                    o: None,
                    s: None,
                    r: None,
                },
            ],
        };
        let site = |file: &str| {
            Some(Site {
                file: file.into(),
                line: 3,
                column: 4,
            })
        };
        let sites = [
            site("/home/someone-made-up/shop/node_modules/react/index.js"),
            site("/home/someone-made-up/other/shared.ts"),
        ];
        let sight = reduce(&fibers, &[Some(0), Some(1)], &sites).unwrap();
        assert!(sight.made.is_empty());
        assert_eq!(sight.root, "/home/someone-made-up/shop");
    }

    #[tokio::test]
    async fn a_script_without_the_hook_or_a_tree_says_so_and_no_error_holds_a_path() {
        let (e, _) = run(json!({"hook": false}), ROOT).await;
        let e = e.unwrap_err().to_string();
        assert!(
            e.contains("no React DevTools hook, as in a release build"),
            "{e}"
        );
        let (e, _) = run(json!({"hook": true, "urls": [], "f": []}), ROOT).await;
        assert!(e.unwrap_err().to_string().contains("has drawn nothing yet"));
        let mut only_app = fibers();
        only_app["f"] = json!([only_app["f"][0].clone()]);
        let (e, _) = run(only_app, ROOT).await;
        let e = e.unwrap_err().to_string();
        assert!(e.contains("named no project folder"), "{e}");
        for e in [
            no_metro("a.b", &[8081, 8091]),
            not_listed("a.b", 8081),
            several("a.b", 2),
            no_hook("a.b"),
            silent("a.b"),
        ] {
            let all = format!("{e} {e:?}");
            assert!(!all.contains("someone") && !all.contains("/home"), "{all}");
        }
    }

    async fn serve(list: &'static str) -> u16 {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = listener.accept().await {
                let mut buf = [0u8; 1024];
                let _ = s.read(&mut buf).await;
                let _ = s
                    .write_all(
                        format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n{list}")
                            .as_bytes(),
                    )
                    .await;
            }
        });
        port
    }

    async fn closed() -> u16 {
        TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap()
            .local_addr()
            .unwrap()
            .port()
    }

    #[tokio::test]
    async fn metro_is_asked_to_reload_only_an_app_it_lists_and_each_other_case_says_why() {
        let listed = r#"[{"appId":"dev.example.shop"}]"#;
        let why = |r: Reload| match r {
            Reload::Done => "done".to_string(),
            Reload::Unavailable(why) => format!("unavailable: {why}"),
            Reload::Refused(why) => format!("refused: {why}"),
        };
        let app = "dev.example.shop";
        assert_eq!(why(metro_reload(serve(listed).await, app).await), "done");
        let e = why(metro_reload(serve("[]").await, app).await);
        assert!(
            e.starts_with("unavailable: ") && e.contains("lists no running dev.example.shop"),
            "{e}"
        );
        let e = why(metro_reload(serve("<html>").await, app).await);
        assert!(
            e.starts_with("unavailable: ") && e.contains("is not Metro"),
            "{e}"
        );
        let e = why(metro_reload(closed().await, app).await);
        assert!(e.starts_with("unavailable: no Metro answers"), "{e}");

        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = listener.accept().await {
                let mut buf = [0u8; 1024];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let (status, body) = match buf[..n].starts_with(b"GET /json/list ") {
                    true => ("200 OK", listed),
                    false => ("500 Internal Server Error", ""),
                };
                let _ = s
                    .write_all(format!("HTTP/1.1 {status}\r\n\r\n{body}").as_bytes())
                    .await;
            }
        });
        let e = why(metro_reload(port, app).await);
        assert!(e.starts_with("refused: ") && e.contains("press `r`"), "{e}");
    }

    #[tokio::test]
    async fn the_metro_that_lists_the_app_is_found_among_the_ports_and_each_other_case_has_its_own_line()
     {
        let target = r#"{"appId":"dev.example.shop","webSocketDebuggerUrl":"ws://127.0.0.1:8081/inspector/debug?device=d&page=1"}"#;
        let one = serve(Box::leak(format!("[{target}]").into_boxed_str())).await;
        let two = serve(Box::leak(format!("[{target},{target}]").into_boxed_str())).await;
        let other =
            serve(r#"[{"appId":"dev.example.other","webSocketDebuggerUrl":"ws://127.0.0.1:1/x"}]"#)
                .await;
        let none = closed().await;

        let Found::Here(port, path) = find_metro(&[none, other, one], "dev.example.shop")
            .await
            .unwrap()
        else {
            panic!("the listed Metro is found")
        };
        assert_eq!(
            (port, path.as_str()),
            (one, "/inspector/debug?device=d&page=1")
        );

        let e = find_metro(&[none, two], "dev.example.shop")
            .await
            .err()
            .unwrap()
            .to_string();
        assert!(e.contains("lists 2 debugger targets"), "{e}");
        assert!(matches!(
            find_metro(&[none, other], "dev.example.shop").await.unwrap(),
            Found::Elsewhere(p) if p == other
        ));
        let started = std::time::Instant::now();
        assert!(matches!(
            find_metro(&[none, closed().await, closed().await], "dev.example.shop")
                .await
                .unwrap(),
            Found::Nowhere
        ));
        assert!(
            started.elapsed() < std::time::Duration::from_millis(1500),
            "{:?}",
            started.elapsed()
        );
        let e = not_listed("dev.example.shop", other).to_string();
        assert!(
            e.contains(&format!(
                "Metro at port {other} lists no debugger target for it, as for a bundled or release build"
            )),
            "{e}"
        );
        let e = no_metro("dev.example.shop", &[none]).to_string();
        assert!(
            e.contains(&format!("no Metro answers on this machine at port {none}"))
                && e.contains("npx react-native start"),
            "{e}"
        );
    }
}
