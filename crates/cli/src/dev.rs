//! `phonedriver dev` (decision D235): watch a built app, and after each build install it, go down a saved path to the
//! screen being worked on and say what changed there since the last arrival. A Flutter or React Native project is
//! reloaded in place instead when only its Dart or JavaScript changed (decision D1136).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant, SystemTime};

use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::client::{Client, Failure};
use crate::commands::{Globals, Replay, put_display};
use crate::daemon::socket;
use crate::paths;
use phonedriver_core::element::Element;
use phonedriver_core::render::{json_safe, plural, quote};

const POLL: Duration = Duration::from_millis(100);

/// Listing the source folder runs git, so while it changes it is read less often than one file, and the system's
/// reports of changes are gathered this long before the folder is listed.
const SOURCES_POLL: Duration = Duration::from_millis(300);

/// How many of a failed build's last lines are printed.
const BUILD_LINES: usize = 12;

/// A build writes its file in pieces; it is finished once its size and time have held this long.
const QUIET: Duration = Duration::from_millis(500);

/// How many rounds in a row `dev -- <build>` starts from files that changed while a round ran before it waits for a
/// save (decision D311): one for a save made during a build, one to learn a file the build writes, one spare.
const ROUNDS_IN_A_ROW: usize = 3;

pub(crate) struct Dev {
    pub artifact: PathBuf,
    pub path: String,
    pub once: bool,
    pub vars: Vec<(String, String)>,
    /// The build command given after `--`; with it the source folder is watched instead of the artifact.
    pub build: Vec<String>,
    pub hot_reload: HotReload,
    pub vm_service: Option<String>,
    pub metro_port: u16,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, clap::ValueEnum)]
pub(crate) enum HotReload {
    #[default]
    Auto,
    Flutter,
    Rn,
    Off,
}

/// What a change to the project's own language is reloaded through.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Channel {
    /// `--vm-service`: an address, or the file `flutter run` writes it to.
    Flutter(String),
    Metro(u16),
}

impl Channel {
    fn by(&self) -> &'static str {
        match self {
            Channel::Flutter(_) => "flutter",
            Channel::Metro(_) => "metro",
        }
    }

    fn described(&self) -> String {
        match self {
            Channel::Flutter(_) => "hot reloading Flutter through the VM service".into(),
            Channel::Metro(port) => {
                format!("reloading React Native through Metro at 127.0.0.1:{port}")
            }
        }
    }

    /// What a change to `file`, as the folder's listing names it, calls for: a reload carries the project's own
    /// language to the running app, and native code, build files, dependencies and the bundler's settings need a
    /// build. Anything else, such as a README or a log written into the folder, is neither.
    fn kind(&self, file: &str) -> Kind {
        let name = file.rsplit('/').next().unwrap_or_default();
        if file
            .rsplit_once('/')
            .map(|(dirs, _)| dirs)
            .unwrap_or_default()
            .split('/')
            .any(|seg| matches!(seg, "android" | "ios" | "macos" | "windows" | "linux"))
        {
            return Kind::Native;
        }
        let ext = name
            .rsplit_once('.')
            .map(|(_, e)| e.to_ascii_lowercase())
            .unwrap_or_default();
        let ext = ext.as_str();
        let settings = matches!(
            name,
            "pubspec.yaml"
                | "pubspec.lock"
                | "l10n.yaml"
                | "package.json"
                | "package-lock.json"
                | "yarn.lock"
                | "pnpm-lock.yaml"
                | "bun.lock"
                | "bun.lockb"
                | "app.json"
                | "Podfile"
                | "Podfile.lock"
                | "Gemfile"
                | "CMakeLists.txt"
        ) || ["metro.config.", "babel.config.", "app.config."]
            .iter()
            .any(|p| name.starts_with(p));
        let code = matches!(
            ext,
            "kt" | "java"
                | "swift"
                | "m"
                | "mm"
                | "h"
                | "c"
                | "cc"
                | "cpp"
                | "gradle"
                | "kts"
                | "pbxproj"
                | "plist"
                | "xcconfig"
                | "podspec"
                | "properties"
                | "xml"
                | "storyboard"
                | "xib"
                | "entitlements"
                | "arb"
                | "so"
                | "aar"
                | "jar"
        );
        if settings || code {
            return Kind::Native;
        }
        let asset = matches!(ext, "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg");
        let font = matches!(ext, "ttf" | "otf");
        match self {
            Channel::Flutter(_) if ext == "dart" || asset => Kind::Reload,
            Channel::Flutter(_) if font => Kind::Native,
            Channel::Metro(_)
                if asset || matches!(ext, "js" | "jsx" | "ts" | "tsx" | "mjs" | "cjs" | "json") =>
            {
                Kind::Reload
            }
            Channel::Metro(_) if font => Kind::Native,
            _ => Kind::Other,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Reload,
    Native,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Framework {
    Flutter,
    ReactNative,
}

fn framework(folder: &Path) -> Option<Framework> {
    let read = |name: &str| std::fs::read_to_string(folder.join(name)).ok();
    if read("pubspec.yaml").is_some_and(|p| p.lines().any(|l| l.trim() == "sdk: flutter")) {
        return Some(Framework::Flutter);
    }
    let depends = read("package.json")
        .and_then(|p| serde_json::from_str::<Value>(&p).ok())
        .is_some_and(|p| {
            ["dependencies", "devDependencies"]
                .iter()
                .any(|k| p[k]["react-native"].is_string())
        });
    let configured = ["js", "cjs", "mjs", "ts", "json"]
        .iter()
        .any(|ext| folder.join(format!("metro.config.{ext}")).is_file());
    (depends || configured).then_some(Framework::ReactNative)
}

const VM_FILE: &str = ".dart_tool/phonedriver.vm";

/// The file `flutter run --vmservice-out-file` writes in the project, when it is there.
fn vm_file(folder: &Path) -> Option<String> {
    let file = folder.join(VM_FILE);
    file.is_file().then(|| file.to_string_lossy().into_owned())
}

/// What to reload through, and what to say when this folder could be reloaded but cannot be yet.
fn channel(
    hot: HotReload,
    vm: Option<&str>,
    port: u16,
    folder: &Path,
    once: bool,
) -> Result<(Option<Channel>, Option<String>), String> {
    if let Some(vm) = vm.filter(|v| v.contains("://")) {
        vm_address(vm)?;
    }
    let flutter = |vm: &str| Some(Channel::Flutter(vm.to_string()));
    Ok(match (hot, vm) {
        (HotReload::Off, _) => (None, None),
        (HotReload::Flutter, Some(vm)) => (flutter(vm), None),
        (HotReload::Flutter, None) => match vm_file(folder) {
            Some(file) => (flutter(&file), None),
            None => {
                return Err(format!(
                    "--hot-reload flutter needs --vm-service: the address `flutter run` prints, or the file it writes with `flutter run --vmservice-out-file={VM_FILE}`"
                ));
            }
        },
        (HotReload::Rn, _) => (Some(Channel::Metro(port)), None),
        (HotReload::Auto, _) if once => (None, None),
        (HotReload::Auto, Some(vm)) => (flutter(vm), None),
        (HotReload::Auto, None) => match framework(folder) {
            Some(Framework::ReactNative) => (Some(Channel::Metro(port)), None),
            Some(Framework::Flutter) => match vm_file(folder) {
                Some(file) => (flutter(&file), None),
                None => (
                    None,
                    Some(format!(
                        "hot reload off: for this Flutter project, run `flutter run --vmservice-out-file={VM_FILE}`, then start `dev` again, which finds that file"
                    )),
                ),
            },
            None => (None, None),
        },
    })
}

/// `channel`'s pick, with a VM file `auto` found in the folder asked first: one left by a `flutter run` that ended
/// turns hot reload off with a note, and `dev` builds or installs as it would without one.
async fn answering(
    hot: HotReload,
    vm: Option<&str>,
    picked: (Option<Channel>, Option<String>),
) -> (Option<Channel>, Option<String>) {
    let Some(found @ Channel::Flutter(_)) = picked.0.as_ref().filter(|_| vm.is_none()) else {
        return picked;
    };
    if !matches!(hot, HotReload::Auto) {
        return picked;
    }
    match reload(found, "", true).await {
        Reloaded::Unavailable(why) => (
            None,
            Some(format!(
                "hot reload off: {VM_FILE} is from a `flutter run` that does not answer ({why}); run `flutter run --vmservice-out-file={VM_FILE}`, then start `dev` again"
            )),
        ),
        _ => picked,
    }
}

/// How a try at reloading ended (decision D1136).
#[derive(Debug, Clone, PartialEq, Eq)]
enum Reloaded {
    Done,
    /// Nothing there can reload the app, so a build is the way to the change.
    Unavailable(String),
    /// The reload was tried and refused, as for a change that does not compile.
    Refused(String),
}

fn vm_address(value: &str) -> Result<VmService, String> {
    let text = match value.contains("://") {
        true => value.to_string(),
        false => std::fs::read_to_string(value)
            .map_err(|e| format!("cannot read the VM service file {value}: {e}"))?,
    };
    VmService::parse(&text).ok_or_else(|| {
        "--vm-service is not a VM service on this machine: give `http://127.0.0.1:<port>/<code>=/` as `flutter run` prints it, or the file it writes".to_string()
    })
}

/// Reloads through `channel`; with `ask_only`, only finds out whether a `flutter run` is there to ask.
async fn reload(channel: &Channel, app: &str, ask_only: bool) -> Reloaded {
    match channel {
        Channel::Flutter(vm) => match vm_address(vm) {
            Err(why) => Reloaded::Unavailable(why),
            Ok(vm) => flutter_reload(&vm, !ask_only).await,
        },
        Channel::Metro(port) => metro_reload(*port, app).await,
    }
}

/// A `flutter run`'s VM service on this machine. Its path holds the auth code, so it has no `Debug`.
struct VmService {
    address: &'static str,
    port: u16,
    ws_path: String,
}

impl VmService {
    /// The address `flutter run` prints (`http://127.0.0.1:<port>/<code>=/`) or writes with `--vmservice-out-file`
    /// (`ws://127.0.0.1:<port>/<code>=/ws`). Only an address on this machine is taken.
    fn parse(text: &str) -> Option<VmService> {
        let text = text.trim();
        let rest = text
            .strip_prefix("http://")
            .or_else(|| text.strip_prefix("ws://"))?;
        let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
        let (host, port) = authority.rsplit_once(':')?;
        let address = match host {
            "127.0.0.1" | "localhost" => "127.0.0.1",
            "[::1]" => "::1",
            _ => return None,
        };
        let path = path.trim_end_matches('/');
        let code = match path.strip_suffix("ws") {
            Some(before) if before.is_empty() || before.ends_with('/') => {
                before.trim_end_matches('/')
            }
            _ => path,
        };
        if !code
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '=' | '-' | '_'))
        {
            return None;
        }
        let ws_path = match code {
            "" => "/ws".to_string(),
            code => format!("/{code}/ws"),
        };
        Some(VmService {
            address,
            port: port.parse().ok()?,
            ws_path,
        })
    }
}

/// Seen on Windows: a connection to a loopback port nobody listens on is retried for about 2 s before it fails.
const CONNECT_WAIT: Duration = Duration::from_secs(3);
/// How long registrations still on their way after `getVM`'s answer are waited for.
const REGISTRATION_WAIT: Duration = Duration::from_millis(500);
const ANSWER_WAIT: Duration = Duration::from_secs(10);
/// A reload compiles what changed; a large change on a slow machine takes tens of seconds.
const RELOAD_WAIT: Duration = Duration::from_secs(120);
/// The most of a message that is read. `getVM` and Metro's target list are a few kilobytes.
const LARGEST_ANSWER: u64 = 4 << 20;

async fn connect(address: &str, port: u16) -> Option<TcpStream> {
    tokio::time::timeout(CONNECT_WAIT, TcpStream::connect((address, port)))
        .await
        .ok()?
        .ok()
}

/// Asks the `flutter run` attached at `vm` to hot reload: it compiles what changed, sends it to the app and
/// reassembles it, keeping the app's state. Without it nothing compiles the change, so that is `Unavailable`. With
/// `now` false it only finds out whether one is attached.
async fn flutter_reload(vm: &VmService, now: bool) -> Reloaded {
    let Some(mut s) = connect(vm.address, vm.port).await else {
        return Reloaded::Unavailable(
            "nothing answers at the VM service: is `flutter run` still running?".into(),
        );
    };
    let host = match vm.address {
        "::1" => format!("[::1]:{}", vm.port),
        addr => format!("{addr}:{}", vm.port),
    };
    let found = tokio::time::timeout(ANSWER_WAIT, find_reload(&mut s, &vm.ws_path, &host)).await;
    let (method, isolate) = match found {
        Ok(Ok(found)) => found,
        Ok(Err(why)) => return why,
        Err(_) => return Reloaded::Unavailable("the VM service did not answer".into()),
    };
    if !now {
        return Reloaded::Done;
    }
    let gone = || Reloaded::Unavailable("the VM service closed the connection".into());
    let call = json!({"jsonrpc": "2.0", "id": "3", "method": method, "params": {"isolateId": isolate, "force": false, "pause": false}});
    if send(&mut s, &call).await.is_none() {
        return gone();
    }
    match tokio::time::timeout(RELOAD_WAIT, answer(&mut s, "3", &mut None)).await {
        Err(_) => Reloaded::Refused(format!(
            "`flutter run` did not finish the reload in {} s",
            RELOAD_WAIT.as_secs()
        )),
        Ok(None) => gone(),
        Ok(Some(reply)) if reply.get("error").is_none() => Reloaded::Done,
        // Seen with Flutter 3.50.1: a change that does not compile comes back as an error with an empty message.
        Ok(Some(reply)) => match reply["error"]["message"].as_str() {
            Some(why) if !why.is_empty() => {
                Reloaded::Refused(format!("`flutter run` said {why:?}; its terminal says why"))
            }
            _ => Reloaded::Refused(
                "`flutter run` could not reload the change; its terminal says why".into(),
            ),
        },
    }
}

/// The method `flutter run` registered to reload with, and the isolate to reload.
async fn find_reload(
    s: &mut TcpStream,
    ws_path: &str,
    host: &str,
) -> Result<(String, String), Reloaded> {
    let gone = || Reloaded::Unavailable("the VM service closed the connection".into());
    if upgrade(s, ws_path, host).await.is_none() {
        return Err(Reloaded::Unavailable(
            "the VM service refused the connection: use the address `flutter run` printed last"
                .into(),
        ));
    }
    let mut method = None;
    let listen = json!({"jsonrpc": "2.0", "id": "1", "method": "streamListen", "params": {"streamId": "Service"}});
    send(s, &listen).await.ok_or_else(gone)?;
    answer(s, "1", &mut method).await.ok_or_else(gone)?;
    let ask = json!({"jsonrpc": "2.0", "id": "2", "method": "getVM", "params": {}});
    send(s, &ask).await.ok_or_else(gone)?;
    let vm = answer(s, "2", &mut method).await.ok_or_else(gone)?;
    if method.is_none() {
        let _ = tokio::time::timeout(REGISTRATION_WAIT, async {
            while method.is_none() {
                let Some(text) = message(s).await else { break };
                if let Ok(m) = serde_json::from_str(&text) {
                    registered(&m, &mut method);
                }
            }
        })
        .await;
    }
    let method = method.ok_or_else(|| {
        Reloaded::Unavailable(
            "no `flutter run` is attached to this VM service, so nothing compiles the change"
                .into(),
        )
    })?;
    let isolates = vm["result"]["isolates"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let isolate = isolates
        .iter()
        .find(|i| i["name"] == "main")
        .or_else(|| isolates.first())
        .and_then(|i| i["id"].as_str())
        .ok_or_else(|| Reloaded::Unavailable("the VM service lists no running isolate".into()))?
        .to_string();
    Ok((method, isolate))
}

/// Reads until the answer to call `id`, keeping the method a `reloadSources` registration names on the way.
async fn answer(s: &mut TcpStream, id: &str, method: &mut Option<String>) -> Option<Value> {
    loop {
        let reply: Value = serde_json::from_str(&message(s).await?).ok()?;
        registered(&reply, method);
        if reply["id"] == id {
            return Some(reply);
        }
    }
}

fn registered(message: &Value, method: &mut Option<String>) {
    let event = &message["params"]["event"];
    if event["kind"] == "ServiceRegistered"
        && event["service"] == "reloadSources"
        && let Some(name) = event["method"].as_str()
    {
        *method = Some(name.to_string());
    }
}

/// The upgrade of `s` to a WebSocket at `ws_path` on `host`.
async fn upgrade(s: &mut TcpStream, ws_path: &str, host: &str) -> Option<()> {
    let ask = format!(
        "GET {ws_path} HTTP/1.1\r\nHost: {host}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: cGhvbmVkcml2ZXItcGFnZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n"
    );
    s.write_all(ask.as_bytes()).await.ok()?;
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.push(s.read_u8().await.ok()?);
        if head.len() > 16 * 1024 {
            return None;
        }
    }
    head.starts_with(b"HTTP/1.1 101").then_some(())
}

/// One text frame to the server, masked as RFC 6455 requires of a client.
async fn send(s: &mut TcpStream, call: &Value) -> Option<()> {
    let mut mask = [0u8; 4];
    getrandom::fill(&mut mask).ok()?;
    let data = call.to_string().into_bytes();
    let mut out = vec![0x81];
    match data.len() {
        n if n < 126 => out.push(0x80 | n as u8),
        n => {
            out.push(0x80 | 126);
            out.extend_from_slice(&u16::try_from(n).ok()?.to_be_bytes());
        }
    }
    out.extend_from_slice(&mask);
    out.extend(data.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
    s.write_all(&out).await.ok()
}

/// The server's next text message, its pieces joined; `None` when it closed.
async fn message(s: &mut TcpStream) -> Option<String> {
    let mut whole = Vec::new();
    loop {
        let first = s.read_u8().await.ok()?;
        let second = s.read_u8().await.ok()?;
        let length = match second & 0x7F {
            126 => u64::from(s.read_u16().await.ok()?),
            127 => s.read_u64().await.ok()?,
            n => u64::from(n),
        };
        if length.saturating_add(whole.len() as u64) > LARGEST_ANSWER {
            return None;
        }
        let mut payload = vec![0; length as usize];
        s.read_exact(&mut payload).await.ok()?;
        match first & 0x0F {
            0x8 => return None,
            0x9 | 0xA => continue,
            _ => whole.extend(payload),
        }
        if first & 0x80 != 0 {
            return Some(String::from_utf8_lossy(&whole).into_owned());
        }
    }
}

/// One `GET` of `path` from Metro on this machine: whether it answered 200, and the body.
async fn get(port: u16, path: &str) -> Option<(bool, Vec<u8>)> {
    let mut s = connect("127.0.0.1", port).await?;
    let ask = format!("GET {path} HTTP/1.0\r\nHost: 127.0.0.1\r\nContent-Length: 0\r\n\r\n");
    tokio::time::timeout(ANSWER_WAIT, async {
        s.write_all(ask.as_bytes()).await.ok()?;
        let mut answer = Vec::new();
        s.take(LARGEST_ANSWER).read_to_end(&mut answer).await.ok()?;
        let start = answer.windows(4).position(|w| w == b"\r\n\r\n")? + 4;
        let ok = answer.starts_with(b"HTTP/1.1 200") || answer.starts_with(b"HTTP/1.0 200");
        Some((ok, answer.split_off(start)))
    })
    .await
    .ok()?
}

/// Asks the Metro on this machine at `port` to reload `app`, which it must list as running a build that loads its
/// JavaScript from it (decision D1136). Metro reloads every app connected to it.
async fn metro_reload(port: u16, app: &str) -> Reloaded {
    if connect("127.0.0.1", port).await.is_none() {
        return Reloaded::Unavailable(format!("no Metro answers at 127.0.0.1:{port}"));
    }
    let targets = match get(port, "/json/list").await {
        Some((true, body)) => serde_json::from_slice::<Value>(&body).ok(),
        _ => None,
    };
    let Some(targets) = targets else {
        return Reloaded::Unavailable(format!("what answers at 127.0.0.1:{port} is not Metro"));
    };
    if !targets
        .as_array()
        .is_some_and(|t| t.iter().any(|t| t["appId"] == app))
    {
        return Reloaded::Unavailable(format!(
            "Metro at 127.0.0.1:{port} lists no running {app}: a debug build that loads its JavaScript from Metro is the one it reloads (on Android, `adb reverse tcp:{port} tcp:{port}`)"
        ));
    }
    match get(port, "/reload").await {
        Some((true, _)) => Reloaded::Done,
        _ => Reloaded::Refused(format!(
            "Metro at 127.0.0.1:{port} did not take `/reload`; press `r` in its terminal"
        )),
    }
}

/// The size, newest time and count of a file, or of every file in a folder (an iOS `.app`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Stamp {
    bytes: u64,
    newest: Option<SystemTime>,
    files: u64,
}

fn stamp(path: &Path) -> Option<Stamp> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_dir() {
        return Some(Stamp {
            bytes: meta.len(),
            newest: meta.modified().ok(),
            files: 1,
        });
    }
    let mut all = Stamp {
        bytes: 0,
        newest: None,
        files: 0,
    };
    let mut folders = vec![path.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder).ok()?.flatten() {
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if meta.is_dir() {
                folders.push(entry.path());
                continue;
            }
            all.bytes += meta.len();
            all.files += 1;
            all.newest = all.newest.max(meta.modified().ok());
        }
    }
    Some(all)
}

/// What `read` gives once it differs from `last` and has stopped changing for `QUIET`.
async fn settled<T: PartialEq>(
    poll: Duration,
    last: Option<&T>,
    read: impl Fn() -> Option<T>,
) -> T {
    let mut seen = read();
    let mut since = Instant::now();
    loop {
        tokio::time::sleep(poll).await;
        let now = read();
        if now != seen {
            seen = now;
            since = Instant::now();
            continue;
        }
        if seen.as_ref() != last
            && since.elapsed() >= QUIET
            && let Some(settled) = seen.take()
        {
            return settled;
        }
    }
}

/// Says when something in the source folder may have changed: the operating system's own watch, or, where that
/// cannot be set up, a look every `SOURCES_POLL` (decision D1180).
enum Watch {
    System {
        watcher: Box<notify::RecommendedWatcher>,
        changes: tokio::sync::mpsc::Receiver<()>,
        made: std::sync::mpsc::Receiver<PathBuf>,
        /// The folders watched without what is under them.
        alone: std::collections::HashSet<PathBuf>,
    },
    Polled,
}

/// Folders of dependencies, builds and tools' state: not watched, and a change in them is not a person's save. The
/// builds `dev` starts write to them, and watching a project's `node_modules` takes an inotify watch per folder.
const UNWATCHED: [&str; 8] = [
    ".git",
    "node_modules",
    "target",
    "build",
    ".dart_tool",
    "Pods",
    ".gradle",
    "DerivedData",
];

fn unwatched(name: &std::ffi::OsStr) -> bool {
    UNWATCHED.iter().any(|u| name == *u)
}

/// Whether a report of the system's is a change to a file of the project under `root`: reading one, and a change
/// under an `UNWATCHED` folder of the project, are not.
fn is_change(root: &Path, event: &notify::Event) -> bool {
    !matches!(event.kind, notify::EventKind::Access(_))
        && (event.paths.is_empty()
            || event.paths.iter().any(|p| match p.strip_prefix(root) {
                Ok(inside) => !inside.components().any(|c| unwatched(c.as_os_str())),
                Err(_) => true,
            }))
}

/// The folders to watch so that every folder under `root` is covered but the `UNWATCHED` ones: a tree with none of
/// them in it is one recursive watch, and a folder with one is watched alone and its other folders on their own.
fn watch_plan(root: &Path) -> Vec<(PathBuf, notify::RecursiveMode)> {
    use notify::RecursiveMode::{NonRecursive, Recursive};
    fn visit(dir: &Path, out: &mut Vec<(PathBuf, notify::RecursiveMode)>) -> bool {
        let mut clean = true;
        let mut under = Vec::new();
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            if !entry.file_type().is_ok_and(|t| t.is_dir()) {
                continue;
            }
            if unwatched(&entry.file_name()) {
                clean = false;
                continue;
            }
            let mut inside = Vec::new();
            if visit(&entry.path(), &mut inside) {
                under.push((entry.path(), Recursive));
            } else {
                clean = false;
                under.extend(inside);
            }
        }
        if !clean {
            out.push((dir.to_path_buf(), NonRecursive));
            out.extend(under);
        }
        clean
    }
    let mut out = Vec::new();
    match visit(root, &mut out) {
        true => vec![(root.to_path_buf(), Recursive)],
        false => out,
    }
}

impl Watch {
    /// Sets up the watch of `folder`. It lists the folder's tree, so it runs off the async threads.
    async fn of(folder: &Path) -> Watch {
        let root = std::path::absolute(folder).unwrap_or_else(|_| folder.to_path_buf());
        tokio::task::spawn_blocking(move || Watch::set_up(root))
            .await
            .unwrap_or(Watch::Polled)
    }

    fn set_up(root: PathBuf) -> Watch {
        use notify::Watcher;
        let (tx, changes) = tokio::sync::mpsc::channel(1);
        let (new_folder, made) = std::sync::mpsc::channel();
        let inside = root.clone();
        let watching = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
            let Ok(event) = event else {
                let _ = tx.try_send(());
                return;
            };
            if !is_change(&inside, &event) {
                return;
            }
            if matches!(event.kind, notify::EventKind::Create(_)) {
                for path in &event.paths {
                    let _ = new_folder.send(path.clone());
                }
            }
            let _ = tx.try_send(());
        });
        let plan = watch_plan(&root);
        let alone = plan
            .iter()
            .filter(|(_, mode)| *mode == notify::RecursiveMode::NonRecursive)
            .map(|(path, _)| path.clone())
            .collect();
        let watching = watching.and_then(|mut watcher| {
            let plan = plan
                .into_iter()
                .map(|(path, mode)| match mode {
                    notify::RecursiveMode::Recursive => notify::PathOp::watch_recursive(path),
                    notify::RecursiveMode::NonRecursive => {
                        notify::PathOp::watch_non_recursive(path)
                    }
                })
                .collect();
            watcher.update_paths(plan).map_err(notify::Error::from)?;
            Ok(watcher)
        });
        match watching {
            Ok(watcher) => Watch::System {
                watcher: Box::new(watcher),
                changes,
                made,
                alone,
            },
            Err(e) => {
                eprintln!(
                    "cannot watch {} for changes ({e}): looking at it every {} ms instead",
                    root.display(),
                    SOURCES_POLL.as_millis()
                );
                Watch::Polled
            }
        }
    }

    /// Returns when the folder is worth listing again. A folder made since is watched from then on: one made in a
    /// folder watched alone is not covered by any watch yet.
    async fn changed(&mut self) {
        let heard = match self {
            Watch::System { changes, .. } => changes.recv().await.is_some(),
            Watch::Polled => false,
        };
        tokio::time::sleep(SOURCES_POLL).await;
        if heard
            && let Watch::System {
                changes,
                watcher,
                made,
                alone,
            } = self
        {
            while changes.try_recv().is_ok() {}
            use notify::Watcher;
            for path in made.try_iter() {
                if path.parent().is_some_and(|p| alone.contains(p)) && path.is_dir() {
                    let _ = watcher.watch(&path, notify::RecursiveMode::Recursive);
                }
            }
        }
    }
}

/// The listing once it differs from `last` and has stopped changing for `QUIET`. While it is as `last`, it is not read
/// again until `watch` says something changed.
async fn saved(watch: &mut Watch, last: &Sources, read: impl Fn() -> Option<Sources>) -> Sources {
    loop {
        let mut seen = read();
        if seen.as_ref() == Some(last) {
            watch.changed().await;
            continue;
        }
        let mut since = Instant::now();
        loop {
            tokio::time::sleep(SOURCES_POLL).await;
            let now = read();
            if now != seen {
                seen = now;
                since = Instant::now();
            } else if seen.is_some() && since.elapsed() >= QUIET {
                break;
            }
        }
        if let Some(found) = seen.filter(|s| s != last) {
            return found;
        }
    }
}

/// Files by their path in the folder, with their stamps.
type Sources = BTreeMap<String, Option<Stamp>>;

/// How a session lists the folder: by git when the folder is in a work tree and git runs when the session starts,
/// else by walking it. A listing that fails later is no listing, not a change of how to list.
#[derive(Clone, Copy)]
enum Lister {
    Git,
    Walk,
}

impl Lister {
    fn of(folder: &Path) -> Lister {
        match git_listed(folder) {
            Ok(_) => Lister::Git,
            Err(_) => Lister::Walk,
        }
    }
}

fn sources(folder: &Path, by: Lister) -> Result<Sources, String> {
    match by {
        Lister::Git => git_listed(folder),
        Lister::Walk => walked(folder),
    }
}

/// Every file git lists in `folder`, tracked or not, with what `.gitignore` leaves out left out, and its stamp.
fn git_listed(folder: &Path) -> Result<Sources, String> {
    let out = std::process::Command::new("git")
        .args([
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ])
        .current_dir(folder)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| format!("cannot run git: {e}"))?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    Ok(out
        .stdout
        .split(|b| *b == 0)
        .filter(|f| !f.is_empty())
        .map(|f| {
            let name = String::from_utf8_lossy(f).to_string();
            let at = stamp(&folder.join(&name));
            (name, at)
        })
        .collect())
}

const WALK_LIMIT: usize = 20_000;

const NOT_SOURCES: &[&str] = &[
    "target",
    "node_modules",
    "build",
    "DerivedData",
    "Pods",
    "dist",
];

/// The files under `folder` in name order, up to `WALK_LIMIT`, leaving out hidden entries and build output.
fn walked(folder: &Path) -> Result<Sources, String> {
    let mut found = Sources::new();
    let mut folders = vec![PathBuf::new()];
    let mut visited_dirs: usize = 0;
    while let Some(sub) = folders.pop() {
        visited_dirs += 1;
        if visited_dirs > WALK_LIMIT {
            return Ok(found);
        }
        let at = folder.join(&sub);
        let read = match std::fs::read_dir(&at) {
            Ok(r) => r,
            Err(e)
                if !sub.as_os_str().is_empty()
                    && matches!(
                        e.kind(),
                        std::io::ErrorKind::NotFound | std::io::ErrorKind::PermissionDenied
                    ) =>
            {
                continue;
            }
            Err(e) => return Err(format!("cannot list {}: {e}", at.display())),
        };
        let mut entries = read.filter_map(Result::ok).collect::<Vec<_>>();
        entries.sort_by_key(|e| std::cmp::Reverse(e.file_name()));
        for entry in entries {
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if name.starts_with('.') {
                continue;
            }
            let path = sub.join(name);
            match entry.file_type() {
                Ok(t) if t.is_dir() => {
                    if !NOT_SOURCES.contains(&name) {
                        folders.push(path);
                    }
                }
                Ok(t) if t.is_file() => {
                    if found.len() == WALK_LIMIT {
                        return Ok(found);
                    }
                    let key = path
                        .components()
                        .map(|c| c.as_os_str().to_string_lossy())
                        .collect::<Vec<_>>()
                        .join("/");
                    found.insert(key, stamp(&folder.join(&path)));
                }
                _ => {}
            }
        }
    }
    Ok(found)
}

/// Up to five of `files`, and how many more.
fn some(files: &BTreeSet<String>) -> String {
    let shown = files.iter().take(5).cloned().collect::<Vec<_>>().join(", ");
    match files.len() {
        0..=5 => shown,
        n => format!("{shown} and {} more", n - 5),
    }
}

/// The files whose stamp differs between two listings, including those that came or went.
fn changed(before: &Sources, after: &Sources) -> BTreeSet<String> {
    let differ = |a: &Sources, b: &Sources| {
        a.iter()
            .filter(|(f, s)| b.get(*f) != Some(*s))
            .map(|(f, _)| f.clone())
            .collect::<Vec<_>>()
    };
    differ(before, after)
        .into_iter()
        .chain(differ(after, before))
        .collect()
}

/// Runs the build command in `folder`; when it fails, its exit code and last lines.
async fn build(command: &[String], folder: &Path) -> Result<(), (Option<i32>, Vec<String>)> {
    use tokio::io::AsyncBufReadExt;
    let mut child = tokio::process::Command::new(&command[0])
        .args(&command[1..])
        .current_dir(folder)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| (None, vec![format!("cannot run {}: {e}", command[0])]))?;
    let tail = std::sync::Arc::new(std::sync::Mutex::new(std::collections::VecDeque::new()));
    let keep = |stream: Option<Box<dyn tokio::io::AsyncRead + Unpin + Send>>| {
        let tail = tail.clone();
        tokio::spawn(async move {
            let Some(stream) = stream else { return };
            let mut lines = tokio::io::BufReader::new(stream).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let mut tail = tail.lock().unwrap_or_else(|p| p.into_inner());
                if !line.trim().is_empty() {
                    tail.push_back(line.trim_end().to_string());
                }
                if tail.len() > BUILD_LINES {
                    tail.pop_front();
                }
            }
        })
    };
    keep(child.stdout.take().map(|s| Box::new(s) as _));
    keep(child.stderr.take().map(|s| Box::new(s) as _));
    // Gradle leaves a daemon running that holds the build's output open (seen on win-pc: the ssh session that ran
    // `gradlew.bat` never ended), so the build is over when its own process exits, not when its output closes.
    let status = child
        .wait()
        .await
        .map_err(|e| (None, vec![format!("{} did not finish: {e}", command[0])]))?;
    tokio::time::sleep(Duration::from_millis(50)).await;
    if status.success() {
        return Ok(());
    }
    let lines = tail
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .iter()
        .cloned()
        .collect();
    Err((status.code(), lines))
}

/// The app and steps file of the path `asked`: `<app id>/<name>`, or a name only one app has a path of.
fn path_file(folder: &Path, asked: &str) -> Result<(String, PathBuf), String> {
    if let Some((app, name)) = asked.split_once('/') {
        return paths::file(folder, app, app, name).map(|f| (app.to_string(), f));
    }
    let mut apps: Vec<String> = std::fs::read_dir(folder.join(paths::DIR))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().to_str().map(str::to_string))
        .collect();
    apps.sort();
    let mut found: Vec<(String, PathBuf)> = apps
        .into_iter()
        .filter_map(|app| {
            paths::file(folder, &app, &app, asked)
                .ok()
                .map(|f| (app, f))
        })
        .collect();
    match found.len() {
        1 => Ok(found.remove(0)),
        0 => Err(match paths::known(folder) {
            Some(_) => format!(
                "no app has a path {asked} in {}; `launch <app>` lists an app's paths",
                folder.join(paths::DIR).display()
            ),
            None => format!(
                "no app has a path {asked}: a run saved as {}/<app id>/{asked}.steps is one",
                paths::DIR
            ),
        }),
        _ => {
            let named: Vec<String> = found.iter().map(|(a, _)| format!("{a}/{asked}")).collect();
            Err(format!(
                "{} apps have a path {asked}; give --path one of {}",
                found.len(),
                named.join(", ")
            ))
        }
    }
}

/// How a round ended.
enum End {
    /// The path arrived; what changed on its screen, or (`first`) the screen's header.
    Arrived { first: bool, lines: Vec<String> },
    /// The app crashed at step `n` (`None`: as it started), with its exception and first frame in its own code.
    Crashed(Option<usize>, String),
    /// A step failed: what failed, and the screen it met.
    Stopped(String, String),
    /// The system says the app is not responding: at step `n`, its line on the screen.
    NotResponding(Option<usize>, String),
    /// Starting the app, or putting its checkpoint back, failed.
    NotStarted(String),
    /// The reload was refused, as for a change that does not compile.
    ReloadRefused(String),
    /// The build command failed: its exit code and last lines. Nothing was installed.
    BuildFailed(Option<i32>, Vec<String>),
}

struct Round {
    at: String,
    built: Option<Duration>,
    install: Option<Duration>,
    reloaded: Option<Reload>,
    /// The checkpoint put back after the install, and how long that took.
    rewound: Option<(String, Duration)>,
    /// `None` for a reload that kept the app where it was.
    path: Option<Duration>,
    end: End,
}

enum Reload {
    Reloaded(&'static str, Duration),
    /// The first round of a Flutter reload: the app `flutter run` started is used as it is.
    Attached,
}

fn secs(d: Duration) -> String {
    format!("{:.1} s", d.as_secs_f64())
}

impl Round {
    fn arrived(&self) -> bool {
        matches!(self.end, End::Arrived { .. })
    }

    fn show(&self, name: &str) -> String {
        let indent = |lines: &mut dyn Iterator<Item = &str>| {
            lines
                .map(|l| format!("\n  {l}"))
                .collect::<Vec<_>>()
                .concat()
        };
        let mut done = vec![self.at.clone()];
        if let End::BuildFailed(code, lines) = &self.end {
            let exit = code.map_or_else(String::new, |c| format!("exit {c}, "));
            let took = self.built.map(secs).unwrap_or_default();
            return format!(
                "{} build failed ({exit}{took}){}",
                self.at,
                indent(&mut lines.iter().map(String::as_str))
            );
        }
        if let End::ReloadRefused(why) = &self.end {
            return format!("{} hot reload refused: {why}", self.at);
        }
        if let Some(built) = self.built {
            done.push(format!("built ({})", secs(built)));
        }
        if let Some(install) = self.install {
            done.push(format!("installed ({})", secs(install)));
        }
        match &self.reloaded {
            Some(Reload::Reloaded("flutter", took)) => {
                done.push(format!("hot reloaded ({})", secs(*took)));
            }
            Some(Reload::Reloaded(_, took)) => {
                done.push(format!("reloaded through Metro ({})", secs(*took)));
            }
            Some(Reload::Attached) => done.push("attached to `flutter run`".into()),
            None => {}
        }
        let mut done = vec![done.join(" ")];
        if let Some((checkpoint, took)) = &self.rewound {
            done.push(format!("rewound to {checkpoint:?} ({})", secs(*took)));
        }
        let path = self.path.map(secs).unwrap_or_default();
        if let End::Arrived { lines, .. } = &self.end
            && self.path.is_none()
        {
            let shown = match lines.is_empty() {
                true => " · no change on the screen".to_string(),
                false => indent(&mut lines.iter().map(String::as_str)),
            };
            return done.join(" · ") + &shown;
        }
        done.push(match &self.end {
            End::Arrived { lines, .. } if lines.is_empty() => {
                format!("replayed {name} ({path}) · no change on the screen")
            }
            End::Arrived { lines, .. } => format!(
                "replayed {name} ({path}){}",
                indent(&mut lines.iter().map(String::as_str))
            ),
            End::Crashed(Some(n), what) => format!("crashed at step {n}: {what}"),
            End::Crashed(None, what) => format!("crashed at start: {what}"),
            End::NotResponding(Some(n), line) => format!("not responding at step {n}: {line}"),
            End::NotResponding(None, line) => format!("not responding: {line}"),
            End::Stopped(head, screen) => {
                format!("{head}\n  screen it met:{}", indent(&mut screen.lines()))
            }
            End::NotStarted(why) => why.clone(),
            End::ReloadRefused(_) => unreachable!("returned above"),
            End::BuildFailed(..) => unreachable!("returned above"),
        });
        done.join(" · ")
    }

    /// The same facts as data (`--json`), one object a round.
    fn json(&self, name: &str) -> Value {
        let ms = |d: Duration| d.as_millis() as u64;
        let mut v = json!({"at": self.at, "path": name, "arrived": self.arrived()});
        if let Some(d) = self.built {
            v["built_ms"] = json!(ms(d));
        }
        if let Some(d) = self.install {
            v["installed_ms"] = json!(ms(d));
        }
        if let Some(d) = self
            .path
            .filter(|_| !matches!(self.end, End::BuildFailed(..)))
        {
            v["path_ms"] = json!(ms(d));
        }
        match &self.reloaded {
            Some(Reload::Reloaded(by, d)) => v["reloaded"] = json!({"by": by, "ms": ms(*d)}),
            Some(Reload::Attached) => v["attached"] = json!(true),
            None => {}
        }
        if let Some((checkpoint, d)) = &self.rewound {
            v["rewound"] = json!({"checkpoint": checkpoint, "ms": ms(*d)});
        }
        match &self.end {
            End::Arrived { first: true, lines } => v["screen"] = json!(lines.first()),
            End::Arrived { lines, .. } => v["changes"] = json!(lines),
            End::Crashed(step, what) => v["crashed"] = json!({"step": step, "what": what}),
            End::NotResponding(step, line) => {
                v["not_responding"] = json!({"step": step, "line": line});
            }
            End::Stopped(error, screen) => v["stopped"] = json!({"error": error, "screen": screen}),
            End::NotStarted(error) => v["error"] = json!(error),
            End::ReloadRefused(why) => v["refused"] = json!(why),
            End::BuildFailed(code, lines) => {
                v["build_failed"] = json!({"exit": code, "lines": lines});
            }
        }
        v
    }
}

/// `@e12 ` taken out of a line: the refs are those of `dev`'s own look at the screen, which no other call knows.
fn without_refs(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(at) = rest.find("@e") {
        let digits = rest[at + 2..]
            .chars()
            .take_while(char::is_ascii_digit)
            .count();
        if digits == 0 {
            out.push_str(&rest[..at + 2]);
            rest = &rest[at + 2..];
            continue;
        }
        out.push_str(&rest[..at]);
        let end = at + 2 + digits;
        rest = rest[end..].strip_prefix(' ').unwrap_or(&rest[end..]);
    }
    out.push_str(rest);
    out
}

/// A diff line in the reader's words: a removal names each element as it was, from `before`.
fn read_out(line: &str, before: &BTreeMap<String, String>) -> Vec<String> {
    match line.strip_prefix("- ") {
        Some(refs) if refs.split(' ').all(|r| r.starts_with("@e")) => refs
            .split(' ')
            .map(|r| {
                let r = r.trim_start_matches('@');
                format!("- {}", before.get(r).map_or(r, String::as_str))
            })
            .collect(),
        _ => vec![without_refs(line)],
    }
}

fn named(e: &Element) -> String {
    match &e.label {
        Some(label) => format!("{} {}", e.role.name(), quote(label)),
        None => e.role.name().to_string(),
    }
}

/// What `dev` last saw on the path's screen, kept in the home so a later `--once` says what was removed.
fn seen_file(device: &Value, app: &str, name: &str) -> PathBuf {
    let key: String = format!("{}-{app}-{name}", device.as_str().unwrap_or_default())
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' {
                c
            } else {
                '_'
            }
        })
        .collect();
    socket::home().join("dev").join(format!("{key}.json"))
}

impl Dev {
    pub async fn run(self, session: &str, g: &Globals) -> ExitCode {
        match self.watch(session, g).await {
            Ok(code) => code,
            Err(f) => {
                eprintln!("error: {}", f.message());
                if let Some(h) = f.hint() {
                    eprintln!("hint: {h}");
                }
                ExitCode::from(f.exit_code())
            }
        }
    }

    async fn watch(&self, session: &str, g: &Globals) -> Result<ExitCode, Failure> {
        let folder = g.folder.clone().unwrap_or_else(|| PathBuf::from("."));
        let (app, file) = path_file(&folder, &self.path).map_err(Failure::Local)?;
        let name = paths::named(&file).map_or_else(|| self.path.clone(), |(_, n)| n);
        let steps = Replay::read(&file, 1, self.vars.clone())?.steps;
        let steps = steps.len() + 1 - first_step(&steps);
        let artifact = std::path::absolute(&self.artifact).map_err(|e| {
            Failure::Local(format!("cannot resolve {}: {e}", self.artifact.display()))
        })?;
        let (hot, note) = channel(
            self.hot_reload,
            self.vm_service.as_deref(),
            self.metro_port,
            &folder,
            self.once,
        )
        .map_err(Failure::Local)?;
        let (hot, note) = answering(self.hot_reload, self.vm_service.as_deref(), (hot, note)).await;
        let reads_sources = !self.build.is_empty() || hot.is_some();
        let by = match reads_sources {
            false => Lister::Walk,
            true => Lister::of(&folder),
        };
        let mut watch = match reads_sources && !self.once {
            true => Watch::of(&folder).await,
            false => Watch::Polled,
        };
        let baseline = match reads_sources {
            false => None,
            true => Some(sources(&folder, by).map_err(|why| {
                Failure::Local(format!(
                    "to build or reload on a change, dev watches the files in this folder: {why}"
                ))
            })?),
        };
        let mut client = Client::connect(session.to_string()).await?;
        let mut asked = json!({});
        if let Some(d) = &g.device {
            asked["device"] = json!(d);
        }
        let device = client.call("device", asked).await?["device"].take();
        let mut look = Client::connect(format!("{session}.dev.{app}.{name}")).await?;
        let mut on = Loop {
            client: &mut client,
            look: &mut look,
            device: &device,
            g,
            app: &app,
            name: &name,
            file: &file,
            artifact: &artifact,
            vars: &self.vars,
            seen: seen_file(&device, &app, &name),
            first: !self.once,
        };
        let say = |round: &Round| match g.json {
            true => println!("{}", json_safe(&round.json(&name).to_string())),
            false => println!("{}", round.show(&name)),
        };
        let full_then = match self.build.is_empty() {
            true => format!("installing {}", self.artifact.display()),
            false => "building".to_string(),
        };
        if self.once {
            let reloaded = match &hot {
                Some(channel) => match on.hot(channel).await? {
                    Ok(round) => Some(round),
                    Err(why) => {
                        say_unavailable(g.json, &why, &full_then);
                        None
                    }
                },
                None => None,
            };
            let round = match reloaded {
                Some(round) => round,
                None if self.build.is_empty() => on.round(None).await?,
                None => on.built(&self.build, &folder, None).await?.0,
            };
            say(&round);
            return Ok(if round.arrived() {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            });
        }
        if let Some(note) = note {
            match g.json {
                true => println!("{}", json!({"hot_reload": "off", "why": note})),
                false => println!("{note}"),
            }
        }
        let build = self.build.join(" ");
        match g.json {
            true => {
                let mut v = json!({"watching": self.artifact, "path": name, "steps": steps, "build": self.build});
                if let Some(channel) = &hot {
                    v["hot_reload"] = json!(channel.by());
                }
                println!("{v}");
            }
            false => println!(
                "watching {} · path {name} ({})",
                match &hot {
                    Some(c) if !self.build.is_empty() => format!(
                        "this folder, {}, building native changes with `{build}`",
                        c.described()
                    ),
                    Some(c @ Channel::Flutter(_)) => format!("this folder, {}", c.described()),
                    Some(c) => format!(
                        "this folder and {}, {}",
                        self.artifact.display(),
                        c.described()
                    ),
                    None if !self.build.is_empty() =>
                        format!("this folder, building with `{build}`"),
                    None if !artifact.exists() =>
                        format!("{}, which does not exist yet", self.artifact.display()),
                    None => self.artifact.display().to_string(),
                },
                plural(steps as u64, "step")
            ),
        }
        let mut own = BTreeSet::new();
        if let Ok(inside) = artifact.strip_prefix(std::path::absolute(&folder).unwrap_or_default())
        {
            own.insert(inside.to_string_lossy().replace('\\', "/"));
        }
        if let Some(mut before) = baseline
            .as_ref()
            .filter(|_| !self.build.is_empty())
            .cloned()
        {
            // The artifact is what the build is for: its own change during a build is not a person's save.
            // Decision D311: a file saved while a round runs starts one more round when it ends. A file that changed
            // during the build in two rounds running, and at no other time, is the build's own and no longer starts
            // one; a change to it while no build runs is a person's again. A listing that fails keeps the last good
            // one: an empty one would make every file look changed.
            let (mut wrote, mut in_a_row) = (BTreeSet::new(), 0);
            let mut next = match &hot {
                Some(Channel::Flutter(_)) => Next::Attach,
                _ => Next::Build,
            };
            loop {
                let reloaded = match (&hot, next) {
                    (Some(channel), Next::Reload) => Some(on.hot(channel).await?),
                    (Some(channel), Next::Attach) => Some(on.attach(channel).await?),
                    _ => None,
                };
                let mut building = false;
                let (round, built) = match reloaded {
                    Some(Ok(round)) => (round, None),
                    other => {
                        if let Some(Err(why)) = other {
                            say_unavailable(g.json, &why, "building");
                        }
                        building = true;
                        on.built(&self.build, &folder, Some(by)).await?
                    }
                };
                let built = built.unwrap_or_else(|| before.clone());
                // Observed on Windows under load (2026-11-30, 3 of 11 runs): with the round printed first, a file
                // saved on seeing it was read into the listing after the round and never built.
                let ended = sources(&folder, by).unwrap_or_else(|_| built.clone());
                say(&round);
                let during = changed(&before, &built);
                let since = changed(&built, &ended);
                own.retain(|f| !since.contains(f));
                for f in during.intersection(&wrote) {
                    if !since.contains(f) && own.insert(f.clone()) {
                        match g.json {
                            true => println!("{}", json!({"build_writes": f, "watched": false})),
                            false => println!("build writes {f}: not watched"),
                        }
                    }
                }
                let starting: BTreeSet<String> = since
                    .iter()
                    .chain(during.difference(&own))
                    .cloned()
                    .collect();
                if building {
                    wrote = during;
                }
                before = ended;
                if !starting.is_empty() {
                    if in_a_row < ROUNDS_IN_A_ROW {
                        in_a_row += 1;
                        next = after(hot.as_ref(), &starting, g.json);
                        continue;
                    }
                    match g.json {
                        true => println!(
                            "{}",
                            json!({"rounds_keep_starting": starting, "waiting_for_save": true})
                        ),
                        false => println!(
                            "rounds keep starting from files changed while they ran ({}): waiting for a save; \
                             .gitignore stops them",
                            some(&starting)
                        ),
                    }
                }
                in_a_row = 0;
                let now = saved(&mut watch, &before, || sources(&folder, by).ok()).await;
                let edited = changed(&before, &now);
                own.retain(|f| !edited.contains(f));
                before = now;
                next = after(hot.as_ref(), &edited, g.json);
            }
        }
        if let (Some(mut before), Some(channel)) = (baseline, &hot) {
            let mut installed = stamp(&artifact);
            let first = match channel {
                Channel::Flutter(_) => match on.attach(channel).await? {
                    Ok(round) => Some(round),
                    Err(why) => {
                        say_unavailable(g.json, &why, &full_then);
                        None
                    }
                },
                Channel::Metro(_) => None,
            };
            match first {
                Some(round) => say(&round),
                None if installed.is_some() => say(&on.round(None).await?),
                None => {}
            }
            let then = match channel {
                Channel::Flutter(_) => "restart `flutter run` to take them".to_string(),
                Channel::Metro(_) => format!(
                    "build the app; dev installs {} when it changes",
                    self.artifact.display()
                ),
            };
            loop {
                let base = before.clone();
                tokio::select! {
                    now = saved(&mut watch, &base, || sources(&folder, by).ok()) => {
                        let edited: BTreeSet<String> =
                            changed(&base, &now).difference(&own).cloned().collect();
                        before = now;
                        if edited.is_empty() {
                            continue;
                        }
                        let native = of_kind(channel, &edited, Kind::Native);
                        if !native.is_empty() {
                            say_native(g.json, &native, &then);
                            continue;
                        }
                        if of_kind(channel, &edited, Kind::Reload).is_empty() {
                            continue;
                        }
                        match on.hot(channel).await? {
                            Ok(round) => say(&round),
                            Err(why) => say_unavailable(g.json, &why, &then),
                        }
                    }
                    stamped = settled(POLL, installed.as_ref(), || stamp(&artifact)),
                        if matches!(channel, Channel::Metro(_)) =>
                    {
                        installed = Some(stamped);
                        say(&on.round(None).await?);
                    }
                }
            }
        }
        let mut installed = match stamp(&artifact) {
            Some(now) => {
                say(&on.round(None).await?);
                Some(now)
            }
            None => None,
        };
        loop {
            installed = Some(settled(POLL, installed.as_ref(), || stamp(&artifact)).await);
            say(&on.round(None).await?);
        }
    }
}

struct Loop<'a> {
    client: &'a mut Client,
    look: &'a mut Client,
    device: &'a Value,
    g: &'a Globals,
    app: &'a str,
    name: &'a str,
    file: &'a Path,
    artifact: &'a Path,
    vars: &'a [(String, String)],
    seen: PathBuf,
    /// The next arrival prints the screen's header, as the first of a watch does.
    first: bool,
}

impl Loop<'_> {
    fn with(&self, mut params: Value) -> Value {
        params["device"] = self.device.clone();
        if self.g.share {
            params["share"] = json!(true);
        }
        put_display(&mut params, self.g.display);
        params
    }

    /// Builds, and when the build works, goes on as `round` does; with `list`, also the folder's listing as the
    /// build left it, made that way.
    async fn built(
        &mut self,
        command: &[String],
        folder: &Path,
        list: Option<Lister>,
    ) -> Result<(Round, Option<Sources>), Failure> {
        let at = chrono::Local::now().format("%H:%M:%S").to_string();
        let started = Instant::now();
        let built = build(command, folder).await;
        let took = started.elapsed();
        let listed = list.and_then(|by| sources(folder, by).ok());
        let round = match built {
            Ok(()) => self.round(Some(took)).await?,
            Err((code, lines)) => Round {
                at,
                built: Some(took),
                install: None,
                reloaded: None,
                rewound: None,
                path: None,
                end: End::BuildFailed(code, lines),
            },
        };
        Ok((round, listed))
    }

    async fn round(&mut self, built: Option<Duration>) -> Result<Round, Failure> {
        let at = chrono::Local::now().format("%H:%M:%S").to_string();
        let started = Instant::now();
        let install = json!({"action": "install", "path": self.artifact});
        self.client.call("app", self.with(install)).await?;
        let install = started.elapsed();
        let mut round = self.arrive(at, false).await?;
        round.built = built;
        round.install = Some(install);
        Ok(round)
    }

    /// Puts the checkpoint back and goes down the path; `running` says the app is up already, so a path that opens
    /// with `launch` is gone down from after it.
    async fn arrive(&mut self, at: String, running: bool) -> Result<Round, Failure> {
        let started = Instant::now();
        let mut round = Round {
            at,
            built: None,
            install: None,
            reloaded: None,
            rewound: None,
            path: None,
            end: End::NotStarted(String::new()),
        };
        let rewound = match running {
            true => Ok(None),
            false => self.rewind().await?,
        };
        round.rewound = match rewound {
            Ok(rewound) => rewound.map(|r| (r, started.elapsed())),
            Err(why) => {
                round.end = End::NotStarted(why);
                return Ok(round);
            }
        };
        let started = Instant::now();
        round.end = self.go_down(running || round.rewound.is_some()).await?;
        round.path = Some(started.elapsed());
        Ok(round)
    }

    /// Reloads the app through `channel`. A Flutter app stays where it is and its screen is compared; a React Native
    /// app's script starts over, so the path is gone down again. `Err` says why nothing could reload it.
    async fn hot(&mut self, channel: &Channel) -> Result<Result<Round, String>, Failure> {
        let at = chrono::Local::now().format("%H:%M:%S").to_string();
        let started = Instant::now();
        let ended = reload(channel, self.app, false).await;
        let took = started.elapsed();
        let mut round = Round {
            at: at.clone(),
            built: None,
            install: None,
            reloaded: None,
            rewound: None,
            path: None,
            end: End::NotStarted(String::new()),
        };
        match ended {
            Reloaded::Unavailable(why) => return Ok(Err(why)),
            Reloaded::Refused(why) => {
                round.end = End::ReloadRefused(why);
                return Ok(Ok(round));
            }
            Reloaded::Done => {}
        }
        self.settle().await?;
        match channel {
            Channel::Flutter(_) => {
                let (first, lines) = self.changes().await?;
                round.end = End::Arrived { first, lines };
            }
            Channel::Metro(_) => round = self.arrive(at, false).await?,
        }
        round.reloaded = Some(Reload::Reloaded(channel.by(), took));
        Ok(Ok(round))
    }

    /// The first round of a Flutter reload: nothing is installed or started again, since that would end the
    /// `flutter run` that reloads the app; the path is gone down from the screen the app is on.
    async fn attach(&mut self, channel: &Channel) -> Result<Result<Round, String>, Failure> {
        let at = chrono::Local::now().format("%H:%M:%S").to_string();
        if let Reloaded::Unavailable(why) | Reloaded::Refused(why) =
            reload(channel, self.app, true).await
        {
            return Ok(Err(why));
        }
        let mut round = self.arrive(at, true).await?;
        round.reloaded = Some(Reload::Attached);
        Ok(Ok(round))
    }

    /// Waits for what a reload draws to come to rest.
    async fn settle(&mut self) -> Result<(), Failure> {
        let asked = self.with(
            json!({"condition": {"settled": true}, "expect_change_ms": 1000, "timeout_ms": 10_000}),
        );
        match self.client.call("wait", asked).await {
            Err(f) if f.exit_code() == 4 => Err(f),
            _ => Ok(()),
        }
    }

    /// Puts back the app's checkpoint named as the path (decision D160), which also starts the app. A checkpoint
    /// of the whole device is left alone: it holds the build from before.
    async fn rewind(&mut self) -> Result<Result<Option<String>, String>, Failure> {
        let list = self
            .client
            .call("checkpoint", self.with(json!({"action": "list"})))
            .await?;
        let ours = list["checkpoints"].as_array().is_some_and(|all| {
            all.iter()
                .any(|c| c["name"] == self.name && c["kind"] == "app")
        });
        if !ours {
            return Ok(Ok(None));
        }
        let asked = self.with(json!({"action": "rewind", "name": self.name}));
        match self.client.call("checkpoint", asked).await {
            Ok(_) => Ok(Ok(Some(self.name.to_string()))),
            Err(f) if f.exit_code() == 4 => Err(f),
            Err(f) => Ok(Err(format!(
                "putting back the checkpoint {:?} failed: {}",
                self.name,
                f.message()
            ))),
        }
    }

    async fn go_down(&mut self, started: bool) -> Result<End, Failure> {
        let (g, device) = (self.g, self.device);
        let with = |mut params: Value| {
            params["device"] = device.clone();
            if g.share {
                params["share"] = json!(true);
            }
            put_display(&mut params, g.display);
            params
        };
        let act = |action: Value| {
            let mut p = json!({"action": action, "settle": !g.no_settle});
            if !g.ask.is_empty() {
                p["ask"] = json!(g.ask);
            }
            if let Some(t) = g.timeout {
                p["timeout_ms"] = json!(t);
            }
            with(p)
        };
        let mut replay = Replay::read(self.file, 1, self.vars.to_vec())?;
        replay.from = first_step(&replay.steps);
        replay.any_build = true;
        replay.stop_at_crash = true;
        let opens = replay
            .steps
            .get(replay.from - 1)
            .is_some_and(|s| s["method"] == "act" && s["params"]["action"]["kind"] == "launch");
        if opens && started {
            replay.from += 1;
        }
        if !opens && !started {
            let start = json!({"kind": "launch", "app": self.app, "restart": true});
            match self.client.call("act", act(start)).await {
                Ok(r) => {
                    if let Some(what) = r["crashed"]["what"].as_str() {
                        return Ok(End::Crashed(None, what.to_string()));
                    }
                }
                Err(f) if f.exit_code() == 4 => return Err(f),
                Err(f) => return Ok(End::NotStarted(f.message())),
            }
        }
        match replay.play(self.client, &act, &with, true).await {
            Ok(_) => {
                let (first, lines) = self.changes().await?;
                Ok(End::Arrived { first, lines })
            }
            Err(f) if f.exit_code() == 4 => Err(f),
            Err(f) => Ok(ended(f)),
        }
    }

    /// The path's screen against the last arrival, as the diff of `dev`'s own session sees it. A change too large
    /// for that diff (it answers with the whole screen) is told element by element.
    async fn changes(&mut self) -> Result<(bool, Vec<String>), Failure> {
        let first = std::mem::take(&mut self.first);
        let mut asked = self.with(json!({"diff": !first, "elements": true}));
        asked["share"] = json!(true);
        let r = self.look.call("snapshot", asked).await?;
        let now: Seen = serde_json::from_value::<Vec<Element>>(r["elements"].clone())
            .unwrap_or_default()
            .iter()
            .filter(|e| e.label.is_some() || e.value.is_some())
            .map(|e| (e.r#ref.to_string(), line(e)))
            .collect();
        let before: Option<Seen> = std::fs::read(&self.seen)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok());
        if let Some(folder) = self.seen.parent() {
            let _ = std::fs::create_dir_all(folder)
                .and_then(|()| std::fs::write(&self.seen, json!(now).to_string()));
        }
        let text = r["text"].as_str().unwrap_or_default();
        let before = before.filter(|_| !first);
        Ok(match (r["kind"].as_str(), before) {
            (Some("diff"), before) => {
                let before: BTreeMap<String, String> =
                    before.unwrap_or_default().into_iter().collect();
                let lines = text
                    .lines()
                    .filter(|l| !l.trim().is_empty())
                    .flat_map(|l| read_out(l, &before))
                    .collect();
                (false, lines)
            }
            (_, Some(before)) => (false, compared(&before, &now)),
            (_, None) => {
                let skip = crate::wire::device_line_at(text);
                let header = text
                    .lines()
                    .enumerate()
                    .find(|(i, _)| Some(*i) != skip)
                    .map(|(_, l)| vec![l.to_string()])
                    .unwrap_or_default();
                (true, header)
            }
        })
    }
}

/// The round the build loop does next.
#[derive(Debug, Clone, Copy)]
enum Next {
    Build,
    Reload,
    Attach,
}

/// What a change to `files` calls for in the build loop, where a change that is neither reloadable nor native is
/// built as any change is without hot reload.
fn after(hot: Option<&Channel>, files: &BTreeSet<String>, json_out: bool) -> Next {
    let Some(channel) = hot else {
        return Next::Build;
    };
    let native = of_kind(channel, files, Kind::Native);
    if !native.is_empty() {
        let then = match channel {
            Channel::Flutter(_) => "building (restart `flutter run` if hot reload stops)",
            Channel::Metro(_) => "building",
        };
        say_native(json_out, &native, then);
        return Next::Build;
    }
    match of_kind(channel, files, Kind::Reload).is_empty() {
        true => Next::Build,
        false => Next::Reload,
    }
}

fn of_kind(channel: &Channel, files: &BTreeSet<String>, kind: Kind) -> BTreeSet<String> {
    files
        .iter()
        .filter(|f| channel.kind(f) == kind)
        .cloned()
        .collect()
}

fn say_native(json_out: bool, files: &BTreeSet<String>, then: &str) {
    match json_out {
        true => println!(
            "{}",
            json_safe(&json!({"native_changed": files, "then": then}).to_string())
        ),
        false => println!("native files changed ({}): {then}", some(files)),
    }
}

fn say_unavailable(json_out: bool, why: &str, then: &str) {
    match json_out {
        true => println!(
            "{}",
            json_safe(&json!({"hot_reload": "unavailable", "why": why, "then": then}).to_string())
        ),
        false => println!("hot reload unavailable ({why}): {then}"),
    }
}

/// Each labelled element of a screen by its ref, in screen order, as `line` writes it.
type Seen = Vec<(String, String)>;

/// An element as a diff line names it: role, label, value and state, with no ref.
fn line(e: &Element) -> String {
    let mut out = named(e);
    if let Some(value) = phonedriver_core::render::shown_value(e) {
        out.push(' ');
        out.push_str(&quote(&value));
    }
    for word in phonedriver_core::render::state_words(e) {
        out.push(' ');
        out.push_str(word);
    }
    out
}

/// Two screens element by element: `-` for one no longer there, `~` for one that changed, `+` for a new one.
fn compared(before: &Seen, now: &Seen) -> Vec<String> {
    let was: BTreeMap<&str, &str> = before
        .iter()
        .map(|(r, l)| (r.as_str(), l.as_str()))
        .collect();
    let is: BTreeMap<&str, &str> = now.iter().map(|(r, l)| (r.as_str(), l.as_str())).collect();
    let gone = before
        .iter()
        .filter(|(r, _)| !is.contains_key(r.as_str()))
        .map(|(_, l)| format!("- {l}"));
    let came = now.iter().filter_map(|(r, l)| match was.get(r.as_str()) {
        None => Some(format!("+ {l}")),
        Some(old) if old != l => Some(format!("~ {old} → {l}")),
        Some(_) => None,
    });
    gone.chain(came).collect()
}

/// The first step `dev` runs, counted from 1: after the installs a path saved after `apps install` begins with,
/// since `dev` installs each build itself.
fn first_step(steps: &[Value]) -> usize {
    1 + steps
        .iter()
        .take_while(|s| s["method"] == "app" && s["params"]["action"] == "install")
        .count()
}

/// How a replay that stopped ended: a crash, the system's not-responding dialog, or a step that failed.
fn ended(f: Failure) -> End {
    let Failure::Rpc(e) = &f else {
        return End::Stopped(f.message(), String::new());
    };
    let step = e.data["step"].as_u64().map(|n| n as usize);
    if let Some(what) = e.data["crashed"].as_str() {
        return End::Crashed(step, what.to_string());
    }
    if let Some(what) = e.data["not_responding"].as_str() {
        return End::NotResponding(step, what.to_string());
    }
    let (head, screen) = e
        .message
        .split_once("\nscreen now:\n")
        .unwrap_or((&e.message, ""));
    let head = head.lines().next().unwrap_or_default().to_string();
    match screen.lines().find(|l| l.contains("isn't responding")) {
        Some(line) => End::NotResponding(step, line.trim().to_string()),
        None => End::Stopped(head, screen.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outside_git_the_sources_are_the_files_a_walk_finds_without_hidden_or_build_folders() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for f in [
            "pubspec.yaml",
            "lib/main.dart",
            "lib/screens/home.dart",
            ".env",
            ".git/HEAD",
            ".dart_tool/cache",
            ".gradle/x",
            ".next/x",
            "build/app.apk",
            "target/debug/x",
            "node_modules/a/index.js",
            "ios/DerivedData/x",
            "dist/x",
        ] {
            let path = root.join(f);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, f).unwrap();
        }
        let listed = sources(root, Lister::of(root)).unwrap();
        assert_eq!(
            listed.keys().map(String::as_str).collect::<Vec<_>>(),
            ["lib/main.dart", "lib/screens/home.dart", "pubspec.yaml"]
        );
        assert!(listed.values().all(Option::is_some));
        std::fs::write(
            root.join("lib/main.dart"),
            "changed, and longer than before",
        )
        .unwrap();
        assert_eq!(
            changed(&listed, &sources(root, Lister::Walk).unwrap()),
            BTreeSet::from(["lib/main.dart".to_string()])
        );
    }

    #[test]
    fn a_flutter_or_react_native_folder_is_told_from_its_files() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        assert_eq!(framework(root), None);
        std::fs::write(
            root.join("package.json"),
            r#"{"dependencies":{"next":"1"}}"#,
        )
        .unwrap();
        assert_eq!(framework(root), None);
        std::fs::write(
            root.join("package.json"),
            r#"{"devDependencies":{"react-native":"0.88.1"}}"#,
        )
        .unwrap();
        assert_eq!(framework(root), Some(Framework::ReactNative));
        std::fs::remove_file(root.join("package.json")).unwrap();
        std::fs::write(root.join("metro.config.js"), "module.exports = {}").unwrap();
        assert_eq!(framework(root), Some(Framework::ReactNative));
        std::fs::write(
            root.join("pubspec.yaml"),
            "name: shop\ndependencies:\n  flutter:\n    sdk: flutter\n",
        )
        .unwrap();
        assert_eq!(framework(root), Some(Framework::Flutter));
    }

    #[test]
    fn a_reload_carries_the_project_s_own_language_and_native_files_need_a_build() {
        let flutter = Channel::Flutter("x".into());
        let metro = Channel::Metro(8081);
        let each = |channel: &Channel, kind: Kind, files: &[&str]| {
            for file in files {
                assert_eq!(channel.kind(file), kind, "{file}");
            }
        };
        each(
            &flutter,
            Kind::Reload,
            &["lib/main.dart", "packages/ui/lib/a.DART", "assets/logo.png"],
        );
        each(
            &flutter,
            Kind::Native,
            &[
                "pubspec.yaml",
                "l10n.yaml",
                "lib/l10n/app_en.arb",
                "android/app/src/main/kotlin/Main.kt",
                "android/app/build.gradle.kts",
                "packages/foo/android/src/main/AndroidManifest.xml",
                "example/ios/Runner/Main.storyboard",
                "ios/Podfile",
                "ios/Runner/AppDelegate.swift",
                "macos/Runner/x.dart",
                "fonts/Inter.ttf",
            ],
        );
        each(
            &flutter,
            Kind::Other,
            &["README.md", "dev.log", "Makefile", "notes.txt"],
        );
        each(
            &metro,
            Kind::Reload,
            &[
                "App.tsx",
                "src/screens/Home.js",
                "src/strings.json",
                "assets/logo@2x.png",
                "index.mjs",
            ],
        );
        each(
            &metro,
            Kind::Native,
            &[
                "android/app/src/main/java/com/x/MainActivity.java",
                "android/gradle.properties",
                "ios/AppDelegate.mm",
                "ios/Podfile",
                "ios/Images.xcassets/Contents.json",
                "modules/x/Thing.kt",
                "modules/x/Thing.m",
                "package.json",
                "package-lock.json",
                "yarn.lock",
                "app.json",
                "metro.config.js",
                "babel.config.js",
                "fonts/Inter.ttf",
            ],
        );
        each(
            &metro,
            Kind::Other,
            &["README.md", "dev.log", ".env.example"],
        );
    }

    #[test]
    fn auto_reloads_what_it_can_tell_and_once_reloads_only_when_asked() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let pick = |hot, vm: Option<&str>, once| channel(hot, vm, 8081, root, once);
        assert_eq!(pick(HotReload::Auto, None, false).unwrap(), (None, None));
        std::fs::write(root.join("metro.config.js"), "").unwrap();
        assert_eq!(
            pick(HotReload::Auto, None, false).unwrap().0,
            Some(Channel::Metro(8081))
        );
        assert_eq!(pick(HotReload::Auto, None, true).unwrap(), (None, None));
        assert_eq!(pick(HotReload::Off, None, false).unwrap(), (None, None));
        std::fs::write(root.join("pubspec.yaml"), "  sdk: flutter\n").unwrap();
        let (none, note) = pick(HotReload::Auto, None, false).unwrap();
        assert_eq!(none, None);
        assert!(note.unwrap().contains("--vmservice-out-file"));
        assert_eq!(
            pick(HotReload::Auto, Some("vm.txt"), false).unwrap().0,
            Some(Channel::Flutter("vm.txt".into()))
        );
        assert!(
            pick(HotReload::Flutter, None, false)
                .unwrap_err()
                .contains("needs --vm-service")
        );
        let why = pick(HotReload::Auto, Some("http://10.0.0.2:1/s3cret=/"), false).unwrap_err();
        assert!(
            why.contains("on this machine") && !why.contains("s3cret"),
            "{why}"
        );
        std::fs::create_dir_all(root.join(".dart_tool")).unwrap();
        std::fs::write(root.join(VM_FILE), "ws://127.0.0.1:1/c0de=/ws").unwrap();
        for hot in [HotReload::Auto, HotReload::Flutter] {
            let (found, note) = pick(hot, None, false).unwrap();
            assert_eq!(
                found,
                Some(Channel::Flutter(root.join(VM_FILE).display().to_string())),
                "{hot:?}"
            );
            assert_eq!(note, None);
        }
        assert_eq!(pick(HotReload::Auto, None, true).unwrap(), (None, None));
    }

    #[tokio::test]
    async fn a_vm_file_nothing_answers_at_turns_hot_reload_off_with_a_note() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::write(root.join("pubspec.yaml"), "  sdk: flutter\n").unwrap();
        std::fs::create_dir_all(root.join(".dart_tool")).unwrap();
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        std::fs::write(
            root.join(VM_FILE),
            format!("ws://127.0.0.1:{port}/c0de=/ws"),
        )
        .unwrap();
        let picked = channel(HotReload::Auto, None, 8081, root, false).unwrap();
        assert!(matches!(picked.0, Some(Channel::Flutter(_))));
        let (hot, note) = answering(HotReload::Auto, None, picked).await;
        assert_eq!(hot, None);
        let note = note.unwrap();
        assert!(
            note.contains("hot reload off") && note.contains(VM_FILE) && !note.contains("c0de"),
            "{note}"
        );
        let asked = channel(HotReload::Flutter, None, 8081, root, false).unwrap();
        assert!(
            matches!(
                answering(HotReload::Flutter, None, asked).await.0,
                Some(Channel::Flutter(_))
            ),
            "--hot-reload flutter keeps the file it was pointed at"
        );
    }

    #[test]
    fn heavy_folders_are_not_watched_and_an_ancestor_s_name_does_not_matter() {
        use notify::RecursiveMode::{NonRecursive, Recursive};
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("build").join("app");
        for d in [
            "lib/src",
            "node_modules/x/y",
            "android/app/build/out",
            "android/app/src/main",
            "ios/Pods/A",
            "ios/Runner",
            ".git/objects",
        ] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        let mut plan = watch_plan(&root);
        plan.sort_by(|a, b| a.0.cmp(&b.0));
        let expected = vec![
            (root.clone(), NonRecursive),
            (root.join("android"), NonRecursive),
            (root.join("android/app"), NonRecursive),
            (root.join("android/app/src"), Recursive),
            (root.join("ios"), NonRecursive),
            (root.join("ios/Runner"), Recursive),
            (root.join("lib"), Recursive),
        ];
        let mut expected = expected;
        expected.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(plan, expected);
        let clean = dir.path().join("clean");
        std::fs::create_dir_all(clean.join("src")).unwrap();
        assert_eq!(watch_plan(&clean), vec![(clean.clone(), Recursive)]);
        let event = |path: PathBuf| {
            notify::Event::new(notify::EventKind::Modify(notify::event::ModifyKind::Any))
                .add_path(path)
        };
        assert!(is_change(&root, &event(root.join("lib/main.dart"))));
        assert!(!is_change(&root, &event(root.join("node_modules/x/i.js"))));
        assert!(!is_change(
            &root,
            &event(root.join("android/app/build/a.apk"))
        ));
        assert!(!is_change(&root, &event(root.join(".git/index"))));
        assert!(!is_change(
            &root,
            &notify::Event::new(notify::EventKind::Access(notify::event::AccessKind::Any))
                .add_path(root.join("lib/main.dart"))
        ));
    }

    #[test]
    fn a_refused_reload_is_one_line() {
        let round = Round {
            at: "14:03:05".into(),
            built: None,
            install: None,
            reloaded: None,
            rewound: None,
            path: None,
            end: End::ReloadRefused("`flutter run` could not reload the change".into()),
        };
        assert_eq!(
            round.show("checkout"),
            "14:03:05 hot reload refused: `flutter run` could not reload the change"
        );
    }

    #[test]
    fn a_diff_line_loses_its_refs_and_a_removal_names_what_was_there() {
        let before: BTreeMap<String, String> = [
            ("e3".to_string(), "button \"Pay now\"".to_string()),
            ("e4".to_string(), "text \"Total\"".to_string()),
        ]
        .into();
        assert_eq!(
            read_out("~ @e5 button \"Pay now\" → \"Place order\"", &before),
            ["~ button \"Pay now\" → \"Place order\""]
        );
        assert_eq!(
            read_out("+ @e7 text \"Free delivery over $30\"", &before),
            ["+ text \"Free delivery over $30\""]
        );
        assert_eq!(
            read_out("- @e3 @e4", &before),
            ["- button \"Pay now\"", "- text \"Total\""]
        );
        assert_eq!(read_out("keyboard hidden", &before), ["keyboard hidden"]);
        assert_eq!(without_refs("mail me@example.com"), "mail me@example.com");
    }

    #[test]
    fn an_element_is_named_as_the_screen_shows_it() {
        let switch = Element {
            r#ref: phonedriver_core::element::Ref(45),
            role: phonedriver_core::element::Role::Switch,
            label: Some("Dark theme".into()),
            value: Some("OFF".into()),
            hint: None,
            id: None,
            bounds: phonedriver_core::geometry::Rect {
                x: 0.0,
                y: 0.0,
                w: 10.0,
                h: 10.0,
            },
            state: phonedriver_core::element::ElementState::CHECKABLE
                | phonedriver_core::element::ElementState::ENABLED,
            actions: Default::default(),
            position: None,
            collection: None,
            source: phonedriver_core::element::Source::Tree,
            children: Vec::new(),
        };
        assert_eq!(line(&switch), "switch \"Dark theme\" off");
    }

    #[test]
    fn a_new_screen_is_told_element_by_element() {
        let seen = |pairs: &[(&str, &str)]| -> Seen {
            pairs
                .iter()
                .map(|(r, l)| (r.to_string(), l.to_string()))
                .collect()
        };
        let before = seen(&[
            ("e1", "heading \"Checkout\""),
            ("e2", "button \"Pay now\""),
            ("e3", "switch \"Gift\" off"),
        ]);
        let now = seen(&[
            ("e1", "heading \"Checkout\""),
            ("e3", "switch \"Gift\" on"),
            ("e4", "button \"Place order\""),
        ]);
        assert_eq!(
            compared(&before, &now),
            [
                "- button \"Pay now\"",
                "~ switch \"Gift\" off → switch \"Gift\" on",
                "+ button \"Place order\""
            ]
        );
    }

    #[test]
    fn a_folder_changes_its_stamp_when_a_file_inside_it_changes() {
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().join("Shop.app");
        std::fs::create_dir_all(app.join("Frameworks")).unwrap();
        std::fs::write(app.join("Shop"), b"one").unwrap();
        let first = stamp(&app).unwrap();
        std::fs::write(app.join("Frameworks/Lib"), b"two").unwrap();
        let second = stamp(&app).unwrap();
        assert_ne!(first, second);
        assert_eq!(second.files, 2);
        assert_eq!(stamp(&dir.path().join("gone.apk")), None);
    }
}
