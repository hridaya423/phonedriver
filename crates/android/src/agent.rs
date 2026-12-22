//! Deploys, launches and connects to the on-device agent (architecture 6.2).

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use phonedriver_core::device::DisplayMode;
use phonedriver_core::error::{Error, Op, UserAction};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::task::JoinHandle;

use crate::adb::{Adb, Attached, Result, ShellPacket, ShellStream};
use crate::launch_timing::Connect;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub(crate) const JAR: &[u8] = include_bytes!(env!("PHONEDRIVER_AGENT_JAR"));
const JAR_MISSING: i32 = 99;
const SIGTERM: i32 = 143;
const OWNED: i32 = 98;
/// The start command's exit when the connection reaches a boot other than the one asked for.
const ELSEWHERE: i32 = 97;
const PROBE_LIMIT: Duration = Duration::from_secs(5);
/// How long an agent that runs and does not answer is asked again before it is replaced.
const UNANSWERING: Duration = Duration::from_secs(5);
const OWNER_FILE: &str = "/data/local/tmp/phonedriver-owner";
const OWNER_GRACE_TRIES: u32 = 4;
const OWNER_GRACE_STEP: Duration = Duration::from_millis(500);
/// Observed on two API 37 emulators under load (2026-11-10): the first call of a session failed five times with "did not
/// print `ready` within 3 s", and the next call found the agent up. An agent that starts in time is not delayed by this.
const READY_TIMEOUT: Duration = Duration::from_secs(10);
/// Creating the encoder and the virtual display at 2560x1600 took 5 to 8 s on the API 37 tablet emulator.
const HIDDEN_HELLO_TIMEOUT: Duration = Duration::from_secs(20);
const NO_HIDDEN_DISPLAY: &str =
    "a hidden display needs Android 13 (API 33) or newer, and the phone must allow it";
const LOG_LINES: usize = 200;
const MAX_FRAME: usize = 64 << 20;
const CONFLICT_HOLDER: &str = "another UiAutomation client, such as `uiautomator`, an Appium server or an instrumentation test";

fn transport(detail: impl Into<String>) -> Error {
    Error::Transport {
        detail: detail.into(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Deployed {
    pub path: String,
    pub pushed: bool,
}

/// The name carries the jar's hash, so a path that holds as many bytes as the jar is the right jar.
fn jar_path() -> String {
    let digest = Sha256::digest(JAR);
    let sha8: String = digest.iter().take(4).map(|b| format!("{b:02x}")).collect();
    format!("/data/local/tmp/phonedriver-agent-{sha8}.jar")
}

fn host_name() -> String {
    static HOST: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    HOST.get_or_init(|| {
        let name = std::process::Command::new("hostname")
            .output()
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .unwrap_or_default();
        let name: String = name
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
            .collect();
        if name.is_empty() {
            "unknown-host".into()
        } else {
            name
        }
    })
    .clone()
}

/// This computer in the owner file: a hash of its name, so the file that stays on the phone does not name it.
fn host_id() -> String {
    let digest = Sha256::digest(format!("phonedriver owner {}", host_name()));
    digest.iter().take(8).map(|b| format!("{b:02x}")).collect()
}

/// Names this daemon in the owner file: another daemon that finds a live agent under a different name must not kill it.
fn owner() -> String {
    format!("pid={} host={}", std::process::id(), host_id())
}

/// The computer an owner line names, in words: a phonedriver before 0.1.7 wrote the host's name.
fn owner_host(host: &str) -> String {
    if host == host_id() {
        "this computer".into()
    } else if host.len() == 16 && host.chars().all(|c| c.is_ascii_hexdigit()) {
        "another computer".into()
    } else {
        host.to_string()
    }
}

/// A shell test that `jar` is there with all its bytes. A device that stops hard soon after a push can keep the name
/// and lose the content: a killed API 33 emulator came back with an empty jar (D582).
fn whole(jar: &str) -> String {
    format!(
        "[ \"$(wc -c 2>/dev/null <{jar})\" -eq {} ] 2>/dev/null",
        JAR.len()
    )
}

/// One adb shell does the jar check, the owner check, the start and the kill of agents left behind. A program costs 20
/// to 40 ms to run on a phone, so only shell built-ins come before the start: a jar cut short fails to load, and is
/// told from other failures after the agent has ended (decision D1367). The owner file is read
/// only while an agent is running: an agent that adbd has already ended leaves a stale file, and an agent with no file
/// is from a phonedriver that did not write one. The agent runs in a session of its own where the device has `setsid`,
/// so a lost connection, which hangs up the shell's session, leaves it running (decision D820). A background command's
/// input is `/dev/null` unless it is given another, and the agent reads its token from the shell's.
fn start_command(
    jar: &str,
    owner_file: &str,
    name: &str,
    me: &str,
    crash_push: CrashPush,
    boot: Option<&str>,
) -> String {
    let there = boot.map_or_else(String::new, |boot| {
        format!(
            "read -r b </proc/sys/kernel/random/boot_id; [ \"$b\" = '{boot}' ] || exit {ELSEWHERE}; "
        )
    });
    let push = match crash_push {
        CrashPush::Off => "",
        CrashPush::AutoEmulator => " crash_push",
        CrashPush::Force => " crash_push_force",
    };
    // `$M` keeps the class name out of this shell's own command line, which `pgrep -f` would otherwise match.
    let whole = whole(jar);
    format!(
        "{there}[ -s {jar} ] || exit {JAR_MISSING}; o=; [ -r {owner_file} ] && read -r o <{owner_file}; if [ -n \"$o\" ] && [ \"$o\" != '{me}' ] && pgrep -f 'dev.phonedriver.agent.[M]ain' >/dev/null; then echo \"owned $o\"; exit {OWNED}; fi; echo '{me}' > {owner_file}; M=Main; S=$(command -v setsid); exec 3<&0; CLASSPATH={jar} $S app_process / dev.phonedriver.agent.$M {VERSION} {name}{push} <&3 3<&- & n=$!; exec 3<&-; for p in $(pgrep -f 'dev.phonedriver.agent.[M]ain'); do [ $p = $n ] || grep -q {name} /proc/$p/cmdline || kill $p; done; wait $n; c=$?; {whole} || exit {JAR_MISSING}; exit $c"
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CrashPush {
    Off,
    /// Ask the agent to watch crashes only if the device itself reports `ro.boot.qemu=1` or `ro.kernel.qemu=1`.
    AutoEmulator,
    /// Explicit opt-in (`PHONEDRIVER_CRASH_PUSH=1`) for physical devices and emulators alike.
    Force,
}

impl CrashPush {
    pub(crate) fn enabled(self) -> bool {
        !matches!(self, Self::Off)
    }
}

/// Whether the agent is asked to take Android's activity controller, so that crashes and hangs are pushed: on an
/// emulator unless the daemon was started with `PHONEDRIVER_CRASH_PUSH=0` (or `false`/`off`/`no`), and on a physical
/// device only with `PHONEDRIVER_CRASH_PUSH=1` (or `true`/`on`/`yes`), because no physical phone has passed the soak
/// D685 asks for (decision D1145).
pub(crate) fn crash_push(serial: &str, named: &str) -> CrashPush {
    static VARIABLE: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    let variable = VARIABLE.get_or_init(|| std::env::var("PHONEDRIVER_CRASH_PUSH").ok());
    crash_push_asked(variable.as_deref(), serial, named)
}

fn crash_push_asked(variable: Option<&str>, serial: &str, named: &str) -> CrashPush {
    match variable.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
        Some("0" | "false" | "off" | "no") => CrashPush::Off,
        Some("1" | "true" | "on" | "yes") => CrashPush::Force,
        _ if serial.starts_with("emulator-") || named.starts_with("emulator-") => {
            CrashPush::AutoEmulator
        }
        _ => CrashPush::Off,
    }
}

async fn start(
    adb: &Adb,
    serial: &str,
    jar: &str,
    name: &str,
    token: &str,
    push: CrashPush,
    boot: Option<&str>,
) -> Result<ShellStream> {
    let command = start_command(jar, OWNER_FILE, name, &owner(), push, boot);
    let mut shell = adb.shell_stream(serial, &command).await?;
    shell.write_stdin(format!("{token}\n").as_bytes()).await?;
    Ok(shell)
}

/// Puts the agent jar on the device unless it is already there.
pub async fn deploy(adb: &Adb, serial: &str) -> Result<Deployed> {
    let path = jar_path();
    if adb.shell(serial, &whole(&path)).await?.exit_code == 0 {
        return Ok(Deployed {
            path,
            pushed: false,
        });
    }
    deploy_missing(adb, serial, &path).await?;
    Ok(Deployed { path, pushed: true })
}

/// Puts the jar at `path`, which the device has just reported not whole. The shell that starts the agent exits
/// `JAR_MISSING` only when its own `whole` test fails, so a caller that has that answer does not ask for it again.
/// Every version left its jar behind (an emulator here held 52), and a running agent keeps the jar it opened, so the
/// shell that moves the new jar into place takes the others away in the same round trip, and only a failed move is
/// that shell's failure.
async fn deploy_missing(adb: &Adb, serial: &str, path: &str) -> Result<()> {
    let part = format!("{path}.part");
    adb.shell(serial, &format!("rm -f {part}")).await?;
    adb.push(serial, JAR, &part, 0o444).await?;
    let moved = adb
        .shell(
            serial,
            &format!(
                "mv -f {part} {path} || exit 1; for f in /data/local/tmp/phonedriver-agent-*.jar; do [ \"$f\" = {path} ] || rm -f \"$f\"; done || true"
            ),
        )
        .await?;
    if moved.exit_code != 0 {
        return Err(transport(format!(
            "could not move the agent jar into place: {}",
            String::from_utf8_lossy(&moved.stderr)
        )));
    }
    Ok(())
}

/// The last lines the agent wrote to stdout and stderr, for the daemon's log.
#[derive(Debug, Clone, Default)]
pub struct AgentLog(Arc<Mutex<VecDeque<String>>>);

impl AgentLog {
    fn push(&self, line: String) {
        let mut lines = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if lines.len() == LOG_LINES {
            lines.pop_front();
        }
        lines.push_back(line);
    }

    pub fn recent(&self) -> Vec<String> {
        let lines = self.0.lock().unwrap_or_else(|e| e.into_inner());
        lines.iter().cloned().collect()
    }
}

/// A running agent process. Every lane of the device holds it. The process ends when its host says goodbye on every
/// control stream, or keeps its screens 10 s for a host whose connection went without one (decision D820).
pub struct Launched {
    pub name: String,
    pub token: String,
    pub log: AgentLog,
    /// Whether this agent was launched with crash push requested (auto-emulator or forced).
    pub crash_push: bool,
    /// The connection it was started or found over.
    way: String,
    /// Reads the shell that started it, and never ends for an agent found again, which has none.
    drain: JoinHandle<()>,
}

impl Drop for Launched {
    fn drop(&mut self) {
        self.drain.abort();
    }
}

pub(crate) fn random_hex(bytes: usize) -> Result<String> {
    let mut b = vec![0u8; bytes];
    getrandom::fill(&mut b)
        .map_err(|e| transport(format!("no randomness for the agent token: {e}")))?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

struct LineSplitter {
    pending: String,
}

impl LineSplitter {
    fn feed(&mut self, bytes: &[u8], mut line: impl FnMut(String)) {
        self.pending.push_str(&String::from_utf8_lossy(bytes));
        while let Some(i) = self.pending.find('\n') {
            let rest = self.pending.split_off(i + 1);
            let text = std::mem::replace(&mut self.pending, rest);
            line(text.trim_end().to_string());
        }
    }
}

/// `Ok(false)` when the shell found no jar at the path (exit `JAR_MISSING`).
async fn wait_ready(
    shell: &mut ShellStream,
    log: &AgentLog,
    limit: Duration,
    serial: &str,
) -> Result<bool> {
    let mut out = LineSplitter {
        pending: String::new(),
    };
    let mut err = LineSplitter {
        pending: String::new(),
    };
    let mut ready = false;
    let mut exit = None;
    let wait = async {
        while !ready && exit.is_none() {
            match shell.next().await? {
                Some(ShellPacket::Stdout(d)) => {
                    out.feed(&d, |l| {
                        ready |= l == "ready";
                        log.push(l);
                    });
                }
                Some(ShellPacket::Stderr(d)) => err.feed(&d, |l| log.push(l)),
                Some(ShellPacket::Exit(code)) => exit = Some(code),
                None => break,
            }
        }
        Ok::<(), Error>(())
    };
    let timed_out = match tokio::time::timeout(limit, wait).await {
        Ok(Ok(())) => false,
        Ok(Err(e)) => return Err(e),
        Err(_) => true,
    };
    if ready {
        return Ok(true);
    }
    if exit == Some(JAR_MISSING) {
        return Ok(false);
    }
    Err(not_ready(exit, timed_out, limit, &log.recent(), serial))
}

fn not_ready(
    exit: Option<i32>,
    timed_out: bool,
    limit: Duration,
    lines: &[String],
    serial: &str,
) -> Error {
    let tail = lines
        .iter()
        .filter(|l| !l.starts_with("\tat ") && !l.starts_with("\t... "))
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join("\n");
    if exit == Some(OWNED)
        && let Some(held) = lines.iter().rev().find_map(|l| l.strip_prefix("owned "))
        && let Some((pid, host)) = held
            .strip_prefix("pid=")
            .and_then(|r| r.split_once(" host="))
        && let Ok(pid) = pid.parse()
    {
        return Error::DeviceDriven {
            id: format!("android:{serial}"),
            pid,
            host: owner_host(host),
        };
    }
    if exit == Some(ELSEWHERE) {
        return Error::DeviceGone {
            id: format!("android:{serial}"),
        };
    }
    if exit == Some(4) || tail.contains("already registered") {
        return Error::AutomationConflict {
            holder: CONFLICT_HOLDER.to_string(),
        };
    }
    // Observed on the API 37 emulator after its system server died (bench task alarm-gym): the agent's stack ended in
    // a null `IAccessibilityManager`, 1,200 characters with "Ask the user to run `doctor`" under them, three times.
    if tail.contains("IAccessibilityManager") && tail.contains("null object reference") {
        return Error::Refused {
            detail: format!(
                "Android's accessibility service is not running on {serial}: the system is still starting, or it crashed and is restarting. Wait 30 seconds and call again; an emulator that stays like this needs a restart"
            ),
        };
    }
    if exit == Some(SIGTERM) && tail.is_empty() {
        return transport(
            "the agent was stopped before it was ready; starting an agent kills the running one, so another phonedriver daemon using this device does this",
        );
    }
    let mut detail = if timed_out {
        format!(
            "the agent on {serial} did not print `ready` within {} s",
            limit.as_secs()
        )
    } else if let Some(code) = exit {
        format!("the agent on {serial} exited with code {code} before it was ready")
    } else {
        format!("adb closed the stream to {serial} before the agent was ready")
    };
    if !tail.trim().is_empty() {
        detail.push_str(": ");
        detail.push_str(&tail);
    }
    transport(detail)
}

/// An owner that has just exited still shows until its agent has seen its connections close, so an owned device is
/// asked again a few times before it is reported.
#[allow(clippy::too_many_arguments)]
async fn start_ready(
    adb: &Adb,
    serial: &str,
    jar: &str,
    name: &str,
    token: &str,
    log: &AgentLog,
    push: CrashPush,
    boot: Option<&str>,
) -> Result<(ShellStream, bool)> {
    let mut tries = 0;
    loop {
        let mut shell = start(adb, serial, jar, name, token, push, boot).await?;
        match wait_ready(&mut shell, log, READY_TIMEOUT, serial).await {
            Err(Error::DeviceDriven { .. }) if tries < OWNER_GRACE_TRIES => {
                tries += 1;
                tokio::time::sleep(OWNER_GRACE_STEP).await;
            }
            found => return found.map(|found| (shell, found)),
        }
    }
}

#[derive(Default)]
struct Slot {
    alive: Weak<Launched>,
    /// The name, token, log and crash-push setting of the agent last started, which may outlive the connection it was started over.
    last: Option<(String, String, AgentLog, bool)>,
    /// Since when `last` has been running without answering.
    unanswering: Option<std::time::Instant>,
}

type Running = Arc<tokio::sync::Mutex<Slot>>;

/// The agent process of each device this daemon drives, by adb server and device name. The system registers one
/// UiAutomation at a time, so every lane of a device connects to the same process (decision D73).
fn running(adb: &Adb, named: &str) -> Running {
    static RUNNING: std::sync::OnceLock<Mutex<HashMap<(String, String), Running>>> =
        std::sync::OnceLock::new();
    RUNNING
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry((adb.addr().to_string(), named.to_string()))
        .or_default()
        .clone()
}

/// The device's agent over the connection `serial`: the one this daemon holds there, else the one it started before,
/// which may still be running, else a new one. The `bool` says the agent was started by this call.
async fn agent_for(
    adb: &Adb,
    serial: &str,
    named: &str,
    boot: Option<&str>,
    mut timing: Option<&mut Connect>,
) -> Result<(Arc<Launched>, bool)> {
    let slot = running(adb, named);
    let mut held = slot.lock().await;
    if let Some(alive) = held.alive.upgrade()
        && alive.way == serial
        && !alive.drain.is_finished()
    {
        if let Some(timing) = timing {
            timing.skipped(
                "agent_start",
                "connect",
                "this daemon's agent on the device was already running",
            );
        }
        return Ok((alive, false));
    }
    if let Some((name, token, log, push)) = held.last.clone() {
        let found = Arc::new(Launched {
            name,
            token,
            log,
            crash_push: push,
            way: serial.to_string(),
            drain: tokio::spawn(std::future::pending()),
        });
        held.alive = Arc::downgrade(&found);
        if let Some(timing) = timing {
            timing.skipped(
                "agent_start",
                "connect",
                "the agent this daemon started before was still there",
            );
        }
        return Ok((found, false));
    }
    let began = Instant::now();
    let launched = Arc::new(launch_new(adb, serial, named, boot, timing.as_deref_mut()).await?);
    if let Some(timing) = timing {
        timing.took("agent_start", "connect", began);
    }
    held.alive = Arc::downgrade(&launched);
    held.last = Some((
        launched.name.clone(),
        launched.token.clone(),
        launched.log.clone(),
        launched.crash_push,
    ));
    Ok((launched, true))
}

/// Drops what is known of the agent named `name`, which did not answer.
async fn forget(adb: &Adb, named: &str, name: &str) {
    let slot = running(adb, named);
    let mut held = slot.lock().await;
    if held.last.as_ref().is_some_and(|(last, ..)| last == name) {
        *held = Slot::default();
    }
}

/// What became of an agent found again that did not answer.
enum Found {
    Ended,
    Runs,
    /// The connection did not say, or reaches another boot than `boot`.
    Untold,
}

async fn became_of(adb: &Adb, serial: &str, name: &str, boot: Option<&str>) -> Found {
    // The bracket keeps the looking shell's own command line from matching.
    let rest = name.trim_start_matches("phonedriver-");
    let ask =
        format!("cat /proc/sys/kernel/random/boot_id; pgrep -f 'phonedrive[r]-{rest}' >/dev/null");
    let Ok(Ok(out)) = tokio::time::timeout(PROBE_LIMIT, adb.shell(serial, &ask)).await else {
        return Found::Untold;
    };
    if boot.is_some_and(|boot| out.stdout_text().trim() != boot) {
        return Found::Untold;
    }
    match out.exit_code {
        0 => Found::Runs,
        1 => Found::Ended,
        _ => Found::Untold,
    }
}

/// Whether the agent named `name` has now run without answering for too long to be waited for.
async fn unanswering_too_long(adb: &Adb, named: &str) -> bool {
    let slot = running(adb, named);
    let mut held = slot.lock().await;
    held.unanswering
        .get_or_insert_with(std::time::Instant::now)
        .elapsed()
        >= UNANSWERING
}

/// The device's running agent, or a new one when this daemon knows of none.
pub async fn launch(adb: &Adb, serial: &str) -> Result<Arc<Launched>> {
    Ok(agent_for(adb, serial, serial, None, None).await?.0)
}

/// Kills this daemon's own running agent, starts a new one and waits for it to listen. One adb shell does the existence check of the
/// jar, the kill and the start, so a warm start costs one round trip to the device before the agent boots; the jar is
/// pushed only when the shell reports it missing.
async fn launch_new(
    adb: &Adb,
    serial: &str,
    named: &str,
    boot: Option<&str>,
    timing: Option<&mut Connect>,
) -> Result<Launched> {
    let jar = jar_path();
    let name = format!("phonedriver-{VERSION}-{}", random_hex(4)?);
    let token = random_hex(32)?;
    let log = AgentLog::default();
    let push = crash_push(serial, named);
    let (mut shell, found) =
        start_ready(adb, serial, &jar, &name, &token, &log, push, boot).await?;
    if !found {
        let began = timing.as_ref().map(|_| Instant::now());
        deploy_missing(adb, serial, &jar).await?;
        if let (Some(timing), Some(began)) = (timing, began) {
            timing.took("deploy", "agent_start", began);
        }
        let (again, found) =
            start_ready(adb, serial, &jar, &name, &token, &log, push, boot).await?;
        shell = again;
        if !found {
            return Err(transport(format!(
                "the agent jar is not at {jar} after the push"
            )));
        }
    } else if let Some(timing) = timing {
        timing.skipped("deploy", "agent_start", "the jar was already on the device");
    }
    let sink = log.clone();
    let drain = tokio::spawn(async move {
        let mut out = LineSplitter {
            pending: String::new(),
        };
        let mut err = LineSplitter {
            pending: String::new(),
        };
        while let Ok(Some(packet)) = shell.next().await {
            match packet {
                ShellPacket::Stdout(d) => out.feed(&d, |l| sink.push(l)),
                ShellPacket::Stderr(d) => err.feed(&d, |l| sink.push(l)),
                ShellPacket::Exit(code) => {
                    sink.push(format!("[agent exited with code {code}]"));
                    break;
                }
            }
        }
    });
    Ok(Launched {
        name,
        token,
        log,
        crash_push: push.enabled(),
        way: serial.to_string(),
        drain,
    })
}

pub async fn write_frame<W: AsyncWrite + Unpin>(s: &mut W, v: &Value) -> Result<()> {
    s.write_all(&frame_bytes(v)?)
        .await
        .map_err(|e| transport(format!("the agent connection broke: {e}")))
}

/// Reads frames until the reply to request `id`. The agent pushes events at any time, including before a
/// reply (a window change right after connecting), and they are not replies.
pub async fn read_reply<R: AsyncRead + Unpin>(s: &mut R, id: u64) -> Result<Value> {
    loop {
        let frame = read_frame(s).await?;
        if frame["id"].as_u64() == Some(id) {
            return Ok(frame);
        }
    }
}

/// The agent deflates a frame of 1 KB or more and sets this bit of its length.
const DEFLATED: u32 = 0x8000_0000;

pub async fn read_frame<R: AsyncRead + Unpin>(s: &mut R) -> Result<Value> {
    let broke = |e: std::io::Error| transport(format!("the agent connection broke: {e}"));
    let mut len = [0u8; 4];
    s.read_exact(&mut len).await.map_err(broke)?;
    let len = u32::from_be_bytes(len);
    let n = (len & !DEFLATED) as usize;
    if n > MAX_FRAME {
        return Err(transport(format!("the agent sent a {n} byte frame")));
    }
    let mut body = vec![0u8; n];
    s.read_exact(&mut body).await.map_err(broke)?;
    if len & DEFLATED != 0 {
        let mut plain = Vec::new();
        std::io::Read::read_to_end(
            &mut std::io::Read::take(
                flate2::read::ZlibDecoder::new(body.as_slice()),
                MAX_FRAME as u64,
            ),
            &mut plain,
        )
        .map_err(|e| transport(format!("the agent sent a frame that does not inflate: {e}")))?;
        body = plain;
    }
    serde_json::from_slice(&body).map_err(|e| transport(format!("the agent sent bad JSON: {e}")))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct DisplaySize {
    pub w: u32,
    pub h: u32,
    pub rotation: u8,
}

/// What the agent reports in its `hello` reply. Sizes are device pixels.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Hello {
    pub api: u32,
    pub model: String,
    pub density: f32,
    pub display: DisplaySize,
    /// Set when the agent works on a virtual display: its id.
    #[serde(default)]
    pub hidden_display: Option<u32>,
}

/// One lane's connection to the agent. Dropping it says goodbye; a connection that goes without one leaves the agent
/// running for 10 s (decision D820).
pub struct Agent {
    pub farewell: Farewell,
    pub control: TcpStream,
    pub video: TcpStream,
    pub hello: Hello,
    pub log: AgentLog,
    pub(crate) launched: Arc<Launched>,
}

/// Opens the stream of `kind` on the agent's socket, over the connection to the device `attached` made or, without one,
/// over a connection made here, and says which stream it is.
async fn open_stream(
    adb: &Adb,
    serial: &str,
    launched: &Launched,
    kind: u8,
    first: &Value,
    attached: Option<Attached>,
) -> Result<TcpStream> {
    let mut stream = match attached {
        Some(attached) => {
            adb.open_abstract_on(serial, attached, &launched.name)
                .await?
        }
        None => adb.open_abstract(serial, &launched.name).await?,
    };
    stream
        .write_all(&opening_bytes(kind, first)?)
        .await
        .map_err(|e| transport(format!("the agent connection broke: {e}")))?;
    Ok(stream)
}

/// What opens a stream: its kind and then its first frame, in one write, so the agent's read of the kind does not wait
/// for a second packet to carry the frame.
fn opening_bytes(kind: u8, first: &Value) -> Result<Vec<u8>> {
    let mut msg = vec![kind];
    msg.extend_from_slice(&frame_bytes(first)?);
    Ok(msg)
}

fn frame_bytes(v: &Value) -> Result<Vec<u8>> {
    let mut msg = vec![0u8; 4];
    serde_json::to_writer(&mut msg, v)
        .map_err(|e| transport(format!("cannot encode a frame: {e}")))?;
    let length = (msg.len() - 4) as u32;
    msg[..4].copy_from_slice(&length.to_be_bytes());
    Ok(msg)
}

/// Why the agent answered hello with a refusal: a phone that cannot give a hidden display, a locked phone asked
/// for one, a lane another connection holds, or a version that is not ours.
fn refused_hello(reply: &Value) -> Error {
    let error = reply["error"].as_str().unwrap_or_default();
    if error.contains("hidden display:") {
        return Error::Unsupported {
            op: Op::Display,
            reason: NO_HIDDEN_DISPLAY,
        };
    }
    if error.contains("the phone is locked") {
        return Error::NeedsUser {
            action: UserAction::UnlockDevice,
        };
    }
    if let Some(lane) = error.strip_prefix("lane in use: ") {
        return Error::Refused {
            detail: format!("lane {lane} of this device is already open from this daemon"),
        };
    }
    transport(format!("the agent refused hello: {reply}"))
}

/// Says goodbye on the control stream when dropped, so the agent ends this host's screen now and does not keep it for
/// the host to come back (decision D820). It holds a handle of its own on the socket and writes without waiting, which
/// also works while the runtime is going down.
pub struct Farewell(Option<std::net::TcpStream>);

impl Farewell {
    fn on(stream: TcpStream) -> Result<(TcpStream, Farewell)> {
        let broke = |e: std::io::Error| transport(format!("the agent connection broke: {e}"));
        let stream = stream.into_std().map_err(broke)?;
        let ours = stream.try_clone().map_err(broke)?;
        Ok((
            TcpStream::from_std(stream).map_err(broke)?,
            Farewell(Some(ours)),
        ))
    }

    /// The connection is lost, or may be: whatever still reaches the agent must not end its screen.
    pub fn unsaid(&mut self) {
        self.0 = None;
    }
}

impl Drop for Farewell {
    fn drop(&mut self) {
        if let Some(stream) = &mut self.0 {
            let body = br#"{"id":0,"op":"bye"}"#;
            let mut frame = (body.len() as u32).to_be_bytes().to_vec();
            frame.extend_from_slice(body);
            let _ = std::io::Write::write_all(stream, &frame);
        }
    }
}

/// Why a connection to an agent failed: `unreachable` when nothing there answered, which a new agent may cure.
struct Failed {
    unreachable: bool,
    error: Error,
}

const SLOW_LINK: Duration = Duration::from_millis(120);

/// The bit rate and frame rate to ask for on a slow link, told by how long the agent's hello took (two round
/// trips: 9 to 14 ms over USB, 31 to 34 ms through an ssh tunnel, 433 to 481 ms on a link shaped to 3G, 780 kbit/s
/// down and 100 ms each way). The agent's own 8 Mbit/s is ten times what that link carries, and the frames that
/// tell a tap has settled queue behind the stream (2026-11-12).
///
/// Not for a hidden display: it is opened inside hello, so that hello's time says nothing about the link, and its
/// encoder already runs at the agent's own rate. Observed with two lanes: the second lane's stream was configured
/// with the first one's slow-link numbers, and a screenshot after a tap showed the screen from before it.
fn video_for(display: DisplayMode, hello: Duration) -> Option<(u32, u32, u32)> {
    (display == DisplayMode::Main && hello >= SLOW_LINK).then_some((400_000, 10, 1280))
}

impl Agent {
    /// Connects to the device's agent, starting it when it is not running. With `DisplayMode::Hidden` the agent
    /// opens a virtual display for this connection: the one named `lane`, or the unnamed one of D32.
    pub async fn start(
        adb: &Adb,
        serial: &str,
        display: DisplayMode,
        lane: Option<&str>,
    ) -> Result<Agent> {
        Agent::start_as(adb, serial, serial, display, lane, None).await
    }

    /// `start` over the connection `serial` to the device named `named`, which may be another of its connections.
    /// An agent this daemon already runs for `named` is used, whichever connection started it, and is replaced only
    /// once it is seen to have ended. With `boot`, nothing is started on a device of another boot.
    pub async fn start_as(
        adb: &Adb,
        serial: &str,
        named: &str,
        display: DisplayMode,
        lane: Option<&str>,
        boot: Option<&str>,
    ) -> Result<Agent> {
        Agent::start_timed(adb, serial, named, display, lane, boot, None).await
    }

    /// `start_as`, for a connect the daemon's log says the parts of (task 6 of 0.2.5).
    pub(crate) async fn start_timed(
        adb: &Adb,
        serial: &str,
        named: &str,
        display: DisplayMode,
        lane: Option<&str>,
        boot: Option<&str>,
        mut timing: Option<&mut Connect>,
    ) -> Result<Agent> {
        let (launched, started) =
            agent_for(adb, serial, named, boot, timing.as_deref_mut()).await?;
        let name = launched.name.clone();
        match Agent::open(adb, serial, launched, display, lane, timing.as_deref_mut()).await {
            Err(failed) if failed.unreachable && started => {
                forget(adb, named, &name).await;
                Err(failed.error)
            }
            Err(failed) if failed.unreachable => {
                let replaceable = match became_of(adb, serial, &name, boot).await {
                    Found::Ended => true,
                    Found::Runs => unanswering_too_long(adb, named).await,
                    Found::Untold => false,
                };
                if !replaceable {
                    // A connection on its way out closes the agent's stream before adb drops it from its list.
                    return Err(Error::DeviceGone {
                        id: format!("android:{named}"),
                    });
                }
                // Every connect after `release` comes here: the agent ended at its goodbye, and its name is still held.
                forget(adb, named, &name).await;
                let (again, _) = agent_for(adb, serial, named, boot, timing.as_deref_mut()).await?;
                Agent::open(adb, serial, again, display, lane, timing)
                    .await
                    .map_err(|f| f.error)
            }
            Err(failed) => Err(failed.error),
            Ok(agent) => {
                running(adb, named).lock().await.unanswering = None;
                Ok(agent)
            }
        }
    }

    async fn open(
        adb: &Adb,
        serial: &str,
        launched: Arc<Launched>,
        display: DisplayMode,
        lane: Option<&str>,
        mut timing: Option<&mut Connect>,
    ) -> std::result::Result<Agent, Box<Failed>> {
        let unreachable = |error| {
            Box::new(Failed {
                unreachable: true,
                error,
            })
        };
        let on = match display {
            DisplayMode::Main => json!({}),
            DisplayMode::Hidden => json!({"display": "hidden", "lane": lane.unwrap_or_default()}),
        };
        let with = |mut first: Value| {
            for (k, v) in on.as_object().into_iter().flatten() {
                first[k] = v.clone();
            }
            first
        };
        let no_hello = |e: Error| {
            let lines = launched.log.recent().join("\n");
            transport(format!("no hello from the agent ({e}); agent log: {lines}"))
        };
        let asked = std::time::Instant::now();
        let hello =
            with(json!({"id": 0, "op": "hello", "version": VERSION, "token": launched.token}));
        let control = open_stream(adb, serial, &launched, b'C', &hello, None)
            .await
            .map_err(unreachable)?;
        let (mut control, farewell) = Farewell::on(control).map_err(unreachable)?;
        // The second stream's connection to the device is attached while the first waits for its hello, so that round
        // trip is spent then. Nothing reaches the agent until hello has answered: the stream it opens, the lane it
        // opens it on, and the encoder's numbers are all said after, as the slow link's bit rate needs (D50).
        let opening = Instant::now();
        let attaching = adb.attach_abstract(serial, &launched.name);
        let hearing = async {
            match display {
                DisplayMode::Main => read_reply(&mut control, 0)
                    .await
                    .map_err(|e| unreachable(no_hello(e))),
                DisplayMode::Hidden => {
                    tokio::time::timeout(HIDDEN_HELLO_TIMEOUT, read_reply(&mut control, 0))
                        .await
                        .map_err(|_| {
                            Box::new(Failed {
                                unreachable: false,
                                error: transport(format!(
                                    "the agent did not open a hidden display within {} s",
                                    HIDDEN_HELLO_TIMEOUT.as_secs()
                                )),
                            })
                        })?
                        .map_err(|e| unreachable(no_hello(e)))
                }
            }
        };
        let (reply, attached) = tokio::join!(hearing, attaching);
        let reply = reply?;
        if reply["ok"] != true {
            return Err(Box::new(Failed {
                unreachable: false,
                error: refused_hello(&reply),
            }));
        }
        let asked = asked.elapsed();
        if let Some(timing) = timing.as_deref_mut() {
            timing.held("hello", "connect", asked);
        }
        let mut first = with(json!({"token": launched.token}));
        if let Some((bit_rate, fps, max_size)) = video_for(display, asked) {
            first["bit_rate"] = json!(bit_rate);
            first["fps"] = json!(fps);
            first["max_size"] = json!(max_size);
        }
        let mut farewell = farewell;
        let attached = attached.map_err(|e| {
            farewell.unsaid();
            unreachable(e)
        })?;
        let video = open_stream(adb, serial, &launched, b'V', &first, Some(attached))
            .await
            .map_err(|e| {
                farewell.unsaid();
                unreachable(e)
            })?;
        if let Some(timing) = timing {
            timing.took("video", "connect", opening);
        }
        let hello = serde_json::from_value(reply).map_err(|e| {
            Box::new(Failed {
                unreachable: false,
                error: transport(format!("the agent's hello was malformed: {e}")),
            })
        })?;
        Ok(Agent {
            farewell,
            control,
            video,
            hello,
            log: launched.log.clone(),
            launched,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_deflated_frame_reads_as_the_same_json() {
        use std::io::Write;
        let v = json!({"id": 7, "nodes": vec!["row"; 400]});
        let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
        z.write_all(&serde_json::to_vec(&v).unwrap()).unwrap();
        let small = z.finish().unwrap();
        let mut wire = (small.len() as u32 | DEFLATED).to_be_bytes().to_vec();
        wire.extend(small);
        assert_eq!(read_frame(&mut wire.as_slice()).await.unwrap(), v);
    }

    #[cfg(unix)]
    fn run_start_command(
        owner_in_file: Option<&str>,
        agent_running: bool,
        me: &str,
        jar_bytes: &[u8],
    ) -> (i32, String, Vec<String>) {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        let log = dir.path().join("calls");
        let stub = |name: &str, body: &str| {
            let path = bin.join(name);
            std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
            std::process::Command::new("chmod")
                .arg("+x")
                .arg(&path)
                .status()
                .unwrap();
        };
        stub("pgrep", if agent_running { "exit 0" } else { "exit 1" });
        stub(
            "app_process",
            &format!("echo app_process >> {}; exit 1", log.display()),
        );
        let jar = dir.path().join("agent.jar");
        std::fs::write(&jar, jar_bytes).unwrap();
        let owner_file = dir.path().join("owner");
        if let Some(o) = owner_in_file {
            std::fs::write(&owner_file, format!("{o}\n")).unwrap();
        }
        let command = start_command(
            jar.to_str().unwrap(),
            owner_file.to_str().unwrap(),
            "phonedriver-0.1.0-ab",
            me,
            CrashPush::Off,
            None,
        );
        let out = std::process::Command::new("sh")
            .arg("-c")
            .arg(&command)
            .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
            .output()
            .unwrap();
        let calls = std::fs::read_to_string(&log)
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect();
        (
            out.status.code().unwrap(),
            String::from_utf8_lossy(&out.stdout).trim().to_string(),
            calls,
        )
    }

    #[cfg(unix)]
    #[test]
    fn a_live_agent_another_daemon_owns_is_not_killed() {
        let (code, out, calls) =
            run_start_command(Some("pid=4242 host=other"), true, "pid=7 host=mine", JAR);
        assert_eq!(code, OWNED, "{out}");
        assert_eq!(out, "owned pid=4242 host=other");
        assert!(calls.is_empty(), "{calls:?}");
    }

    #[cfg(unix)]
    #[test]
    fn a_jar_that_lost_bytes_is_asked_for_again_and_a_whole_one_that_fails_is_not() {
        for (jar, expected) in [
            (&JAR[..0], JAR_MISSING),
            (&JAR[..JAR.len() / 2], JAR_MISSING),
            (JAR, 1),
        ] {
            let (code, out, _) = run_start_command(None, false, "pid=7 host=mine", jar);
            assert_eq!(code, expected, "{} bytes: {out}", jar.len());
        }
    }

    #[test]
    fn the_owner_file_names_this_computer_by_a_hash_and_not_by_its_name() {
        let me = owner();
        assert!(!me.contains(&host_name()), "{me}");
        let host = me.split_once(" host=").unwrap().1;
        assert!(
            host.len() == 16 && host.chars().all(|c| c.is_ascii_hexdigit()),
            "{me}"
        );
        let lines = vec![format!("owned pid=4242 host={host}")];
        let e = not_ready(Some(OWNED), false, READY_TIMEOUT, &lines, "emulator-5556");
        assert!(
            e.hint().contains("`kill 4242` on this computer"),
            "{}",
            e.hint()
        );
        let lines = vec!["owned pid=4242 host=0123456789abcdef".to_string()];
        let e = not_ready(Some(OWNED), false, READY_TIMEOUT, &lines, "emulator-5556");
        assert!(e.hint().contains("on another computer"), "{}", e.hint());
    }

    #[test]
    fn an_agent_that_finds_no_accessibility_service_says_the_system_is_not_up_and_to_wait() {
        let seen = "java.lang.reflect.InvocationTargetException
\tat java.lang.reflect.Method.invoke(Native Method)
\tat dev.phonedriver.agent.Accessibility.connect(Accessibility.java:50)
\tat dev.phonedriver.agent.Main.run(Main.java:59)
Caused by: java.lang.NullPointerException: Attempt to invoke interface method 'void android.view.accessibility.IAccessibilityManager.registerUiTestAutomationService(android.os.IBinder, android.accessibilityservice.IAccessibilityServiceClient, android.accessibilityservice.AccessibilityServiceInfo, int, int)' on a null object reference
\tat android.app.UiAutomationConnection.registerUiTestAutomationServiceLocked(UiAutomationConnection.java:689)
\t... 6 more";
        let lines: Vec<String> = seen.lines().map(str::to_string).collect();
        let e = not_ready(Some(1), false, READY_TIMEOUT, &lines, "emulator-5554");
        assert!(matches!(e, Error::Refused { .. }), "{e:?}");
        let text = e.to_string();
        assert!(
            text.contains("accessibility service is not running on emulator-5554")
                && text.contains("Wait 30 seconds"),
            "{text}"
        );
        assert!(!text.contains("UiAutomationConnection"), "{text}");
    }

    const TOKEN: &str = "0123456789abcdef";
    const SERIAL: &str = "fake-1";
    const NAME: &str = "phonedriver-test-0000";
    /// How long the agent holds its hello, so that it is a slow link and the video stream is asked for its slow numbers.
    const HELD: Duration = Duration::from_millis(150);

    fn hello_reply() -> Value {
        json!({
            "id": 0,
            "ok": true,
            "api": 34,
            "model": "Fake phone",
            "density": 2.0,
            "display": {"w": 1080, "h": 2400, "rotation": 0},
        })
    }

    fn launched() -> Arc<Launched> {
        Arc::new(Launched {
            name: NAME.into(),
            token: TOKEN.into(),
            log: AgentLog::default(),
            crash_push: false,
            way: SERIAL.into(),
            drain: tokio::spawn(std::future::pending::<()>()),
        })
    }

    /// Everything the peer saw, in the order it saw it, so that a test can say which came first.
    #[derive(Clone, Default)]
    struct Seen {
        notes: Arc<Mutex<Vec<String>>>,
        added: Arc<tokio::sync::Notify>,
    }

    impl Seen {
        fn note(&self, what: impl Into<String>) {
            self.notes
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(what.into());
            self.added.notify_waiters();
        }

        fn at(&self, what: &str) -> usize {
            let all = self.all();
            all.iter()
                .position(|s| s == what)
                .unwrap_or_else(|| panic!("`{what}` was not seen: {all:?}"))
        }

        fn all(&self) -> Vec<String> {
            self.notes.lock().unwrap_or_else(|e| e.into_inner()).clone()
        }

        /// Waits until the peer has seen `what`, which is what says a later note has happened without a sleep.
        async fn saw(&self, what: &str) {
            loop {
                let waiting = self.added.notified();
                tokio::pin!(waiting);
                waiting.as_mut().enable();
                if self.all().iter().any(|s| s == what) {
                    return;
                }
                waiting.await;
            }
        }
    }

    /// A stand-in that is the adb server and the agent at once: it answers the host's own requests, each costing
    /// `cost`, and then speaks the agent's on the same connection. The control stream's hello is answered with
    /// `hello`, or the connection is dropped instead when it is `None`, and it is held until the second stream's
    /// connection has been attached or `wait` has passed, whichever is first.
    struct Peer {
        addr: String,
        seen: Seen,
    }

    impl Peer {
        async fn start(hello: Option<Value>, cost: Duration, wait: Duration) -> Peer {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap().to_string();
            let seen = Seen::default();
            let attached = Arc::new(tokio::sync::Notify::new());
            let (mine, hello) = (seen.clone(), Arc::new(hello));
            tokio::spawn(async move {
                let mut streams = 0;
                while let Ok((s, _)) = listener.accept().await {
                    streams += 1;
                    let (seen, attached, hello) = (mine.clone(), attached.clone(), hello.clone());
                    tokio::spawn(async move {
                        serve(
                            s,
                            streams == 1,
                            cost,
                            wait,
                            hello.as_ref().clone(),
                            seen,
                            attached,
                        )
                        .await
                    });
                }
            });
            Peer { addr, seen }
        }
    }

    fn seen_frame(seen: &Seen, kind: u8, body: &str) {
        seen.note(format!("stream {} {body}", kind as char));
    }

    /// The host's two requests for one stream, then the agent's side of it. The hello is held until the other
    /// stream's connection has been attached: a host that opens the second stream afterwards waits that out here.
    async fn serve(
        mut s: tokio::net::TcpStream,
        control: bool,
        cost: Duration,
        wait: Duration,
        hello: Option<Value>,
        seen: Seen,
        attached: Arc<tokio::sync::Notify>,
    ) {
        let Some(first) = read_request(&mut s).await else {
            return;
        };
        assert_eq!(first, format!("host:transport:{SERIAL}"));
        if !control {
            seen.note("the second stream's connection was attached");
            attached.notify_one();
        }
        tokio::time::sleep(cost).await;
        s.write_all(b"OKAY").await.unwrap();
        let Some(second) = read_request(&mut s).await else {
            seen.note("the connection went after the device was attached");
            return;
        };
        assert_eq!(second, format!("localabstract:{NAME}"));
        tokio::time::sleep(cost).await;
        s.write_all(b"OKAY").await.unwrap();
        let Some((kind, body)) = read_kind_and_frame(&mut s).await else {
            return;
        };
        seen_frame(&seen, kind, &body);
        if !control {
            return;
        }
        let overlapped = tokio::time::timeout(wait, attached.notified())
            .await
            .is_ok();
        seen.note(match overlapped {
            true => "the second stream was attached before the hello was answered",
            false => "the second stream was attached after the hello was answered",
        });
        tokio::time::sleep(HELD).await;
        let Some(reply) = hello else {
            seen.note("the control stream went without a hello");
            return;
        };
        write_frame_to(&mut s, &reply).await;
        seen.note("the hello was answered");
        if let Some(body) = read_frame_body(&mut s).await {
            seen.note(format!("after the hello: {body}"));
        }
    }

    async fn read_request(s: &mut tokio::net::TcpStream) -> Option<String> {
        let mut len = [0u8; 4];
        s.read_exact(&mut len).await.ok()?;
        let n = usize::from_str_radix(std::str::from_utf8(&len).ok()?, 16).ok()?;
        let mut buf = vec![0u8; n];
        s.read_exact(&mut buf).await.ok()?;
        String::from_utf8(buf).ok()
    }

    async fn read_kind_and_frame(s: &mut tokio::net::TcpStream) -> Option<(u8, String)> {
        let mut kind = [0u8; 1];
        s.read_exact(&mut kind).await.ok()?;
        Some((kind[0], read_frame_body(s).await?))
    }

    async fn read_frame_body(s: &mut tokio::net::TcpStream) -> Option<String> {
        let mut len = [0u8; 4];
        s.read_exact(&mut len).await.ok()?;
        let mut body = vec![0u8; u32::from_be_bytes(len) as usize];
        s.read_exact(&mut body).await.ok()?;
        String::from_utf8(body).ok()
    }

    async fn write_frame_to(s: &mut tokio::net::TcpStream, v: &Value) {
        let mut msg = vec![0u8; 4];
        serde_json::to_writer(&mut msg, v).unwrap();
        let n = (msg.len() - 4) as u32;
        msg[..4].copy_from_slice(&n.to_be_bytes());
        s.write_all(&msg).await.unwrap();
    }

    #[allow(clippy::result_large_err)]
    async fn connect(peer: &Peer) -> std::result::Result<Agent, (bool, Error)> {
        let adb = Adb::with_addr(&peer.addr).answering_within(Duration::from_secs(5));
        Agent::open(&adb, SERIAL, launched(), DisplayMode::Main, None, None)
            .await
            .map_err(|failed| (failed.unreachable, failed.error))
    }

    async fn refused(peer: &Peer) -> (bool, Error) {
        match connect(peer).await {
            Ok(_) => panic!("the connect was expected to fail"),
            Err(failed) => failed,
        }
    }

    fn frame_text(v: &Value) -> String {
        serde_json::to_string(v).unwrap()
    }

    #[tokio::test]
    async fn the_video_streams_connection_is_attached_while_the_control_stream_waits_for_its_hello()
    {
        let peer = Peer::start(Some(hello_reply()), Duration::ZERO, Duration::from_secs(2)).await;
        let agent = connect(&peer).await.unwrap();
        assert_eq!(agent.hello.model, "Fake phone");
        assert_eq!(agent.hello.display.w, 1080);
        let hello = format!(
            "stream C {}",
            frame_text(&json!({"id": 0, "op": "hello", "version": VERSION, "token": TOKEN}))
        );
        let video = format!(
            "stream V {}",
            frame_text(&json!({
                "token": TOKEN,
                "bit_rate": 400_000,
                "fps": 10,
                "max_size": 1280,
            }))
        );
        let early = "the second stream was attached before the hello was answered";
        peer.seen.saw(&video).await;
        let all = peer.seen.all();
        assert!(all.contains(&hello), "{all:?}");
        assert!(all.iter().any(|s| s == early), "{all:?}");
        assert!(
            all.iter().filter(|s| s.starts_with("stream ")).count() == 2,
            "each stream is opened once: {all:?}"
        );
        assert!(peer.seen.at(early) < peer.seen.at(&video), "{all:?}");
    }

    #[tokio::test]
    async fn a_refused_hello_drops_the_attached_connection_and_still_says_goodbye() {
        let refusal = json!({"id": 0, "ok": false, "error": "lane in use: the phone's own screen"});
        let peer = Peer::start(Some(refusal), Duration::ZERO, Duration::from_secs(2)).await;
        let (unreachable, error) = refused(&peer).await;
        assert!(
            !unreachable,
            "a refusal is not a device to try again: {error}"
        );
        assert!(matches!(error, Error::Refused { .. }), "{error:?}");
        assert_eq!(
            error.to_string(),
            "lane the phone's own screen of this device is already open from this daemon"
        );
        let goodbye = format!(
            "after the hello: {}",
            frame_text(&json!({"id": 0, "op": "bye"}))
        );
        peer.seen.saw(&goodbye).await;
        let all = peer.seen.all();
        assert!(
            all.contains(&"the second stream's connection was attached".to_string()),
            "{all:?}"
        );
        assert!(!all.iter().any(|s| s.starts_with("stream V")), "{all:?}");
    }

    #[tokio::test]
    async fn an_agent_that_goes_without_answering_hello_is_unreachable_and_not_a_refusal() {
        let peer = Peer::start(None, Duration::ZERO, Duration::from_secs(2)).await;
        let (unreachable, error) = refused(&peer).await;
        assert!(
            unreachable,
            "a connection that ended is tried again: {error}"
        );
        let text = error.to_string();
        assert!(
            text.starts_with("connection error: no hello from the agent ("),
            "{text}"
        );
        assert!(text.contains("; agent log: "), "{text}");
        assert!(
            !peer.seen.all().iter().any(|s| s.starts_with("stream V")),
            "{:?}",
            peer.seen.all()
        );
    }
}
