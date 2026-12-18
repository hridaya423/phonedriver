//! `phonedriver doctor`: checks the machine and the devices, one line each, `ok`, `warn` or `fail`, with a fix under
//! every line that is not `ok`: the adb server, each Android device and its agent, UiAutomation and video, the iOS
//! Simulator tier, and the daemon socket's permissions.

use std::path::Path;
use std::process::ExitCode;
use std::time::Instant;

#[cfg(feature = "android")]
use phonedriver_android::adb::{Adb, AdbDevice, DeviceState};
use phonedriver_core::device::lane_of;
use serde_json::json;

use crate::client::{Client, Failure};
use crate::daemon::socket;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Ok,
    Warn,
    Fail,
}

impl Status {
    fn word(self) -> &'static str {
        match self {
            Status::Ok => "ok",
            Status::Warn => "warn",
            Status::Fail => "fail",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Check {
    pub status: Status,
    pub name: String,
    pub detail: String,
    pub fix: Option<String>,
}

impl Check {
    fn ok(name: impl Into<String>, detail: impl Into<String>) -> Check {
        Check {
            status: Status::Ok,
            name: name.into(),
            detail: detail.into(),
            fix: None,
        }
    }

    fn bad(
        status: Status,
        name: impl Into<String>,
        detail: impl Into<String>,
        fix: impl Into<String>,
    ) -> Check {
        Check {
            status,
            name: name.into(),
            detail: detail.into(),
            fix: Some(fix.into()),
        }
    }
}

pub fn render(checks: &[Check]) -> String {
    let width = checks
        .iter()
        .map(|c| c.name.chars().count())
        .max()
        .unwrap_or(0);
    let mut out = String::new();
    for c in checks {
        let status = c.status.word();
        out.push_str(&format!("{status:<4}  {:<width$}  {}\n", c.name, c.detail));
        if let Some(fix) = &c.fix {
            out.push_str(&format!("      fix: {fix}\n"));
        }
    }
    out
}

/// Whether the device named with `--device` (an id, or the part after its colon) is `id`. Nothing named means every device.
fn wants(only: Option<&str>, id: &str) -> bool {
    only.is_none_or(|o| o == id || id.split_once(':').is_some_and(|(_, rest)| rest == o))
}

/// Whether doctor probes a device (starts or replaces its agent, or its runner) or only lists it.
#[derive(Debug, Clone, PartialEq)]
pub enum Verdict {
    Probe,
    Skip(String),
}

/// What doctor may touch (D101): the devices the daemon hides are not shown, a device another live session holds is not
/// probed, and a physical phone or tablet is probed only with `--all-devices` or when `--device` names it.
#[derive(Debug, Default)]
pub struct Scope {
    only: Option<String>,
    all: bool,
    hidden: Vec<String>,
    hidden_count: usize,
    held: std::collections::HashMap<String, String>,
    daemon: Option<String>,
}

#[cfg(feature = "android")]
fn stop_check(id: &str) -> Option<Check> {
    crate::daemon::stop::by_hand(id)
        .then(|| Check::ok(format!("stop {id}"), crate::daemon::stop::ON_THE_PHONE))
}

fn physical_id(id: &str) -> bool {
    id.starts_with("ios:") || (id.starts_with("android:") && !id.starts_with("android:emulator-"))
}

impl Scope {
    pub fn new(only: Option<&str>, all: bool) -> Scope {
        Scope {
            only: only.map(str::to_string),
            all,
            ..Scope::default()
        }
    }

    pub fn holding(mut self, id: &str, session: &str) -> Scope {
        self.held.insert(id.into(), session.into());
        self
    }

    pub fn hiding(mut self, id: &str) -> Scope {
        self.hidden.push(id.into());
        self.hidden_count += 1;
        self
    }

    async fn ask(only: Option<&str>, all: bool) -> Scope {
        let mut scope = Scope::new(only, all);
        let asked = async {
            let mut client = Client::connect("doctor".into()).await?;
            let hidden = client.call("hidden", json!({})).await?;
            let devices = match only {
                Some(_) => json!([]),
                None => client.call("devices", json!({})).await?,
            };
            Ok::<_, Failure>((hidden, devices))
        }
        .await;
        match asked {
            Ok((hidden, devices)) => {
                scope.hidden = strings(&hidden["ids"]);
                scope.hidden_count = hidden["count"].as_u64().unwrap_or(0) as usize;
                for d in devices.as_array().into_iter().flatten() {
                    if d["lease_live"] == true
                        && let (Some(id), Some(by)) = (d["id"].as_str(), d["leased_by"].as_str())
                    {
                        scope.held.insert(id.into(), by.into());
                    }
                }
            }
            Err(e) => scope.daemon = Some(e.message()),
        }
        scope
    }

    /// Devices that are not ready (unauthorized, offline) cannot be read for a serial, so the daemon judges them by id.
    #[cfg(feature = "android")]
    async fn also_ask_about(&mut self, ids: &[String]) {
        if ids.is_empty() || self.daemon.is_some() {
            return;
        }
        let Ok(mut client) = Client::connect("doctor".into()).await else {
            return;
        };
        let Ok(reply) = client.call("hidden", json!({"ids": ids})).await else {
            return;
        };
        for id in strings(&reply["ids"]) {
            if !self.hidden.contains(&id) {
                self.hidden.push(id);
                self.hidden_count += 1;
            }
        }
    }

    pub fn is_hidden(&self, id: &str) -> bool {
        self.hidden.iter().any(|h| h == id)
    }

    /// A device named with `--device` is probed, held or not, unless the daemon could not say what the device list
    /// hides: then nothing is, because the list may hide it.
    pub fn verdict(&self, id: &str) -> Verdict {
        if let Some(why) = &self.daemon {
            return Verdict::Skip(format!(
                "the daemon did not answer ({why}), so doctor cannot tell whether the device list hides it or a session holds it"
            ));
        }
        if self.only.is_some() {
            return Verdict::Probe;
        }
        if let Some(session) = self.held.get(id) {
            return Verdict::Skip(format!(
                "session {session} holds it, and probing would take its agent"
            ));
        }
        if physical_id(id) && !self.all {
            return Verdict::Skip(
                "a physical device, which doctor leaves alone unless asked".into(),
            );
        }
        Verdict::Probe
    }
}

fn strings(v: &serde_json::Value) -> Vec<String> {
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|s| s.as_str().map(str::to_string))
        .collect()
}

fn not_probed(label: &str, id: &str, why: &str) -> Check {
    Check::bad(
        Status::Warn,
        format!("{label} {id}"),
        format!("not probed: {why}"),
        format!("Run `phonedriver doctor --device {id}` to probe it."),
    )
}

/// Runs every check and prints them; with `only`, probes just that device, and without it, probes the emulators and
/// Simulators that no live session holds, plus every device with `all_devices`. Fails when any check fails, and
/// exits as every command does when `only` names no device. With `json`, prints one object and asks nothing.
pub fn run(
    home: &Path,
    only: Option<&str>,
    all_devices: bool,
    install_adb: bool,
    json: bool,
) -> ExitCode {
    if json && install_adb {
        eprintln!("error: `doctor --install-adb` prints as it downloads; run it without --json");
        return ExitCode::from(2);
    }
    let Ok(rt) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        eprintln!("error: cannot start the async runtime");
        return ExitCode::from(1);
    };
    #[cfg(feature = "android")]
    if !json {
        rt.block_on(Box::pin(offer_adb(home, install_adb)));
    }
    let mut only = only.map(str::to_string);
    let mut unknown = None;
    if let Some(given) = &only {
        match rt.block_on(Box::pin(named(given))) {
            Ok(id) => only = Some(id),
            Err(why) => unknown = Some(why),
        }
    }
    let checks = rt.block_on(Box::pin(checks(home, only.as_deref(), all_devices)));
    let failed = checks.iter().any(|c| c.status == Status::Fail);
    // adb's own check of an `android:` id it does not list already fails and names the ones it does.
    if only.as_deref().is_some_and(|id| {
        id.starts_with("android:")
            && checks
                .iter()
                .any(|c| c.status == Status::Fail && (c.name.contains(id) || c.detail.contains(id)))
    }) {
        unknown = None;
    }
    if unknown.is_none() || failed {
        match json {
            true => println!("{}", as_json(&checks)),
            false => print!("{}", render(&checks)),
        }
    }
    if let Some(why) = unknown {
        eprintln!("error: {}", why.message());
        if let Some(hint) = why.hint() {
            eprintln!("hint: {hint}");
        }
        return ExitCode::from(why.exit_code());
    }
    if !json {
        rt.block_on(Box::pin(offer_boot_again(&checks)));
    }
    ExitCode::from(u8::from(failed))
}

/// `--device` as every command reads it (decision D963): a Simulator's name in any case becomes its id, and a name
/// nothing has is refused. When the daemon cannot say what the device list hides, the words are kept: nothing is
/// probed then.
async fn named(given: &str) -> Result<String, Failure> {
    let Ok(mut client) = Client::connect("doctor".into()).await else {
        return Ok(given.to_string());
    };
    if client.call("hidden", json!({})).await.is_err() {
        return Ok(given.to_string());
    }
    let reply = client.call("device", json!({"device": given})).await?;
    let id = reply["device"].as_str().unwrap_or(given);
    Ok(lane_of(id).0.to_string())
}

fn as_json(checks: &[Check]) -> serde_json::Value {
    let lines: Vec<_> = checks
        .iter()
        .map(|c| json!({"status": c.status.word(), "name": c.name, "detail": c.detail, "fix": c.fix}))
        .collect();
    json!({"ok": !checks.iter().any(|c| c.status == Status::Fail), "checks": lines})
}

/// Every check `doctor` prints, in its order.
pub async fn checks(home: &Path, only: Option<&str>, all_devices: bool) -> Vec<Check> {
    let scope = &mut Scope::ask(only, all_devices).await;
    #[cfg(feature = "android")]
    let mut checks = android(&Adb::from_env(home), home, only, scope).await;
    #[cfg(not(feature = "android"))]
    let mut checks = Vec::new();
    checks.extend(ios(home, only, scope).await);
    checks.extend(physical(home, only, scope).await);
    checks.extend(demo_left_on(home, only));
    checks.extend(socket_permissions(&socket::socket_path()));
    if let Some(why) = &scope.daemon {
        checks.push(Check::bad(
            Status::Warn,
            "daemon",
            format!("did not answer: {why}"),
            format!("{} No device was probed.", daemon_down_fix()),
        ));
    }
    if scope.hidden_count > 0 {
        checks.push(Check::ok(
            "device list",
            format!(
                "{} {} hidden by the device list and not probed",
                scope.hidden_count,
                if scope.hidden_count == 1 {
                    "device"
                } else {
                    "devices"
                }
            ),
        ));
    }
    checks
}

/// A status bar `demo on` dressed and nothing has put back (decision D315): the record outlives the daemon that wrote
/// it, so a daemon that was stopped or killed left the device dressed.
fn demo_left_on(home: &Path, only: Option<&str>) -> Vec<Check> {
    crate::daemon::dressing::all(home)
        .into_iter()
        .filter_map(|(name, held)| match held {
            Ok(d) => wants(only, &d.device).then(|| {
                Check::bad(
                    Status::Warn,
                    format!("demo {}", d.device),
                    format!(
                        "demo dressing is still on from {}",
                        crate::daemon::actor::demo::when(d.on_at_ms)
                    ),
                    format!(
                        "Run `phonedriver --device {} demo off` to put back what it changed.",
                        d.device
                    ),
                )
            }),
            Err(e) => only.is_none().then(|| {
                Check::bad(
                    Status::Warn,
                    format!("demo {name}"),
                    format!("a demo record phonedriver cannot read: {e}"),
                    format!(
                        "Fix or delete {}.",
                        home.join("demo-before")
                            .join(format!("{name}.json"))
                            .display()
                    ),
                )
            }),
        })
        .collect()
}

/// The machine's own tools, before any device: the adb server and, on a Mac, Xcode.
pub async fn tools(home: &Path) -> Vec<Check> {
    let mut checks = Vec::new();
    #[cfg(feature = "android")]
    checks.push(adb_check(&Adb::from_env(home), home).await.0);
    #[cfg(not(feature = "android"))]
    let _ = home;
    checks.extend(xcode_check().await);
    checks
}

/// What adb needs on this machine.
#[cfg(feature = "android")]
pub enum AdbNeed {
    Installed(std::path::PathBuf),
    Answers,
    /// None is installed or answers and `ADB_SERVER_SOCKET` is unset; Google's Platform-Tools offer, when Google
    /// publishes them for this machine.
    Missing(Option<String>),
}

#[cfg(feature = "android")]
pub async fn adb_need(home: &Path) -> AdbNeed {
    if let Some(adb) = phonedriver_android::avd::adb(&|k| std::env::var_os(k), home) {
        return AdbNeed::Installed(adb);
    }
    if std::env::var_os("ADB_SERVER_SOCKET").is_some()
        || Adb::from_env(home).version().await.is_ok()
    {
        return AdbNeed::Answers;
    }
    AdbNeed::Missing(phonedriver_android::platform_tools::offer(home))
}

/// With no adb installed and no server answering, offers Google's Platform-Tools: asked in a terminal, or downloaded
/// at once with `--install-adb`, which an agent runs only after the person agreed to Google's terms.
#[cfg(feature = "android")]
async fn offer_adb(home: &Path, install: bool) {
    use phonedriver_android::platform_tools;
    use std::io::{IsTerminal, Write};
    let offer = match adb_need(home).await {
        AdbNeed::Installed(adb) => {
            if install {
                println!(
                    "adb is already installed at {}; nothing was downloaded.\n",
                    adb.display()
                );
            }
            return;
        }
        AdbNeed::Answers => return,
        AdbNeed::Missing(None) => {
            if install {
                println!(
                    "Google publishes no Platform-Tools for this machine; install your system's adb package.\n"
                );
            }
            return;
        }
        AdbNeed::Missing(Some(offer)) => offer,
    };
    if install {
        println!("{offer}");
    } else {
        if !(std::io::stdin().is_terminal() && std::io::stdout().is_terminal()) {
            return;
        }
        print!(
            "adb is not installed. Android needs it; iOS does not.\n{offer}\nInstall it? [y/N] "
        );
        let _ = std::io::stdout().flush();
        let mut answer = String::new();
        let _ = std::io::stdin().read_line(&mut answer);
        if !matches!(answer.trim(), "y" | "Y" | "yes" | "Yes") {
            println!("Nothing was downloaded.\n");
            return;
        }
    }
    match platform_tools::download(home).await {
        Ok(adb) => println!("installed {}\n", adb.display()),
        Err(e) => println!("adb was not installed: {e}\n"),
    }
}

/// The Simulator tier: Xcode, booted simulators, the runner build, and each simulator's runner answering
/// through the daemon. A runner serves one connection and a new one cancels the old, so probing its port directly
/// would cut off a daemon that holds it; the daemon connects (which says `hello`) and takes one snapshot instead.
/// `doctor`'s output is pasted into issues, so a device goes by its type or model, never by the name its owner gave it.
fn booted(sims: &[phonedriver_ios::simulator::Simulator]) -> String {
    let names: Vec<String> = sims
        .iter()
        .map(|s| format!("{} Simulator ({})", s.kind, s.os))
        .collect();
    format!("{} booted: {}", sims.len(), names.join(", "))
}

fn paired(found: &phonedriver_ios::discovery::Found, link: &str) -> String {
    format!(
        "{} iOS {}, tier {}, over {link}",
        found.model,
        found.os,
        found.tier.name()
    )
}

pub async fn ios(home: &Path, only: Option<&str>, scope: &Scope) -> Vec<Check> {
    if !cfg!(target_os = "macos") {
        return Vec::new();
    }
    let mut checks: Vec<Check> = xcode_check().await.into_iter().collect();
    if checks.iter().any(|c| c.status != Status::Ok) {
        return checks;
    }
    let sims = match phonedriver_ios::simulator::Simulator::list().await {
        Ok(sims) if sims.is_empty() && only.is_none() => {
            checks.push(Check::bad(
                Status::Warn,
                "simulators",
                "none booted",
                "`phonedriver boot` lists the ones that can be started; `phonedriver boot <name>` starts one.",
            ));
            Vec::new()
        }
        Ok(mut sims) => {
            sims.retain(|s| {
                let id = format!("sim:{}", s.udid);
                wants(only, &id) && !scope.is_hidden(&id)
            });
            if !sims.is_empty() || only.is_none() {
                checks.push(Check::ok("simulators", booted(&sims)));
            }
            sims
        }
        Err(e) => {
            checks.push(Check::bad(
                Status::Fail,
                "simulators",
                format!("`simctl list` failed: {e:?}"),
                "Check that `xcrun simctl list` runs; Xcode's command line tools must be selected.",
            ));
            Vec::new()
        }
    };
    checks.extend(xctest_logs(
        home,
        sims.iter().map(|s| s.udid.clone()).collect(),
        only,
        scope,
    ));
    let (probed, left): (Vec<_>, Vec<_>) = sims
        .iter()
        .partition(|s| scope.verdict(&format!("sim:{}", s.udid)) == Verdict::Probe);
    if probed.is_empty() {
        checks.extend(left_alone(
            "runner",
            left.iter().map(|s| format!("sim:{}", s.udid)),
            scope,
        ));
        return checks;
    }
    let started = Instant::now();
    match phonedriver_ios::runner::build(home).await {
        Ok(b) if b.built => checks.push(Check::ok(
            "runner build",
            format!(
                "{} built in {:.1} s",
                b.hash,
                started.elapsed().as_secs_f64()
            ),
        )),
        Ok(b) => checks.push(Check::ok("runner build", format!("{} up to date", b.hash))),
        Err(e) => {
            checks.push(Check::bad(
                Status::Fail,
                "runner build",
                format!("{e:?}"),
                "Build for the iOS Simulator once in Xcode to accept the license and install components (`sudo xcodebuild -license accept`, `xcodebuild -runFirstLaunch`).",
            ));
            return checks;
        }
    }
    for s in probed {
        checks.push(simio_reads(home, &s.udid).await);
        checks.push(runner_answers(home, &format!("sim:{}", s.udid)).await);
        checks.push(touch_arrives(&format!("sim:{}", s.udid), only.is_some()).await);
    }
    checks.extend(left_alone(
        "runner",
        left.iter().map(|s| format!("sim:{}", s.udid)),
        scope,
    ));
    checks
}

fn xctest_log_check(udid: &str, state: phonedriver_ios::device::XctestLog) -> Option<Check> {
    use phonedriver_ios::device::XctestLog;
    match state {
        XctestLog::Kept => None,
        XctestLog::OffByUs => Some(Check::ok(
            "xctest log",
            format!(
                "off on sim:{udid}: phonedriver turns XCTest's log off while it uses the Simulator, so XCTest writes no field value into it (D633); releasing the device or `phonedriver daemon stop` puts it back"
            ),
        )),
        XctestLog::OffByOther => Some(Check::bad(
            Status::Warn,
            "xctest log",
            format!(
                "off on sim:{udid}, and not by this phonedriver home, so XCTest keeps no log there"
            ),
            format!(
                "`xcrun simctl spawn {udid} log config --subsystem com.apple.dt.xctest --reset` puts it back."
            ),
        )),
    }
}

/// Read before the probes below, which use the runner and so turn the log off themselves.
fn xctest_logs(home: &Path, listed: Vec<String>, only: Option<&str>, scope: &Scope) -> Vec<Check> {
    let mut udids = listed;
    udids.extend(
        phonedriver_ios::device::marked(home)
            .into_iter()
            .filter(|u| {
                let id = format!("sim:{u}");
                wants(only, &id) && !scope.is_hidden(&id)
            }),
    );
    udids.sort();
    udids.dedup();
    udids
        .iter()
        .filter_map(|u| xctest_log_check(u, phonedriver_ios::device::xctest_log(u, home)))
        .collect()
}

async fn xcode_check() -> Option<Check> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    let xcode = tokio::process::Command::new("xcodebuild")
        .arg("-version")
        .output()
        .await;
    Some(match xcode {
        Ok(out) if out.status.success() => {
            let v = String::from_utf8_lossy(&out.stdout);
            Check::ok("xcode", v.lines().collect::<Vec<_>>().join(", "))
        }
        _ => Check::bad(
            Status::Fail,
            "xcode",
            "xcodebuild does not run",
            "Install Xcode, open it once, then run `sudo xcode-select -s /Applications/Xcode.app/Contents/Developer`.",
        ),
    })
}

fn left_alone(label: &str, ids: impl Iterator<Item = String>, scope: &Scope) -> Vec<Check> {
    ids.filter_map(|id| match scope.verdict(&id) {
        Verdict::Skip(why) => Some(not_probed(label, &id, &why)),
        Verdict::Probe => None,
    })
    .collect()
}

/// The adb server at `Adb::from_env(home)`, then every device it lists. A device in the `device` state is probed through
/// the daemon, which deploys the agent and holds UiAutomation, so the probe must not start a second agent.
#[cfg(feature = "android")]
pub async fn android(adb: &Adb, home: &Path, only: Option<&str>, scope: &mut Scope) -> Vec<Check> {
    let (server, up) = adb_check(adb, home).await;
    let mut checks = vec![server];
    if !up {
        return checks;
    }
    let devices = match adb.devices().await {
        Ok(d) => d,
        Err(e) => {
            checks.push(Check::bad(
                Status::Fail,
                "adb devices",
                format!("{e}"),
                ADB_STUCK,
            ));
            return checks;
        }
    };
    let not_ready: Vec<String> = devices
        .iter()
        .filter(|d| d.state != DeviceState::Device)
        .map(|d| format!("android:{}", d.serial))
        .collect();
    scope.also_ask_about(&not_ready).await;
    let devices: Vec<AdbDevice> = devices
        .into_iter()
        .filter(|d| !scope.is_hidden(&format!("android:{}", d.serial)))
        .collect();
    let devices = match only {
        Some(_) => devices,
        None => phonedriver_android::wireless::connections_per_phone(adb, devices).await,
    };
    if devices.is_empty() {
        checks.push(Check::bad(
            Status::Warn,
            "android devices",
            "none connected",
            "Connect a phone with USB debugging on, pair an Android 11+ phone over Wi-Fi with `phonedriver wifi pair`, or start an emulator (`phonedriver boot` lists the ones on this machine); `adb devices` lists what adb sees.",
        ));
    }
    if let Some(only) = only
        && only.starts_with("android:")
        && !devices
            .iter()
            .any(|d| wants(Some(only), &format!("android:{}", d.serial)))
    {
        let listed: Vec<&str> = devices.iter().map(|d| d.serial.as_str()).collect();
        checks.push(Check::bad(
            Status::Fail,
            only,
            format!(
                "adb does not list it{}",
                if listed.is_empty() {
                    String::new()
                } else {
                    format!("; it lists {}", listed.join(", "))
                }
            ),
            "Pass `--device` an id that `adb devices` lists, or leave `--device` out to check every device.",
        ));
    }
    if only.is_none() {
        let probed: Vec<String> = devices
            .iter()
            .filter(|d| d.state == DeviceState::Device)
            .map(|d| format!("android:{}", d.serial))
            .filter(|id| scope.verdict(id) == Verdict::Probe)
            .collect();
        if !probed.is_empty() {
            eprintln!(
                "starting the agent on {}; `--device <id>` checks only one",
                probed.join(", ")
            );
        }
    }
    for d in devices
        .iter()
        .filter(|d| wants(only, &format!("android:{}", d.serial)))
    {
        let state = device_state(d);
        let ready = state.status == Status::Ok;
        checks.push(state);
        if ready {
            let id = format!("android:{}", d.serial);
            checks.extend(stop_check(&id));
            match scope.verdict(&id) {
                Verdict::Probe => checks.extend(agent_checks(&id).await),
                Verdict::Skip(why) => checks.push(not_probed("agent", &id, &why)),
            }
        }
    }
    checks
}

/// The adb server's check, and whether it answered.
#[cfg(feature = "android")]
async fn adb_check(adb: &Adb, home: &Path) -> (Check, bool) {
    let configured = std::env::var("ADB_SERVER_SOCKET").ok();
    let version = adb.version().await;
    let installed = phonedriver_android::avd::adb(&|k| std::env::var_os(k), home).is_some();
    let check = adb_server(adb.addr(), configured.as_deref(), &version, installed);
    (check, version.is_ok())
}

#[cfg(feature = "android")]
const ADB_STUCK: &str = "Run `adb kill-server && adb start-server`, then `adb devices`. If that fails, another program holds port 5037: find it with `lsof -i :5037` (macOS, Linux) or `netstat -ano | findstr 5037` (Windows).";

#[cfg(feature = "android")]
fn adb_server(
    addr: &str,
    configured: Option<&str>,
    version: &Result<String, phonedriver_core::error::Error>,
    installed: bool,
) -> Check {
    match (version, configured) {
        (Ok(v), _) => Check::ok("adb server", format!("{v} at {addr}")),
        (Err(e), Some(spec)) => Check::bad(
            Status::Fail,
            "adb server",
            format!("cannot reach ADB_SERVER_SOCKET={spec}: {e}"),
            "Open the tunnel that ADB_SERVER_SOCKET points at (for example `ssh -N -L 5038:127.0.0.1:5037 <host>`), or unset it to use the local adb.",
        ),
        (Err(e), None) if installed => Check::bad(
            Status::Warn,
            "adb server",
            format!("none at {addr}: {e}"),
            ADB_STUCK,
        ),
        (Err(_), None) => Check::bad(
            Status::Warn,
            "adb",
            "not installed",
            format!(
                "Only Android needs it. In a terminal, `phonedriver doctor` offers to download it. An agent asks the person first, then runs `phonedriver doctor --install-adb`, which downloads Platform-Tools {} from Google; running it means they accept Google's Android SDK License Agreement ({}). Or install the Android platform-tools yourself.",
                phonedriver_android::platform_tools::VERSION,
                phonedriver_android::platform_tools::TERMS
            ),
        ),
    }
}

#[cfg(feature = "android")]
fn device_state(d: &AdbDevice) -> Check {
    let name = format!("android:{}", d.serial);
    match d.state {
        DeviceState::Device => Check::ok(name, "connected"),
        DeviceState::Unauthorized => Check::bad(
            Status::Fail,
            name,
            "unauthorized",
            "Unlock the phone and accept the USB debugging prompt on the phone; tick \"Always allow\" to keep it.",
        ),
        DeviceState::Offline if d.serial.contains(':') && !d.serial.starts_with("emulator-") => {
            Check::bad(
                Status::Fail,
                name,
                "offline (Wi-Fi)",
                format!(
                    "The phone left the network or its wireless debugging port changed. Check that Wireless debugging is on and both are on the same Wi-Fi, then run `adb connect <ip>:<port>` with the address on the Wireless debugging screen, or `phonedriver wifi pair` to pair again with a QR code. If it keeps going offline, run `adb disconnect {}` first.",
                    d.serial
                ),
            )
        }
        DeviceState::Offline => Check::bad(
            Status::Fail,
            name,
            "offline",
            "Unplug and replug the cable, or run `adb reconnect offline`.",
        ),
        DeviceState::Other => Check::bad(
            Status::Warn,
            name,
            "not ready (booting, recovery or bootloader)",
            "Wait for the device to finish booting, then run doctor again.",
        ),
    }
}

/// A probe must not fail because the user's own CLI or MCP session holds the device: it reads, it does not take the lease.
#[cfg(feature = "android")]
fn probe_params(id: &str) -> serde_json::Value {
    json!({"device": id, "share": true})
}

fn probe_snapshot(id: &str) -> serde_json::Value {
    json!({"device": id, "no_settle": true, "share": true})
}

#[cfg(feature = "android")]
async fn agent_checks(id: &str) -> Vec<Check> {
    let mut client = match Client::connect("doctor".into()).await {
        Ok(c) => c,
        Err(e) => return vec![cannot_reach_daemon(format!("agent {id}"), &e)],
    };
    let started = Instant::now();
    let mut params = probe_params(id);
    crate::commands::put_display(
        &mut params,
        crate::commands::display_mode(&std::env::var("PHONEDRIVER_DISPLAY").unwrap_or_default()),
    );
    let reply = client.call("health", params).await;
    let _ = client.call("release", json!({"device": id})).await;
    match reply {
        Ok(r) => answered(id, &r, started.elapsed().as_secs_f64()),
        Err(Failure::Rpc(e)) if e.code == -32014 => vec![
            Check::ok(format!("agent {id}"), "deployed and started"),
            Check::bad(
                Status::Fail,
                format!("uiautomation {id}"),
                e.message.clone(),
                e.data["hint"]
                    .as_str()
                    .unwrap_or("Stop the other UiAutomation client, then run doctor again.")
                    .to_string(),
            ),
        ],
        Err(e) => vec![Check::bad(
            Status::Fail,
            format!("agent {id}"),
            e.message(),
            fix_for(&e, &agent_log_fix()),
        )],
    }
}

#[cfg(feature = "android")]
/// The checks of an agent that answered the health call `r` after `took` seconds.
fn answered(id: &str, r: &serde_json::Value, took: f64) -> Vec<Check> {
    let mut checks = vec![
        Check::ok(
            format!("agent {id}"),
            format!(
                "answers hello: {} on {}, {took:.1} s with deploy",
                r["model"].as_str().unwrap_or("unknown model"),
                r["os"].as_str().unwrap_or("unknown OS")
            ),
        ),
        Check::ok(
            format!("uiautomation {id}"),
            "connected, the screen tree reads; while phonedriver holds it, `uiautomator dump` and other UiAutomation clients are killed (`phonedriver daemon stop` frees it)",
        ),
        Check::ok(
            format!("requests {id}"),
            "a page's requests are named in replies in Chrome and in a debug build's web views; not on native screens or in release web views",
        ),
    ];
    match r["crash_watch"].as_bool() {
        Some(true) => checks.push(Check::ok(
            format!("crash watch {id}"),
            "a crash or an app that stops answering is pushed as it happens",
        )),
        Some(false) => checks.push(Check::bad(
            Status::Warn,
            format!("crash watch {id}"),
            "another tool holds Android's activity controller, or the device refused it: crashes are read from the log after an action, and an app that stops answering is not named",
            "Stop the other tool (`am monitor`, `monkey`); phonedriver takes the controller within 15 s of its end.",
        )),
        None => {}
    }
    if let Some(display) = r["hidden_display"].as_u64() {
        checks.push(Check::ok(
            format!("display {id}"),
            format!("hidden mode: working on virtual display {display}, not the phone's screen"),
        ));
    }
    checks.push(match r["frames_ms"].as_u64() {
        Some(ms) => Check::ok(format!("video {id}"), format!("a frame arrived after {ms} ms")),
        None if r["still"] == true => Check::ok(
            format!("video {id}"),
            "the screen is on and still, so no new frame came within 1 s",
        ),
        None => Check::bad(
            Status::Warn,
            format!("video {id}"),
            "no frame within 1 s",
            "The screen may be off: wake the device and run doctor again. Without frames, settling falls back to its timeout.",
        ),
    });
    checks
}

fn fix_for(e: &Failure, otherwise: &str) -> String {
    own_fix(e.hint(), otherwise)
}

/// The error's own hint, unless that hint is to run `doctor`. Seen on a loaded Mac: a simulator's probe timed out
/// and doctor printed ``fix: Run `phonedriver doctor` to check the connection``.
fn own_fix(hint: Option<String>, otherwise: &str) -> String {
    hint.filter(|h| !h.contains("phonedriver doctor"))
        .unwrap_or_else(|| otherwise.into())
}

const REACH_FIX: &str = "Unlock the device. If it is on Wi-Fi, keep it on the same network as this computer, or plug it in.";

/// An iPhone or iPad check that failed with `e`, said after `what`.
fn ios_failed(name: String, what: &str, e: &phonedriver_core::error::Error) -> Check {
    Check::bad(
        Status::Fail,
        name,
        format!("{what}{e}"),
        own_fix(Some(e.hint()), REACH_FIX),
    )
}

fn cannot_reach_daemon(name: String, e: &Failure) -> Check {
    Check::bad(
        Status::Fail,
        name,
        format!("cannot reach the daemon: {}", e.message()),
        own_fix(e.hint(), &daemon_down_fix()),
    )
}

fn daemon_down_fix() -> String {
    format!(
        "`phonedriver daemon stop` clears a daemon that is stuck, and `phonedriver daemon` in a terminal prints why a new one cannot start. Its log is {}.",
        socket::home().join("daemon.log").display()
    )
}

#[cfg(feature = "android")]
fn agent_log_fix() -> String {
    format!(
        "The daemon log is {}.",
        socket::home().join("daemon.log").display()
    )
}

fn runner_log_fix(home: &Path, id: &str) -> String {
    format!(
        "The runner log is {}.",
        home.join("runner")
            .join(format!("{}.log", id.trim_start_matches("sim:")))
            .display()
    )
}

fn profile_fix(profile: &Path) -> String {
    format!(
        "`security cms -D -i {}` prints the profile; its ExpirationDate says when it ends.",
        profile.display()
    )
}

/// The socket is the only way in to the daemon, so only its owner may use it: mode 0600 in a directory of mode 0700.
pub fn socket_permissions(path: &Path) -> Option<Check> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &Path| std::fs::metadata(p).map(|m| m.permissions().mode() & 0o777);
        let name = "daemon socket";
        let Ok(file) = mode(path) else {
            return Some(Check::ok(
                name,
                format!(
                    "{} does not exist; the daemon starts on first use",
                    path.display()
                ),
            ));
        };
        let dir = path.parent().map(mode).and_then(Result::ok).unwrap_or(0);
        if file & 0o077 == 0 && dir & 0o077 == 0 {
            Some(Check::ok(
                name,
                format!(
                    "{} mode {file:03o} in a directory of mode {dir:03o}",
                    path.display()
                ),
            ))
        } else {
            Some(Check::bad(
                Status::Fail,
                name,
                format!(
                    "{} mode {file:03o} in a directory of mode {dir:03o}; other users can reach it",
                    path.display()
                ),
                format!(
                    "Run `chmod 600 {}` and `chmod 700 {}`.",
                    path.display(),
                    path.parent()
                        .map_or(String::new(), |p| p.display().to_string())
                ),
            ))
        }
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        None
    }
}

/// Whether simio can read this Simulator's tree and press its buttons without the runner (decision D156), or why the
/// runner does it all.
async fn simio_reads(home: &Path, udid: &str) -> Check {
    let name = format!("simio sim:{udid}");
    let fix = "The runner does the same work, a few seconds slower to start. An Xcode update can change the private frameworks simio loads; `phonedriver daemon stop` and a new call try again, and `PHONEDRIVER_SIM_RUNNER=1` makes every Simulator use the runner alone.";
    match phonedriver_ios::simio::SimIo::start(home, udid).await {
        Ok(io) => match io.translator {
            Ok(()) => Check::ok(name, "reads the tree and presses home without the runner"),
            Err(why) => Check::bad(
                Status::Warn,
                name,
                format!("the runner reads this Simulator: {why}"),
                fix,
            ),
        },
        Err(e) => Check::bad(
            Status::Warn,
            name,
            format!("the runner reads this Simulator: {e}"),
            fix,
        ),
    }
}

async fn runner_answers(home: &Path, id: &str) -> Check {
    let name = format!("runner {id}");
    let started = Instant::now();
    let mut client = match Client::connect("doctor".into()).await {
        Ok(c) => c,
        Err(e) => return cannot_reach_daemon(name, &e),
    };
    let reply = client.call("snapshot", probe_snapshot(id)).await;
    let _ = client.call("release", json!({"device": id})).await;
    match reply {
        Ok(r) => {
            let app = r["header"]["app"]["id"].as_str().unwrap_or("no app");
            Check::ok(
                name,
                format!(
                    "answers: {app} in front, {:.1} s",
                    started.elapsed().as_secs_f64()
                ),
            )
        }
        Err(e) => Check::bad(
            Status::Fail,
            name,
            e.message(),
            fix_for(&e, &runner_log_fix(home, id)),
        ),
    }
}

const SPRINGBOARD: &str = "com.apple.springboard";

/// The app in front before the check, on the home screen, after the swipe, and once put back.
#[derive(Debug)]
struct Walk {
    front: String,
    home: String,
    swiped: String,
    back: String,
}

/// Whether a touch reaches the Simulator (decision D246): from the home screen a swipe down opens Spotlight, which
/// a Simulator always offers. The app that was in front is brought back after.
async fn touch_arrives(id: &str, named: bool) -> Check {
    let mut client = match Client::connect("doctor".into()).await {
        Ok(c) => c,
        Err(e) => return cannot_reach_daemon(format!("touch {id}"), &e),
    };
    let check = touch_on(&mut client, id, named).await;
    let _ = client.call("release", json!({"device": id})).await;
    check
}

pub async fn touch_on(client: &mut Client, id: &str, named: bool) -> Check {
    let name = format!("touch {id}");
    if !named {
        match in_front(client, id).await {
            Ok(front) if front != SPRINGBOARD => {
                return Check::bad(
                    Status::Warn,
                    name,
                    format!(
                        "not checked: {} is in front and the Simulator was not named, so doctor left it alone",
                        called(&front)
                    ),
                    format!(
                        "`phonedriver doctor --device {id}` checks it: it presses Home, swipes down and brings the app back."
                    ),
                );
            }
            Ok(_) => {}
            Err(e) => {
                return Check::bad(
                    Status::Fail,
                    name,
                    e.message(),
                    fix_for(&e, &boot_again(id)),
                );
            }
        }
    }
    match walk_home_and_back(client, id).await {
        Ok(walk) => touched(id, &walk),
        Err(e) => Check::bad(
            Status::Fail,
            name,
            e.message(),
            fix_for(&e, &boot_again(id)),
        ),
    }
}

fn called(app: &str) -> String {
    match app {
        SPRINGBOARD => "the home screen".to_string(),
        "" => "no app".to_string(),
        app => app.to_string(),
    }
}

async fn walk_home_and_back(client: &mut Client, id: &str) -> Result<Walk, Failure> {
    let front = in_front(client, id).await?;
    if front != SPRINGBOARD {
        act_on(client, id, json!({"kind": "press", "key": "home"})).await?;
    }
    let home = in_front(client, id).await?;
    if home != SPRINGBOARD {
        return Ok(Walk {
            back: home.clone(),
            swiped: home.clone(),
            front,
            home,
        });
    }
    act_on(client, id, json!({"kind": "swipe", "direction": "down"})).await?;
    let swiped = in_front(client, id).await?;
    let mut back = swiped.clone();
    for _ in 0..3 {
        if back == SPRINGBOARD {
            break;
        }
        act_on(client, id, json!({"kind": "press", "key": "home"})).await?;
        back = in_front(client, id).await?;
    }
    if front != SPRINGBOARD && back == SPRINGBOARD {
        act_on(client, id, json!({"kind": "launch", "app": front})).await?;
        back = in_front(client, id).await?;
    }
    Ok(Walk {
        front,
        home,
        swiped,
        back,
    })
}

async fn in_front(client: &mut Client, id: &str) -> Result<String, Failure> {
    let r = client.call("snapshot", probe_snapshot(id)).await?;
    Ok(r["header"]["app"]["id"].as_str().unwrap_or("").to_string())
}

async fn act_on(client: &mut Client, id: &str, action: serde_json::Value) -> Result<(), Failure> {
    client
        .call(
            "act",
            json!({"device": id, "share": true, "settle": true, "action": action}),
        )
        .await
        .map(|_| ())
}

fn boot_again(id: &str) -> String {
    let udid = id.trim_start_matches("sim:");
    format!(
        "Shut the Simulator down and boot it again: `xcrun simctl shutdown {udid}`, then `xcrun simctl boot {udid}`. Its apps start over. In a terminal, doctor offers to do it."
    )
}

fn touched(id: &str, walk: &Walk) -> Check {
    let name = format!("touch {id}");
    if walk.home != SPRINGBOARD {
        return Check::bad(
            Status::Warn,
            name,
            format!(
                "not checked: home did not bring up the home screen ({} stayed in front)",
                called(&walk.home)
            ),
            "Unlock the Simulator or close what covers the home screen, then run doctor again.",
        );
    }
    if walk.swiped == SPRINGBOARD {
        return Check::bad(
            Status::Fail,
            name,
            "a swipe down on the home screen did nothing, so touches are not reaching this Simulator",
            boot_again(id),
        );
    }
    let opened = if walk.swiped == "com.apple.Spotlight" {
        "Spotlight".to_string()
    } else {
        called(&walk.swiped)
    };
    if walk.back != walk.front {
        return Check::bad(
            Status::Warn,
            name,
            format!(
                "a swipe on the home screen opened {opened}, but {} is in front, not {}",
                called(&walk.back),
                called(&walk.front)
            ),
            if walk.front == SPRINGBOARD {
                format!("`phonedriver --device {id} press home` brings the home screen back.")
            } else {
                format!(
                    "`phonedriver --device {id} launch {}` brings it back.",
                    walk.front
                )
            },
        );
    }
    Check::ok(
        name,
        format!(
            "a swipe on the home screen opened {opened}, and {} is in front again",
            called(&walk.front)
        ),
    )
}

/// In a terminal, offers to shut down and boot each Simulator whose touch check failed; an agent has no terminal and
/// reads the fix instead.
async fn offer_boot_again(checks: &[Check]) {
    use std::io::{IsTerminal, Write};
    if !(std::io::stdin().is_terminal() && std::io::stdout().is_terminal()) {
        return;
    }
    for c in checks {
        let Some(udid) = c.name.strip_prefix("touch sim:") else {
            continue;
        };
        if c.status != Status::Fail {
            continue;
        }
        print!("Shut the Simulator {udid} down and boot it again? Its apps start over. [y/N] ");
        let _ = std::io::stdout().flush();
        let mut answer = String::new();
        let _ = std::io::stdin().read_line(&mut answer);
        if !matches!(answer.trim(), "y" | "Y" | "yes" | "Yes") {
            println!("Left as it is.");
            continue;
        }
        let booted = async {
            phonedriver_ios::simulator::simctl(&["shutdown", udid]).await?;
            phonedriver_ios::simulator::Simulator::boot(udid).await
        }
        .await;
        match booted {
            Ok(()) => {
                println!("booted again; `phonedriver doctor --device sim:{udid}` checks the touch.")
            }
            Err(e) => println!("not booted again: {e}"),
        }
    }
}

/// Each attached iOS device: paired, Developer Mode, developer disk image, tier and services, and the runner with the
/// expiry of the profile that signed the local build.
pub async fn physical(home: &Path, only: Option<&str>, scope: &Scope) -> Vec<Check> {
    use phonedriver_core::error::{Error, UserAction};
    use phonedriver_ios::setup::XCODE;
    let attached = match crate::ios_wifi::attached(home).await {
        Ok(attached) => attached,
        Err(e) if !XCODE && only.is_none_or(|o| o.starts_with("ios:")) => {
            return vec![Check::bad(Status::Warn, "ios usbmuxd", e, USBMUXD_FIX)];
        }
        Err(_) => return Vec::new(),
    };
    let attached: Vec<_> = attached
        .into_iter()
        .filter(|d| !scope.is_hidden(&format!("ios:{}", d.udid)))
        .collect();
    let mut checks = Vec::new();
    if !XCODE && only.is_none_or(|o| o.starts_with("ios:")) {
        checks.push(Check::ok(
            "ios usbmuxd",
            format!("answers; {} iPhone or iPad attached", attached.len()),
        ));
        let remembered = phonedriver_ios::lan::remembered(home);
        for udid in phonedriver_ios::transport::network_only()
            .await
            .unwrap_or_default()
        {
            let name = format!("ios:{udid}");
            if wants(only, &name) && !attached.iter().any(|d| d.udid == udid) {
                checks.push(wifi_only(&name, remembered.contains(&udid)));
            }
        }
    }
    if XCODE
        && attached.iter().any(|d| {
            let id = format!("ios:{}", d.udid);
            wants(only, &id) && scope.verdict(&id) == Verdict::Probe
        })
    {
        checks.push(match phonedriver_ios::team::signing_team() {
            Ok(team) => Check::ok("ios signing team", team),
            Err(e) => Check::bad(Status::Fail, "ios signing team", e.to_string(), e.hint()),
        });
    }
    for device in attached {
        let name = format!("ios:{}", device.udid);
        if !wants(only, &name) {
            continue;
        }
        if let Verdict::Skip(why) = scope.verdict(&name) {
            checks.push(not_probed("device", &name, &why));
            continue;
        }
        let found = match phonedriver_ios::discovery::describe(&device).await {
            Ok(f) => f,
            Err(Error::NeedsUser {
                action: UserAction::TrustComputer,
            }) => {
                checks.push(Check::bad(
                    Status::Fail,
                    format!("{name} paired"),
                    "this Mac is not trusted by the device",
                    "Unlock the device and tap Trust when it asks, then run `phonedriver ios setup`.",
                ));
                continue;
            }
            Err(e) => {
                checks.push(ios_failed(format!("{name} reachable"), "", &e));
                continue;
            }
        };
        checks.push(Check::ok(
            format!("{name} paired"),
            paired(
                &found,
                match device.link {
                    phonedriver_ios::transport::Link::Usb { .. } => "USB",
                    phonedriver_ios::transport::Link::Network { .. } => "Wi-Fi",
                },
            ),
        ));
        match phonedriver_ios::setup::status(&device, home).await {
            Ok(s) => {
                checks.push(if s.developer_mode {
                    Check::ok(format!("{name} developer mode"), "on")
                } else {
                    Check::bad(
                        Status::Fail,
                        format!("{name} developer mode"),
                        "off",
                        "Run `phonedriver ios setup`, then turn on Settings > Privacy & Security > Developer Mode and restart the device.",
                    )
                });
                checks.push(if s.image_mounted {
                    Check::ok(format!("{name} developer disk image"), "mounted")
                } else {
                    Check::bad(
                        Status::Fail,
                        format!("{name} developer disk image"),
                        "not mounted",
                        if XCODE {
                            "Run `phonedriver ios setup`; it mounts the image with Xcode's tool."
                        } else {
                            "Run `phonedriver ios setup`; it mounts the image (the first time add `--download-ddi`, or `--ddi <folder>` with Xcode's files). A restart of the device unmounts it."
                        },
                    )
                });
            }
            Err(e) => checks.push(ios_failed(format!("{name} developer services"), "", &e)),
        }
        checks.push(if XCODE {
            runner_expiry(&name, home)
        } else {
            runner_installed(&name, &device, home).await
        });
    }
    checks
}

/// A device usbmuxd lists on Wi-Fi that phonedriver does not list: phonedriver finds a device on Wi-Fi by its own
/// network announcement, only after `phonedriver wifi on` ran on the cable (D47, D103; issue #81).
fn wifi_only(name: &str, remembered: bool) -> Check {
    match remembered {
        false => Check::bad(
            Status::Warn,
            name,
            "usbmuxd sees it on Wi-Fi, but phonedriver reaches a device on Wi-Fi only after `phonedriver wifi on` ran on the cable",
            "Plug it in, unlock it, run `phonedriver wifi on`, then unplug it.",
        ),
        true => Check::bad(
            Status::Warn,
            name,
            "usbmuxd sees it on Wi-Fi, but phonedriver found no announcement from it on this network within 2 s",
            "Wake and unlock it. If it still is not listed, check that the firewall lets multicast DNS (UDP port 5353) in on this network.",
        ),
    }
}

#[cfg(target_os = "linux")]
const USBMUXD_FIX: &str = "Install usbmuxd (`sudo apt install usbmuxd` on Debian or Ubuntu); it starts when an iPhone or iPad is plugged in. Then unlock the device and tap Trust. phonedriver has not been tried on an iPhone from Linux yet.";
#[cfg(not(target_os = "linux"))]
const USBMUXD_FIX: &str = "Install Apple Devices from the Microsoft Store (or iTunes), which runs the Apple Mobile Device Service that reaches an iPhone or iPad on the cable, then plug the device in, unlock it and tap Trust.";

fn install_runner_fix() -> String {
    format!(
        "Download {} and install it on the device with Sideloadly (sideloadly.io), signed with your Apple ID; Sideloadly signs it again before the 7 days of a free Apple ID run out. Then turn on Developer Mode if the device asks.",
        phonedriver_ios::runner::RUNNER_IPA
    )
}

/// Off a Mac: whether the runner the person installs is on the device.
async fn runner_installed(
    name: &str,
    device: &phonedriver_ios::transport::Attached,
    home: &Path,
) -> Check {
    let label = format!("{name} runner");
    match find_runner(device, home).await {
        Ok(Some(bundle)) => Check::ok(label, format!("installed as {bundle}")),
        Ok(None) => Check::bad(Status::Fail, label, "not installed", install_runner_fix()),
        Err(e) => ios_failed(label, "cannot list the device's apps: ", &e),
    }
}

/// The installed runner's bundle id, read where the device's services answer: lockdown on the cable, the remote
/// pairing's tunnel on Wi-Fi off a Mac.
async fn find_runner(
    device: &phonedriver_ios::transport::Attached,
    home: &Path,
) -> Result<Option<String>, phonedriver_core::error::Error> {
    let mut services = phonedriver_ios::transport::Services::open(device, home).await?;
    phonedriver_ios::runner::find_installed(&mut services)
        .await
        .map_err(|e| phonedriver_ios::transport::classify(&format!("ios:{}", device.udid), &e))
}

/// The expiry of the signing profile inside this version's device build of the runner under `home`.
fn runner_expiry(name: &str, home: &Path) -> Check {
    use phonedriver_ios::runner::{DEVICE_PROFILE, build_hash, expired, profile_expiry};
    let label = format!("{name} runner");
    let profile = home
        .join("runner")
        .join(format!("{}-device", build_hash()))
        .join("dd/Build/Products")
        .join(DEVICE_PROFILE);
    if !profile.is_file() {
        return Check::bad(
            Status::Warn,
            label,
            "not built for devices yet",
            "Run any phonedriver command on the device; the first one builds and signs the runner. `phonedriver ios setup` checks the signing team, pairing and Developer Mode first.",
        );
    }
    match profile_expiry(&profile) {
        Some(date) if expired(&date, std::time::SystemTime::now()) => Check::bad(
            Status::Warn,
            label,
            format!("the signing profile ran out on {date}"),
            "Nothing to do: the next phonedriver command on the device signs the runner again and installs it, which takes about a minute. A free Apple ID's profile lasts seven days.",
        ),
        Some(date) => Check::ok(label, format!("signed, profile expires {date}")),
        None => Check::bad(
            Status::Warn,
            label,
            "the profile's expiry cannot be read",
            profile_fix(&profile),
        ),
    }
}

/// `phonedriver ios setup`: for each attached device, check pairing, Developer Mode and the developer disk image, and do
/// what needs no one at the device. Prints `ok` for a step already done.
/// The first command on a device builds, installs and starts the runner. `ios setup` does it through the daemon, in
/// the session the next command line uses, and keeps the device: after a `release` the daemon drops its connection
/// and the next command spent 3.2 s connecting again (iPhone 13 Pro Max, 2026-11-13).
async fn start_runner(id: &str) -> Result<(), Failure> {
    let session = std::env::var("PHONEDRIVER_SESSION").unwrap_or_else(|_| "default".into());
    let mut client = Client::connect(session).await?;
    client
        .call("snapshot", json!({"device": id, "no_settle": true}))
        .await
        .map(|_| ())
}

pub fn ios_setup(home: &Path, download_ddi: bool, ddi: Option<&Path>) -> bool {
    use phonedriver_core::error::{Error, UserAction};
    use phonedriver_ios::setup::XCODE;
    let Ok(rt) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        eprintln!("error: cannot start the async runtime");
        return false;
    };
    rt.block_on(Box::pin(async {
        let mut all_ok = !XCODE
            || match phonedriver_ios::team::signing_team() {
                Ok(team) => {
                    println!("ok    signing team {team}");
                    true
                }
                Err(e) => {
                    println!("need  signing team: {e} {}", e.hint());
                    false
                }
            };
        let team_ok = all_ok;
        let attached = match crate::ios_wifi::attached(home).await {
            Ok(w) if !w.is_empty() => w,
            Ok(_) => {
                println!("need  a device: plug in an iPhone or iPad, unlock it and tap Trust, then run this again");
                return false;
            }
            Err(e) if !XCODE => {
                println!("need  usbmuxd: {e}. {USBMUXD_FIX}");
                return false;
            }
            Err(e) => {
                println!("{e}");
                return false;
            }
        };
        let remembered = phonedriver_ios::lan::remembered(home);
        for device in attached {
            let name = device.udid.clone();
            let cabled = matches!(device.link, phonedriver_ios::transport::Link::Usb { .. });
            let status = match phonedriver_ios::setup::status(&device, home).await {
                Ok(s) => {
                    println!("ok    {name} paired");
                    s
                }
                Err(Error::NeedsUser {
                    action: UserAction::TrustComputer,
                }) => {
                    println!("need  {name} paired: unlock the device and tap Trust, then run this again");
                    all_ok = false;
                    continue;
                }
                Err(Error::NeedsUser { action }) => {
                    println!("need  {name}: {} {}", action.message(), action.hint());
                    all_ok = false;
                    continue;
                }
                Err(e) => {
                    println!("fail  {name}: {e} {}", own_fix(Some(e.hint()), REACH_FIX));
                    all_ok = false;
                    continue;
                }
            };
            if status.developer_mode {
                println!("ok    {name} developer mode");
            } else {
                match phonedriver_ios::setup::reveal_developer_mode(&device, home).await {
                    Ok(()) => println!("need  {name} developer mode: turn on Settings > Privacy & Security > Developer Mode, restart the device, confirm"),
                    Err(e) => println!("fail  {name} developer mode: {e}"),
                }
                all_ok = false;
            }
            if status.image_mounted {
                println!("ok    {name} developer disk image");
            } else if XCODE && ddi.is_none() {
                println!("      {name} developer disk image: mounting with Xcode's devicectl (talks to Apple's signing server)");
                match phonedriver_ios::setup::mount_image(&name).await {
                    Ok(()) => println!("ok    {name} developer disk image"),
                    Err(e) => {
                        println!("fail  {name} developer disk image: {e}");
                        all_ok = false;
                        continue;
                    }
                }
            } else {
                let files = match (ddi, phonedriver_ios::ddi::cached(home)) {
                    (Some(dir), _) => phonedriver_ios::ddi::in_dir(dir),
                    (None, Some(files)) => Ok(files),
                    (None, None) if download_ddi => {
                        println!(
                            "      developer disk image: downloading it from {}",
                            phonedriver_ios::ddi::source()
                        );
                        phonedriver_ios::ddi::download(home).await
                    }
                    (None, None) => {
                        println!(
                            "need  {name} developer disk image: without Xcode, phonedriver needs Xcode's image files. Run `phonedriver ios setup --download-ddi` to download them once from {} (checked against pinned hashes), or `phonedriver ios setup --ddi <folder>` with the three files from a Mac's Xcode",
                            phonedriver_ios::ddi::source()
                        );
                        all_ok = false;
                        continue;
                    }
                };
                let mounted = match files {
                    Ok(_) if phonedriver_ios::setup::mount_blocked(&status).is_some() => {
                        println!("need  {name} developer disk image: it mounts once Developer Mode is on. Run this again after the restart");
                        all_ok = false;
                        continue;
                    }
                    Ok(files) => {
                        println!("      {name} developer disk image: mounting (asks Apple's signing server for this device's ticket)");
                        phonedriver_ios::setup::mount_files(&device, home, &files).await
                    }
                    Err(e) => Err(e),
                };
                match mounted {
                    Ok(()) => println!("ok    {name} developer disk image"),
                    Err(e) => {
                        println!("fail  {name} developer disk image: {} {}", e, e.hint());
                        all_ok = false;
                        continue;
                    }
                }
            }
            if !status.developer_mode || !team_ok {
                continue;
            }
            if XCODE {
                println!("      {name} runner: building, installing and starting it (a few minutes the first time)");
            } else {
                match find_runner(&device, home).await {
                    Ok(Some(bundle)) => {
                        println!("      {name} runner: starting {bundle}")
                    }
                    Ok(None) => {
                        println!("need  {name} runner: not installed. {}", install_runner_fix());
                        all_ok = false;
                        continue;
                    }
                    Err(e) => {
                        println!(
                            "fail  {name} runner: cannot list the device's apps: {e} {}",
                            own_fix(Some(e.hint()), REACH_FIX)
                        );
                        all_ok = false;
                        continue;
                    }
                }
            }
            match start_runner(&format!("ios:{name}")).await {
                Ok(()) => println!("ok    {name} runner"),
                Err(e) => {
                    let word = if e.exit_code() == 3 { "need" } else { "fail" };
                    println!(
                        "{word}  {name} runner: {} {}",
                        e.message(),
                        e.hint().unwrap_or_default()
                    );
                    all_ok = false;
                    continue;
                }
            }
            if cabled && !remembered.contains(&name) {
                println!("tip   {name}: `phonedriver wifi on` lets you unplug the cable");
            }
        }
        if all_ok {
            println!("ready. `phonedriver snapshot` shows the screen.");
        }
        all_ok
    }))
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_device_usbmuxd_sees_only_on_wifi_asks_for_wifi_on_until_it_is_remembered() {
        let new = wifi_only("ios:A", false);
        assert_eq!((new.status, new.name.as_str()), (Status::Warn, "ios:A"));
        assert!(
            new.detail.contains("`phonedriver wifi on`"),
            "{}",
            new.detail
        );
        assert!(new.fix.unwrap().contains("Plug it in"));
        let known = wifi_only("ios:A", true);
        assert!(known.detail.contains("no announcement"), "{}", known.detail);
        assert!(known.fix.unwrap().contains("UDP port 5353"));
    }

    #[test]
    fn a_simulator_whose_xctest_log_is_off_says_so_and_why() {
        use phonedriver_ios::device::XctestLog;
        assert!(xctest_log_check("U", XctestLog::Kept).is_none());
        let ours = xctest_log_check("U", XctestLog::OffByUs).unwrap();
        assert_eq!(ours.status, Status::Ok);
        assert!(ours.detail.contains("sim:U") && ours.detail.contains("phonedriver daemon stop"));
        let theirs = xctest_log_check("U", XctestLog::OffByOther).unwrap();
        assert_eq!(theirs.status, Status::Warn);
        assert!(theirs.detail.contains("sim:U"));
        assert!(
            theirs.fix.unwrap().contains(
                "xcrun simctl spawn U log config --subsystem com.apple.dt.xctest --reset"
            )
        );
    }

    #[test]
    fn no_name_a_person_gave_a_device_is_printed_since_the_output_is_pasted_into_issues() {
        let sim = phonedriver_ios::simulator::Simulator {
            udid: "U".into(),
            name: "Quillon's test phone".into(),
            os: "iOS 26.5".into(),
            kind: "iPhone 17".into(),
        };
        assert_eq!(booted(&[sim]), "1 booted: iPhone 17 Simulator (iOS 26.5)");
        let found = phonedriver_ios::discovery::Found {
            udid: "U".into(),
            name: "Quillon's iPhone".into(),
            model: "iPhone14,3".into(),
            os: "26.5".into(),
            tier: phonedriver_ios::discovery::Tier::Runner,
        };
        assert_eq!(
            paired(&found, "USB"),
            "iPhone14,3 iOS 26.5, tier runner, over USB"
        );
    }

    use super::*;

    #[test]
    fn a_dressing_no_daemon_put_back_is_named_for_its_device() {
        let home = tempfile::tempdir().unwrap();
        let kept = crate::daemon::dressing::Dressing {
            device: "sim:ABCD".into(),
            on_at_ms: 0,
            was: Vec::new(),
        };
        crate::daemon::dressing::write(home.path(), "sim:ABCD", Some(&kept)).unwrap();
        let named = demo_left_on(home.path(), Some("ABCD"));
        assert_eq!(named.len(), 1, "{named:?}");
        assert!(
            named[0]
                .detail
                .starts_with("demo dressing is still on from"),
            "{named:?}"
        );
        assert!(
            named[0]
                .fix
                .as_deref()
                .unwrap()
                .contains("--device sim:ABCD demo off")
        );
        assert!(demo_left_on(home.path(), Some("other")).is_empty());
    }

    fn walk(front: &str, home: &str, swiped: &str, back: &str) -> Walk {
        Walk {
            front: front.into(),
            home: home.into(),
            swiped: swiped.into(),
            back: back.into(),
        }
    }

    #[test]
    fn a_swipe_that_opened_nothing_says_touches_do_not_arrive_and_how_to_boot_again() {
        let c = touched(
            "sim:ABCD",
            &walk(TESTBED, SPRINGBOARD, SPRINGBOARD, TESTBED),
        );
        assert_eq!(c.status, Status::Fail);
        assert_eq!(
            c.detail,
            "a swipe down on the home screen did nothing, so touches are not reaching this Simulator"
        );
        let fix = c.fix.unwrap();
        assert!(
            fix.contains("`xcrun simctl shutdown ABCD`")
                && fix.contains("`xcrun simctl boot ABCD`"),
            "{fix}"
        );
    }

    #[test]
    fn a_swipe_that_opened_spotlight_is_ok_once_the_screen_is_back_as_found() {
        let c = touched(
            "sim:ABCD",
            &walk(TESTBED, SPRINGBOARD, "com.apple.Spotlight", TESTBED),
        );
        assert_eq!(c.status, Status::Ok);
        assert_eq!(
            c.detail,
            "a swipe on the home screen opened Spotlight, and dev.phonedriver.testbed is in front again"
        );
        let c = touched(
            "sim:ABCD",
            &walk(SPRINGBOARD, SPRINGBOARD, "com.apple.Spotlight", SPRINGBOARD),
        );
        assert_eq!(
            c.detail,
            "a swipe on the home screen opened Spotlight, and the home screen is in front again"
        );
    }

    #[test]
    fn a_screen_not_put_back_or_a_home_screen_not_reached_is_a_warning() {
        let c = touched(
            "sim:ABCD",
            &walk(TESTBED, SPRINGBOARD, "com.apple.Spotlight", SPRINGBOARD),
        );
        assert_eq!(c.status, Status::Warn);
        assert!(
            c.fix
                .unwrap()
                .contains("--device sim:ABCD launch dev.phonedriver.testbed`")
        );
        let c = touched("sim:ABCD", &walk(TESTBED, TESTBED, TESTBED, TESTBED));
        assert_eq!(c.status, Status::Warn);
        assert!(c.detail.starts_with("not checked"), "{}", c.detail);
    }

    const TESTBED: &str = "dev.phonedriver.testbed";

    #[test]
    fn the_usbmuxd_fix_names_what_this_system_installs() {
        assert_eq!(
            USBMUXD_FIX.contains("Microsoft Store"),
            !cfg!(target_os = "linux"),
            "{USBMUXD_FIX}"
        );
    }

    #[cfg(feature = "android")]
    #[test]
    fn a_still_screen_that_draws_no_new_frame_is_not_called_off() {
        let video = answered(
            "android:emulator-5554",
            &json!({"model": "Pixel", "os": "Android 16", "frames_ms": null, "still": true}),
            1.2,
        )
        .into_iter()
        .find(|c| c.name == "video android:emulator-5554")
        .unwrap();
        assert_eq!(video.status, Status::Ok, "{video:?}");
        assert!(video.detail.contains("still"), "{video:?}");
    }

    /// Issue #43: QA scripts that call `adb shell uiautomator dump` broke (exit 137) while the agent ran, and nothing
    /// said why or how to get it back.
    #[cfg(feature = "android")]
    #[test]
    fn a_healthy_agent_says_it_holds_uiautomation_and_how_to_free_it() {
        let checks = answered(
            "android:emulator-5554",
            &json!({"model": "Pixel", "os": "Android 16", "frames_ms": 40}),
            1.2,
        );
        let ui = checks
            .iter()
            .find(|c| c.name == "uiautomation android:emulator-5554")
            .unwrap();
        assert!(ui.detail.contains("`uiautomator dump`"), "{ui:?}");
        assert!(
            ui.detail.contains("`phonedriver daemon stop` frees it"),
            "{ui:?}"
        );
    }

    #[cfg(feature = "android")]
    #[test]
    fn a_device_says_whether_its_crashes_are_pushed() {
        let watch = |held: serde_json::Value| {
            answered("android:x", &json!({"crash_watch": held}), 1.0)
                .into_iter()
                .find(|c| c.name == "crash watch android:x")
        };
        assert_eq!(watch(json!(true)).unwrap().status, Status::Ok);
        let held = watch(json!(false)).unwrap();
        assert_eq!(held.status, Status::Warn);
        assert!(held.detail.contains("activity controller"), "{held:?}");
        assert!(held.detail.contains("read from the log"), "{held:?}");
        assert!(watch(json!(null)).is_none());
    }

    #[cfg(feature = "android")]
    #[test]
    fn an_android_device_says_whose_requests_its_replies_can_name() {
        let checks = answered("android:emulator-5554", &json!({"frames_ms": 40}), 1.2);
        let net = checks
            .iter()
            .find(|c| c.name == "requests android:emulator-5554")
            .unwrap();
        assert!(net.detail.contains("debug build's web views"), "{net:?}");
    }

    #[test]
    fn a_runner_whose_profile_has_run_out_says_the_next_command_signs_it_again() {
        let home = tempfile::tempdir().unwrap();
        let profile = home
            .path()
            .join("runner")
            .join(format!("{}-device", phonedriver_ios::runner::build_hash()))
            .join("dd/Build/Products")
            .join(phonedriver_ios::runner::DEVICE_PROFILE);
        std::fs::create_dir_all(profile.parent().unwrap()).unwrap();
        let write = |date: &str| {
            let text = format!("<key>ExpirationDate</key><date>{date}</date>");
            std::fs::write(&profile, text).unwrap();
        };
        write("2026-11-09T10:00:00Z");
        let check = runner_expiry("iPhone", home.path());
        assert_eq!(check.status, Status::Warn, "{check:?}");
        assert_eq!(
            check.detail,
            "the signing profile ran out on 2026-11-09T10:00:00Z"
        );
        assert!(check.fix.unwrap().contains("signs the runner again"));
        write("2999-01-01T00:00:00Z");
        let check = runner_expiry("iPhone", home.path());
        assert_eq!(check.status, Status::Ok, "{check:?}");
        assert_eq!(check.detail, "signed, profile expires 2999-01-01T00:00:00Z");
    }

    fn skipped(v: Verdict) -> String {
        match v {
            Verdict::Skip(why) => why,
            Verdict::Probe => panic!("expected the device to be left alone"),
        }
    }

    #[cfg(feature = "android")]
    #[test]
    #[cfg(feature = "android")]
    fn a_physical_android_phone_is_told_that_its_volume_keys_stop_the_agent() {
        let said = stop_check("android:HX8TEST000000001").unwrap();
        assert_eq!(said.status, Status::Ok);
        assert_eq!(
            said.detail,
            "Volume Down twice on a phone stops the agent; tell the agent to go on, or run `phonedriver resume`"
        );
        assert!(stop_check("android:emulator-5554").is_none());
        assert!(stop_check("ios:00008110-000000000000001E").is_none());
    }

    #[test]
    fn a_physical_phone_is_listed_and_not_probed_unless_asked() {
        let default = Scope::new(None, false);
        for id in [
            "android:R5CT123",
            "android:192.168.1.20:5555",
            "ios:00008110-ABC",
        ] {
            assert!(skipped(default.verdict(id)).contains("physical"), "{id}");
        }
        let all = Scope::new(None, true);
        assert_eq!(all.verdict("android:R5CT123"), Verdict::Probe);
        let named = Scope::new(Some("android:R5CT123"), false);
        assert_eq!(named.verdict("android:R5CT123"), Verdict::Probe);
        let line = not_probed("agent", "android:R5CT123", "a physical device");
        assert_eq!(line.status, Status::Warn);
        assert!(line.detail.starts_with("not probed: "));
        assert_eq!(
            line.fix.as_deref(),
            Some("Run `phonedriver doctor --device android:R5CT123` to probe it.")
        );
    }

    #[test]
    fn an_emulator_or_a_simulator_nobody_holds_is_probed() {
        let scope = Scope::new(None, false);
        assert_eq!(scope.verdict("android:emulator-5554"), Verdict::Probe);
        assert_eq!(scope.verdict("sim:ABCD"), Verdict::Probe);
    }

    #[test]
    fn a_device_another_session_holds_is_left_alone_even_with_all_devices() {
        let held = |all| {
            Scope::new(None, all)
                .holding("android:emulator-5554", "4242")
                .holding("android:R5CT123", "4242")
        };
        for all in [false, true] {
            let scope = held(all);
            assert!(skipped(scope.verdict("android:emulator-5554")).contains("4242"));
            assert!(skipped(scope.verdict("android:R5CT123")).contains("4242"));
            assert_eq!(scope.verdict("android:emulator-5558"), Verdict::Probe);
        }
        let named = Scope::new(Some("android:emulator-5554"), false)
            .holding("android:emulator-5554", "4242");
        assert_eq!(named.verdict("android:emulator-5554"), Verdict::Probe);
    }

    #[test]
    fn a_device_the_list_hides_is_not_shown() {
        let scope = Scope::new(None, true).hiding("android:R5CT123");
        assert!(scope.is_hidden("android:R5CT123"));
        assert!(!scope.is_hidden("android:emulator-5554"));
    }

    #[test]
    fn without_the_daemon_nothing_is_probed_unless_named() {
        let scope = Scope {
            daemon: Some("no daemon".into()),
            ..Scope::default()
        };
        assert!(skipped(scope.verdict("android:emulator-5554")).contains("no daemon"));
    }

    #[test]
    fn a_named_device_is_not_probed_when_the_device_list_could_not_be_read() {
        let scope = Scope {
            only: Some("ios:00008110-ABC".into()),
            daemon: Some("the device list file cannot be used".into()),
            ..Scope::default()
        };
        assert!(skipped(scope.verdict("ios:00008110-ABC")).contains("device list file"));
    }

    #[test]
    fn a_daemon_that_does_not_answer_is_told_how_to_clear_it_and_where_its_log_is() {
        let fix = daemon_down_fix();
        assert!(fix.contains("`phonedriver daemon stop`"), "{fix}");
        assert!(
            fix.contains(&socket::home().join("daemon.log").display().to_string()),
            "{fix}"
        );
        assert!(!fix.contains("read what it prints"), "{fix}");
    }

    #[test]
    fn a_daemon_of_another_version_is_told_its_own_hint_not_the_generic_fix() {
        let mismatch = Failure::Rpc(crate::daemon::rpc::RpcError {
            code: -32000,
            message: "daemon is version 0.1.8, client is 0.2.1".into(),
            data: json!({"hint": "Run the same version in both, or run `phonedriver daemon stop`."}),
        });
        let c = cannot_reach_daemon("agent x".into(), &mismatch);
        assert_eq!(
            c.fix.unwrap(),
            "Run the same version in both, or run `phonedriver daemon stop`."
        );
        let c = cannot_reach_daemon("agent x".into(), &Failure::Local("refused".into()));
        assert_eq!(c.fix.unwrap(), daemon_down_fix());
    }

    #[cfg(feature = "android")]
    #[test]
    fn a_failed_agent_names_the_daemon_log_by_its_path() {
        let fix = agent_log_fix();
        let log = socket::home().join("daemon.log").display().to_string();
        assert!(fix.contains(&log), "{fix}");
        assert!(!fix.contains("in the phonedriver home"), "{fix}");
    }

    #[test]
    fn a_runner_that_does_not_answer_names_its_log_by_its_path() {
        let home = Path::new("/h/.phonedriver");
        let fix = runner_log_fix(home, "sim:ABCD");
        let log = home.join("runner").join("ABCD.log").display().to_string();
        assert!(fix.contains(&log), "{fix}");
        assert!(!fix.contains("<udid>"), "{fix}");
    }

    #[test]
    fn a_profile_whose_expiry_cannot_be_read_is_told_the_command_that_prints_it() {
        let file = Path::new("/h/embedded.mobileprovision");
        let fix = profile_fix(file);
        assert!(
            fix.contains(&format!("security cms -D -i {}", file.display())),
            "{fix}"
        );
        assert!(fix.contains("ExpirationDate"), "{fix}");
    }

    #[cfg(feature = "android")]
    #[test]
    fn a_stopped_adb_server_is_told_the_commands_that_restart_it_and_find_what_holds_the_port() {
        let down = Err(phonedriver_core::error::Error::Transport {
            detail: "refused".into(),
        });
        let fix = adb_server("127.0.0.1:5037", None, &down, true).fix.unwrap();
        assert!(fix.contains("adb kill-server && adb start-server"), "{fix}");
        assert!(fix.contains("5037"), "{fix}");
        assert!(!fix.contains("read what it prints"), "{fix}");
    }

    #[test]
    fn a_fix_never_sends_the_reader_back_to_doctor() {
        let failed = |hint: &str| {
            Failure::Rpc(crate::daemon::rpc::RpcError {
                code: -32000,
                message: "connection error".into(),
                data: json!({"hint": hint}),
            })
        };
        assert_eq!(
            fix_for(
                &failed("Run `phonedriver doctor` to check the connection."),
                "The runner log is there."
            ),
            "The runner log is there."
        );
        assert_eq!(
            fix_for(&failed("Unlock the phone."), "The runner log is there."),
            "Unlock the phone."
        );
    }

    #[test]
    fn a_locked_device_on_wifi_is_told_in_words_with_a_fix_that_names_neither_setup_nor_doctor() {
        use phonedriver_core::error::Error;
        let locked = Error::Transport {
            detail: "ios:A answers on Wi-Fi but does not announce its remote pairing service; unlock it and keep it on the same network".into(),
        };
        for check in [
            ios_failed("ios:A developer services".into(), "", &locked),
            ios_failed(
                "ios:A runner".into(),
                "cannot list the device's apps: ",
                &locked,
            ),
        ] {
            assert!(
                check.detail.starts_with(
                    "cannot list the device's apps: connection error: ios:A answers on Wi-Fi"
                ) || check
                    .detail
                    .starts_with("connection error: ios:A answers on Wi-Fi"),
                "{check:?}"
            );
            assert!(!check.detail.contains("Transport {"), "{check:?}");
            assert!(!check.detail.contains("phonedriver doctor"), "{check:?}");
            let fix = check.fix.unwrap();
            assert!(fix.starts_with("Unlock the device"), "{fix}");
            assert!(!fix.contains("ios setup"), "{fix}");
            assert!(!fix.contains("phonedriver doctor"), "{fix}");
        }
    }

    #[test]
    fn a_failure_that_needs_the_person_keeps_its_own_message_and_fix() {
        use phonedriver_core::error::{Error, UserAction};
        let check = ios_failed(
            "ios:A developer services".into(),
            "",
            &Error::NeedsUser {
                action: UserAction::PairForWifi,
            },
        );
        assert_eq!(check.detail, UserAction::PairForWifi.message());
        assert_eq!(check.fix.unwrap(), UserAction::PairForWifi.hint());
    }

    #[test]
    fn each_check_is_one_aligned_line_and_a_fix_follows_a_problem() {
        let checks = vec![
            Check::ok("xcode", "Xcode 27.0"),
            Check::bad(Status::Warn, "simulators", "none booted", "Boot one."),
            Check::bad(
                Status::Fail,
                "runner build",
                "xcodebuild failed",
                "Open Xcode once.",
            ),
        ];
        assert_eq!(
            render(&checks),
            "ok    xcode         Xcode 27.0\n\
             warn  simulators    none booted\n      fix: Boot one.\n\
             fail  runner build  xcodebuild failed\n      fix: Open Xcode once.\n"
        );
    }

    #[test]
    fn a_probe_shares_a_device_another_session_holds() {
        #[cfg(feature = "android")]
        assert_eq!(probe_params("android:a")["share"], json!(true));
        assert_eq!(probe_snapshot("sim:a")["share"], json!(true));
    }

    #[test]
    #[cfg(feature = "android")]
    fn an_offline_device_over_tcp_gets_the_wifi_hint_and_a_cable_one_does_not() {
        let dev = |serial: &str| AdbDevice {
            serial: serial.into(),
            state: DeviceState::Offline,
            model: None,
            transport_id: None,
        };
        let wifi = device_state(&dev("192.168.1.20:37041"));
        assert_eq!(wifi.detail, "offline (Wi-Fi)");
        assert!(wifi.fix.as_deref().unwrap().contains("adb connect"));
        assert!(
            wifi.fix
                .as_deref()
                .unwrap()
                .contains("phonedriver wifi pair")
        );
        let cable = device_state(&dev("R5CT1234ABC"));
        assert!(cable.fix.as_deref().unwrap().contains("cable"));
        let emulator = device_state(&dev("emulator-5554"));
        assert!(emulator.fix.as_deref().unwrap().contains("cable"));
    }

    #[test]
    #[cfg(feature = "android")]
    fn without_a_configured_adb_server_a_missing_one_is_a_warning() {
        let down = Err(phonedriver_core::error::Error::Transport {
            detail: "refused".into(),
        });
        let local = adb_server("127.0.0.1:5037", None, &down, true);
        assert_eq!(local.status, Status::Warn);
        let tunnel = adb_server("127.0.0.1:5038", Some("tcp:127.0.0.1:5038"), &down, true);
        assert_eq!(tunnel.status, Status::Fail);
        assert!(
            tunnel
                .detail
                .contains("ADB_SERVER_SOCKET=tcp:127.0.0.1:5038")
        );
    }

    #[test]
    #[cfg(feature = "android")]
    fn with_no_adb_installed_the_fix_offers_the_download_and_names_googles_terms() {
        let down = Err(phonedriver_core::error::Error::Transport {
            detail: "refused".into(),
        });
        let missing = adb_server("127.0.0.1:5037", None, &down, false);
        assert_eq!(missing.status, Status::Warn);
        assert_eq!(missing.detail, "not installed");
        let fix = missing.fix.unwrap();
        assert!(fix.contains("phonedriver doctor --install-adb"), "{fix}");
        assert!(
            fix.contains(phonedriver_android::platform_tools::TERMS),
            "{fix}"
        );
        assert!(fix.contains("asks the person first"), "{fix}");
    }

    #[cfg(unix)]
    #[test]
    fn the_socket_must_be_private_to_its_owner() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("daemon.sock");
        let set = |p: &Path, m: u32| {
            std::fs::set_permissions(p, std::fs::Permissions::from_mode(m)).unwrap()
        };
        assert_eq!(socket_permissions(&sock).unwrap().status, Status::Ok);
        std::fs::write(&sock, "").unwrap();
        set(dir.path(), 0o700);
        set(&sock, 0o600);
        assert_eq!(socket_permissions(&sock).unwrap().status, Status::Ok);
        set(&sock, 0o666);
        let loose = socket_permissions(&sock).unwrap();
        assert_eq!(loose.status, Status::Fail);
        assert!(loose.fix.unwrap().contains("chmod 600"));
        set(&sock, 0o600);
        set(dir.path(), 0o755);
        assert_eq!(socket_permissions(&sock).unwrap().status, Status::Fail);
    }
}
