//! PhonedriverRunner on simulators: building it, starting it, and talking to it (protocol section 3).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use hmac::{KeyInit, Mac};
use phonedriver_core::error::{Error, Op, UserAction};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::process::{Child, Command};
use tokio::time::{Instant, timeout};

pub type Result<T> = std::result::Result<T, Error>;

/// The wire version the runner reports in `hello`. 0.2.0 added the token's proofs (decision D106).
pub const VERSION: &str = "0.2.0";
/// The first port a simulator runner listens on; each further simulator takes the next free one.
pub const PORT_BASE: u16 = 27753;
const PORT_COUNT: u16 = 32;
const READY_WAIT: Duration = Duration::from_secs(60);
/// A Simulator just booted on a CI machine took 26 s to start the runner and 41 s for SpringBoard's first answer
/// (GitHub's macOS runner, 2026-11-17), so the Simulator gets longer; a runner that exits is still seen at once.
const SIMULATOR_READY_WAIT: Duration = Duration::from_secs(180);
const STATE_LOOK: Duration = Duration::from_secs(1);
/// An iPhone 13 Pro Max with iOS 27.0.1 took 53, 102 and 133 s from `xcodebuild` to the runner's first line
/// (2026-11-29).
const DEVICE_READY_WAIT: Duration = Duration::from_secs(180);
const POLL: Duration = Duration::from_millis(100);
const CONNECT_WAIT: Duration = Duration::from_millis(300);
const HELLO_WAIT: Duration = Duration::from_secs(2);
const MAX_FRAME: usize = 64 << 20;
/// The runner reads ahead (decision D671), so a frame it has not taken in this long means it has stopped reading.
const WRITE_WAIT: Duration = Duration::from_secs(10);
/// Frames made and not yet written; a request past them waits.
const OUTBOX: usize = 64;
/// The runner ends an input by its own deadlines: a gesture by its last point's offset plus 10 s, typing by the text's
/// time at its speed plus 10 s, a button's press in 30 s. A reply this much past what the request itself asks for is
/// from a runner that hangs, and the request fails rather than hold its caller (decision D1170).
const REPLY_WAIT: Duration = Duration::from_secs(60);
/// What an app's launch, its end, a link and a tree read may take: XCTest itself waits up to 60 s for an app to go
/// idle before it answers them, so they get that and 30 s more.
const APP_REPLY_WAIT: Duration = Duration::from_secs(90);
const TYPING_SPEED: u64 = 60;

/// The runner's sources, built into the binary so the daemon can build the runner wherever it runs.
pub const SOURCES: &[(&str, &str)] = &[
    (
        "PhonedriverRunner.xcodeproj/project.pbxproj",
        include_str!("../../../ios-runner/PhonedriverRunner.xcodeproj/project.pbxproj"),
    ),
    (
        "PhonedriverRunner.xcodeproj/xcshareddata/xcschemes/PhonedriverRunner.xcscheme",
        include_str!(
            "../../../ios-runner/PhonedriverRunner.xcodeproj/xcshareddata/xcschemes/PhonedriverRunner.xcscheme"
        ),
    ),
    (
        "PrivateHeaders/XCTestPrivate.h",
        include_str!("../../../ios-runner/PrivateHeaders/XCTestPrivate.h"),
    ),
    (
        "Runner/Auth.h",
        include_str!("../../../ios-runner/Runner/Auth.h"),
    ),
    (
        "Runner/Auth.m",
        include_str!("../../../ios-runner/Runner/Auth.m"),
    ),
    (
        "Runner/Buttons.h",
        include_str!("../../../ios-runner/Runner/Buttons.h"),
    ),
    (
        "Runner/Buttons.m",
        include_str!("../../../ios-runner/Runner/Buttons.m"),
    ),
    (
        "Runner/Gesture.h",
        include_str!("../../../ios-runner/Runner/Gesture.h"),
    ),
    (
        "Runner/Gesture.m",
        include_str!("../../../ios-runner/Runner/Gesture.m"),
    ),
    (
        "Runner/Json.h",
        include_str!("../../../ios-runner/Runner/Json.h"),
    ),
    (
        "Runner/Json.m",
        include_str!("../../../ios-runner/Runner/Json.m"),
    ),
    (
        "Runner/PhonedriverRunnerTests.m",
        include_str!("../../../ios-runner/Runner/PhonedriverRunnerTests.m"),
    ),
    (
        "Runner/Screenshot.h",
        include_str!("../../../ios-runner/Runner/Screenshot.h"),
    ),
    (
        "Runner/Screenshot.m",
        include_str!("../../../ios-runner/Runner/Screenshot.m"),
    ),
    (
        "Runner/Server.h",
        include_str!("../../../ios-runner/Runner/Server.h"),
    ),
    (
        "Runner/Server.m",
        include_str!("../../../ios-runner/Runner/Server.m"),
    ),
    (
        "Runner/Snapshot.h",
        include_str!("../../../ios-runner/Runner/Snapshot.h"),
    ),
    (
        "Runner/Snapshot.m",
        include_str!("../../../ios-runner/Runner/Snapshot.m"),
    ),
    (
        "Runner/Typing.h",
        include_str!("../../../ios-runner/Runner/Typing.h"),
    ),
    (
        "Runner/Typing.m",
        include_str!("../../../ios-runner/Runner/Typing.m"),
    ),
];

/// A short hash of `SOURCES`. Builds are cached under it, and a running runner is reused only when it reports it.
pub fn build_hash() -> String {
    let mut h = Sha256::new();
    for (path, text) in SOURCES {
        h.update(path.as_bytes());
        h.update([0]);
        h.update(text.as_bytes());
        h.update([0]);
    }
    h.finalize()[..8]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Screen {
    pub w: f32,
    pub h: f32,
    pub scale: f32,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Hello {
    pub version: String,
    pub ios: String,
    pub model: String,
    pub screen: Screen,
    #[serde(default)]
    pub udid: Option<String>,
    #[serde(default)]
    pub build: Option<String>,
    #[serde(default)]
    pub locked: bool,
}

/// The labels of the two proofs in `hello`: the host's over its nonce, and the runner's over the same nonce.
const HOST: &str = "host";
const RUNNER: &str = "runner";

/// The secret a runner is started with: 32 bytes from the OS, as 64 hex characters in the runner's environment
/// (`PHONEDRIVER_TOKEN`). It never crosses the connection: the first `hello` carries the host's proof of it over a
/// fresh nonce and the runner answers with its own (decision D106). Its `Debug` form hides it.
#[derive(Clone, PartialEq)]
pub struct Token(String);

impl std::fmt::Debug for Token {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Token(..)")
    }
}

fn random_hex(bytes: usize) -> Result<String> {
    let mut b = vec![0u8; bytes];
    getrandom::fill(&mut b).map_err(|e| Error::Transport {
        detail: format!("no randomness for the runner's token: {e}"),
    })?;
    Ok(hex(&b))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) || !text.is_ascii() {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).ok())
        .collect()
}

impl Token {
    pub fn generate() -> Result<Token> {
        random_hex(32).map(Token)
    }

    fn from_hex(text: &str) -> Option<Token> {
        (text.len() == 64 && text.chars().all(|c| c.is_ascii_hexdigit()))
            .then(|| Token(text.to_ascii_lowercase()))
    }

    /// The value the runner's environment carries.
    pub fn env(&self) -> &str {
        &self.0
    }

    fn file(home: &Path, udid: &str) -> Result<PathBuf> {
        Ok(home
            .join("runner")
            .join(format!("{}.token", crate::transport::file_udid(udid)?)))
    }

    /// The token of the runner this home last started on `udid`, so a later daemon can reuse that runner.
    pub fn kept(home: &Path, udid: &str) -> Option<Token> {
        Token::from_hex(
            std::fs::read_to_string(Token::file(home, udid).ok()?)
                .ok()?
                .trim(),
        )
    }

    /// Keeps the token in `<home>/runner/<udid>.token`, readable by its owner only on Unix.
    pub fn keep(&self, home: &Path, udid: &str) -> Result<()> {
        crate::transport::write_private(&Token::file(home, udid)?, self.0.as_bytes())
    }

    fn mac(&self, side: &str, nonce: &str) -> hmac::Hmac<Sha256> {
        let mut mac = hmac::Hmac::<Sha256>::new_from_slice(self.0.as_bytes())
            .expect("HMAC takes a key of any length");
        mac.update(side.as_bytes());
        mac.update(b":");
        mac.update(nonce.as_bytes());
        mac
    }

    /// HMAC-SHA256 under the token of `<side>:<nonce>`, as hex.
    fn proof(&self, side: &str, nonce: &str) -> String {
        hex(&self.mac(side, nonce).finalize().into_bytes())
    }

    /// Whether `proof` is `side`'s proof of the token over `nonce`, compared in constant time.
    fn proves(&self, side: &str, nonce: &str, proof: &str) -> bool {
        unhex(proof).is_some_and(|p| self.mac(side, nonce).verify_slice(&p).is_ok())
    }
}

/// What a runner said to the host's first `hello`.
enum Greeting {
    /// It proved the token.
    Ours(Hello),
    /// It speaks another wire version, so it cannot prove anything to this host.
    OtherVersion(String),
    /// It answered without proving the token: a listener that knows only the public `udid` and `build`.
    NotProven,
}

/// What the runner's socket is made of: TCP to a simulator's loopback, or a usbmuxd connection to a device.
pub trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}

/// One connection to a runner. The runner reads ahead and answers each request by its id (decision D671), so requests
/// are out together: a task writes them whole, in the order they were made, and another hands each answer to the
/// request it names (decision D1005).
pub struct Client {
    device: String,
    waiting: Arc<Mutex<Waiting>>,
    outbox: tokio::sync::mpsc::Sender<Vec<u8>>,
    writer: tokio::task::JoinHandle<()>,
    reader: tokio::task::JoinHandle<()>,
    next_id: AtomicU64,
}

/// The requests whose answers are still to come; `open` is false once the connection has ended.
struct Waiting {
    open: bool,
    replies: HashMap<u64, tokio::sync::oneshot::Sender<Value>>,
}

fn close(waiting: &Mutex<Waiting>) {
    let mut w = waiting.lock().unwrap_or_else(|e| e.into_inner());
    w.open = false;
    w.replies.clear();
}

/// How long the runner may take over `req`: [`REPLY_WAIT`] past the time its points or its text ask for.
fn reply_wait(req: &Value) -> Duration {
    let held = req["pointers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| p["path"].as_array()?.last()?["t_ms"].as_u64())
        .max()
        .unwrap_or(0);
    let typed = req["text"].as_str().map_or(0, |t| {
        let speed = req["speed"]
            .as_u64()
            .filter(|s| *s > 0)
            .unwrap_or(TYPING_SPEED);
        t.encode_utf16().count() as u64 * 1000 / speed
    });
    let base = match req["op"].as_str() {
        Some("activate" | "terminate" | "open_url" | "snapshot") => APP_REPLY_WAIT,
        _ => REPLY_WAIT,
    };
    base + Duration::from_millis(held + typed)
}

/// Stops waiting for the answer to `id` when its request ends, answered or given up.
struct Forget<'a> {
    waiting: &'a Mutex<Waiting>,
    id: u64,
}

impl Drop for Forget<'_> {
    fn drop(&mut self) {
        self.waiting
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .replies
            .remove(&self.id);
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.writer.abort();
        self.reader.abort();
    }
}

impl Client {
    pub async fn connect(port: u16, device: &str) -> std::io::Result<Client> {
        let stream = timeout(CONNECT_WAIT, TcpStream::connect(("127.0.0.1", port)))
            .await
            .map_err(|_| std::io::Error::from(std::io::ErrorKind::TimedOut))??;
        stream.set_nodelay(true)?;
        Ok(Client::over(stream, device))
    }

    pub fn over(stream: impl Io + 'static, device: &str) -> Client {
        let (mut from, mut to) = tokio::io::split(Box::new(stream) as Box<dyn Io>);
        let waiting = Arc::new(Mutex::new(Waiting {
            open: true,
            replies: HashMap::new(),
        }));
        let (outbox, mut queued) = tokio::sync::mpsc::channel::<Vec<u8>>(OUTBOX);
        let ended = waiting.clone();
        let writer = tokio::spawn(async move {
            while let Some(frame) = queued.recv().await {
                if !matches!(timeout(WRITE_WAIT, to.write_all(&frame)).await, Ok(Ok(()))) {
                    break;
                }
            }
            close(&ended);
        });
        let answers = waiting.clone();
        let reader = tokio::spawn(async move {
            while let Ok(reply) = read_frame(&mut from).await {
                let asked = reply["id"].as_u64().and_then(|id| {
                    answers
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .replies
                        .remove(&id)
                });
                if let Some(asked) = asked {
                    let _ = asked.send(reply);
                }
            }
            close(&answers);
        });
        Client {
            device: device.to_string(),
            waiting,
            outbox,
            writer,
            reader,
            next_id: AtomicU64::new(1),
        }
    }

    #[cfg(test)]
    fn waiting_for(&self) -> Vec<u64> {
        let w = self.waiting.lock().unwrap_or_else(|e| e.into_inner());
        w.replies.keys().copied().collect()
    }

    /// Sends `req` (an object with an `op`) and returns the reply's fields. `op` names the operation in errors.
    pub async fn request(&self, op: Op, mut req: Value) -> Result<Value> {
        let began = std::time::Instant::now();
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        req["id"] = id.into();
        let gone = || Error::DeviceGone {
            id: self.device.clone(),
        };
        let frame = framed(&req).map_err(|_| gone())?;
        let (answer, answered) = tokio::sync::oneshot::channel();
        let out = {
            let mut w = self.waiting.lock().unwrap_or_else(|e| e.into_inner());
            if !w.open {
                return Err(gone());
            }
            w.replies.insert(id, answer);
            w.replies.len()
        };
        let _forget = Forget {
            waiting: &self.waiting,
            id,
        };
        self.outbox.send(frame).await.map_err(|_| gone())?;
        let wait = reply_wait(&req);
        let reply = timeout(wait, answered)
            .await
            .map_err(|_| Error::Transport {
                detail: format!(
                    "the XCTest runner did not answer {} in {} s; the next call asks it again",
                    req["op"].as_str().unwrap_or_default(),
                    wait.as_secs()
                ),
            })?
            .map_err(|_| gone())?;
        crate::rax::log(format_args!(
            "runner {} {} ms, {} out",
            req["op"].as_str().unwrap_or_default(),
            began.elapsed().as_millis(),
            out
        ));
        if reply["ok"] == true {
            Ok(reply)
        } else {
            Err(reply_error(op, &reply["error"]))
        }
    }

    /// The first request on a connection: the runner serves nothing before it, and the host trusts the runner only
    /// when the reply proves the same token.
    async fn greet(&self, token: &Token) -> Result<Greeting> {
        let nonce = random_hex(16)?;
        let reply = self
            .request(
                Op::Foreground,
                json!({"op": "hello", "version": VERSION, "nonce": nonce, "proof": token.proof(HOST, &nonce)}),
            )
            .await?;
        let proven = reply["proof"]
            .as_str()
            .is_some_and(|p| token.proves(RUNNER, &nonce, p));
        let hello: Hello = serde_json::from_value(reply).map_err(|e| Error::Transport {
            detail: format!("the runner's hello does not parse: {e}"),
        })?;
        Ok(if hello.version != VERSION {
            Greeting::OtherVersion(hello.version)
        } else if proven {
            Greeting::Ours(hello)
        } else {
            Greeting::NotProven
        })
    }

    /// Says `hello` with `token` and returns the runner's facts once it proved the token.
    pub async fn hello(&self, token: &Token) -> Result<Hello> {
        match self.greet(token).await? {
            Greeting::Ours(hello) => Ok(hello),
            Greeting::OtherVersion(version) => Err(Error::Transport {
                detail: format!(
                    "the runner speaks version {version}, and this phonedriver speaks {VERSION}"
                ),
            }),
            Greeting::NotProven => Err(Error::Transport {
                detail: "the runner did not prove the token it was started with".into(),
            }),
        }
    }
}

/// The runner's `hello` on `client` if it proves `kept` and reports `udid` and the build `hash`. Without a kept token
/// nothing is reused: `udid` and `hash` are public, so only the token says this home started that runner.
async fn ours(client: &Client, kept: Option<&Token>, udid: &str, hash: &str) -> Option<Hello> {
    let Ok(Ok(Greeting::Ours(hello))) = timeout(HELLO_WAIT, client.greet(kept?)).await else {
        return None;
    };
    (hello.udid.as_deref() == Some(udid) && hello.build.as_deref() == Some(hash)).then_some(hello)
}

/// The runner started with `token` on `udid` answering `client`, for the waits after a start.
async fn answers(client: &Client, token: &Token, udid: &str) -> Option<Greeting> {
    match timeout(HELLO_WAIT, client.greet(token)).await {
        Ok(Ok(Greeting::Ours(hello))) if hello.udid.as_deref() != Some(udid) => None,
        Ok(Ok(greeting)) => Some(greeting),
        _ => None,
    }
}

fn reply_error(op: Op, error: &Value) -> Error {
    let message = error["message"].as_str().unwrap_or("no message");
    match error["code"].as_str() {
        Some("unsupported") => Error::Unsupported {
            op,
            reason: match op {
                Op::Button => "the Simulator has no volume buttons",
                _ => "the runner cannot do this on this device",
            },
        },
        _ => Error::Transport {
            detail: format!("runner {}: {message}", op.name()),
        },
    }
}

/// `v` as the wire carries it: its length in four bytes, big-endian, then its JSON.
fn framed(v: &Value) -> std::io::Result<Vec<u8>> {
    let mut frame = vec![0u8; 4];
    serde_json::to_writer(&mut frame, v).map_err(std::io::Error::other)?;
    let len = u32::try_from(frame.len() - 4).map_err(std::io::Error::other)?;
    frame[..4].copy_from_slice(&len.to_be_bytes());
    Ok(frame)
}

#[cfg(test)]
async fn write_frame(stream: &mut (impl AsyncWrite + Unpin), v: &Value) -> std::io::Result<()> {
    stream.write_all(&framed(v)?).await
}

async fn read_frame(stream: &mut (impl AsyncRead + Unpin)) -> std::io::Result<Value> {
    let mut len = [0u8; 4];
    stream.read_exact(&mut len).await?;
    let len = u32::from_be_bytes(len) as usize;
    if len > MAX_FRAME {
        return Err(std::io::Error::other(format!("frame of {len} bytes")));
    }
    let mut body = vec![0u8; len];
    stream.read_exact(&mut body).await?;
    serde_json::from_slice(&body).map_err(std::io::Error::other)
}

pub struct Build {
    pub xctestrun: PathBuf,
    pub hash: String,
    /// False when an earlier build of the same sources was reused.
    pub built: bool,
}

static BUILDING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Builds the runner for the Simulator once per source hash, under `<home>/runner/<hash>`, and removes the builds
/// of other sources.
pub async fn build(home: &Path) -> Result<Build> {
    build_for(home, None).await
}

/// With `team`, builds for physical devices signed with that Apple developer team, under `<home>/runner/<hash>-device`,
/// and builds again when the signing profile of that build has run out.
pub async fn build_for(home: &Path, team: Option<&str>) -> Result<Build> {
    build_signed(home, team, None).await
}

/// Builds the device runner again for the device `udid`, letting Xcode add that device to the team's Apple
/// developer account, which is the only way its signing profile comes to include the device.
pub async fn register(home: &Path, team: &str, udid: &str) -> Result<Build> {
    build_signed(home, Some(team), Some(udid)).await
}

async fn build_signed(home: &Path, team: Option<&str>, register: Option<&str>) -> Result<Build> {
    let _one_at_a_time = BUILDING.lock().await;
    let hash = build_hash();
    let root = home.join("runner");
    let dir = root.join(match team {
        Some(_) => format!("{hash}-device"),
        None => hash.clone(),
    });
    let products = dir.join("dd").join("Build").join("Products");
    let id = team.map(crate::team::bundle_id);
    if register.is_none()
        && let Some(xctestrun) = reusable(&products, id.as_deref(), SystemTime::now())
    {
        return Ok(Build {
            xctestrun,
            hash,
            built: false,
        });
    }
    let io = |e: std::io::Error| Error::Transport {
        detail: format!("cannot prepare the runner build in {}: {e}", dir.display()),
    };
    let _ = std::fs::remove_dir_all(&dir);
    let src = dir.join("src");
    for (path, text) in SOURCES {
        let file = src.join(path);
        if let Some(parent) = file.parent() {
            std::fs::create_dir_all(parent).map_err(io)?;
        }
        std::fs::write(&file, text).map_err(io)?;
    }
    let log = dir.join("build.log");
    let arch = if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "x86_64"
    };
    let mut xcodebuild = Command::new("xcodebuild");
    xcodebuild.args([
        "-project",
        "PhonedriverRunner.xcodeproj",
        "-scheme",
        "PhonedriverRunner",
    ]);
    match team.zip(id.as_deref()) {
        Some((team, id)) => xcodebuild.args(signing(team, id, register)),
        None => xcodebuild
            .args(["-destination", "generic/platform=iOS Simulator"])
            .arg(format!("ARCHS={arch}"))
            .arg("ONLY_ACTIVE_ARCH=NO"),
    };
    if let Err(failed) = run_logged(
        xcodebuild
            .arg("-derivedDataPath")
            .arg(dir.join("dd"))
            .args(["-quiet", "build-for-testing"])
            .current_dir(&src),
        &log,
        "xcodebuild build-for-testing",
    )
    .await
    {
        let said = std::fs::read_to_string(&log).unwrap_or_default();
        return Err(not_built(failed, &said, register.is_some()));
    }
    let xctestrun = find_xctestrun(&products).ok_or_else(|| Error::Transport {
        detail: format!(
            "the runner built but no .xctestrun file is in {}",
            products.display()
        ),
    })?;
    if let Some(id) = &id {
        std::fs::write(products.join(SIGNED_AS), id).map_err(io)?;
    }
    for stale in stale_builds(&root, &hash) {
        let _ = std::fs::remove_dir_all(stale);
    }
    Ok(Build {
        xctestrun,
        hash,
        built: true,
    })
}

/// What `xcodebuild` is told so that it signs the runner as `id` for the devices of `team`, or with `register` for
/// that one device, which Xcode then adds to the team's Apple developer account.
fn signing(team: &str, id: &str, register: Option<&str>) -> Vec<String> {
    let mut args = vec!["-destination".to_string()];
    match register {
        Some(udid) => args.extend([
            format!("id={udid}"),
            "-allowProvisioningDeviceRegistration".to_string(),
        ]),
        None => args.push("generic/platform=iOS".to_string()),
    }
    args.extend([
        "-allowProvisioningUpdates".to_string(),
        format!("DEVELOPMENT_TEAM={team}"),
        format!("PRODUCT_BUNDLE_IDENTIFIER={id}"),
        "CODE_SIGN_STYLE=Automatic".to_string(),
        "CODE_SIGN_IDENTITY=Apple Development".to_string(),
    ]);
    args
}

/// A failed build of the runner, as an error that says what Xcode said. The two texts are from issue #69 (a free
/// Apple account on Xcode 27.2): the first when the account held no device yet, the second when another team held
/// the bundle id.
fn not_built(failed: Error, log: &str, registering: bool) -> Error {
    if !registering && log.contains("has no devices from which to generate a provisioning profile")
    {
        return Error::NeedsUser {
            action: UserAction::RegisterDevice,
        };
    }
    let Error::Transport { detail } = failed else {
        return failed;
    };
    let mut said: Vec<&str> = Vec::new();
    for line in log.lines() {
        if let Some((_, text)) = line.split_once("error: ")
            && !said.contains(&text.trim())
        {
            said.push(text.trim());
        }
    }
    said.truncate(3);
    if said.is_empty() {
        return Error::Transport { detail };
    }
    let held =
        log.contains("cannot be registered to your development team because it is not available");
    Error::Transport {
        detail: format!(
            "{detail}. Xcode said: {}{}",
            said.join(" "),
            if held {
                " Another team holds that app ID: set PHONEDRIVER_BUNDLE_ID to one of your own (for example com.yourname.phonedriver), export it in the shell that starts the daemon and run `phonedriver daemon stop`."
            } else {
                ""
            }
        ),
    }
}

/// The file beside a device build's products that holds the bundle id the build was signed as.
const SIGNED_AS: &str = "bundle-id";

/// Where a device build keeps its signing profile, under its build products.
pub const DEVICE_PROFILE: &str =
    "Debug-iphoneos/PhonedriverRunner-Runner.app/embedded.mobileprovision";

/// The `ExpirationDate` of a signing profile as the file writes it, `2027-11-12T20:35:22Z`. The file is a signed
/// envelope with its property list inside as plain text.
pub fn profile_expiry(profile: &Path) -> Option<String> {
    let bytes = std::fs::read(profile).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    let after = text.split("<key>ExpirationDate</key>").nth(1)?;
    let date = after.split("<date>").nth(1)?.split("</date>").next()?;
    Some(date.to_string())
}

fn unix_seconds(date: &str) -> Option<u64> {
    let (day, time) = date.strip_suffix('Z')?.split_once('T')?;
    let mut ymd = day.split('-').map(|n| n.parse::<i64>().ok());
    let (y, m, d) = (ymd.next()??, ymd.next()??, ymd.next()??);
    let mut hms = time.split(':').map(|n| n.parse::<i64>().ok());
    let (h, min, sec) = (hms.next()??, hms.next()??, hms.next()??);
    let y = if m <= 2 { y - 1 } else { y };
    let year_of_era = y.rem_euclid(400);
    let day_of_year = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    let days = y.div_euclid(400) * 146_097 + day_of_era - 719_468;
    u64::try_from(days * 86_400 + h * 3600 + min * 60 + sec).ok()
}

/// True when `date`, a profile's `ExpirationDate`, is `now` or earlier.
pub fn expired(date: &str, now: SystemTime) -> bool {
    let now = now.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    unix_seconds(date).is_some_and(|end| now >= end)
}

/// The build under `products`, unless it is a device build whose profile has run out or that was signed as another
/// bundle id than `signed_as`. A free Apple ID's profile lasts seven days and a paid team's a year; building again
/// signs the runner with a new one. A build from before 0.1.9 names no id: it has the one every team shared.
fn reusable(products: &Path, signed_as: Option<&str>, now: SystemTime) -> Option<PathBuf> {
    let xctestrun = find_xctestrun(products)?;
    let Some(id) = signed_as else {
        return Some(xctestrun);
    };
    let same_id = std::fs::read_to_string(products.join(SIGNED_AS)).is_ok_and(|was| was == id);
    let run_out =
        profile_expiry(&products.join(DEVICE_PROFILE)).is_some_and(|date| expired(&date, now));
    (same_id && !run_out).then_some(xctestrun)
}

/// The builds under `root` made from other sources than `hash`, for the Simulator and for devices.
fn stale_builds(root: &Path, hash: &str) -> Vec<PathBuf> {
    std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let sources = name.strip_suffix("-device").unwrap_or(&name);
            sources != hash && sources.len() == 16 && sources.chars().all(|c| c.is_ascii_hexdigit())
        })
        .map(|entry| entry.path())
        .collect()
}

fn find_xctestrun(products: &Path) -> Option<PathBuf> {
    std::fs::read_dir(products)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|x| x == "xctestrun"))
}

/// Looks in `PATH`, then in Homebrew's two prefixes: a daemon started by a GUI app or a remote shell
/// gets a `PATH` without them (observed on the Mac mini: `/usr/bin:/bin:/usr/sbin:/sbin`).
pub fn find_tool(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .chain([
            PathBuf::from("/opt/homebrew/bin"),
            PathBuf::from("/usr/local/bin"),
        ])
        .map(|d| d.join(name))
        .find(|p| p.is_file())
}

async fn run_logged(cmd: &mut Command, log: &Path, what: &str) -> Result<()> {
    let file = std::fs::File::create(log).map_err(|e| Error::Transport {
        detail: format!("cannot write {}: {e}", log.display()),
    })?;
    let err = file.try_clone().map_err(|e| Error::Transport {
        detail: format!("cannot write {}: {e}", log.display()),
    })?;
    let status = cmd
        .stdin(std::process::Stdio::null())
        .stdout(file)
        .stderr(err)
        .kill_on_drop(true)
        .status()
        .await
        .map_err(|e| Error::Transport {
            detail: format!("cannot run {what}: {e}"),
        })?;
    if status.success() {
        Ok(())
    } else {
        Err(Error::Transport {
            detail: format!(
                "{what} failed ({status}); the runner did not build, see {}",
                log.display()
            ),
        })
    }
}

static CLAIMED: Mutex<Option<HashSet<u16>>> = Mutex::new(None);

/// A port this process uses for a runner, so two simulators started at once never pick the same one. A runner that
/// this process starts also holds a lock file for the port: two daemons on one Mac (each with its own home) that
/// started runners at the same moment both found 27753 free, and one runner died with `bind 127.0.0.1:27753 Address
/// already in use` and exit status 0, 1 of 20 sessions under load.
struct PortClaim(u16, Option<std::fs::File>);

fn lock_port(port: u16) -> Option<std::fs::File> {
    let dir = std::env::temp_dir().join("phonedriver-runner-ports");
    std::fs::create_dir_all(&dir).ok()?;
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join(format!("{port}.lock")))
        .ok()?;
    file.try_lock().ok()?;
    Some(file)
}

impl PortClaim {
    fn take(port: u16) -> Option<PortClaim> {
        let fresh = CLAIMED
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_or_insert_with(HashSet::new)
            .insert(port);
        fresh.then(|| PortClaim(port, None))
    }

    /// As `take`, and no other process of this user holds the port's lock.
    fn take_exclusive(port: u16) -> Option<PortClaim> {
        let mut claim = PortClaim::take(port)?;
        claim.1 = Some(lock_port(port)?);
        Some(claim)
    }

    fn is_claimed(port: u16) -> bool {
        CLAIMED
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .is_some_and(|c| c.contains(&port))
    }
}

impl Drop for PortClaim {
    fn drop(&mut self) {
        if let Some(c) = CLAIMED.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            c.remove(&self.0);
        }
    }
}

/// A runner serving one simulator. Dropping it ends the `xcodebuild` child this process started, which ends the
/// runner; a reused runner keeps running.
pub struct Runner {
    pub client: Client,
    pub hello: Hello,
    pub port: u16,
    child: Option<Child>,
    session: Option<XctestSession>,
    _claim: Option<PortClaim>,
}

/// The XCTest session idevice holds with testmanagerd for a runner the person installed; dropping it ends the runner.
struct XctestSession(tokio::task::JoinHandle<std::result::Result<(), idevice::IdeviceError>>);

impl Drop for XctestSession {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl Runner {
    /// True when the runner was already running (started by an earlier daemon) and this process only connected.
    pub fn reused(&self) -> bool {
        self.child.is_none() && self.session.is_none()
    }

    /// Connects to this simulator's runner if one with the same version and build already answers on a runner port;
    /// otherwise builds the runner (once per source hash) and starts it with `xcodebuild test-without-building` on
    /// the first free port from `PORT_BASE`, as a child in this process's process group.
    pub async fn start(udid: &str, home: &Path) -> Result<Runner> {
        let device = format!("sim:{udid}");
        let hash = build_hash();
        let kept = Token::kept(home, udid);
        let mut free = Vec::new();
        for port in PORT_BASE..PORT_BASE + PORT_COUNT {
            if PortClaim::is_claimed(port) {
                continue;
            }
            match Client::connect(port, &device).await {
                Ok(client) => {
                    let Some(hello) = ours(&client, kept.as_ref(), udid, &hash).await else {
                        continue;
                    };
                    if let Some(claim) = PortClaim::take(port) {
                        return Ok(Runner {
                            client,
                            hello,
                            port,
                            child: None,
                            session: None,
                            _claim: Some(claim),
                        });
                    }
                }
                Err(_) => {
                    if std::net::TcpListener::bind(("127.0.0.1", port)).is_ok() {
                        free.push(port);
                    }
                }
            }
        }
        if crate::simulator::going_down(udid).await {
            return Err(Error::DeviceGone { id: device.clone() });
        }
        let build = build(home).await?;
        let token = Token::generate()?;
        token.keep(home, udid)?;
        let log = home.join("runner").join(format!("{udid}.log"));
        let mut candidates = free.into_iter();
        loop {
            let (port, claim) = candidates
                .find_map(|p| PortClaim::take_exclusive(p).map(|c| (p, c)))
                .ok_or_else(|| Error::Transport {
                    detail: format!(
                        "no free runner port between {PORT_BASE} and {}",
                        PORT_BASE + PORT_COUNT - 1
                    ),
                })?;
            let file = std::fs::File::create(&log).map_err(|e| Error::Transport {
                detail: format!("cannot write {}: {e}", log.display()),
            })?;
            let err = file.try_clone().map_err(|e| Error::Transport {
                detail: format!("cannot write {}: {e}", log.display()),
            })?;
            let mut child = test_without_building(&build.xctestrun, udid, home)
                .env("TEST_RUNNER_PHONEDRIVER_PORT", port.to_string())
                .env("TEST_RUNNER_PHONEDRIVER_BUILD", &build.hash)
                .env("TEST_RUNNER_PHONEDRIVER_TOKEN", token.env())
                .stdin(std::process::Stdio::null())
                .stdout(file)
                .stderr(err)
                .kill_on_drop(true)
                .spawn()
                .map_err(|e| Error::Transport {
                    detail: format!("cannot run xcodebuild: {e}"),
                })?;
            let deadline = Instant::now() + SIMULATOR_READY_WAIT;
            let mut looked: Option<Instant> = None;
            loop {
                // A shutdown during the build, or just after it, passes the read above: `test-without-building` then
                // waits for the Simulator to be off, about 3 s here, and boots it again (decision D846). Returning
                // ends that `xcodebuild`.
                if looked.is_none_or(|at| at.elapsed() >= STATE_LOOK) {
                    if crate::simulator::going_down(udid).await {
                        return Err(Error::DeviceGone { id: device.clone() });
                    }
                    looked = Some(Instant::now());
                }
                if let Ok(client) = Client::connect(port, &device).await
                    && let Some(Greeting::Ours(hello)) = answers(&client, &token, udid).await
                {
                    return Ok(Runner {
                        client,
                        hello,
                        port,
                        child: Some(child),
                        session: None,
                        _claim: Some(claim),
                    });
                }
                if let Ok(Some(status)) = child.try_wait() {
                    if port_was_taken(&log) {
                        break;
                    }
                    // A shutdown after `xcodebuild` reached the Simulator ends it with status 65.
                    if crate::simulator::going_down(udid).await {
                        return Err(Error::DeviceGone { id: device.clone() });
                    }
                    if test_service_is_gone(&log) {
                        return Err(Error::Transport {
                            detail: format!(
                                "the Simulator's test service is gone (its testmanagerd socket is missing); shut the Simulator down and boot it again: `xcrun simctl shutdown {udid}`, then `xcrun simctl boot {udid}`; see {}",
                                keep_failed(&log).display()
                            ),
                        });
                    }
                    return Err(Error::Transport {
                        detail: format!(
                            "the runner exited ({status}) before answering; see {}",
                            keep_failed(&log).display()
                        ),
                    });
                }
                if Instant::now() >= deadline {
                    return Err(Error::Timeout {
                        waited_ms: SIMULATOR_READY_WAIT.as_millis() as u32,
                        condition: format!(
                            "the runner to answer on port {port}; see {}",
                            keep_failed(&log).display()
                        ),
                    });
                }
                tokio::time::sleep(POLL).await;
            }
        }
    }
}

/// Whether xcodebuild's log says the Simulator's testmanagerd socket is not there: seen on a Simulator that had run for 17
/// hours, every runner start failing with exit status 65 for 20 minutes until it was shut down and booted again.
fn test_service_is_gone(log: &Path) -> bool {
    std::fs::read_to_string(log).is_ok_and(|text| {
        text.contains("testmanagerd") && text.contains("no file was found at that path")
    })
}

/// Whether the runner's log says its port was in use: a daemon that was closed a moment before leaves the port with
/// connections in TIME_WAIT, which the Mac's `bind` with `SO_REUSEADDR` does not see and the runner's listener
/// refuses; 13 of 100 close-then-open cycles of one daemon, each on port 27753. The next free port is tried.
fn port_was_taken(log: &Path) -> bool {
    std::fs::read_to_string(log).is_ok_and(|text| text.contains("Address already in use"))
}

fn keep_failed(log: &Path) -> PathBuf {
    let kept = log.with_extension("failed.log");
    match std::fs::rename(log, &kept) {
        Ok(()) => kept,
        Err(_) => log.to_path_buf(),
    }
}

/// What xcodebuild's log says a person has to do before the runner can start, if anything. The two texts are from
/// logs of an iPhone 13 Pro Max on iOS 27.0.1 (2026-11-12): the first when its signing profile did not list the
/// device, the second when it was locked.
fn blocked(log: &str) -> Option<UserAction> {
    if log.contains("0xe8008012") {
        Some(UserAction::RegisterDevice)
    } else if log.contains("because the device is locked") {
        Some(UserAction::UnlockDevice)
    } else {
        None
    }
}

/// The runner's fixed port on a device; the host reaches it through usbmuxd, so nothing is claimed on the Mac.
pub const DEVICE_PORT: u16 = PORT_BASE;

/// Where the host opens the runner's port on a device (decision D106).
pub enum DevicePort {
    /// usbmuxd on the cable; on Wi-Fi, TCP straight to the device's address, which nothing encrypts.
    Provider(std::sync::Arc<dyn idevice::provider::IdeviceProvider>),
    /// Off a Mac on Wi-Fi, inside the remote pairing's TLS-PSK tunnel, to the device's address in the tunnel.
    Tunnel(idevice::tcp::handle::AdapterHandle),
}

impl DevicePort {
    /// Through the tunnel when the developer services go through one.
    pub fn of(services: &crate::transport::Services) -> DevicePort {
        match services {
            crate::transport::Services::Lockdown(provider) => {
                DevicePort::Provider(provider.clone())
            }
            crate::transport::Services::Tunnel(tunnel) => {
                DevicePort::Tunnel(tunnel.adapter.clone())
            }
        }
    }

    async fn open(&self) -> Option<Box<dyn Io>> {
        match self {
            DevicePort::Provider(provider) => provider
                .connect(DEVICE_PORT)
                .await
                .ok()
                .and_then(idevice::Idevice::get_socket)
                .map(|s| Box::new(s) as Box<dyn Io>),
            DevicePort::Tunnel(adapter) => adapter
                .clone()
                .connect(DEVICE_PORT)
                .await
                .ok()
                .map(|s| Box::new(s) as Box<dyn Io>),
        }
    }

    async fn client(&self, device: &str) -> Option<Client> {
        Some(Client::over(self.open().await?, device))
    }
}

/// `xcodebuild test-without-building`, which runs the runner, for `xctestrun` on `udid`. Xcode otherwise leaves a new
/// folder in its own DerivedData at every start, and when the runner is stopped it gathers 120 to 250 MB of the
/// Simulator's system logs into it; here the logs go under `home`, replaced at every start, and none are gathered.
fn test_without_building(xctestrun: &Path, udid: &str, home: &Path) -> Command {
    let logs = home.join("runner").join(format!("{udid}.dd"));
    let _ = std::fs::remove_dir_all(&logs);
    let mut xcodebuild = Command::new("xcodebuild");
    xcodebuild
        .arg("test-without-building")
        .arg("-xctestrun")
        .arg(xctestrun)
        .args(["-destination", &format!("id={udid}")])
        .args(["-test-timeouts-enabled", "NO"])
        .args(crate::simulator::set_of(udid).map(|set| {
            // xcodebuild finds a device of another set only through this user default, which
            // IDEiOSSupportCore's Simulator locator reads (Xcode 27); `-userdefault=value` scopes it to this run.
            format!("-DVTSimulatorSetLocation={}", set.display())
        }))
        .args(["-collect-test-diagnostics", "never"])
        .arg("-derivedDataPath")
        .arg(logs);
    xcodebuild
}

/// The pids of the runners of `home` in a `ps -axo pid=,command=` listing: each `xcodebuild test-without-building`
/// whose `xctestrun` is under `home/runner`.
fn runners_of(listing: &str, home: &Path) -> Vec<u32> {
    let under = format!("{}/runner/", home.display());
    listing
        .lines()
        .filter_map(|line| {
            let (pid, command) = line.trim_start().split_once(' ')?;
            (command.contains("xcodebuild test-without-building") && command.contains(&under))
                .then(|| pid.parse().ok())?
        })
        .collect()
}

fn runner_listed(listing: &str, home: &Path, udid: &str) -> bool {
    let destination = format!("id={udid}");
    listing.lines().any(|line| {
        line.split_whitespace().any(|word| word == destination)
            && !runners_of(line, home).is_empty()
    })
}

fn processes() -> Option<String> {
    listed("pid=,command=")
}

fn listed(columns: &str) -> Option<String> {
    let out = std::process::Command::new("ps")
        .args(["-axo", columns])
        .output()
        .ok()?;
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Whether no runner of `home` is still at work on `udid`: none is listed, or the one that outlived its daemon has
/// finished the inputs it was given.
pub async fn idle(udid: &str, home: &Path) -> bool {
    if !processes().is_some_and(|listing| runner_listed(&listing, home, udid)) {
        return true;
    }
    let Some(token) = Token::kept(home, udid) else {
        return false;
    };
    finished(udid, &token, LAST_INPUT_WAIT).await
}

const LAST_INPUT_WAIT: Duration = Duration::from_secs(30);

/// The runner answers `hello` while an input runs (decision D671); `landed` waits behind its inputs, and any reply to
/// it, an error from an older runner included, says they are over. Every port is asked at once (decision D1003).
async fn finished(udid: &str, token: &Token, wait: Duration) -> bool {
    use futures::StreamExt;
    let device = format!("sim:{udid}");
    let device = device.as_str();
    let mut probes: futures::stream::FuturesUnordered<_> = (PORT_BASE..PORT_BASE + PORT_COUNT)
        .map(|port| async move {
            let client = Client::connect(port, device).await.ok()?;
            matches!(
                timeout(HELLO_WAIT, client.greet(token)).await,
                Ok(Ok(Greeting::Ours(hello))) if hello.udid.as_deref() == Some(udid)
            )
            .then_some(client)
        })
        .collect();
    while let Some(found) = probes.next().await {
        if let Some(client) = found {
            drop(probes);
            let landed = client.request(Op::Gesture, json!({"op": "landed"}));
            return timeout(wait, landed).await.is_ok();
        }
    }
    false
}

/// Ends the runners of `home` still running after its daemon has stopped, and returns their pids: the daemon's own,
/// and any that an earlier daemon left running, which the next daemon reuses by its token and does not stop.
pub fn end_orphans(home: &Path) -> Vec<u32> {
    let Some(listing) = processes() else {
        return Vec::new();
    };
    let pids = runners_of(&listing, home);
    for pid in &pids {
        let _ = std::process::Command::new("kill")
            .arg(pid.to_string())
            .status();
    }
    pids
}

/// Each runner of `home` with the pid of the process that started it. Read before a daemon is stopped: once it has
/// exited, its runners no longer name it.
pub fn parents(home: &Path) -> Vec<(u32, u32)> {
    listed("pid=,ppid=,command=").map_or_else(Vec::new, |listing| parents_of(&listing, home))
}

/// How many of the `ended` runners the stopped `daemon` had not started itself (decision D961).
pub fn left_behind(ended: &[u32], before: &[(u32, u32)], daemon: Option<u32>) -> usize {
    ended
        .iter()
        .filter(|pid| {
            !before
                .iter()
                .any(|(runner, parent)| runner == *pid && Some(*parent) == daemon)
        })
        .count()
}

fn parents_of(listing: &str, home: &Path) -> Vec<(u32, u32)> {
    listing
        .lines()
        .filter_map(|line| {
            let (pid, rest) = line.trim_start().split_once(' ')?;
            let (parent, command) = rest.trim_start().split_once(' ')?;
            let runner = runners_of(&format!("{pid} {command}"), home);
            Some((*runner.first()?, parent.parse().ok()?))
        })
        .collect()
}

impl Runner {
    /// Starts the runner on a attached device with `xcodebuild test-without-building` (signed build from
    /// `build_for(home, Some(team))`) or reuses one that answers `hello` with this udid and build.
    pub async fn start_device(
        provider: std::sync::Arc<dyn idevice::provider::IdeviceProvider>,
        udid: &str,
        team: &str,
        home: &Path,
    ) -> Result<Runner> {
        let device = format!("ios:{udid}");
        let hash = build_hash();
        let port = DevicePort::Provider(provider);
        if let Some(client) = port.client(&device).await
            && let Some(hello) = ours(&client, Token::kept(home, udid).as_ref(), udid, &hash).await
        {
            return Ok(Runner {
                client,
                hello,
                port: DEVICE_PORT,
                child: None,
                session: None,
                _claim: None,
            });
        }
        let build = build_for(home, Some(team)).await?;
        let token = Token::generate()?;
        token.keep(home, udid)?;
        let log = home.join("runner").join(format!("{udid}.log"));
        let io = |e: std::io::Error| Error::Transport {
            detail: format!("cannot write {}: {e}", log.display()),
        };
        let file = std::fs::File::create(&log).map_err(io)?;
        let err = file.try_clone().map_err(io)?;
        let mut child = test_without_building(&build.xctestrun, udid, home)
            .env("TEST_RUNNER_PHONEDRIVER_PORT", DEVICE_PORT.to_string())
            .env("TEST_RUNNER_PHONEDRIVER_BUILD", &build.hash)
            .env("TEST_RUNNER_PHONEDRIVER_UDID", udid)
            .env("TEST_RUNNER_PHONEDRIVER_TOKEN", token.env())
            .stdin(std::process::Stdio::null())
            .stdout(file)
            .stderr(err)
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| Error::Transport {
                detail: format!("cannot run xcodebuild: {e}"),
            })?;
        let deadline = Instant::now() + DEVICE_READY_WAIT;
        loop {
            if let Some(client) = port.client(&device).await
                && let Some(Greeting::Ours(hello)) = answers(&client, &token, udid).await
            {
                return Ok(Runner {
                    client,
                    hello,
                    port: DEVICE_PORT,
                    child: Some(child),
                    session: None,
                    _claim: None,
                });
            }
            if let Some(action) = blocked(&std::fs::read_to_string(&log).unwrap_or_default()) {
                return Err(Error::NeedsUser { action });
            }
            if let Ok(Some(status)) = child.try_wait() {
                return Err(Error::Transport {
                    detail: format!(
                        "the runner exited ({status}) before answering; see {}",
                        keep_failed(&log).display()
                    ),
                });
            }
            if Instant::now() >= deadline {
                let text = std::fs::read_to_string(&log).unwrap_or_default();
                return Err(silent_runner(&text, udid, &keep_failed(&log)));
            }
            tokio::time::sleep(POLL).await;
        }
    }
}

/// Why a device runner started by `xcodebuild` did not answer in time, from what `xcodebuild` logged.
fn silent_runner(log: &str, udid: &str, kept: &Path) -> Error {
    // iOS 27 shows its "Enable UI Automation" passcode prompt after XCTest prints this line, and xcodebuild
    // logs nothing more until the session hangs nine minutes later (iPhone 13 Pro Max, iOS 27.0.1).
    if log.contains("] Running tests...") {
        return Error::NeedsUser {
            action: UserAction::EnableUiAutomation,
        };
    }
    Error::Timeout {
        waited_ms: DEVICE_READY_WAIT.as_millis() as u32,
        condition: format!("the runner to answer on {udid}; see {}", kept.display()),
    }
}

/// The unsigned runner for devices, built from this version's sources by the `runner-ipa` job of the release workflow on a macOS
/// machine, for a person without a Mac to sign and install (architecture 7.3).
pub const RUNNER_IPA: &str = concat!(
    "https://github.com/hridaya423/phonedriver/releases/download/v",
    env!("CARGO_PKG_VERSION"),
    "/PhonedriverRunner.ipa"
);

/// The executable of the runner app, `<scheme>-Runner`. A signing tool may give the app another bundle id (a free
/// Apple ID cannot register an id another team holds), so the installed runner is found by its executable.
pub const RUNNER_EXECUTABLE: &str = "PhonedriverRunner-Runner";

/// The bundle id of the runner among installation_proxy's apps, if one is installed.
pub fn installed_runner<'a>(
    apps: impl IntoIterator<Item = (&'a String, &'a plist::Value)>,
) -> Option<String> {
    apps.into_iter()
        .find(|(_, info)| {
            info.as_dictionary()
                .and_then(|d| d.get("CFBundleExecutable"))
                .and_then(plist::Value::as_string)
                == Some(RUNNER_EXECUTABLE)
        })
        .map(|(id, _)| id.clone())
}

/// The runner's bundle id on the device, if the person installed it.
pub async fn find_installed(
    services: &mut crate::transport::Services,
) -> std::result::Result<Option<String>, idevice::IdeviceError> {
    let apps = services
        .client::<idevice::services::installation_proxy::InstallationProxyClient>()
        .await?
        .get_apps(Some("User"), None)
        .await?;
    Ok(installed_runner(&apps))
}

/// Writes the runner's XCTest log lines, as xcodebuild's output does on a Mac. Typed text never reaches them
/// (section 7.3, `type`).
struct RunnerLog(std::fs::File);

impl idevice::services::dvt::xctest::listener::XCUITestListener for RunnerLog {
    async fn log_message(
        &mut self,
        message: &str,
    ) -> std::result::Result<(), idevice::IdeviceError> {
        use std::io::Write;
        let _ = writeln!(self.0, "{message}");
        Ok(())
    }

    async fn log_debug_message(
        &mut self,
        message: &str,
    ) -> std::result::Result<(), idevice::IdeviceError> {
        self.log_message(message).await
    }
}

impl Runner {
    /// Starts the runner the person installed (signed with their own Apple ID by a tool such as Sideloadly) through
    /// testmanagerd with idevice's XCTest client, so no Xcode is needed; or reuses one that answers `hello` with
    /// this udid and build. The developer disk image must be mounted. Over Wi-Fi, testmanagerd is reached through the
    /// remote pairing's tunnel in `services` and the runner at its port on the device's address.
    pub async fn start_installed(
        device: &crate::transport::Attached,
        services: &mut crate::transport::Services,
        home: &Path,
    ) -> Result<Runner> {
        use idevice::services::dvt::xctest::{TestConfig, XCUITestService};
        use idevice::services::installation_proxy::InstallationProxyClient;
        let udid = device.udid.as_str();
        let id = format!("ios:{udid}");
        let hash = build_hash();
        let gone = |e: idevice::IdeviceError| crate::transport::classify(&id, &e);
        let port = DevicePort::of(services);
        if let Some(client) = port.client(&id).await
            && let Some(hello) = ours(&client, Token::kept(home, udid).as_ref(), udid, &hash).await
        {
            return Ok(Runner {
                client,
                hello,
                port: DEVICE_PORT,
                child: None,
                session: None,
                _claim: None,
            });
        }
        let bundle = find_installed(services)
            .await
            .map_err(gone)?
            .ok_or(Error::NeedsUser {
                action: UserAction::InstallRunner,
            })?;
        let mut proxy = services
            .client::<InstallationProxyClient>()
            .await
            .map_err(gone)?;
        let mut config = TestConfig::from_installation_proxy(&mut proxy, &bundle, None)
            .await
            .map_err(gone)?;
        let token = Token::generate()?;
        token.keep(home, udid)?;
        let mut env = plist::Dictionary::new();
        env.insert("PHONEDRIVER_PORT".into(), DEVICE_PORT.to_string().into());
        env.insert("PHONEDRIVER_BUILD".into(), hash.clone().into());
        env.insert("PHONEDRIVER_UDID".into(), udid.into());
        env.insert("PHONEDRIVER_TOKEN".into(), token.env().into());
        config.runner_env = Some(env);
        let dir = home.join("runner");
        let log = dir.join(format!("{udid}.log"));
        let io = |e: std::io::Error| Error::Transport {
            detail: format!("cannot write {}: {e}", log.display()),
        };
        std::fs::create_dir_all(&dir).map_err(io)?;
        let mut listener = RunnerLog(std::fs::File::create(&log).map_err(io)?);
        let mut session = XctestSession(match services {
            crate::transport::Services::Lockdown(provider) => {
                let service = XCUITestService::new(provider.clone());
                tokio::spawn(async move { service.run(config, &mut listener, None).await })
            }
            crate::transport::Services::Tunnel(tunnel) => {
                let os = crate::transport::identity(device).await.map_err(gone)?.os;
                let major = crate::discovery::major(&os)? as u8;
                let tunnel = tunnel.clone();
                tokio::spawn(async move {
                    XCUITestService::run_over_rsd(
                        tunnel.adapter,
                        &tunnel.rsd,
                        major,
                        config,
                        &mut listener,
                        None,
                    )
                    .await
                })
            }
        });
        let deadline = Instant::now() + READY_WAIT;
        loop {
            if let Some(client) = port.client(&id).await
                && let Some(greeting) = answers(&client, &token, udid).await
            {
                let hello = match greeting {
                    Greeting::Ours(hello) => hello,
                    Greeting::OtherVersion(version) => {
                        return Err(Error::Transport {
                            detail: format!(
                                "the runner installed on {udid} speaks version {version}, and this phonedriver speaks {VERSION}; install the PhonedriverRunner.ipa built from the same commit"
                            ),
                        });
                    }
                    Greeting::NotProven => {
                        return Err(Error::Transport {
                            detail: format!(
                                "what answers on port {DEVICE_PORT} of {udid} did not prove the token the runner was started with; see {}",
                                keep_failed(&log).display()
                            ),
                        });
                    }
                };
                return Ok(Runner {
                    client,
                    hello,
                    port: DEVICE_PORT,
                    child: None,
                    session: Some(session),
                    _claim: None,
                });
            }
            if session.0.is_finished() {
                let ended = (&mut session.0).await;
                return Err(match ended {
                    Ok(Err(e)) => match gone(e) {
                        Error::Transport { detail } => Error::Transport {
                            detail: format!(
                                "the runner did not start: {detail}; see {}",
                                keep_failed(&log).display()
                            ),
                        },
                        other => other,
                    },
                    _ => Error::Transport {
                        detail: format!(
                            "the runner's XCTest session ended before it answered; see {}",
                            keep_failed(&log).display()
                        ),
                    },
                });
            }
            if Instant::now() >= deadline {
                return Err(Error::Timeout {
                    waited_ms: READY_WAIT.as_millis() as u32,
                    condition: format!(
                        "the runner to answer on {udid}; see {}",
                        keep_failed(&log).display()
                    ),
                });
            }
            tokio::time::sleep(POLL).await;
        }
    }
}

/// A runner a client can lose, for the tests of what the host does when its runner stops (decision D277).
#[cfg(test)]
pub(crate) mod fake {
    use super::*;

    /// Observed on the Mac mini under load (2 of 8 runs): with every fake on the lowest free port, a test's second
    /// runner took a port below its first once another test had freed one, and the client, which tries the ports in
    /// order, reached the second runner first. Each fake in this process binds above the last.
    static ABOVE: std::sync::atomic::AtomicU16 = std::sync::atomic::AtomicU16::new(PORT_BASE);

    /// A runner on a free runner port, as one `Runner::start` finds and reuses: it proves `token` and
    /// reports `udid` and this build. After the hello it answers `serves` requests with `{"from": name}`; the next
    /// request is recorded, left unanswered, and its connection and the listener are closed, as a runner that stopped.
    /// `serves` None answers every request. Connections that do not prove `token` are refused and do not count.
    /// Returns the requests it received after the hello, in order.
    pub(crate) async fn runner(
        token: &Token,
        udid: &str,
        name: &'static str,
        serves: Option<usize>,
    ) -> tokio::sync::mpsc::UnboundedReceiver<Value> {
        let listener = next_port().await;
        let (got, received) = tokio::sync::mpsc::unbounded_channel();
        let (token, udid) = (token.clone(), udid.to_string());
        serve(listener, got, token, udid, name, serves);
        received
    }

    /// A listener on the next free runner port that takes connections and never answers.
    pub(crate) async fn silent() -> u16 {
        let listener = next_port().await;
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((stream, _)) = listener.accept().await {
                held.push(stream);
            }
        });
        port
    }

    async fn next_port() -> tokio::net::TcpListener {
        loop {
            let from = ABOVE.load(Ordering::Relaxed);
            let port = (from..PORT_BASE + PORT_COUNT)
                .find(|p| std::net::TcpListener::bind(("127.0.0.1", *p)).is_ok())
                .expect("a free runner port");
            if let Ok(l) = tokio::net::TcpListener::bind(("127.0.0.1", port)).await {
                ABOVE.fetch_max(port + 1, Ordering::Relaxed);
                return l;
            }
        }
    }

    fn serve(
        listener: tokio::net::TcpListener,
        got: tokio::sync::mpsc::UnboundedSender<Value>,
        token: Token,
        udid: String,
        name: &'static str,
        serves: Option<usize>,
    ) {
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let Ok(hello) = read_frame(&mut stream).await else {
                    continue;
                };
                let nonce = hello["nonce"].as_str().unwrap_or_default().to_string();
                if !hello["proof"]
                    .as_str()
                    .is_some_and(|p| token.proves(HOST, &nonce, p))
                {
                    let _ = write_frame(
                        &mut stream,
                        &json!({"id": hello["id"], "ok": false, "error": {"code": "unauthorized", "message": "not this token"}}),
                    )
                    .await;
                    continue;
                }
                let _ = write_frame(
                    &mut stream,
                    &json!({
                        "id": hello["id"], "ok": true, "version": VERSION, "ios": "26.5", "model": "iPhone17,5",
                        "screen": {"w": 402, "h": 874, "scale": 3}, "udid": udid, "build": build_hash(),
                        "proof": token.proof(RUNNER, &nonce),
                    }),
                )
                .await;
                let mut served = 0;
                while let Ok(req) = read_frame(&mut stream).await {
                    let _ = got.send(req.clone());
                    if serves.is_some_and(|n| served == n) {
                        return;
                    }
                    served += 1;
                    if (name == "busy" || name == "paints-unlanded") && req["op"] == "landed" {
                        continue;
                    }
                    let slow = match req["op"].as_str() {
                        Some("screenshot") if name == "paints" => 200,
                        Some("screenshot") if name == "paints-unlanded" => 20,
                        Some("gesture") if name == "paints" => 300,
                        _ => 0,
                    };
                    tokio::time::sleep(std::time::Duration::from_millis(slow)).await;
                    let reply = if name.starts_with("paints") && req["op"] == "screenshot" {
                        json!({"id": req["id"], "ok": true, "w": 2, "h": 2, "data_b64": "AAAAAA==", "locked": false})
                    } else if name == "loses-a-tap" && req["op"] == "landed" {
                        json!({"id": req["id"], "ok": false, "error": {"code": "failed", "message": "event synthesis failed"}})
                    } else {
                        json!({"id": req["id"], "ok": true, "from": name})
                    };
                    let _ = write_frame(&mut stream, &reply).await;
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_log_that_says_the_test_service_socket_is_missing_is_told_from_any_other_failure() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("r.log");
        std::fs::write(&log, "Testing failed:\n\tPhonedriverRunner-Runner encountered an error (Failed to establish communication with the test runner. (Underlying Error: Simulator indicated unix domain socket for testmanagerd at path /private/var/tmp/com.apple.launchd.6Fkv69WvJV/com.apple.testmanagerd.unix-domain.socket, but no file was found at that path.))").unwrap();
        assert!(test_service_is_gone(&log));
        std::fs::write(&log, "Testing failed: the device is locked").unwrap();
        assert!(!test_service_is_gone(&log));
    }

    #[test]
    fn a_runner_log_that_says_its_port_was_in_use_is_told_from_any_other_exit() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("r.log");
        std::fs::write(&log, "[listener] Error Address already in use starting inbox socket: 0, local: 127.0.0.1:27753").unwrap();
        assert!(port_was_taken(&log));
        std::fs::write(&log, "Testing failed: the device is locked").unwrap();
        assert!(!port_was_taken(&log));
        assert!(!port_was_taken(&dir.path().join("missing.log")));
    }

    #[test]
    fn a_port_another_process_has_locked_is_not_taken_until_it_lets_go() {
        let port = 40_111;
        let held = lock_port(port).unwrap();
        assert!(PortClaim::take_exclusive(port).is_none());
        assert!(!PortClaim::is_claimed(port));
        drop(held);
        let claim = PortClaim::take_exclusive(port).unwrap();
        assert!(PortClaim::is_claimed(port));
        drop(claim);
        assert!(!PortClaim::is_claimed(port));
        assert!(lock_port(port).is_some());
    }

    /// A runner answers `hello` while an input runs (D671), so a daemon's last input is over only once the runner
    /// answers `landed`, which waits behind its inputs (D690).
    #[tokio::test]
    async fn a_runner_left_behind_is_done_only_once_it_answers_behind_its_inputs() {
        for (udid, name, done) in [("LEFT-DONE", "answers", true), ("LEFT-BUSY", "busy", false)] {
            let token = Token::generate().unwrap();
            let mut received = fake::runner(&token, udid, name, None).await;
            let said = finished(udid, &token, Duration::from_millis(500)).await;
            assert_eq!(said, done, "{name}");
            let asked = received.try_recv().map(|r| r["op"].clone());
            assert_eq!(asked.ok(), Some("landed".into()), "{name}");
        }
    }

    /// Each port is asked at once: one that takes the connection and never answers held a scan in order for the
    /// hello's 2 s before the next port was tried.
    #[tokio::test]
    async fn a_runner_left_behind_is_found_past_a_port_that_never_answers() {
        let token = Token::generate().unwrap();
        fake::silent().await;
        let mut received = fake::runner(&token, "LEFT-PAST", "answers", None).await;
        let began = std::time::Instant::now();
        assert!(finished("LEFT-PAST", &token, Duration::from_millis(500)).await);
        assert!(began.elapsed() < HELLO_WAIT, "{:?}", began.elapsed());
        assert_eq!(
            received.try_recv().map(|r| r["op"].clone()).ok(),
            Some("landed".into())
        );
    }

    /// The runner reads ahead and answers each request by its id (decision D671), so a read sent while another is
    /// out is written at once and its answer is not held behind the other's.
    #[tokio::test]
    async fn requests_on_one_connection_are_out_together_and_answered_in_any_order() {
        let (host, far) = tokio::io::duplex(1024);
        let client = Client::over(host, "ios:U");
        let (mut from_host, mut to_host) = tokio::io::split(far);
        let (arrived, mut heard) = tokio::sync::mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Ok(req) = read_frame(&mut from_host).await {
                let _ = arrived.send(req);
            }
        });
        let _switch = crate::rax::LOG_SWITCH.lock().await;
        crate::rax::log_exchanges(true);
        let shot = client.request(Op::Screenshot, json!({"op": "screenshot"}));
        let tree = client.request(Op::Tree, json!({"op": "snapshot"}));
        let answers = async {
            let (first, second) = (heard.recv().await.unwrap(), heard.recv().await.unwrap());
            assert_eq!(
                (first["op"].as_str(), second["op"].as_str()),
                (Some("screenshot"), Some("snapshot"))
            );
            for (req, n) in [(&second, 2), (&first, 1)] {
                write_frame(&mut to_host, &json!({"id": req["id"], "ok": true, "n": n}))
                    .await
                    .unwrap();
            }
        };
        let (shot, tree, ()) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(shot, tree, answers)
        })
        .await
        .expect("both were out at once");
        crate::rax::log_exchanges(false);
        assert_eq!(shot.unwrap()["n"], 1);
        assert_eq!(tree.unwrap()["n"], 2);
        let written = crate::rax::written();
        assert!(
            written
                .iter()
                .any(|l| l.contains(" runner snapshot ") && l.ends_with(", 2 out")),
            "{written:?}"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_runner_that_never_answers_fails_the_request_and_leaves_nothing_waiting() {
        let (host, far) = tokio::io::duplex(1024);
        let client = Client::over(host, "ios:U");
        let (mut from_host, _to_host) = tokio::io::split(far);
        let began = Instant::now();
        let out = client.request(Op::Gesture, json!({"op": "landed"}));
        let read = async { read_frame(&mut from_host).await.unwrap() };
        let (out, _) = timeout(REPLY_WAIT * 2, async { tokio::join!(out, read) })
            .await
            .expect("the request ends by itself");
        assert!(
            matches!(&out, Err(Error::Transport { detail }) if detail.contains("did not answer landed in 60 s")),
            "{out:?}"
        );
        assert_eq!(began.elapsed(), REPLY_WAIT);
        assert!(client.waiting_for().is_empty());
    }

    #[test]
    fn a_request_is_given_the_time_its_points_and_its_text_take() {
        for op in ["activate", "terminate", "open_url", "snapshot"] {
            assert_eq!(reply_wait(&json!({"op": op})), APP_REPLY_WAIT, "{op}");
        }
        assert_eq!(reply_wait(&json!({"op": "landed"})), REPLY_WAIT);
        let long_press = json!({"op": "gesture", "pointers": [
            {"path": [{"x": 1, "y": 1, "t_ms": 0}, {"x": 1, "y": 1, "t_ms": 30_000}]},
            {"path": [{"x": 2, "y": 2, "t_ms": 0}, {"x": 2, "y": 2, "t_ms": 500}]},
        ]});
        assert_eq!(
            reply_wait(&long_press),
            REPLY_WAIT + Duration::from_secs(30)
        );
        let typed = json!({"op": "type", "text": "x".repeat(600)});
        assert_eq!(reply_wait(&typed), REPLY_WAIT + Duration::from_secs(10));
        let pasted = json!({"op": "type", "text": "x".repeat(600), "speed": 600});
        assert_eq!(reply_wait(&pasted), REPLY_WAIT + Duration::from_secs(1));
    }

    #[tokio::test]
    async fn a_request_given_up_leaves_the_connection_to_the_next_and_a_closed_one_fails_all() {
        let (host, far) = tokio::io::duplex(1024);
        let client = Client::over(host, "ios:U");
        let (mut from_host, mut to_host) = tokio::io::split(far);
        let late = timeout(
            Duration::from_millis(50),
            client.request(Op::Tree, json!({"op": "snapshot"})),
        )
        .await;
        assert!(late.is_err());
        let given_up = read_frame(&mut from_host).await.unwrap();
        assert!(
            client.waiting_for().is_empty(),
            "nothing waits for the answer given up"
        );
        let next = client.request(Op::Tree, json!({"op": "snapshot"}));
        let answer = async {
            let asked = read_frame(&mut from_host).await.unwrap();
            for req in [&given_up, &asked] {
                write_frame(
                    &mut to_host,
                    &json!({"id": req["id"], "ok": true, "op": req["op"], "id_was": req["id"]}),
                )
                .await
                .unwrap();
            }
            asked
        };
        let (next, asked) = tokio::join!(next, answer);
        assert_eq!(next.unwrap()["id_was"], asked["id"]);

        let out = client.request(Op::Tree, json!({"op": "snapshot"}));
        let close = async {
            read_frame(&mut from_host).await.unwrap();
            drop((from_host, to_host));
        };
        let (out, ()) = tokio::join!(out, close);
        assert!(matches!(out, Err(Error::DeviceGone { .. })), "{out:?}");
        let after = client.request(Op::Tree, json!({"op": "snapshot"})).await;
        assert!(matches!(after, Err(Error::DeviceGone { .. })), "{after:?}");
        assert!(client.waiting_for().is_empty());
    }

    #[tokio::test]
    async fn a_dropped_client_closes_the_connection_of_a_peer_that_stopped_reading() {
        let (host, mut far) = tokio::io::duplex(64);
        let client = Client::over(host, "ios:U");
        let text = "x".repeat(4096);
        let stalled = timeout(
            Duration::from_millis(50),
            client.request(Op::Gesture, json!({"op": "type", "text": text})),
        )
        .await;
        assert!(stalled.is_err());
        drop(client);
        let mut got = Vec::new();
        timeout(Duration::from_secs(5), far.read_to_end(&mut got))
            .await
            .expect("the connection is closed")
            .unwrap();
        assert!(
            got.len() <= 64,
            "{} bytes were still being written",
            got.len()
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_peer_that_takes_no_more_bytes_ends_the_connection_and_holds_no_queue_without_end() {
        let (host, _far) = tokio::io::duplex(64);
        let client = Client::over(host, "ios:U");
        let began = Instant::now();
        let requests = (0..500)
            .map(|_| client.request(Op::Gesture, json!({"op": "type", "text": "x".repeat(4096)})));
        let all = timeout(
            Duration::from_secs(600),
            futures::future::join_all(requests),
        )
        .await
        .expect("every request ends");
        assert!(
            all.iter()
                .all(|r| matches!(r, Err(Error::DeviceGone { .. }))),
        );
        assert_eq!(began.elapsed(), WRITE_WAIT);
        assert!(client.waiting_for().is_empty());
    }

    #[tokio::test]
    async fn a_frame_is_its_length_then_its_json() {
        let (mut a, mut b) = tokio::io::duplex(1024);
        write_frame(&mut a, &json!({"op": "hello", "id": 1}))
            .await
            .unwrap();
        let mut len = [0u8; 4];
        b.read_exact(&mut len).await.unwrap();
        let mut body = vec![0u8; u32::from_be_bytes(len) as usize];
        b.read_exact(&mut body).await.unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&body).unwrap(),
            json!({"op": "hello", "id": 1})
        );
    }

    #[test]
    fn only_a_runner_the_stopped_daemon_did_not_start_was_left_behind() {
        let home = Path::new("/Users/me/.phonedriver");
        let run = "/usr/bin/xcodebuild test-without-building -xctestrun /Users/me/.phonedriver/runner/ab12/dd/x.xctestrun";
        let listing = format!("  101   900 {run}\n  102     1 {run}\n  103   900 /usr/bin/vim\n");
        let before = parents_of(&listing, home);
        assert_eq!(before, [(101, 900), (102, 1)]);
        assert_eq!(left_behind(&[101], &before, Some(900)), 0, "its own runner");
        assert_eq!(left_behind(&[101, 102], &before, Some(900)), 1);
        assert_eq!(
            left_behind(&[102], &before, None),
            1,
            "no daemon was running"
        );
    }

    #[test]
    fn only_the_runners_of_this_home_are_orphans_to_end() {
        let home = Path::new("/Users/me/.phonedriver");
        let listing = "  101 /Applications/Xcode.app/usr/bin/xcodebuild test-without-building -xctestrun /Users/me/.phonedriver/runner/ab12/dd/x.xctestrun -destination id=U1\n\
  102 /Applications/Xcode.app/usr/bin/xcodebuild test-without-building -xctestrun /Users/me/other/runner/ab12/dd/x.xctestrun -destination id=U1\n\
  103 /Applications/Xcode.app/usr/bin/xcodebuild build -project /Users/me/.phonedriver/runner/ab12/p.xcodeproj\n\
  104 /usr/bin/vim /Users/me/.phonedriver/runner/notes\n";
        assert_eq!(runners_of(listing, home), [101]);
        assert!(runner_listed(listing, home, "U1"));
        assert!(!runner_listed(listing, home, "U2"));
    }

    use super::*;

    const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    const NONCE: &str = "00112233445566778899aabbccddeeff";

    fn token(hex: &str) -> Token {
        Token::from_hex(hex).unwrap()
    }

    #[test]
    fn a_failed_start_keeps_its_log_from_the_next_start() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("6478AFFB.log");
        std::fs::write(&log, "xcodebuild: error: the first start").unwrap();
        let kept = keep_failed(&log);
        assert_eq!(kept, dir.path().join("6478AFFB.failed.log"));
        std::fs::File::create(&log).unwrap();
        assert_eq!(
            std::fs::read_to_string(&kept).unwrap(),
            "xcodebuild: error: the first start"
        );
    }

    /// A runner as `Server.m` serves one: the first frame must be a `hello` that proves `token`, and the reply proves
    /// it back. `proves` false answers every hello with the right udid and build and no proof, as a listener that
    /// knows only the public values would. Returns the port and the first frame of each connection.
    async fn fake_runner(
        token: &str,
        proves: bool,
    ) -> (u16, tokio::sync::mpsc::UnboundedReceiver<String>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let token = token.to_string();
        let (first, frames) = tokio::sync::mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let token = Token::from_hex(&token).unwrap();
                let first = first.clone();
                tokio::spawn(async move {
                    let mut authorized = false;
                    while let Ok(req) = read_frame(&mut stream).await {
                        if !authorized {
                            let _ = first.send(req.to_string());
                        }
                        let nonce = req["nonce"].as_str().unwrap_or_default().to_string();
                        let valid = req["op"] == "hello"
                            && req["proof"]
                                .as_str()
                                .is_some_and(|p| token.proves(HOST, &nonce, p));
                        if !authorized && proves && !valid {
                            let _ = write_frame(
                                &mut stream,
                                &json!({"id": req["id"], "ok": false, "error": {"code": "unauthorized", "message": "this connection did not prove the runner's token"}}),
                            )
                            .await;
                            return;
                        }
                        authorized = true;
                        let mut reply = json!({
                            "id": req["id"], "ok": true, "version": VERSION, "ios": "26.5", "model": "iPhone17,5",
                            "screen": {"w": 402, "h": 874, "scale": 3}, "udid": "A", "build": build_hash(),
                        });
                        if proves {
                            reply["proof"] = token.proof(RUNNER, &nonce).into();
                        }
                        let _ = write_frame(&mut stream, &reply).await;
                    }
                });
            }
        });
        (port, frames)
    }

    async fn greet(port: u16, token: &Token) -> Result<Greeting> {
        Client::connect(port, "sim:A")
            .await
            .unwrap()
            .greet(token)
            .await
    }

    #[test]
    fn the_proofs_are_hmac_sha256_of_the_side_and_the_nonce_under_the_token() {
        let t = token(TOKEN);
        assert_eq!(
            t.proof(HOST, NONCE),
            "697be53d43916d03fc8a70e5b6fd692fdee4d872d846bb4c3271d03fbe95120b"
        );
        assert_eq!(
            t.proof(RUNNER, NONCE),
            "7367f1e29a5a277032c0c58465a5988d0c8db3526755fb2409d41e1f3616b8ba"
        );
        assert!(t.proves(
            RUNNER,
            NONCE,
            "7367f1e29a5a277032c0c58465a5988d0c8db3526755fb2409d41e1f3616b8ba"
        ));
        assert!(!t.proves(
            RUNNER,
            NONCE,
            "697be53d43916d03fc8a70e5b6fd692fdee4d872d846bb4c3271d03fbe95120b"
        ));
        assert!(!t.proves(RUNNER, NONCE, "not hex"));
        assert!(!t.proves(RUNNER, NONCE, ""));
    }

    #[test]
    fn each_token_is_32_fresh_bytes_and_its_debug_form_hides_it() {
        let (a, b) = (Token::generate().unwrap(), Token::generate().unwrap());
        assert_ne!(a, b);
        assert_eq!(a.env().len(), 64);
        assert!(a.env().chars().all(|c| c.is_ascii_hexdigit()));
        assert!(!format!("{a:?}").contains(a.env()));
        assert!(Token::from_hex("abc").is_none());
    }

    #[tokio::test]
    async fn a_runner_that_proves_the_token_is_ours_and_the_token_never_crosses_the_wire() {
        let (port, mut first) = fake_runner(TOKEN, true).await;
        let Greeting::Ours(hello) = greet(port, &token(TOKEN)).await.unwrap() else {
            panic!("the runner started with this token was not recognised")
        };
        assert_eq!(hello.udid.as_deref(), Some("A"));
        let frame = first.recv().await.unwrap();
        assert!(!frame.contains(TOKEN), "{frame}");
        assert!(frame.contains("\"proof\""), "{frame}");
    }

    #[tokio::test]
    async fn a_runner_started_with_another_token_refuses_the_connection_and_is_not_ours() {
        let (port, _first) = fake_runner(TOKEN, true).await;
        let other = Token::generate().unwrap();
        assert!(greet(port, &other).await.is_err());
    }

    #[tokio::test]
    async fn a_listener_that_answers_with_the_right_udid_and_build_but_no_proof_is_not_ours() {
        let (port, _first) = fake_runner(TOKEN, false).await;
        assert!(matches!(
            greet(port, &token(TOKEN)).await,
            Ok(Greeting::NotProven)
        ));
    }

    #[tokio::test]
    async fn a_runner_is_reused_only_with_the_token_this_home_kept_for_it() {
        let (port, _first) = fake_runner(TOKEN, true).await;
        let client = || async { Client::connect(port, "sim:A").await.unwrap() };
        let hash = build_hash();
        assert!(ours(&client().await, None, "A", &hash).await.is_none());
        assert!(
            ours(
                &client().await,
                Some(&Token::generate().unwrap()),
                "A",
                &hash
            )
            .await
            .is_none()
        );
        assert!(
            ours(&client().await, Some(&token(TOKEN)), "B", &hash)
                .await
                .is_none()
        );
        assert!(
            ours(
                &client().await,
                Some(&token(TOKEN)),
                "A",
                "0000000000000000"
            )
            .await
            .is_none()
        );
        assert!(
            ours(&client().await, Some(&token(TOKEN)), "A", &hash)
                .await
                .is_some()
        );
    }

    #[test]
    fn a_kept_token_is_read_back_and_written_for_its_owner_only() {
        let home = tempfile::tempdir().unwrap();
        assert!(Token::kept(home.path(), "A").is_none());
        let t = Token::generate().unwrap();
        t.keep(home.path(), "A").unwrap();
        assert_eq!(Token::kept(home.path(), "A"), Some(t.clone()));
        assert!(Token::kept(home.path(), "B").is_none());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let file = home.path().join("runner").join("A.token");
            assert_eq!(
                std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        let again = Token::generate().unwrap();
        again.keep(home.path(), "A").unwrap();
        assert_eq!(Token::kept(home.path(), "A"), Some(again));
        assert!(t.keep(home.path(), "../A").is_err());
    }

    #[tokio::test]
    async fn through_the_remote_pairing_tunnel_the_runner_port_is_opened_inside_the_tunnel() {
        let (ours, mut device) = tokio::io::duplex(1 << 16);
        let server: std::net::Ipv6Addr = "fd00::1".parse().unwrap();
        let adapter = idevice::tcp::adapter::Adapter::new(
            Box::new(ours),
            "fd00::2".parse().unwrap(),
            server.into(),
        )
        .to_async_handle();
        let port = DevicePort::Tunnel(adapter);
        let opening = tokio::spawn(async move { port.open().await.is_some() });
        let mut syn = [0u8; 44];
        timeout(Duration::from_secs(5), device.read_exact(&mut syn))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(syn[0] >> 4, 6, "not an IPv6 packet");
        assert_eq!(syn[6], 6, "not TCP");
        assert_eq!(syn[24..40], server.octets());
        assert_eq!(u16::from_be_bytes([syn[42], syn[43]]), DEVICE_PORT);
        opening.abort();
    }

    #[test]
    fn the_installed_runner_is_found_by_its_executable_whatever_its_bundle_id() {
        let app = |executable: &str| {
            let mut info = plist::Dictionary::new();
            info.insert("CFBundleExecutable".into(), executable.into());
            plist::Value::Dictionary(info)
        };
        let mut apps = std::collections::HashMap::new();
        apps.insert("com.example.notes".to_string(), app("Notes"));
        assert_eq!(installed_runner(&apps), None);
        apps.insert(
            "dev.phonedriver.runner.xctrunner.ABCDE12345".to_string(),
            app("PhonedriverRunner-Runner"),
        );
        assert_eq!(
            installed_runner(&apps),
            Some("dev.phonedriver.runner.xctrunner.ABCDE12345".to_string())
        );
    }

    #[test]
    fn the_project_builds_every_source_file_the_binary_carries() {
        let (_, project) = SOURCES
            .iter()
            .find(|(path, _)| path.ends_with("project.pbxproj"))
            .unwrap();
        for (path, _) in SOURCES.iter().filter(|(p, _)| p.starts_with("Runner/")) {
            let name = path.trim_start_matches("Runner/");
            let listed = if name.ends_with(".m") {
                format!("/* {name} in Sources */")
            } else {
                format!("path = {name};")
            };
            assert!(project.contains(&listed), "{path} is not in the project");
        }
    }

    #[test]
    fn an_unregistered_or_locked_device_in_the_log_is_a_user_action_and_a_clean_log_is_not() {
        let unregistered = "Failed to install embedded profile for dev.phonedriver.runner.xctrunner : 0xe8008012 (This provisioning profile cannot be installed on this device.)";
        assert_eq!(blocked(unregistered), Some(UserAction::RegisterDevice));
        let locked = "NSLocalizedRecoverySuggestion=Xcode cannot launch PhonedriverRunner on the iPhone because the device is locked.";
        assert_eq!(blocked(locked), Some(UserAction::UnlockDevice));
        assert_eq!(
            blocked("Test Case '-[PhonedriverRunnerTests testServe]' started."),
            None
        );
    }

    #[test]
    fn a_device_runner_that_started_its_tests_and_never_answered_waits_on_the_ui_automation_passcode()
     {
        let kept = Path::new("/home/runner/A.failed.log");
        let started = "2026-11-29 12:58:18.663972+0000 PhonedriverRunner-Runner[857:28774] [Default] Running tests...";
        assert!(matches!(
            silent_runner(started, "A", kept),
            Error::NeedsUser {
                action: UserAction::EnableUiAutomation
            }
        ));
        let launching =
            "--- xcodebuild: WARNING: Using the first of multiple matching destinations:";
        match silent_runner(launching, "A", kept) {
            Error::Timeout {
                waited_ms,
                condition,
            } => {
                assert_eq!(waited_ms, 180_000);
                assert!(
                    condition.ends_with("see /home/runner/A.failed.log"),
                    "{condition}"
                );
            }
            other => panic!("{other:?}"),
        }
    }

    const PROFILE: &str = "Debug-iphoneos/PhonedriverRunner-Runner.app/embedded.mobileprovision";

    const ID: &str = "dev.phonedriver.runner.ABCDE12345";

    fn products_with_profile(expires: Option<&str>) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("Runner_iphoneos27.0-arm64.xctestrun"), "").unwrap();
        std::fs::write(dir.path().join(SIGNED_AS), ID).unwrap();
        if let Some(expires) = expires {
            let profile = dir.path().join(PROFILE);
            std::fs::create_dir_all(profile.parent().unwrap()).unwrap();
            let mut bytes = vec![0x30, 0x82, 0xff, 0xfe, 0x06, 0x09];
            bytes.extend_from_slice(
                format!("<plist><dict>\n\t<key>ExpirationDate</key>\n\t<date>{expires}</date>\n</dict></plist>")
                    .as_bytes(),
            );
            bytes.extend_from_slice(&[0xa0, 0x82, 0x00, 0xff]);
            std::fs::write(profile, bytes).unwrap();
        }
        dir
    }

    #[test]
    fn a_date_in_a_profile_is_read_as_seconds_since_1970() {
        assert_eq!(unix_seconds("2027-11-12T20:35:22Z"), Some(1_826_051_722));
        assert_eq!(unix_seconds("2024-02-29T23:59:59Z"), Some(1_709_251_199));
        assert_eq!(unix_seconds("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(unix_seconds("next week"), None);
    }

    #[test]
    fn a_signed_build_is_used_again_until_its_profile_runs_out() {
        let at = |secs: u64| std::time::UNIX_EPOCH + Duration::from_secs(secs);
        let week = products_with_profile(Some("2026-11-16T00:00:00Z"));
        assert_eq!(
            profile_expiry(&week.path().join(PROFILE)).as_deref(),
            Some("2026-11-16T00:00:00Z")
        );
        assert!(reusable(week.path(), Some(ID), at(1_794_787_199)).is_some());
        assert!(reusable(week.path(), Some(ID), at(1_794_787_200)).is_none());
        assert!(
            reusable(week.path(), None, at(1_794_787_200)).is_some(),
            "a Simulator build is not signed"
        );
        let unreadable = products_with_profile(None);
        assert!(reusable(unreadable.path(), Some(ID), at(1_794_787_200)).is_some());
        assert!(reusable(&unreadable.path().join("missing"), Some(ID), at(0)).is_none());
    }

    #[test]
    fn a_signed_build_is_used_again_only_under_the_id_it_was_signed_as() {
        let now = std::time::UNIX_EPOCH + Duration::from_secs(1_794_000_000);
        let built = products_with_profile(Some("2027-11-12T20:35:22Z"));
        assert!(reusable(built.path(), Some(ID), now).is_some());
        assert!(
            reusable(built.path(), Some("com.example.phonedriver"), now).is_none(),
            "another id was asked for since"
        );
        std::fs::remove_file(built.path().join(SIGNED_AS)).unwrap();
        assert!(
            reusable(built.path(), Some(ID), now).is_none(),
            "a build from before 0.1.9 has the id every team shared"
        );
        assert!(reusable(built.path(), None, now).is_some());
    }

    #[test]
    fn a_device_build_is_signed_by_the_team_under_the_id_whether_or_not_it_registers_a_device() {
        let device = signing("ABCDE12345", ID, None);
        assert!(device.contains(&"DEVELOPMENT_TEAM=ABCDE12345".to_string()));
        assert!(device.contains(&format!("PRODUCT_BUNDLE_IDENTIFIER={ID}")));
        assert!(device.contains(&"generic/platform=iOS".to_string()));
        assert!(!device.contains(&"-allowProvisioningDeviceRegistration".to_string()));
        let registering = signing("ABCDE12345", ID, Some("00008110-000A"));
        assert!(registering.contains(&"id=00008110-000A".to_string()));
        assert!(registering.contains(&"-allowProvisioningDeviceRegistration".to_string()));
        assert!(registering.contains(&format!("PRODUCT_BUNDLE_IDENTIFIER={ID}")));
    }

    const HELD: &str = "/src/PhonedriverRunner.xcodeproj: error: Failed Registering Bundle Identifier: The app identifier \"com.example.app.xctrunner\" cannot be registered to your development team because it is not available. Change your bundle identifier to a unique string to try again. (in target 'PhonedriverRunner' from project 'PhonedriverRunner')\n/src/PhonedriverRunner.xcodeproj: error: No profiles for 'com.example.app.xctrunner' were found: Xcode couldn't find any iOS App Development provisioning profiles matching 'com.example.app.xctrunner'. (in target 'PhonedriverRunner' from project 'PhonedriverRunner')\n** TEST BUILD FAILED **\n";
    const NO_DEVICES: &str = "/src/PhonedriverRunner.xcodeproj: error: Your team has no devices from which to generate a provisioning profile. Connect a device to use or manually add device IDs in Certificates, Identifiers & Profiles. https://developer.apple.com/account/ (in target 'PhonedriverRunner' from project 'PhonedriverRunner')\n** TEST BUILD FAILED **\n";

    fn failed() -> Error {
        Error::Transport {
            detail: "xcodebuild build-for-testing failed (exit status: 65); the runner did not build, see /home/runner/x/build.log".into(),
        }
    }

    #[test]
    fn a_failed_build_says_what_xcode_said_and_names_the_variable_when_another_team_holds_the_id() {
        let Error::Transport { detail } = not_built(failed(), HELD, false) else {
            panic!("a held id is not something `ios register` fixes");
        };
        assert!(
            detail.contains(
                "cannot be registered to your development team because it is not available"
            ),
            "{detail}"
        );
        assert!(
            detail.contains("No profiles for 'com.example.app.xctrunner' were found"),
            "{detail}"
        );
        assert!(detail.contains("PHONEDRIVER_BUNDLE_ID"), "{detail}");
        assert!(detail.contains("see /home/runner/x/build.log"), "{detail}");
        assert!(!detail.contains("TEST BUILD FAILED"), "{detail}");
        let Error::Transport { detail } = not_built(failed(), "ld: symbol(s) not found\n", false)
        else {
            panic!();
        };
        assert!(!detail.contains("PHONEDRIVER_BUNDLE_ID"), "{detail}");
    }

    #[test]
    fn each_thing_xcode_said_is_told_once_and_only_the_first_three() {
        let log =
            "a.m:1:1: error: one\nb.m:2:2: error: one\nerror: two\nerror: three\nerror: four\n";
        let Error::Transport { detail } = not_built(failed(), log, false) else {
            panic!();
        };
        assert_eq!(detail.matches("one").count(), 1, "{detail}");
        assert!(
            detail.contains("two") && detail.contains("three"),
            "{detail}"
        );
        assert!(!detail.contains("four"), "{detail}");
    }

    #[test]
    fn a_team_with_no_devices_is_asked_to_register_this_one_unless_that_is_what_failed() {
        assert_eq!(
            not_built(failed(), NO_DEVICES, false),
            Error::NeedsUser {
                action: UserAction::RegisterDevice
            }
        );
        assert!(
            matches!(not_built(failed(), NO_DEVICES, true), Error::Transport { detail } if detail.contains("has no devices")),
            "`ios register` must not answer with `run ios register`"
        );
    }

    #[test]
    fn builds_of_other_sources_are_stale_for_the_simulator_and_for_devices() {
        let root = tempfile::tempdir().unwrap();
        for name in [
            "0f8c198b18fb0011",
            "0f8c198b18fb0011-device",
            "4aa8a282c62f4dee",
            "4aa8a282c62f4dee-device",
            "00008110-000000000000001E.log",
            "notes",
        ] {
            std::fs::create_dir(root.path().join(name)).unwrap();
        }
        let mut stale: Vec<String> = stale_builds(root.path(), "4aa8a282c62f4dee")
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        stale.sort();
        assert_eq!(stale, ["0f8c198b18fb0011", "0f8c198b18fb0011-device"]);
    }

    #[test]
    fn every_runner_source_file_is_embedded() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../ios-runner");
        fn walk(root: &Path, dir: &str, out: &mut Vec<String>) {
            for e in std::fs::read_dir(root.join(dir)).unwrap().flatten() {
                let name = format!("{dir}/{}", e.file_name().to_string_lossy());
                if e.path().is_dir() {
                    if !name.ends_with("/xcuserdata") && !name.ends_with("/project.xcworkspace") {
                        walk(root, &name, out);
                    }
                } else {
                    out.push(name);
                }
            }
        }
        let mut on_disk = Vec::new();
        for dir in ["Runner", "PrivateHeaders", "PhonedriverRunner.xcodeproj"] {
            walk(&root, dir, &mut on_disk);
        }
        on_disk.sort();
        let mut embedded: Vec<String> = SOURCES.iter().map(|(p, _)| p.to_string()).collect();
        embedded.sort();
        assert_eq!(embedded, on_disk);
    }

    #[test]
    fn a_port_is_claimed_once_until_its_claim_drops() {
        let port = PORT_BASE + PORT_COUNT + 7;
        let first = PortClaim::take(port).unwrap();
        assert!(PortClaim::take(port).is_none());
        assert!(PortClaim::is_claimed(port));
        drop(first);
        assert!(!PortClaim::is_claimed(port));
        assert!(PortClaim::take(port).is_some());
    }

    #[test]
    fn build_hash_is_16_hex_chars_and_stable() {
        let h = build_hash();
        assert_eq!(h.len(), 16);
        assert!(h.chars().all(|c| c.is_ascii_hexdigit()));
        assert_eq!(h, build_hash());
    }

    #[test]
    fn unsupported_replies_become_unsupported_errors() {
        let e = reply_error(
            Op::Button,
            &json!({"code": "unsupported", "message": "the Simulator has no volume buttons"}),
        );
        assert!(matches!(e, Error::Unsupported { op: Op::Button, .. }));
        let e = reply_error(Op::Gesture, &json!({"code": "failed", "message": "boom"}));
        assert_eq!(
            e,
            Error::Transport {
                detail: "runner gesture: boom".into()
            }
        );
    }
}
