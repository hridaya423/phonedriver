//! Android devices through the adb server.

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use phonedriver_android::adb::{Adb, AdbDevice, DeviceState};
use phonedriver_android::avd::{self, Avd};
use phonedriver_android::device::AndroidDevice;
use phonedriver_android::identity::{self, Tether, is_network};
use phonedriver_core::device::{Capabilities, Device, DisplayMode, lane_of};
use phonedriver_core::error::{DeviceSummary, Error};
use phonedriver_core::render::plural;
use tokio::sync::watch;

use super::progress::after_a_second;
use super::transports::{Link, Phones, Proof};
use super::{Asked, Booted, DeviceSource, Forked, Listed, named, names};

type OsKey = (String, Option<u32>);

/// The emulator sets this property to the name of the AVD it was started with.
const AVD_NAME: &str = "getprop ro.boot.qemu.avd_name";

/// `DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP`: the emulator keeps running when the daemon that started it exits.
#[cfg(windows)]
const DETACHED: u32 = 0x0000_0008 | 0x0000_0200;

#[derive(Default)]
struct Tracked {
    devices: Option<Vec<AdbDevice>>,
    running: bool,
}

/// A read that failed is asked again after this: a phone that was still booting was listed with no version, and twice
/// over USB and Wi-Fi, for as long as it stayed connected.
const RETRY_FAILED: Duration = Duration::from_secs(2);

/// How long one device is waited for when a listing reads from it. An emulator that is going away accepts the command
/// and answers nothing, and one such held every command that had to list the devices (decision D695).
const DEVICE_WAIT: Duration = Duration::from_secs(5);

/// A device that answered nothing is not asked again for this long: asking costs the whole of `DEVICE_WAIT`.
const RETRY_SILENT: Duration = Duration::from_secs(30);
/// How often a call that waits on a device with several connections looks whether the one in use still answers.
const STALL_LOOK: Duration = Duration::from_secs(2);
/// How often a held device with several connections looks for one that came back and is not yet shown to be its own.
const TEND_LOOK: Duration = Duration::from_secs(2);
/// How long the connection in use may leave a shell unanswered after another connection of the phone answered one.
/// Seen on an API 37 emulator behind a proxy that stopped passing bytes: a snapshot waited 150 s and more with the
/// emulator's own connection idle beside it.
const SILENT_FOR: Duration = Duration::from_secs(3);
/// How long a call that names a connection over the network, not yet shown to be any device's, waits for the others
/// to say who they are. One that answers nothing is not waited for past this (decision D696).
const TWIN_WAIT: Duration = Duration::from_secs(1);

/// How long the adb server is waited for when it lists devices, `adb start-server` included.
const SERVER_WAIT: Duration = Duration::from_secs(15);

async fn over(mut reads: Vec<watch::Receiver<()>>) {
    for read in &mut reads {
        while read.changed().await.is_ok() {}
    }
}

async fn answered<T>(
    who: &str,
    wait: Duration,
    ask: impl Future<Output = Result<T, Error>>,
) -> Result<T, Error> {
    tokio::time::timeout(wait, ask).await.unwrap_or_else(|_| {
        Err(Error::Transport {
            detail: format!("{who} did not answer in {} s", wait.as_secs()),
        })
    })
}

#[derive(Clone)]
enum Answer {
    Said(String),
    Failed,
    Silent,
}

/// What each connection's read gave, and from when a read that gave nothing is to be made again.
#[derive(Default)]
struct Reads {
    kept: Mutex<HashMap<OsKey, (Answer, Instant)>>,
    under_way: Mutex<HashMap<OsKey, watch::Receiver<()>>>,
}

impl Reads {
    fn map(&self) -> MutexGuard<'_, HashMap<OsKey, (Answer, Instant)>> {
        self.kept.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Starts a read of `k` for `DEVICE_WAIT`, in a task that outlives the caller, unless its answer is kept or one
    /// is under way. A device that answers nothing is marked in `also`. The result closes when the read is over.
    fn start<F>(
        self: &Arc<Self>,
        k: OsKey,
        ask: F,
        also: &Arc<Reads>,
    ) -> Option<watch::Receiver<()>>
    where
        F: Future<Output = Result<String, Error>> + Send + 'static,
    {
        if self.kept(&k).is_some() {
            return None;
        }
        let mut under_way = self.under_way.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(over) = under_way.get(&k) {
            return Some(over.clone());
        }
        let (done, over) = watch::channel(());
        under_way.insert(k.clone(), over.clone());
        let (reads, also) = (self.clone(), also.clone());
        tokio::spawn(async move {
            match tokio::time::timeout(DEVICE_WAIT, ask).await {
                Ok(Ok(v)) => reads.keep(k.clone(), Answer::Said(v)),
                Ok(Err(_)) => reads.keep(k.clone(), Answer::Failed),
                Err(_) => {
                    reads.keep(k.clone(), Answer::Silent);
                    also.keep(k.clone(), Answer::Silent);
                }
            }
            let mut under_way = reads.under_way.lock().unwrap_or_else(|e| e.into_inner());
            under_way.remove(&k);
            drop(done);
        });
        Some(over)
    }

    /// The kept answer, or `None` when the read is to be made: never made, or failed long enough ago.
    fn kept(&self, k: &OsKey) -> Option<Answer> {
        match self.map().get(k) {
            Some((a @ Answer::Said(_), _)) => Some(a.clone()),
            Some((a, again)) if Instant::now() < *again => Some(a.clone()),
            _ => None,
        }
    }

    fn keep(&self, k: OsKey, answer: Answer) {
        let again_in = match answer {
            Answer::Said(_) => Duration::ZERO,
            Answer::Failed => RETRY_FAILED,
            Answer::Silent => RETRY_SILENT,
        };
        let mut map = self.map();
        map.retain(|old, _| old.0 != k.0 || old.1 == k.1);
        map.insert(k, (answer, Instant::now() + again_in));
    }

    /// Reads from each device of `keys` whose answer is not kept, all at once, each for `DEVICE_WAIT`. Returns the
    /// ones that answered nothing.
    async fn read<F>(
        &self,
        keys: impl Iterator<Item = OsKey>,
        ask: impl Fn(String) -> F,
    ) -> Vec<OsKey>
    where
        F: Future<Output = Result<String, Error>> + Send + 'static,
    {
        let mut asked = tokio::task::JoinSet::new();
        for k in keys.filter(|k| self.kept(k).is_none()) {
            let reply = tokio::time::timeout(DEVICE_WAIT, ask(k.0.clone()));
            asked.spawn(async move { (k, reply.await) });
        }
        let mut silent = Vec::new();
        while let Some(Ok((k, answer))) = asked.join_next().await {
            match answer {
                Ok(Ok(v)) => self.keep(k, Answer::Said(v)),
                Ok(Err(_)) => self.keep(k, Answer::Failed),
                Err(_) => {
                    silent.push(k.clone());
                    self.keep(k, Answer::Silent);
                }
            }
        }
        silent
    }

    fn forget(&self, serial: &str) {
        self.map().retain(|k, _| k.0 != serial);
    }

    fn get(&self, k: &OsKey) -> Option<String> {
        match self.map().get(k) {
            Some((Answer::Said(v), _)) => Some(v.clone()),
            _ => None,
        }
    }

    /// Whether the last read of the device with this serial got no reply and is not yet due again.
    fn silent(&self, serial: &str) -> bool {
        self.map().iter().any(|(k, (a, again))| {
            k.0 == serial && matches!(a, Answer::Silent) && Instant::now() < *again
        })
    }
}

fn silence(serial: &str) -> String {
    format!(
        "{serial} did not answer `adb shell` within {} s and is not asked again for {} s",
        DEVICE_WAIT.as_secs(),
        RETRY_SILENT.as_secs()
    )
}

/// The shell each connection that may share a device was asked who it is in, by its name.
#[derive(Clone, Default)]
struct Tethers(Arc<Mutex<HashMap<String, Arc<Tether>>>>);

impl Tethers {
    fn map(&self) -> MutexGuard<'_, HashMap<String, Arc<Tether>>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn of(&self, connection: &str) -> Option<Arc<Tether>> {
        self.map().get(connection).cloned()
    }

    async fn answers(&self, connection: &str) -> bool {
        match self.of(connection) {
            Some(tether) => tether.answers(SILENT_FOR).await,
            None => false,
        }
    }
}

pub struct AdbSource {
    adb: Adb,
    tracked: Arc<Mutex<Tracked>>,
    os: Arc<Reads>,
    hardware: Reads,
    identities: Arc<Reads>,
    tethers: Tethers,
    phones: Phones,
    avd_names: Reads,
    avd_home: Option<std::path::PathBuf>,
    emulator: Option<std::path::PathBuf>,
    home: Option<std::path::PathBuf>,
    reserved: Arc<Mutex<std::collections::BTreeSet<u16>>>,
}

impl AdbSource {
    pub fn from_env(home: &std::path::Path) -> AdbSource {
        AdbSource::new(Adb::from_env(home)).with_home(home.to_path_buf())
    }

    pub fn new(adb: Adb) -> AdbSource {
        AdbSource {
            adb,
            tracked: Arc::default(),
            os: Arc::default(),
            hardware: Reads::default(),
            identities: Arc::default(),
            tethers: Tethers::default(),
            phones: Phones::default(),
            avd_names: Reads::default(),
            avd_home: None,
            emulator: None,
            home: None,
            reserved: Arc::default(),
        }
    }

    /// Reads the AVDs from `home` instead of the folder the environment names.
    pub fn with_avd_home(mut self, home: std::path::PathBuf) -> AdbSource {
        self.avd_home = Some(home);
        self
    }

    /// The daemon's home, whose `forks.json` names the emulators that are forks.
    pub fn with_home(mut self, home: std::path::PathBuf) -> AdbSource {
        self.home = Some(home);
        self
    }

    /// Starts emulators with `program` instead of the `emulator` of the SDK the environment names.
    pub fn with_emulator(mut self, program: std::path::PathBuf) -> AdbSource {
        self.emulator = Some(program);
        self
    }

    /// The daemon resolves a device on every request, and a `host:devices-l` round trip each time is part of the
    /// bare tap's latency, so the list is kept current from adb's `track-devices` stream; until the stream is up
    /// (and after it drops) a request asks the server directly.
    async fn devices(&self) -> Result<Vec<AdbDevice>, Error> {
        let start = {
            let mut t = self.tracked.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(d) = &t.devices {
                return Ok(d.clone());
            }
            !std::mem::replace(&mut t.running, true)
        };
        if start {
            let (adb, tracked) = (self.adb.clone(), self.tracked.clone());
            tokio::spawn(async move {
                if let Ok(mut tracker) = adb.track_devices().await {
                    while let Ok(list) = tracker.next().await {
                        tracked.lock().unwrap_or_else(|e| e.into_inner()).devices = Some(list);
                    }
                }
                let mut t = tracked.lock().unwrap_or_else(|e| e.into_inner());
                t.devices = None;
                t.running = false;
            });
        }
        answered("the adb server", SERVER_WAIT, self.adb.devices()).await
    }
}

fn link(d: &AdbDevice) -> Link {
    (d.serial.clone(), d.transport_id)
}

fn android(serial: &str) -> String {
    format!("android:{serial}")
}

impl AdbSource {
    /// Forgets what was learned over a connection: it is shown anew or not at all.
    fn forget(&self, connection: &str) {
        self.tethers.map().remove(connection);
        for reads in [
            &*self.identities,
            &*self.os,
            &self.hardware,
            &self.avd_names,
        ] {
            reads.forget(connection);
        }
        self.phones.lost(connection);
    }

    /// Forgets every connection whose tether ended: it went, or adb took it up again, maybe under the same transport
    /// id and reaching another device.
    fn sweep(&self) {
        let lost: Vec<String> = self
            .tethers
            .map()
            .iter()
            .filter(|(_, t)| t.lost())
            .map(|(name, _)| name.clone())
            .collect();
        for connection in lost {
            self.forget(&connection);
        }
    }

    /// A device `refused` says yes to is left out before anything is asked of it. Of the others, only those `asked`
    /// covers are asked their system (`os` is one `getprop` round trip per device the first time), and only for what
    /// `identify` covers are connections that may be one device asked who they are (decision D817). A device with
    /// several connections is listed once.
    async fn listed(
        &self,
        refused: &(dyn for<'x> Fn(&'x str) -> bool + Sync),
        asked: Asked<'_>,
        identify: Asked<'_>,
    ) -> Result<Vec<Listed>, Error> {
        let model = |d: &AdbDevice| d.model.clone().unwrap_or_else(|| "unknown".into());
        self.sweep();
        let devices: Vec<AdbDevice> = self
            .devices()
            .await?
            .into_iter()
            .filter(|d| d.state == DeviceState::Device && !refused(&android(&d.serial)))
            .collect();
        if identify != Asked::Nothing {
            self.identify(&devices, identify).await;
        }
        let devices = self.folded(devices);
        let adb = self.adb.clone();
        self.os
            .read(
                devices
                    .iter()
                    .filter(|(name, d)| asked.covers(&android(name), &model(d)))
                    .map(|(_, d)| link(d)),
                |serial| {
                    let adb = adb.clone();
                    async move { adb.os_label(&serial).await }
                },
            )
            .await;
        Ok(devices
            .into_iter()
            .map(|(name, d)| Listed {
                os: self.os.get(&link(&d)),
                id: android(&name),
                model: model(&d),
                tier: "agent".into(),
                capabilities: Capabilities::all(),
            })
            .collect())
    }

    /// Asks the connections that may share a device with one `identify` means who they are, and has each pair that
    /// answers alike shown to be one running device or two. Where no connection is over the network and none is
    /// already known to share a device, nothing is asked.
    async fn identify(&self, devices: &[AdbDevice], identify: Asked<'_>) {
        let several = devices.len() > 1 && devices.iter().any(|d| is_network(&d.serial));
        if !several && !devices.iter().any(|d| self.phones.known(&d.serial)) {
            return;
        }
        let aliases = self.phones.aliases();
        let meant = |d: &AdbDevice| {
            let model = d.model.as_deref().unwrap_or("unknown");
            identify.covers(&android(&d.serial), model)
                || aliases.iter().any(|(id, others)| {
                    let all = || std::iter::once(id).chain(others);
                    all().any(|n| *n == d.serial)
                        && all().any(|n| identify.covers(&android(n), model))
                })
        };
        if !devices.iter().any(&meant) {
            return;
        }
        let over_the_network = devices.iter().any(|d| meant(d) && is_network(&d.serial));
        let unshown: Vec<&AdbDevice> = devices
            .iter()
            .filter(|d| meant(d) && self.phones.of(&link(d)).is_none())
            .collect();
        // The named connections are waited for. Another is waited for, briefly, only while it may be what a named one
        // that is shown to be no device's yet goes by: a connection over the network, or a name already used.
        let may_be_twins = |d: &AdbDevice| {
            unshown.iter().any(|m| {
                is_network(&m.serial) || (is_network(&d.serial) && self.phones.seen(&d.serial))
            })
        };
        let (mut named_reads, mut twin_reads) = (Vec::new(), Vec::new());
        for d in devices {
            let ask = meant(d)
                || self.phones.known(&d.serial)
                || (several && (over_the_network || is_network(&d.serial)));
            if !ask {
                continue;
            }
            let (adb, tethers, serial) = (self.adb.clone(), self.tethers.clone(), d.serial.clone());
            let read = async move {
                let tether = adb.tether(&serial).await?;
                let said = tether.said().to_string();
                tethers.map().insert(serial, Arc::new(tether));
                Ok(said)
            };
            let under_way = self.identities.start(link(d), read, &self.os);
            if meant(d) {
                named_reads.extend(under_way);
            } else if may_be_twins(d) {
                twin_reads.extend(under_way);
            }
        }
        over(named_reads).await;
        let _ = tokio::time::timeout(TWIN_WAIT, over(twin_reads)).await;
        let live: Vec<_> = devices
            .iter()
            .map(|d| {
                let said = self.identities.get(&link(d));
                (link(d), said.as_deref().and_then(identity::parse))
            })
            .collect();
        let named: Vec<&str> = devices
            .iter()
            .filter(|d| meant(d))
            .map(|d| d.serial.as_str())
            .collect();
        let mut witnesses = tokio::task::JoinSet::new();
        for (a, b) in self.phones.unproven(&live) {
            if !named.contains(&a.0.as_str()) && !named.contains(&b.0.as_str()) {
                continue;
            }
            let (adb, tethers) = (self.adb.clone(), self.tethers.clone());
            witnesses.spawn(async move {
                let proof = tokio::time::timeout(DEVICE_WAIT, adb.same_running(&a.0, &b.0)).await;
                let same = proof.ok()?.ok()?;
                // What the witness showed is of what each said, only if neither connection was taken up in between.
                (tethers.answers(&a.0).await && tethers.answers(&b.0).await).then_some(Proof {
                    a,
                    b,
                    same,
                })
            });
        }
        let mut proofs = Vec::new();
        while let Some(done) = witnesses.join_next().await {
            proofs.extend(done.ok().flatten());
        }
        self.phones.learn(&live, proofs);
    }

    /// Each device once, under its name, as the connection it is best reached over.
    fn folded(&self, devices: Vec<AdbDevice>) -> Vec<(String, AdbDevice)> {
        let mut out: Vec<(String, AdbDevice)> = Vec::new();
        for d in &devices {
            match self.phones.of(&link(d)) {
                Some(name) => {
                    if out.iter().any(|(n, _)| *n == name) {
                        continue;
                    }
                    let best = self
                        .phones
                        .ways(&name)
                        .iter()
                        .find_map(|w| devices.iter().find(|d| d.serial == *w))
                        .unwrap_or(d);
                    out.push((name, best.clone()));
                }
                None => {
                    let taken = devices.iter().any(|o| {
                        o.serial != d.serial
                            && self.phones.of(&link(o)).is_some_and(|n| n == d.serial)
                    });
                    if !taken {
                        out.push((d.serial.clone(), d.clone()));
                    }
                }
            }
        }
        out
    }

    /// The names the server lists now, asked of it: the tracked list may not yet know of a connection that has just
    /// gone.
    async fn listed_by_the_server(&self) -> Vec<String> {
        answered("the adb server", SERVER_WAIT, self.adb.devices())
            .await
            .unwrap_or_default()
            .into_iter()
            .filter(|d| d.state == DeviceState::Device)
            .map(|d| d.serial)
            .collect()
    }

    /// Returns once `way` is silent while another connection of the phone `name` answers; both are asked at once, so
    /// a device that is slow on every connection is not given up (decision D823).
    async fn silent_beside(&self, name: &str, way: &str) {
        loop {
            tokio::time::sleep(STALL_LOOK).await;
            self.sweep();
            let mut others = self.phones.members(name);
            others.retain(|other| other != way);
            if others.is_empty() {
                continue;
            }
            let listed = self.listed_by_the_server().await;
            others.retain(|other| listed.contains(other));
            let mine = self.adb.shell(way, "true");
            let another = async {
                for other in &others {
                    let asked = tokio::time::timeout(SILENT_FOR, self.adb.shell(other, "true"));
                    if matches!(asked.await, Ok(Ok(_))) {
                        return true;
                    }
                }
                false
            };
            tokio::pin!(mine);
            tokio::select! {
                _ = &mut mine => continue,
                answered = another => if !answered {
                    continue;
                }
            }
            if tokio::time::timeout(SILENT_FOR, mine).await.is_err() {
                self.phones.silenced(name, way);
                eprintln!(
                    "{way} stopped answering while another connection of android:{name} answers"
                );
                return;
            }
        }
    }

    /// The connections the device named `name` can be opened on now, the one to try first first.
    async fn ways_now(&self, name: &str) -> Vec<String> {
        let listed = self.devices().await.unwrap_or_default();
        self.sweep();
        let mut ways = self.phones.ways(name);
        ways.retain(|w| {
            listed
                .iter()
                .any(|d| d.serial == *w && d.state == DeviceState::Device)
        });
        if ways.is_empty() {
            ways.push(name.to_string());
        }
        ways
    }
}

fn env(name: &str) -> Option<std::ffi::OsString> {
    std::env::var_os(name)
}

fn summary(avd: &Avd, id: String) -> DeviceSummary {
    DeviceSummary {
        id,
        model: avd.name.clone(),
        os: match &avd.api {
            Some(api) => format!("Android API {}", api.trim_end_matches(".0")),
            None => String::new(),
        },
    }
}

/// The first `n` console ports from 5554 that no emulator adb knows has and on which `free` says nothing listens. An
/// emulator takes an even port for its console and the next one for adb, and adb names it `emulator-<console port>`.
fn free_ports(devices: &[AdbDevice], n: usize, free: impl Fn(u16) -> bool) -> Vec<u16> {
    (5554..=5584u16)
        .step_by(2)
        .filter(|port| {
            !devices
                .iter()
                .any(|d| d.serial == format!("emulator-{port}"))
                && free(*port)
                && free(port + 1)
        })
        .take(n)
        .collect()
}

fn unbound(port: u16) -> bool {
    std::net::TcpListener::bind(("127.0.0.1", port)).is_ok()
}

/// The emulator's last line with words, without its colours and terminal titles, and for a fork what to do when it
/// refused a second instance of the AVD: it runs one beside another only when both were started `-read-only` (seen
/// on emulator 36 with API 37).
fn last_said(log: &str, fork: bool) -> String {
    let mut plain = String::new();
    let mut chars = log.chars();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            plain.push(c);
            continue;
        }
        match chars.next() {
            Some('[') => {
                chars.by_ref().find(|c| c.is_ascii_alphabetic());
            }
            Some(']') => {
                while let Some(c) = chars.next() {
                    if c == '\u{7}' {
                        break;
                    }
                    if c == '\u{1b}' {
                        chars.next();
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    let Some(last) = plain.lines().rev().map(str::trim).find(|l| !l.is_empty()) else {
        return "it printed nothing".into();
    };
    let last = last.split_whitespace().collect::<Vec<_>>().join(" ");
    if fork && last.contains("-read-only") {
        format!(
            "{last} A fork runs read-only, and an emulator started without -read-only keeps every other one of its AVD off: fork it with `--stop`, which stops it first, fork the AVD while it is off (`fork avd:<name>`), or start it with PHONEDRIVER_EMULATOR_ARGS=-read-only"
        )
    } else {
        last
    }
}

/// What a fork's emulator is started with (decision D1140): `-read-only` opens the AVD's disks without writing them,
/// so that it runs beside the AVD's own emulator and others of its forks, and `-no-snapshot-save` keeps it from saving
/// its state into the AVD's snapshots when it stops.
const FORK_FLAGS: [&str; 2] = ["-read-only", "-no-snapshot-save"];

/// How long `unfork` waits for adb to stop listing an emulator its console was told to kill.
const STOP_WAIT: Duration = Duration::from_secs(30);

/// How long `fork --stop` waits for the AVD's lock files to go after its emulator left adb's list: the emulator saves
/// its quickboot snapshot as it exits, and a read-only copy started before it is done reads it half written.
const UNLOCK_WAIT: Duration = Duration::from_secs(15);

/// How long an emulator this daemon started may take to boot Android before it is stopped as hung. Read-only forks of
/// an API 37 tablet AVD booted in 69 and 84 s on win-pc beside five running emulators.
const BOOT_WAIT: Duration = Duration::from_secs(300);

const BOOT_ID: &str = "cat /proc/sys/kernel/random/boot_id";

/// An emulator this daemon started, until it has booted.
struct Starting {
    serial: String,
    child: std::process::Child,
    log: std::path::PathBuf,
    began: Instant,
    fork: bool,
}

/// Console ports chosen for emulators this daemon is starting, which adb does not list and which nothing may listen
/// on yet; no other start takes them until they are given back on drop.
struct Reserved {
    ports: Vec<u16>,
    set: Arc<Mutex<std::collections::BTreeSet<u16>>>,
}

impl Drop for Reserved {
    fn drop(&mut self) {
        let mut set = self.set.lock().unwrap_or_else(|e| e.into_inner());
        for port in &self.ports {
            set.remove(port);
        }
    }
}

/// Kills the emulator and the processes it started (its QEMU), not only the launcher.
fn kill_tree(child: &mut std::process::Child) {
    #[cfg(unix)]
    let killed = kill_group(child.id());
    #[cfg(windows)]
    let killed = std::process::Command::new("taskkill")
        .args(["/PID", &child.id().to_string(), "/T", "/F"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    #[cfg(not(any(unix, windows)))]
    let killed = false;
    if !killed {
        let _ = child.kill();
    }
}

/// SIGKILL to the process group `launch` started the emulator in (`process_group(0)`: its id is the emulator's).
#[cfg(unix)]
#[allow(unsafe_code)]
fn kill_group(pid: u32) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return false;
    };
    if pid <= 0 {
        return false;
    }
    // SAFETY: kill takes no pointers; a negative pid names the process group, never this daemon's own.
    unsafe { libc::kill(-pid, libc::SIGKILL) == 0 }
}

/// Waits for an emulator's process on a thread of its own, so that one that exits is not left a zombie of the daemon.
fn reap(mut child: std::process::Child) {
    std::thread::spawn(move || {
        let _ = child.wait();
    });
}

impl AdbSource {
    /// The AVDs on this machine, when this machine is where adb's emulators run.
    fn avds(&self) -> Vec<Avd> {
        match self.avd_home.clone().or_else(|| avd::home(&env)) {
            Some(home) if self.adb.is_local() => avd::list(&home),
            _ => Vec::new(),
        }
    }

    /// The serial and AVD name of each running emulator that gave its name.
    async fn running(&self) -> Vec<(String, String)> {
        let emulators: Vec<OsKey> = self
            .devices()
            .await
            .unwrap_or_default()
            .into_iter()
            .filter(|d| d.state == DeviceState::Device && d.serial.starts_with("emulator-"))
            .map(|d| (d.serial, d.transport_id))
            .collect();
        let adb = self.adb.clone();
        self.avd_names
            .read(emulators.iter().cloned(), |serial| {
                let adb = adb.clone();
                async move {
                    let out = adb.shell(&serial, AVD_NAME).await?;
                    match out.stdout_text().trim() {
                        "" => Err(Error::Transport {
                            detail: format!("{serial} gave no AVD name"),
                        }),
                        name => Ok(name.to_string()),
                    }
                }
            })
            .await;
        emulators
            .into_iter()
            .filter_map(|k| Some((k.0.clone(), self.avd_names.get(&k)?)))
            .collect()
    }

    /// The emulators of the AVD `avd` that are not forks, booted or still starting: what `fork --stop` stops (decision
    /// D1163). One that adb does not list as a device yet says its AVD through its console; when that does not answer
    /// either, nothing is stopped, as it may be the AVD's own.
    async fn unforked_of(&self, avd: &str) -> Result<Vec<String>, Error> {
        let forks = match self.home.as_deref() {
            Some(home) => super::forks::android_serials(home)?,
            None => Vec::new(),
        };
        let mut own: Vec<String> = self
            .running()
            .await
            .into_iter()
            .filter(|(serial, name)| name == avd && !forks.contains(serial))
            .map(|(serial, _)| serial)
            .collect();
        for d in self.devices().await? {
            if d.state == DeviceState::Device
                || !d.serial.starts_with("emulator-")
                || forks.contains(&d.serial)
            {
                continue;
            }
            match console_avd(&d.serial).await {
                Ok(name) if name == avd => own.push(d.serial),
                Ok(_) => {}
                Err(why) => {
                    return Err(Error::Refused {
                        detail: format!(
                            "{} is still starting and its console did not say which AVD it runs ({why}), so nothing was stopped; run the fork again once it is up",
                            d.serial
                        ),
                    });
                }
            }
        }
        Ok(own)
    }

    /// Waits until the AVD `avd` has no lock file left, at most `UNLOCK_WAIT`.
    async fn unlocked(&self, avd: &str) {
        let Some(home) = self.avd_home.clone().or_else(|| avd::home(&env)) else {
            return;
        };
        let dir = std::fs::read_to_string(home.join(format!("{avd}.ini")))
            .ok()
            .and_then(|ini| {
                ini.lines()
                    .find_map(|l| l.trim().strip_prefix("path="))
                    .map(std::path::PathBuf::from)
            })
            .unwrap_or_else(|| home.join(format!("{avd}.avd")));
        let locked = || match std::fs::read_dir(&dir) {
            Ok(mut entries) => entries
                .any(|e| e.map_or(true, |e| e.file_name().to_string_lossy().ends_with(".lock"))),
            Err(e) => e.kind() != std::io::ErrorKind::NotFound,
        };
        let until = Instant::now() + UNLOCK_WAIT;
        while locked() && Instant::now() < until {
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }

    /// `running` without the forks: a fork runs its AVD read-only, and the AVD itself is still off.
    async fn running_unforked(&self) -> Result<Vec<(String, String)>, Error> {
        let forks = match self.home.as_deref() {
            Some(home) => super::forks::android_serials(home)?,
            None => Vec::new(),
        };
        let mut running = self.running().await;
        running.retain(|(serial, _)| !forks.contains(serial));
        Ok(running)
    }

    /// The AVDs of `avds` that no running emulator other than a fork says it is.
    async fn off_of(&self, avds: Vec<Avd>) -> Vec<DeviceSummary> {
        if avds.is_empty() {
            return Vec::new();
        }
        let running = match self.running_unforked().await {
            Ok(running) => running,
            Err(e) => {
                eprintln!("{e}: every emulator running counts as its AVD's own");
                self.running().await
            }
        };
        avds.iter()
            .filter(|a| !running.iter().any(|(_, name)| *name == a.name))
            .map(|a| summary(a, format!("avd:{}", a.name)))
            .collect()
    }

    /// The `emulator` program: the one given with `with_emulator`, else the SDK's.
    fn emulator_program(&self, name: &str) -> Result<std::path::PathBuf, Error> {
        let found = match &self.emulator {
            Some(program) => Some(program.clone()).filter(|p| p.is_file()),
            None => avd::emulator(&env),
        };
        found.ok_or_else(|| Error::Refused {
            detail: format!(
                "the `emulator` program that starts {name} was not found; set ANDROID_HOME to the Android SDK"
            ),
        })
    }

    /// The first `n` free console ports (see `free_ports`), held for this start: two starts at once never get the
    /// same port while their emulators have not yet opened it.
    async fn reserve(&self, n: usize) -> Result<Reserved, Error> {
        let devices = self.devices().await?;
        let mut set = self.reserved.lock().unwrap_or_else(|e| e.into_inner());
        let ports = free_ports(&devices, n, |p| !set.contains(&p) && unbound(p));
        set.extend(ports.iter().copied());
        drop(set);
        Ok(Reserved {
            ports,
            set: self.reserved.clone(),
        })
    }

    /// Starts the AVD on a port of its own, so that its serial is known, and waits until Android has booted.
    async fn start(&self, avd: &Avd) -> Result<String, Error> {
        let emulator = self.emulator_program(&avd.name)?;
        let held = self.reserve(1).await?;
        let port = *held.ports.first().ok_or_else(|| Error::Refused {
            detail: "no emulator port is free (5554 to 5584)".into(),
        })?;
        let mut started = self.launch(avd, port, &emulator, false)?;
        if let Err(e) = self.booted(&avd.name, &mut started).await {
            self.undo(vec![started]).await;
            return Err(e);
        }
        let serial = started.serial.clone();
        reap(started.child);
        Ok(serial)
    }

    /// Stops emulators this daemon started for a start that failed. One whose process already ended is left alone:
    /// its console port may be another emulator's by now.
    async fn undo(&self, started: Vec<Starting>) {
        for mut s in started {
            if !matches!(s.child.try_wait(), Ok(Some(_))) && self.stop(&s.serial).await.is_err() {
                kill_tree(&mut s.child);
            }
            reap(s.child);
        }
    }

    /// Starts `emulator` for the AVD on console port `port`, read-only for a fork (`FORK_FLAGS`).
    fn launch(
        &self,
        avd: &Avd,
        port: u16,
        emulator: &std::path::Path,
        fork: bool,
    ) -> Result<Starting, Error> {
        let refused = |detail: String| Error::Refused { detail };
        let serial = format!("emulator-{port}");
        let home = super::socket::home();
        let feed = crate::camera::feed(&home, &serial);
        std::fs::create_dir_all(feed.parent().unwrap_or(&home))
            .and_then(|()| std::fs::write(&feed, crate::camera::blank()))
            .map_err(|e| refused(format!("cannot write {}: {e}", feed.display())))?;
        let log = std::env::temp_dir().join(format!("phonedriver-emulator-{port}.log"));
        let out = std::fs::File::create(&log)
            .map_err(|e| refused(format!("cannot write {}: {e}", log.display())))?;
        let mut cmd = std::process::Command::new(emulator);
        cmd.args(["-avd", &avd.name, "-port", &port.to_string()])
            .args(["-camera-back", &format!("imagefile:{}", feed.display())])
            .args(if fork { &FORK_FLAGS[..] } else { &[] })
            .args(
                std::env::var("PHONEDRIVER_EMULATOR_ARGS")
                    .unwrap_or_default()
                    .split_whitespace(),
            )
            .stdin(std::process::Stdio::null())
            .stderr(out.try_clone().map_err(|e| refused(e.to_string()))?)
            .stdout(out);
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut cmd, DETACHED);
        let child = cmd
            .spawn()
            .map_err(|e| refused(format!("cannot run {}: {e}", emulator.display())))?;
        Ok(Starting {
            serial,
            child,
            log,
            began: Instant::now(),
            fork,
        })
    }

    /// Waits until the emulator has booted Android, and answers its boot id, or why it stopped or did not boot in
    /// `BOOT_WAIT`.
    async fn booted(&self, name: &str, started: &mut Starting) -> Result<String, Error> {
        let serial = &started.serial;
        loop {
            if let Ok(Some(status)) = started.child.try_wait() {
                let said = std::fs::read_to_string(&started.log).unwrap_or_default();
                return Err(Error::Refused {
                    detail: format!(
                        "the emulator for {name} stopped ({status}): {}",
                        last_said(&said, started.fork)
                    ),
                });
            }
            if started.began.elapsed() > BOOT_WAIT {
                return Err(Error::Transport {
                    detail: format!(
                        "the emulator for {name} on {serial} had not booted Android after {} s, so it was stopped; its log is {}",
                        BOOT_WAIT.as_secs(),
                        started.log.display()
                    ),
                });
            }
            let up = self
                .devices()
                .await
                .unwrap_or_default()
                .iter()
                .any(|d| d.serial == *serial && d.state == DeviceState::Device);
            if up
                && let Ok(done) = self.adb.shell(serial, "getprop sys.boot_completed").await
                && done.stdout_text().trim() == "1"
                && let Ok(boot) = self.adb.shell(serial, BOOT_ID).await
                && let Some(boot) =
                    Some(boot.stdout_text().trim().to_string()).filter(|b| !b.is_empty())
            {
                let _ =
                    std::fs::write(crate::camera::marker(&super::socket::home(), serial), &boot);
                return Ok(boot);
            }
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        }
    }

    /// Stops the emulator on `serial` through its console and waits until adb no longer lists it.
    async fn stop(&self, serial: &str) -> Result<(), Error> {
        let transport = |detail: String| Error::Transport { detail };
        let port = phonedriver_android::console::port(serial)
            .filter(|_| self.adb.is_local())
            .ok_or_else(|| Error::Refused {
                detail: format!(
                    "{serial} is not an emulator on this computer, so phonedriver cannot stop it"
                ),
            })?;
        let console = phonedriver_android::console::connect(&format!("127.0.0.1:{port}"))
            .await
            .map_err(transport)?;
        phonedriver_android::console::kill_on(
            console,
            phonedriver_android::console::token().as_deref(),
        )
        .await
        .map_err(transport)?;
        let until = Instant::now() + STOP_WAIT;
        while self.devices().await?.iter().any(|d| d.serial == serial) {
            if Instant::now() > until {
                return Err(transport(format!(
                    "{serial} was told to stop and adb still lists it after {} s",
                    STOP_WAIT.as_secs()
                )));
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        self.avd_names.forget(serial);
        Ok(())
    }

    /// The AVD a fork of `id` starts: the one an emulator says it runs, or the one an `avd:` id names.
    async fn avd_of(&self, id: &str) -> Result<Avd, Error> {
        let refused = |detail: String| Error::Refused { detail };
        let serial = id.strip_prefix("avd:").is_none().then(|| serial_of(id));
        if let Some(serial) = serial
            && !serial.starts_with("emulator-")
        {
            return Err(refused(format!(
                "{serial} is a phone, and a phone cannot be copied: `fork` copies an Android emulator, as its AVD started read-only, or an iOS Simulator"
            )));
        }
        if !self.adb.is_local() {
            return Err(refused(format!(
                "{id} runs where another computer's adb server is, and a fork is started where its AVD is: run phonedriver there"
            )));
        }
        let name = match serial {
            None => id.trim_start_matches("avd:").to_string(),
            Some(serial) => self
                .running()
                .await
                .into_iter()
                .find(|(s, _)| s == serial)
                .map(|(_, name)| name)
                .ok_or_else(|| {
                    refused(format!(
                        "{serial} did not say which AVD it runs (`getprop ro.boot.qemu.avd_name`), so it cannot be copied"
                    ))
                })?,
        };
        let folder = self.avd_home.clone().or_else(|| avd::home(&env));
        self.avds()
            .into_iter()
            .find(|a| a.name == name)
            .ok_or_else(|| {
                refused(match folder {
                    Some(folder) => format!(
                        "{id} runs the AVD {name}, which is not in {}: set ANDROID_AVD_HOME to the folder that holds {name}.ini",
                        folder.display()
                    ),
                    None => format!(
                        "{id} runs the AVD {name}, and no AVD folder was found: set ANDROID_AVD_HOME to the folder that holds {name}.ini"
                    ),
                })
            })
    }
}

#[async_trait]
impl DeviceSource for AdbSource {
    async fn list(&self) -> Result<Vec<Listed>, Error> {
        self.listed(&|_| false, Asked::All, Asked::All).await
    }

    async fn list_asking(
        &self,
        refused: &(dyn for<'x> Fn(&'x str) -> bool + Sync),
        asked: Asked<'_>,
    ) -> Result<Vec<Listed>, Error> {
        self.listed(refused, asked, asked).await
    }

    async fn off(&self) -> Vec<DeviceSummary> {
        self.off_of(self.avds()).await
    }

    async fn off_named(&self, name: &str) -> Vec<DeviceSummary> {
        let mut avds = self.avds();
        avds.retain(|a| named(name, &format!("avd:{}", a.name), &a.name));
        self.off_of(avds).await
    }

    fn unanswered(&self, id: &str) -> Option<String> {
        let device = lane_of(id).0;
        let serial = device.strip_prefix("android:").unwrap_or(device);
        [&self.os, &self.hardware, &self.avd_names]
            .iter()
            .any(|reads| reads.silent(serial))
            .then(|| silence(serial))
    }

    async fn boot(&self, name: &str) -> Result<Option<Booted>, Error> {
        let avds = self.avds();
        let Some(avd) = avds
            .iter()
            .find(|a| named(name, &format!("avd:{}", a.name), &a.name))
        else {
            return Ok(None);
        };
        let running = self.running_unforked().await?;
        let on = running.iter().find(|(_, name)| *name == avd.name);
        let serial = match on {
            Some((serial, _)) => serial.clone(),
            None => self.start(avd).await?,
        };
        Ok(Some(Booted {
            device: summary(avd, format!("android:{serial}")),
            already: on.is_some(),
        }))
    }

    async fn fork_stops(&self, id: &str) -> Result<Vec<String>, Error> {
        let avd = self.avd_of(id).await?;
        Ok(self
            .unforked_of(&avd.name)
            .await?
            .into_iter()
            .map(|serial| format!("android:{serial}"))
            .collect())
    }

    /// Starts one emulator of the AVD of `id` for each name, read-only on ports of their own (decision D1140). With
    /// `stop`, the AVD's own emulators are stopped first, and stay off: one that writes the AVD keeps every read-only
    /// one from starting (decision D1163).
    async fn fork(&self, id: &str, names: &[String], stop: bool) -> Result<Forked, Error> {
        let avd = self.avd_of(id).await?;
        let emulator = self.emulator_program(&avd.name)?;
        let held = self.reserve(names.len()).await?;
        if held.ports.len() < names.len() {
            return Err(Error::Refused {
                detail: format!(
                    "{} need a console port each, and {} of the 16 from 5554 to 5584 are free; nothing was started",
                    plural(names.len() as u64, "fork"),
                    held.ports.len()
                ),
            });
        }
        let mut stopped = Vec::new();
        if stop {
            for serial in self.unforked_of(&avd.name).await? {
                self.stop(&serial).await?;
                stopped.push(format!("android:{serial}"));
            }
            if !stopped.is_empty() {
                self.unlocked(&avd.name).await;
            }
        }
        let mut started: Vec<Starting> = Vec::new();
        let mut failed = None;
        for port in &held.ports {
            match self.launch(&avd, *port, &emulator, true) {
                Ok(s) => started.push(s),
                Err(e) => {
                    failed = Some(e);
                    break;
                }
            }
        }
        let mut boot_ids = Vec::new();
        if failed.is_none() {
            for s in &mut started {
                match self.booted(&avd.name, s).await {
                    Ok(boot) => boot_ids.push(Some(boot)),
                    Err(e) => {
                        failed = Some(e);
                        break;
                    }
                }
            }
        }
        if let Some(e) = failed {
            self.undo(started).await;
            return Err(e);
        }
        let os = summary(&avd, String::new()).os;
        let devices = started
            .iter()
            .zip(names)
            .map(|(s, name)| DeviceSummary {
                id: format!("android:{}", s.serial),
                model: name.clone(),
                os: os.clone(),
            })
            .collect();
        started.into_iter().for_each(|s| reap(s.child));
        Ok(Forked {
            devices,
            boot_ids,
            stopped,
        })
    }

    /// Stops a fork's emulator; it leaves nothing behind, because it never wrote its AVD.
    async fn unfork(&self, id: &str) -> Result<(), Error> {
        self.stop(serial_of(id)).await
    }

    async fn boot_id(&self, id: &str) -> Result<Option<String>, Error> {
        let serial = serial_of(id);
        if !self.devices().await?.iter().any(|d| d.serial == serial) {
            return Ok(None);
        }
        let out = self.adb.shell(serial, BOOT_ID).await?;
        match out.stdout_text().trim() {
            "" => Err(Error::Transport {
                detail: format!("{serial} gave no boot id"),
            }),
            boot => Ok(Some(boot.to_string())),
        }
    }

    async fn list_for(&self, requested: Option<&str>) -> Result<Vec<Listed>, Error> {
        self.list_for_asking(requested, &|_| false).await
    }

    /// A request that names a device asks no device its system: only the connections that may be the named one's are
    /// asked who they are.
    async fn list_for_asking(
        &self,
        requested: Option<&str>,
        refused: &(dyn for<'x> Fn(&'x str) -> bool + Sync),
    ) -> Result<Vec<Listed>, Error> {
        match requested {
            None => self.list_asking(refused, Asked::All).await,
            Some(name) => {
                self.listed(refused, Asked::Nothing, Asked::Named(name))
                    .await
            }
        }
    }

    fn same_as(&self, requested: &str) -> Option<String> {
        self.sweep();
        let aliases = self.phones.aliases();
        if aliases.iter().any(|(id, _)| names(&android(id), requested)) {
            return None;
        }
        aliases
            .iter()
            .find(|(_, others)| others.iter().any(|o| names(&android(o), requested)))
            .map(|(id, _)| android(id))
    }

    /// Observed: a second connection that dropped once while three lanes were idle stayed unproven, and when the first
    /// went later all three were lost, 3 runs of 3 (decision D935).
    async fn tend(&self, id: &str) {
        let name = serial_of(id);
        loop {
            tokio::time::sleep(TEND_LOOK).await;
            self.sweep();
            let theirs = self.phones.names(name);
            if theirs.len() < 2 {
                continue;
            }
            let members = self.phones.members(name);
            let unshown = self.listed_by_the_server().await;
            if unshown
                .iter()
                .any(|w| theirs.contains(w) && !members.contains(w))
            {
                self.prove_again(id).await;
            }
        }
    }

    fn over(&self, id: &str) -> Option<String> {
        self.phones.via(id)
    }

    fn encrypted(&self, id: &str) -> bool {
        (self.adb.is_local() || loopback(self.adb.addr()))
            && encrypted_way(&self.over(id).unwrap_or_else(|| serial_of(id).to_string()))
    }

    async fn can_move(&self, id: &str) -> bool {
        let name = serial_of(id);
        self.sweep();
        if self.phones.via(id).is_none() || self.phones.names(name).len() < 2 {
            return false;
        }
        let members = self.phones.members(name);
        self.listed_by_the_server()
            .await
            .iter()
            .any(|w| w == name || members.contains(w))
    }

    async fn stalled(&self, id: &str) {
        match self.phones.via(id) {
            Some(over) => self.silent_beside(serial_of(id), &over).await,
            None => std::future::pending().await,
        }
    }

    async fn is_gone(&self, id: &str) -> bool {
        match self.phones.via(id) {
            Some(over) => !self.listed_by_the_server().await.contains(&over),
            None => false,
        }
    }

    fn also(&self, id: &str) -> Vec<String> {
        let serial = serial_of(id);
        let mut ways = self.phones.ways(serial);
        let named_after_the_one_in_use = ways.first().is_some_and(|w| w == serial);
        if named_after_the_one_in_use {
            ways.remove(0);
        }
        ways
    }

    /// Always the phone's `ro.serialno`, read once per connection: an emulator's adb name (`emulator-5554`) and a
    /// phone's adb name over Wi-Fi (`192.168.1.20:5555`) are not it, and `adb devices` over USB shows it only usually.
    async fn hardware_serial(&self, id: &str) -> Result<Option<String>, Error> {
        let way = self.ways_now(serial_of(id)).await.swap_remove(0);
        let serial = way.as_str();
        let device = self
            .devices()
            .await?
            .into_iter()
            .find(|d| d.serial == serial)
            .ok_or_else(|| Error::DeviceGone { id: id.to_string() })?;
        let key = (device.serial.clone(), device.transport_id);
        let silent = || Error::Transport {
            detail: silence(serial),
        };
        match self.hardware.kept(&key) {
            Some(Answer::Said(s)) => return Ok(Some(s)),
            Some(Answer::Silent) => return Err(silent()),
            Some(Answer::Failed) | None => {}
        }
        match tokio::time::timeout(DEVICE_WAIT, self.adb.hardware_serial(serial)).await {
            Ok(read) => {
                let read = read?;
                self.hardware.keep(key, Answer::Said(read.clone()));
                Ok(Some(read))
            }
            Err(_) => {
                self.hardware.keep(key, Answer::Silent);
                Err(silent())
            }
        }
    }

    async fn connect(&self, id: &str) -> Result<Arc<dyn Device>, Error> {
        self.connect_on(id, DisplayMode::Main).await
    }

    async fn connect_on(&self, id: &str, display: DisplayMode) -> Result<Arc<dyn Device>, Error> {
        self.open(id, display, None).await
    }

    async fn connect_again(
        &self,
        id: &str,
        display: DisplayMode,
    ) -> Result<Arc<dyn Device>, Error> {
        self.open(id, display, self.phones.opened_as(id)).await
    }
}

impl AdbSource {
    /// Opens the device or lane `id`, waiting `BACK_WAIT` for a connection to it. `proven` is the running device it
    /// has to be; where none is given, it is the one the device is shown to be when the connect begins, and no other
    /// is taken for it later in the same connect (decision D935).
    async fn open(
        &self,
        id: &str,
        display: DisplayMode,
        mut proven: Option<String>,
    ) -> Result<Arc<dyn Device>, Error> {
        let lane = lane_of(id).1;
        let name = serial_of(id);
        let connecting = async {
            let asked = tokio::time::Instant::now();
            let mut told = false;
            loop {
                if proven.is_none() {
                    proven = self.phones.boot(name);
                }
                let ways = self.ways_now(name).await;
                let mut failed = Error::DeviceGone { id: id.to_string() };
                for way in &ways {
                    let connected = tokio::select! {
                        connected = self.open_over(way, name, proven.as_deref(), display, lane) => connected,
                        () = self.silent_beside(name, way) => Err(Error::Transport {
                            detail: format!("{way} stopped answering"),
                        }),
                    };
                    match connected {
                        Ok(device) => {
                            self.phones.opened(id, name, way, proven.clone());
                            return Ok(device);
                        }
                        Err(e)
                            if super::dropped(&e)
                                || (ways.len() > 1 && matches!(e, Error::Transport { .. })) =>
                        {
                            failed = e;
                        }
                        Err(e) => return Err(e),
                    }
                }
                if asked.elapsed() >= super::BACK_WAIT {
                    return Err(failed);
                }
                if !std::mem::replace(&mut told, true) {
                    super::progress::say(format!(
                        "{failed}; waiting up to {} s for the connection to come back",
                        super::BACK_WAIT.as_secs()
                    ));
                }
                tokio::time::sleep(super::BACK_ASK).await;
                self.prove_again(id).await;
            }
        };
        let device = after_a_second(
            || {
                format!(
                    "starting the Android agent on {name} (the first run on a device pushes it)"
                )
            },
            connecting,
        )
        .await?;
        Ok(Arc::new(device))
    }

    /// Opens the device named `name` over `way`. Where the device is one running device (`proven` is its boot id),
    /// every connection, the one it is named after too, is asked which it reaches, and the agent is started on that
    /// boot only. Another connection than the one it is named after must also still be shown to be the device's.
    async fn open_over(
        &self,
        way: &str,
        name: &str,
        proven: Option<&str>,
        display: DisplayMode,
        lane: Option<&str>,
    ) -> Result<AndroidDevice, Error> {
        let refused = || Error::DeviceGone { id: android(way) };
        let member = || self.phones.members(name).iter().any(|m| m == way);
        if way != name && (proven.is_none() || !member()) {
            return Err(refused());
        }
        let Some(proven) = proven else {
            let adb = match self.tethers.of(way) {
                Some(tether) => self.adb.clone().while_tethered(way, tether),
                None => self.adb.clone(),
            };
            return AndroidDevice::connect_as(&adb, way, name, display, lane, None).await;
        };
        let tether = match self.tethers.of(way) {
            Some(tether) => tether,
            None => Arc::new(answered(way, DEVICE_WAIT, self.adb.tether(way)).await?),
        };
        let reaches = identity::parse(tether.said()).map(|i| i.boot);
        if !tether.answers(SILENT_FOR).await || reaches.as_deref() != Some(proven) {
            eprintln!(
                "{way} is not shown to reach the running device android:{name} is, so it is not opened"
            );
            self.forget(way);
            return Err(refused());
        }
        let adb = self.adb.clone().while_tethered(way, tether);
        AndroidDevice::connect_as(&adb, way, name, display, lane, Some(proven)).await
    }

    /// Asks the listed connections that have been the device `id`'s who they are, where that is not known now.
    async fn prove_again(&self, id: &str) {
        let name = serial_of(id);
        let theirs = self.phones.names(name);
        if theirs.len() < 2 {
            return;
        }
        let strangers = |other: &str| !theirs.iter().any(|n| n == serial_of(other));
        let _ = self
            .listed(&strangers, Asked::Nothing, Asked::Named(id))
            .await;
    }
}

/// The AVD the emulator `serial` on this computer runs, as its console says.
async fn console_avd(serial: &str) -> Result<String, String> {
    let port = phonedriver_android::console::port(serial)
        .ok_or_else(|| format!("{serial} has no console port"))?;
    let console = phonedriver_android::console::connect(&format!("127.0.0.1:{port}")).await?;
    let said = phonedriver_android::console::command_on(
        console,
        phonedriver_android::console::token().as_deref(),
        "avd name",
    )
    .await?;
    Ok(said.trim().to_string())
}

/// adb's name in `android:<name>`, without a lane.
fn serial_of(id: &str) -> &str {
    let device = lane_of(id).0;
    device.strip_prefix("android:").unwrap_or(device)
}

/// Whether adb's connection named `way` keeps what it carries off the network or encrypts it (decision D1162): USB, an
/// emulator, a forward on this computer, and wireless debugging's TLS (a name ending `._adb-tls-connect._tcp`) do.
/// `host:port` to another computer is `adb tcpip`'s plain TCP as far as adb's name tells, and so is a phone found by
/// mDNS as `._adb._tcp`; wireless debugging reached by `adb connect` is named like the first, so it counts as plain too.
/// The adb server itself must be on this computer too: see `loopback`.
fn encrypted_way(way: &str) -> bool {
    let name = way.strip_suffix('.').unwrap_or(way);
    if name.ends_with("._adb-tls-connect._tcp") {
        return true;
    }
    if name.ends_with("._adb._tcp") {
        return false;
    }
    let Some((host, port)) = way.rsplit_once(':') else {
        return true;
    };
    if port.parse::<u16>().is_err() {
        return true;
    }
    loopback_host(host)
}

/// Whether the adb server at `addr` (`ADB_SERVER_SOCKET` without its `tcp:`) is on this computer: on another one, all
/// adb carries crosses the network in plain TCP, whatever the phone's own connection is. A tunnel to it on a loopback
/// port (`ssh -L`) is encrypted.
fn loopback(addr: &str) -> bool {
    match addr.rsplit_once(':') {
        Some((host, port)) if port.parse::<u16>().is_ok() => loopback_host(host),
        Some(_) => false,
        None => addr.parse::<u16>().is_ok(),
    }
}

fn loopback_host(host: &str) -> bool {
    let host = host.trim_start_matches('[').trim_end_matches(']');
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_tcp_to_another_computer_is_the_only_unencrypted_way() {
        for way in [
            "emulator-5554",
            "R58N123ABCD",
            "127.0.0.1:5555",
            "localhost:5037",
            "[::1]:5555",
            "adb-R58N123ABCD-x1y2z3._adb-tls-connect._tcp",
            "adb-R58N123ABCD-x1y2z3._adb-tls-connect._tcp.",
        ] {
            assert!(encrypted_way(way), "{way}");
        }
        for way in [
            "192.168.1.20:5555",
            "10.0.0.7:37001",
            "phone.lan:5555",
            "[fe80::1]:5555",
            "adb-R58N123ABCD-x1y2z3._adb._tcp",
            "adb-R58N123ABCD-x1y2z3._adb._tcp.",
            "adb-R58N123ABCD-x1y2z3._adb-tls-connect._tcp.lan:5555",
            "evil_adb-tls-connect.example:5555",
        ] {
            assert!(!encrypted_way(way), "{way}");
        }
    }

    #[test]
    fn an_adb_server_on_another_computer_is_plain_tcp_and_a_tunnel_to_it_is_not() {
        for addr in ["127.0.0.1:5038", "localhost:5037", "[::1]:5037", "5037"] {
            assert!(loopback(addr), "{addr}");
        }
        for addr in [
            "192.168.1.30:5037",
            "buildbox.lan:5037",
            "[fe80::1]:5037",
            "host",
        ] {
            assert!(!loopback(addr), "{addr}");
        }
        let lan = AdbSource::new(Adb::from_socket_spec(Some("tcp:192.168.1.30:5037")));
        let tunnel = AdbSource::new(Adb::from_socket_spec(Some("tcp:127.0.0.1:5038")));
        for serial in ["android:emulator-5554", "android:R58N123ABCD"] {
            assert!(!lan.encrypted(serial), "{serial} over a LAN adb server");
            assert!(tunnel.encrypted(serial), "{serial} over a tunnel");
        }
    }

    #[test]
    fn the_emulators_last_line_is_said_without_its_colours_and_titles_and_only_a_fork_says_what_to_do()
     {
        let log = "\u{1b}[0;39mINFO         | Checking\n\u{1b}[0;39m\u{1b}[31mERROR        | Another emulator instance is running. Please close it or run all emulators with -read-only flag.\n\n\u{1b}[0;39m";
        let said = last_said(log, true);
        assert!(
            said.starts_with("ERROR | Another emulator instance is running.")
                && said.contains("fork the AVD while it is off"),
            "{said}"
        );
        let booted = last_said(log, false);
        assert!(
            booted.ends_with("-read-only flag.") && !booted.contains("fork"),
            "{booted}"
        );
        assert_eq!(last_said("\u{1b}[0;39m", true), "it printed nothing");
        assert_eq!(
            last_said("PANIC: Missing emulator engine\n", false),
            "PANIC: Missing emulator engine"
        );
        assert_eq!(
            last_said(
                "\u{1b}]0;emulator: Pixel\u{7}PANIC: one\n\u{1b}]2;title\u{1b}\\\u{1b}[1mPANIC: two\u{1b}[0m\n",
                false
            ),
            "PANIC: two"
        );
        assert_eq!(
            last_said("\u{1b}]0;emulator: Pixel\u{7}PANIC: one\n", false),
            "PANIC: one"
        );
    }

    #[test]
    fn forks_get_console_ports_no_emulator_has_and_nothing_listens_on() {
        let on = |serial: &str| AdbDevice {
            serial: serial.into(),
            state: DeviceState::Device,
            transport_id: None,
            model: None,
        };
        let devices = [on("emulator-5554"), on("emulator-5558")];
        assert_eq!(free_ports(&devices, 3, |_| true), [5556, 5560, 5562]);
        assert_eq!(
            free_ports(&devices, 2, |p| !(5560..=5561).contains(&p)),
            [5556, 5562]
        );
        assert_eq!(free_ports(&devices, 1, |p| p != 5557), [5560]);
        assert_eq!(free_ports(&devices, 20, |_| true).len(), 14);
    }
}
